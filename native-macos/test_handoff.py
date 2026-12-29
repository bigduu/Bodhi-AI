"""Exercise the shipping v2 supervisor on disposable, offline profile trees."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import time
import unittest


SOURCE = Path(__file__).resolve().parent
VERSION = "2026.12.40"
ENGINE = b"synthetic engine input"
HASH = hashlib.sha256(ENGINE).hexdigest()
STORE_LOCKS = [".sessions-index-database.lock", ".session-lifecycle.lock",
               ".runtime-task-transactions.lock", ".sessions-index.lock", "projects/.index.lock"]
WRITER = ".bodhi-kernel/writer.lock"
RECORD = ".bodhi-kernel/handoff-v1"
BIRTH = "2026-01-01T09:15:34.000001Z"


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")


def fixture(directory):
    home = directory.resolve() / "home"
    work = home / "Library/Application Support/com.bamboo.desktop"
    work.mkdir(parents=True, mode=0o700)
    return work, dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(directory.resolve()) + "/",
                      PATH="/usr/bin:/bin:/usr/sbin:/sbin")


def install_receipt(original, version, digest, size):
    kernel = original / ".bodhi-kernel"
    kernel.mkdir(mode=0o700)
    for lock in ("writer.lock", "update.lock"):
        (kernel / lock).touch(mode=0o600)
    write(kernel / "state.json", dict(started_version=version, selection=None))
    artifact = dict(target="aarch64-apple-darwin", executable=dict(sha256=digest, sizeBytes=size))
    write(kernel / "components-v1.json",
          dict(active=dict(bamboo=dict(version=version, artifacts=[artifact])), trial=None, queued=None))
    target = kernel / f"bamboo-{digest}" / "bamboo"
    target.parent.mkdir()
    return target


def session(profile, sid="one", child_of=None, version=2, reply="你好"):
    folder = profile / "sessions"
    if child_of:
        folder = folder / child_of / "children"
    folder = folder / sid
    folder.mkdir(parents=True)
    text = json.dumps(dict(role="assistant", content=reply)).encode() + b"\n"
    (folder / "session.messages-first.jsonl").write_bytes(text)
    row = dict(id=sid, created_at=BIRTH, kind="child" if child_of else "root",
               parent_session_id=child_of, root_session_id=child_of or sid,
               session_version=version, agent_runtime_state=dict(status="completed"),
               messages=dict(_bamboo_jsonl_v1="first", bytes=len(text), sha256=hashlib.sha256(text).hexdigest()))
    write(folder / "session.json", row)
    write(folder / "runtime.json", dict(row, messages=[]))
    write(folder / "actor-authority.json", dict(actor=dict(actor_id=sid, session_created_at=BIRTH, state="cold"),
                                                activation=dict(status="succeeded")))
    return folder


def warmed(profile):
    for lock in STORE_LOCKS:
        (profile / lock).parent.mkdir(exist_ok=True)
        (profile / lock).touch()
    write(profile / "sessions.json", dict(version=5, sessions={}, rebuild_in_progress=False))


def fingerprint(root):
    return {str(p.relative_to(root)): (p.stat().st_mode, p.stat().st_mtime_ns, p.stat().st_nlink,
                                       hashlib.sha256(p.read_bytes()).digest() if p.is_file() else None)
            for p in root.rglob("*")}


@unittest.skipUnless(sys.platform == "darwin", "macOS preview")
class OfflineHandoff(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tools = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tools.cleanup)
        binary = Path(cls.tools.name).resolve()
        cls.host = binary / "host"
        packaged = b"signed stripped fixture"
        (binary / "bamboo").write_bytes(packaged)
        pins = binary / "Pinned.swift"
        pins.write_text('enum Sidecar {\n'
                        f'  static let inputSha256 = "{HASH}", version = "{VERSION}"\n'
                        f'  static let sha256 = "{hashlib.sha256(packaged).hexdigest()}"\n'
                        '  static let host = "", tools = "", chromium = ""\n}\n')
        subprocess.run(["swiftc", "-warnings-as-errors", "-D", "BAMBOO_NATIVE",
                        "main.swift", "VaultChannel.swift", "VaultSecret.swift",
                        "browser-host/VaultClient.swift", *sorted((SOURCE / "handoff").glob("*.swift")),
                        pins, "-o", cls.host], cwd=SOURCE, check=True, timeout=180)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name).resolve()
        self.work, self.env = fixture(self.base)
        self.original = self.base / "home/.bamboo"
        self.original.mkdir(mode=0o700)
        self.native, self.returned = (self.work / name for name in ("Bamboo", "BodhiReturn"))
        self.engine = install_receipt(self.original, VERSION, HASH, len(ENGINE))
        self.engine.write_bytes(ENGINE)
        warmed(self.original)
        write(self.original / "projects/p1/project.json", dict(schema_version=3, id="p1"))
        self.root = session(self.original)
        self.attachment = self.root / "attachments/a.png"
        self.attachment.parent.mkdir()
        self.attachment.write_bytes(b"private image bytes")
        for file in ["config.json", "providers.json", "credentials.json", ".bamboo_encryption_key",
                     "projects/p1/settings.json", "projects/p1/skills/run.sh", "browser-storage-v1/cookies"]:
            write(self.original / file, {"secret": "NOT-PORTABLE"})
        write(self.original / "schedules.json", dict(run_records={}, schedules={}))

    def command(self, *args, error=None):
        result = subprocess.run([self.host, "handoff", *args], cwd=self.work, env=self.env,
                                capture_output=True, timeout=30)
        self.assertFalse(result.stderr)
        self.assertNotIn(b"NOT-PORTABLE", result.stdout)
        self.assertNotIn(str(self.base).encode(), result.stdout)
        self.assertEqual(len(result.stdout.splitlines()), 1)
        reply = json.loads(result.stdout)
        self.assertEqual(reply["v"], 1)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(reply, {"v": 1, "error": error})
        else:
            self.assertEqual(result.returncode, 0, reply)
        return reply

    def begin(self):
        preview = self.command("inspect")
        return self.command("import", preview["token"], "drafts-saved")

    def test_serve_rejects_changed_selection_before_any_engine_or_profile_write(self):
        def denied(selection, code=65):
            result = subprocess.run([self.host, "serve", selection], cwd=self.work, env=self.env,
                                    capture_output=True, timeout=10)
            self.assertEqual(result.returncode, code)
            self.assertFalse(result.stdout or result.stderr)

        denied("../profile", 64)
        denied("e" * 32)
        self.assertFalse(self.native.exists())
        imported = self.begin()
        before = fingerprint(self.native)
        denied("new")
        denied("0" * 32)
        with (self.original / WRITER).open() as active:
            fcntl.flock(active, fcntl.LOCK_EX | fcntl.LOCK_NB)
            denied(imported["profileId"], 75)
        with (self.original / ".sessions-index-database.lock").open() as standalone:
            fcntl.flock(standalone, fcntl.LOCK_SH | fcntl.LOCK_NB)
            denied(imported["profileId"], 75)
        self.assertEqual(fingerprint(self.native), before)

    def test_inspection_is_read_only_even_for_empty_or_unknown_profiles(self):
        before = fingerprint(self.base)
        self.assertEqual(self.command("status"), {"v": 1, "state": "empty"})
        reply = self.command("inspect")
        self.assertEqual(fingerprint(self.base), before)
        self.assertEqual(set(reply), {"v", "state", "direction", "version", "token", "sessions",
                         "projects", "attachments", "bytes", "excludedSessions",
                         "excludedProjects", "excludedAttachments"})
        self.assertRegex(reply["token"], "^[a-f0-9]{64}$")
        self.assertEqual(reply["direction"], "import")
        self.assertEqual((reply["sessions"], reply["attachments"], reply["projects"]), (1, 1, 1))
        self.native.mkdir()
        self.command("status", error="unsafe")
        self.command("inspect", error="unsafe")
        self.assertEqual(list(self.native.iterdir()), [])

    def test_blank_account_and_existing_local_profile(self):
        self.root.rename(self.base / "keep")
        (self.original / "projects/p1").rename(self.base / "project")
        self.assertEqual(self.command("inspect")["bytes"], 0)
        lock = self.native / WRITER
        lock.parent.mkdir(parents=True)
        lock.touch(mode=0o600)
        with lock.open() as writer:
            fcntl.flock(writer, fcntl.LOCK_EX | fcntl.LOCK_NB)
            first = self.command("status")
            self.assertEqual(first["state"], "local")
            self.assertRegex(first["profileId"], "^[a-f0-9]{32}$")
        self.assertEqual(first, self.command("status"))
        self.command("inspect", error="conflict")
        self.command("inspect-return", error="conflict")

    def test_round_trip_keeps_latest_and_both_originals(self):
        child = session(self.original, "worker", "one")
        initial = self.begin()
        self.assertEqual(initial["state"], "imported")
        self.assertEqual(initial, self.command("status"))
        self.assertTrue((self.native / child.relative_to(self.original) / "session.json").exists())
        snapshot = self.native / RECORD / "snapshot"
        relative = self.attachment.relative_to(self.original)
        for path in (snapshot, self.native):
            self.assertEqual((path / relative).read_bytes(), self.attachment.read_bytes())
            self.assertNotEqual((path / relative).stat().st_ino, self.attachment.stat().st_ino)
        self.assertEqual(stat.S_IMODE((snapshot / relative).stat().st_mode), 0o400)
        self.assertEqual(stat.S_IMODE(snapshot.stat().st_mode), 0o500)
        self.assertEqual(stat.S_IMODE(self.native.stat().st_mode), 0o700)
        self.assertTrue(json.loads((self.native / "sessions.json").read_text())["rebuild_in_progress"])
        warmed(self.native)
        session(self.native, "latest", reply="written in Native")
        with (self.native / WRITER).open() as active:
            fcntl.flock(active, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.assertEqual(self.command("status"), initial)
            self.command("inspect-return", error="busy")
            with (self.original / WRITER).open() as tauri, self.assertRaises(BlockingIOError):
                fcntl.flock(tauri, fcntl.LOCK_EX | fcntl.LOCK_NB)
        plan = self.command("inspect-return")
        self.assertEqual((plan["direction"], plan["sessions"]), ("return", 3))
        self.command("return", plan["token"], error="conflict")
        result = self.command("return", plan["token"], "drafts-saved")
        self.assertEqual(result, dict(initial, state="returned"))
        self.assertEqual(result, self.command("status"))
        self.command("return", plan["token"], "drafts-saved", error="conflict")
        self.assertFalse((self.original / "sessions/latest").exists())
        for folder in [self.native, self.returned]:
            self.assertIn("written in Native", (folder / "sessions/latest/session.messages-first.jsonl").read_text())
            for path in folder.rglob("*"):
                if path.is_file():
                    self.assertNotIn(b"NOT-PORTABLE", path.read_bytes())
        self.assertEqual(json.loads((self.returned / ".bodhi-kernel/state.json").read_text()),
                         dict(started_version=VERSION))
        refused = subprocess.run([self.host, "serve"], cwd=self.work, env=self.env, timeout=5, capture_output=True)
        self.assertEqual(refused.returncode, 65)

    def test_lease_and_version_compatibility(self):
        project_locks = ["projects/.registry.lock", "projects/p1/.project.lock"]
        for path in project_locks:
            (self.original / path).touch()
        for path in [WRITER, ".bodhi-kernel/update.lock", *STORE_LOCKS, *project_locks]:
            with self.subTest(path=path), (self.original / path).open() as lock:
                fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
                self.command("inspect", error="busy")
        journal = self.original / ".bodhi-kernel/components-v1.json"
        old = json.loads(journal.read_bytes())
        for key in ["trial", "queued"]:
            write(journal, dict(old, **{key: {}}))
            self.command("inspect", error="version")
        write(journal, old)
        self.engine.write_bytes(b"corrupt")
        self.command("inspect", error="version")
        self.engine.write_bytes(ENGINE)
        write(self.original / ".bodhi-kernel/state.json", {"started_version": "2024.1.1"})
        self.command("inspect", error="version")
        self.assertFalse(self.native.exists())

    def test_stale_plan_confirmation_and_split_histories(self):
        token = self.command("inspect")["token"]
        for args in [(token,), ("0" * 64, "drafts-saved"), (token, "drafts-saved", "accept-partial")]:
            self.command("import", *args, error="conflict")
        self.attachment.write_bytes(b"new attachment")
        self.command("import", token, "drafts-saved", error="conflict")
        self.assertFalse(self.native.exists())
        self.begin()
        warmed(self.native)
        self.command("return", token, "drafts-saved", error="conflict")
        self.attachment.write_bytes(b"changed outside the preview")
        self.command("inspect-return", error="conflict")
        self.assertFalse(self.returned.exists())
        self.assertEqual((self.native / self.attachment.relative_to(self.original)).read_bytes(), b"new attachment")

    def test_unverified_snapshot_and_occupied_destination_stop_return(self):
        self.begin()
        warmed(self.native)
        self.returned.mkdir()
        self.command("inspect-return", error="unsafe")
        self.returned.rmdir()
        stored = self.native / RECORD / "snapshot" / self.attachment.relative_to(self.original)
        stored.chmod(0o600)
        stored.write_bytes(b"tampered")
        self.command("inspect-return", error="conflict")
        self.assertFalse(self.returned.exists())

    def test_symlink_hardlink_and_non_regular_refused(self):
        outside = self.base / "outside"
        outside.write_bytes(b"NOT-PORTABLE")
        self.attachment.unlink()
        self.attachment.symlink_to(outside)
        self.command("inspect", error="unsafe")
        self.attachment.unlink()
        os.link(outside, self.attachment)
        self.command("inspect", error="unsafe")
        self.attachment.unlink()
        os.mkfifo(self.attachment)
        self.command("inspect", error="unsafe")
        self.attachment.unlink()
        (self.root / "session.messages-first.jsonl").write_bytes(b"{}\n")
        self.command("inspect", error="conflict")
        self.assertFalse(self.native.exists())

    def test_missing_media_in_a_valid_transcript_is_not_silently_dropped(self):
        main = self.root / "session.json"
        row = json.loads(main.read_text())
        row["messages"] = [dict(content_parts=[dict(type="image_url",
                           image_url=dict(url="bamboo-attachment://one/missing"))])]
        write(main, row)
        self.command("inspect", error="conflict")

    def test_workflow_status_and_finished_child_launch_markers(self):
        child = session(self.original, "k1", child_of="one")
        runtime = child / "runtime.json"
        completed = json.loads(runtime.read_text())
        completed["runtime_metadata"] = dict(child_auto_run_launch_intent_generation=1, last_run_status="completed")
        write(runtime, completed)
        run = self.original / "workflow-runs/flow/snapshot.json"
        write(run, dict(run_id="flow", status="suspended"))
        self.command("inspect", error="pending")
        write(run, dict(run_id="flow", status="succeeded"))
        self.assertEqual(self.command("inspect")["sessions"], 2)
        completed["runtime_metadata"]["last_run_status"] = "pending"
        write(runtime, completed)
        self.command("inspect", error="pending")

    def test_partial_transfer_is_explicit_and_pending_even_on_exclusions_blocks(self):
        session(self.original, "k1", child_of="one")
        session(self.original, "old", version=1)
        worker = session(self.original, "k2", child_of="old")
        write(self.original / "projects/managed/project.json",
              dict(id="managed", schema_version=3, project_manager={}))
        write(worker / "attachments/b.png", {})
        preview = self.command("inspect")
        self.assertEqual([preview[x] for x in ("sessions", "excludedSessions", "projects",
                         "excludedProjects", "excludedAttachments")], [2, 2, 1, 1, 1])
        token = preview["token"]
        self.command("import", token, "drafts-saved", error="conflict")
        write(worker / "inbox/new/queued", {"intent": "must not be replayed"})
        self.command("import", token, "drafts-saved", "accept-partial", error="pending")
        (worker / "inbox/new/queued").unlink()
        self.command("import", token, "drafts-saved", "accept-partial")
        self.assertTrue((self.native / "sessions/one/children/k1/session.json").is_file())
        self.assertFalse((self.native / "sessions/old").exists())
        self.assertFalse((self.native / "projects/managed").exists())
        self.assertTrue((self.original / "sessions/old/session.json").exists())

    def test_pending_activity_never_enters_a_snapshot(self):
        runtime = self.root / "runtime.json"
        original = json.loads(runtime.read_bytes())
        for update in [
            dict(agent_runtime_state=dict(status="running")),
            dict(agent_runtime_state=dict(status="suspended")),
            dict(agent_runtime_state=dict(status="completed", plan_mode=dict(status="awaiting_approval"))),
            dict(pending_question={}), dict(metadata={"chat.queued_ingress.v1": "receipt"}),
            dict(runtime_metadata=dict(pending_injected_messages=["queued"])),
            dict(runtime_metadata=dict(session_inbox_admission=dict(last_observed_sequence=2, last_admitted_sequence=1))),
        ]:
            with self.subTest(update=update):
                write(runtime, dict(original, **update))
                self.command("inspect", error="pending")
        write(runtime, original)
        write(self.original / "schedules.json", dict(run_records={"x": {"status": "queued"}}))
        self.command("inspect", error="pending")
        write(self.original / "schedules.json", dict(run_records={}))
        write(self.original / ".runtime-task-transactions/durable", dict())
        self.command("inspect", error="pending")
        self.assertFalse(self.native.exists())

    def test_interrupted_copy_is_not_published_or_resumed(self):
        for i in range(350):
            (self.attachment.parent / f"payload-{i}.bin").write_bytes(b"." * 8192)
        token = self.command("inspect")["token"]
        with subprocess.Popen([self.host, "handoff", "import", token, "drafts-saved"],
                              cwd=self.work, env=self.env, stdout=subprocess.PIPE) as child:
            deadline = time.monotonic() + 15
            while not list(self.work.glob(".handoff-*")) and time.monotonic() < deadline:
                self.assertIsNone(child.poll())
                time.sleep(0.001)
            child.kill()
            child.wait(timeout=5)
        self.assertTrue(list(self.work.glob(".handoff-*")))
        self.assertFalse(self.native.exists())
        self.assertEqual(self.command("status")["state"], "empty")
        self.assertEqual(self.begin()["state"], "imported")
        self.assertEqual(self.attachment.read_bytes(), b"private image bytes")

    def test_failed_snapshot_write_leaves_source_untouched(self):
        import resource
        import signal

        def cap_only_the_test_child():
            # Trigger EFBIG inside the writer without consuming real disk space.
            signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
            resource.setrlimit(resource.RLIMIT_FSIZE, (4096, 4096))

        self.attachment.write_bytes(b"fixture" * 4096)
        before = fingerprint(self.original)
        token = self.command("inspect")["token"]
        result = subprocess.run([self.host, "handoff", "import", token, "drafts-saved"],
                                cwd=self.work, env=self.env, preexec_fn=cap_only_the_test_child,
                                capture_output=True, timeout=20)
        self.assertEqual(result.returncode, 65)
        self.assertEqual(json.loads(result.stdout), {"v": 1, "error": "io"})
        self.assertFalse(self.native.exists())
        self.assertEqual(fingerprint(self.original), before)
        self.assertEqual(self.begin()["state"], "imported")


if __name__ == "__main__":
    unittest.main()
