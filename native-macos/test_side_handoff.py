"""Independent synthetic side-chat admission and snapshot tests, without a service."""
import fcntl
import hashlib
import json
import os
import sys
import unittest
import uuid

from test_handoff import BIRTH, HandoffFixture, RECORD, WRITER, fingerprint, session, warmed, write


def uid():
    return str(uuid.uuid4())


def birth(created=BIRTH):
    # Chrono serializes UTC as Z on disk, but uses +00:00 for this lifetime token.
    payload = b'bamboo.root-mode-birth.v1\0one\0' + created.replace('Z', '+00:00').encode()
    return hashlib.sha256(payload + b'\0{"kind":"ordinary"}').hexdigest()


def turn(previous=None, **kwargs):
    return dict(dict(id=uid(), previous_turn_id=previous, retry=False, message="A question",
                     quote=dict(message_id="m1", text="selected text"), status="completed",
                     answer="A reply\n带引号 \" 和冒号 :"), **kwargs)


def record(**kwargs):
    return dict(dict(id=uid(), source_birth=birth(), source_revision=0,
                     source_project="p1", source_clear_epoch=None,
                     model=dict(provider="local-a", model="sample", reasoning_effort="high"),
                     context=[], turns=[turn()]), **kwargs)


@unittest.skipUnless(sys.platform == "darwin", "macOS preview")
class SideHistory(HandoffFixture, unittest.TestCase):
    version = "2026.12.41"

    def setUp(self):
        super().setUp()
        self.side = self.root / "side-chat.json"
        self.relative = self.side.relative_to(self.original)
        self.message = dict(id="m1", role="assistant", content="Original selected text")
        self.source()
        write(self.side, record())

    def source(self, *, messages=None, epoch=None, reset=None, inline=False, created=BIRTH):
        rows = [self.message] if messages is None else messages
        payload = b"".join((json.dumps(row) + "\n").encode() for row in rows)
        (self.root / "session.messages-first.jsonl").write_bytes(payload)
        for name in ("session.json", "runtime.json"):
            path = self.root / name
            value = json.loads(path.read_bytes())
            value.update(metadata=dict(project_id="p1"), runtime_metadata=dict(project_id="p1"),
                         created_at=created, spawn_depth=0)
            if reset:
                value["conversation_reset"] = reset
            if name == "session.json":
                if epoch:
                    value["metadata"]["side_chat_clear_epoch"] = epoch
                value["messages"] = rows if inline else dict(
                    _bamboo_jsonl_v1="first", bytes=len(payload), sha256=hashlib.sha256(payload).hexdigest())
            else:
                value["messages"] = []
            write(path, value)
        if created != BIRTH:
            actor = self.root / "actor-authority.json"
            value = json.loads(actor.read_bytes())
            value["actor"]["session_created_at"] = created
            write(actor, value)

    def preview(self, included, excluded, back=False):
        response = self.command("inspect-return" if back else "inspect")
        self.assertEqual(response["version"], self.version)
        self.assertEqual((response.get("sideChats"), response.get("excludedSideChats")), (included, excluded))
        self.assertLessEqual(included, response["sessions"])
        self.assertLessEqual(included + excluded, response["sessions"] + response["excludedSessions"])
        return response

    def test_import_and_return_preserve_receipts_bytes_quotes_and_snapshots(self):
        self.side.unlink()
        initial = self.command("inspect")
        self.assertNotIn("sideChats", initial)
        self.assertNotIn("excludedSideChats", initial)
        first = turn()
        retry = turn(uid(), retry=True)
        data = record(turns=[first, retry, turn(retry["id"], status="failed", answer="")])
        write(self.side, data)
        original = self.side.read_bytes()
        before = fingerprint(self.original)
        plan = self.preview(1, 0)
        self.assertEqual(plan["bytes"], initial["bytes"] + len(original))
        self.assertEqual(fingerprint(self.original), before)
        self.command("import", plan["token"], "drafts-saved", "accept-partial", error="conflict")
        self.command("import", plan["token"], "drafts-saved")
        warmed(self.native)
        for candidate in [self.native, self.native / RECORD / "snapshot"]:
            copy = candidate / self.relative
            self.assertEqual(copy.read_bytes(), original)
            self.assertFalse(copy.samefile(self.side))
        latest = self.native / self.relative
        data["turns"].append(turn(data["turns"][-1]["id"], quote=None, status="stopped", answer=""))
        write(latest, data)
        plan = self.preview(1, 0, back=True)
        data["turns"].append(turn(data["turns"][-1]["id"], status="interrupted", answer=""))
        write(latest, data)
        self.command("return", plan["token"], "drafts-saved", error="conflict")
        self.command("return", self.preview(1, 0, back=True)["token"], "drafts-saved")
        for candidate in [self.returned, self.returned / RECORD / "snapshot"]:
            self.assertEqual((candidate / self.relative).read_bytes(), latest.read_bytes())
        self.assertEqual(self.side.read_bytes(), original)

    def test_exclusions_have_their_own_confirmation_and_are_never_staged(self):
        for changed in [dict(source_birth="0" * 64), dict(source_project=None),
                        dict(source_revision=1), dict(source_clear_epoch=uid()),
                        dict(context=["NOT-PORTABLE"]), dict(turns=[turn(quote=dict(message_id="gone", text="old"))])]:
            with self.subTest(reason=list(changed)):
                write(self.side, record(**changed))
                plan = self.preview(0, 1)
                self.assertEqual(plan["excludedSessions"], 0)
                self.command("import", plan["token"], "drafts-saved", error="conflict")
        plan = self.preview(0, 1)
        write(self.side, record(context=["old context"]))
        self.command("import", plan["token"], "drafts-saved", "accept-partial", error="conflict")
        self.command("import", self.preview(0, 1)["token"], "drafts-saved", "accept-partial")
        self.assertTrue(self.side.exists())
        self.assertFalse((self.native / self.relative).exists())
        self.assertFalse((self.native / RECORD / "snapshot" / self.relative).exists())
        warmed(self.native)
        write(self.native / self.relative, record(source_project=None))
        token = self.preview(0, 1, back=True)["token"]
        self.command("return", token, "drafts-saved", error="conflict")
        self.command("return", token, "drafts-saved", "accept-partial")
        self.assertFalse((self.returned / self.relative).exists())

    def test_entire_excluded_tree_counts_each_side_chat_and_still_blocks_running(self):
        child = session(self.original, "worker", "one", version=1)
        write(child / self.side.name, record())
        plan = self.preview(0, 2)
        self.assertEqual(plan["excludedSessions"], 2)
        self.command("import", plan["token"], "drafts-saved", error="conflict")
        write(child / self.side.name, record(turns=[turn(status="running", answer="")]))
        self.command("inspect", error="pending")
        write(child / self.side.name, record())
        self.command("import", self.preview(0, 2)["token"], "drafts-saved", "accept-partial")
        self.assertFalse((self.native / "sessions/one").exists())

    def test_running_turn_and_active_lease_block_even_before_the_first_write(self):
        write(self.side, record(turns=[turn(status="running", answer="")]))
        self.command("inspect", error="pending")
        self.side.unlink()
        locks = self.original / "side-chat-locks"
        locks.mkdir()
        lock = locks / hashlib.sha256(b"one").hexdigest()
        with lock.open("x") as handle:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.command("inspect", error="busy")
        self.begin()
        self.assertFalse((self.native / "side-chat-locks").exists())

    def test_check_return_finds_a_run_before_its_first_write_while_serving(self):
        self.side.unlink()
        profile = self.begin()["profileId"]
        warmed(self.native)
        idle = dict(v=1, state="idle", profileId=profile)
        leases = self.native / "side-chat-locks"
        with (self.native / WRITER).open() as writer, (self.native / ".sessions-index-database.lock").open() as db:
            fcntl.flock(writer, fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.flock(db, fcntl.LOCK_SH | fcntl.LOCK_NB)
            self.command("inspect-return", error="busy")
            self.assertEqual(self.command("check-return", profile), idle)
            self.assertFalse(leases.exists())
            leases.mkdir()
            (leases / ("0" * 64)).touch()
            with (leases / hashlib.sha256(b"one").hexdigest()).open("x") as run:
                fcntl.flock(run, fcntl.LOCK_EX | fcntl.LOCK_NB)
                before = fingerprint(self.base)
                self.command("check-return", "e" * 32, error="conflict")
                self.command("check-return", profile, error="busy")
            self.assertEqual(self.command("check-return", profile), idle)
            self.assertEqual(fingerprint(self.base), before)
            self.command("inspect-return", error="busy")
        self.assertEqual(self.command("inspect-return")["state"], "preview")

    def test_check_return_does_not_read_history_or_replace_offline_checks(self):
        profile = self.begin()["profileId"]
        warmed(self.native)
        write(self.native / self.relative, record(turns=[turn(status="running", answer="")]))
        before = fingerprint(self.base)
        self.assertEqual(self.command("check-return", profile), dict(v=1, state="idle", profileId=profile))
        self.command("inspect-return", error="pending")
        self.assertEqual(fingerprint(self.base), before)
        (self.native / self.relative).unlink()
        (self.native / self.relative).symlink_to(self.side)
        self.assertEqual(self.command("check-return", profile)["state"], "idle")
        self.command("inspect-return", error="unsafe")

    def test_check_return_does_not_probe_the_original_profile(self):
        profile = self.begin()["profileId"]
        original = self.original / "side-chat-locks" / hashlib.sha256(b"one").hexdigest()
        original.parent.mkdir()
        with original.open("x") as run:
            fcntl.flock(run, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.assertEqual(self.command("check-return", profile)["state"], "idle")
            self.command("inspect-return", error="busy")

    def test_check_return_requires_the_current_imported_profile(self):
        self.command("check-return", "e" * 32, error="conflict")
        writer = self.native / WRITER
        writer.parent.mkdir(parents=True)
        writer.touch()
        self.command("check-return", self.command("status")["profileId"], error="conflict")
        self.native.rename(self.base / "local")
        profile = self.begin()["profileId"]
        self.command("check-return", error="unsupported")
        self.command("check-return", profile, "extra", error="unsupported")
        self.command("check-return", "../other", error="conflict")
        self.command("check-return", "e" * 32, error="conflict")
        warmed(self.native)
        self.command("return", self.command("inspect-return")["token"], "drafts-saved")
        self.command("check-return", profile, error="conflict")

    def test_check_return_rejects_replaced_identity_and_changed_release(self):
        profile = self.begin()["profileId"]
        path = self.native / RECORD / "receipt.json"
        data = json.loads(path.read_bytes())
        path.chmod(0o600)
        for key in ["version", "engine", "releasePin", "destination"]:
            with self.subTest(field=key):
                write(path, dict(data, **{key: "unexpected"}))
                self.command("check-return", profile, error="conflict" if key == "destination" else "version")

    def test_check_return_refuses_unsafe_native_lease_paths(self):
        profile = self.begin()["profileId"]
        leases = self.native / "side-chat-locks"
        leases.symlink_to(self.base)
        self.command("check-return", profile, error="unsafe")
        leases.unlink()
        leases.mkdir()
        bad = leases / "not-a-lease"
        bad.touch()
        self.command("check-return", profile, error="unsafe")
        bad.unlink()
        outside = self.base / "other"
        outside.touch()
        path = leases / hashlib.sha256(b"one").hexdigest()
        for create in [lambda: path.symlink_to(outside), lambda: os.link(outside, path),
                       lambda: os.mkfifo(path), lambda: path.write_bytes(b"NOT-PORTABLE")]:
            create()
            self.command("check-return", profile, error="unsafe")
            path.unlink()
        path.touch()
        path.chmod(0o666)
        self.command("check-return", profile, error="unsafe")
        path.chmod(0o600)
        self.assertEqual(self.command("check-return", profile)["state"], "idle")

    def test_only_proven_stale_running_turn_can_be_skipped_after_lease_release(self):
        pending = turn(status="running", answer="")
        write(self.side, record(source_project=None, turns=[pending]))
        path = self.original / "side-chat-locks" / hashlib.sha256(b"one").hexdigest()
        path.parent.mkdir()
        with path.open("x") as handle:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.command("inspect", error="busy")
        old = self.preview(0, 1)
        self.command("import", old["token"], "drafts-saved", error="conflict")
        write(self.side, record(source_project=None, turns=[pending, turn(pending["id"])]))
        self.command("inspect", error="unsupported")
        write(self.side, record(source_revision=1, turns=[pending]))
        self.command("import", self.preview(0, 1)["token"], "drafts-saved", "accept-partial")
        self.assertTrue(self.side.exists())
        self.assertFalse((self.native / self.relative).exists())

    def test_real_user_envelope_remains_quotable_but_internal_handoff_does_not(self):
        marker = dict(id="m1", source=dict(type="runtime", subsystem="chat"), kind="runtime_instruction",
                      body=dict(type="runtime_instruction", instruction="root_chat_turn_v1"))
        user = dict(self.message, role="user", metadata=dict(session_message=marker))
        self.source(messages=[user])
        self.preview(1, 0)
        marker["source"]["subsystem"] = "supervised_root_outcome"
        marker["body"]["instruction"] = "managed_root_blocker_v1"
        self.source(messages=[user])
        self.preview(0, 1)
        marker["id"] = "another"
        self.source(messages=[user])
        self.preview(1, 0)

    def test_no_hidden_or_ambiguous_quote_sources(self):
        for messages in [[], [self.message, self.message], [dict(self.message, role="tool")],
                         [dict(self.message, content=" ")],
                         [dict(self.message, metadata=dict(bamboo_context_block={}))],
                         [dict(self.message, metadata=dict(hidden_from_ui=True))],
                         [dict(self.message, role="user", metadata=dict(runtime_kind="retry_resume"))],
                         [dict(self.message, role="user", metadata=dict(session_message=dict(
                             id="m1", source=dict(type="runtime", subsystem="supervisor_approval_handoff"),
                             kind="runtime_instruction", body=dict(type="runtime_instruction",
                             instruction="supervisor_approval_handoff_v1"))))]]:
            with self.subTest(messages=messages):
                self.source(messages=messages, inline=True)
                self.preview(0, 1)
        self.source(inline=True)
        self.preview(1, 0)

    def test_matches_chrono_timestamp_and_main_owned_clear_epoch(self):
        epoch = uid()
        created = "2026-01-01T09:15:34.001234567Z"
        self.source(epoch=epoch, created=created)
        write(self.side, record(source_birth=birth(created)))
        self.preview(0, 1)
        write(self.side, record(source_birth=birth(created), source_clear_epoch=epoch))
        self.preview(1, 0)

    def test_no_project_and_no_runtime_can_preserve_a_side_chat(self):
        (self.root / "runtime.json").unlink()
        path = self.root / "session.json"
        value = json.loads(path.read_bytes())
        del value["metadata"], value["runtime_metadata"]
        write(path, value)
        write(self.side, record(source_project=None))
        self.preview(1, 0)
        self.begin()
        warmed(self.native)
        token = self.preview(1, 0, back=True)["token"]
        self.command("return", token, "drafts-saved")
        self.assertEqual((self.returned / self.relative).read_bytes(), self.side.read_bytes())

    def test_same_named_attachment_is_not_a_side_record_or_a_match_for_an_old_receipt(self):
        self.side.unlink()
        attachment = self.root / "attachments" / self.side.name
        attachment.write_bytes(b"attachment")
        plan = self.command("inspect")
        self.assertEqual(plan["attachments"], 2)
        self.assertNotIn("sideChats", plan)
        self.command("import", plan["token"], "drafts-saved")
        warmed(self.native)
        self.assertNotIn("sideChats", self.command("inspect-return"))
        # An older importer would have no evidence of this file in its
        # snapshot. Do not silently authorize a return with divergent history.
        write(self.side, record())
        self.command("inspect-return", error="conflict")
        self.assertFalse(self.returned.exists())

    def test_malformed_and_linked_side_leases_are_not_used(self):
        lease = self.original / "side-chat-locks" / hashlib.sha256(b"one").hexdigest()
        lease.parent.mkdir()
        lease.write_bytes(b"not a lease")
        self.command("inspect", error="unsafe")
        lease.unlink()
        unrelated = self.base / "other"
        unrelated.touch()
        os.link(unrelated, lease)
        self.command("inspect", error="unsafe")
        lease.unlink()
        lease.symlink_to(unrelated)
        self.command("inspect", error="unsafe")

    def test_requires_a_valid_identical_conversation_ledger(self):
        receipt = dict(operation_id="0:" + uid(), birth_token=birth(), expected_snapshot_sha256="d" * 64,
                       previous_revision=0, conversation_revision=1, retained_system_messages=1, reset_at=BIRTH)
        ledger = dict(schema_version=1, conversation_revision=1, receipts=[receipt])
        self.source(reset=ledger)
        self.preview(0, 1)
        write(self.side, record(source_revision=1))
        self.preview(1, 0)
        path = self.root / "runtime.json"
        runtime = json.loads(path.read_bytes())
        runtime["conversation_reset"]["receipts"][0]["operation_id"] = "0:" + uid()
        write(path, runtime)
        self.command("inspect", error="conflict")
        receipt["birth_token"] = "0" * 64
        self.source(reset=ledger)
        self.command("inspect", error="conflict")

    def test_project_and_authority_must_agree(self):
        write(self.original / "projects/p2/project.json", dict(schema_version=3, id="p2"))
        path = self.root / "runtime.json"
        runtime = json.loads(path.read_bytes())
        for meta in ("metadata", "runtime_metadata"):
            write(path, dict(runtime, **{meta: dict(project_id="p2")}))
            self.command("inspect", error="conflict")
        write(path, runtime)
        main = self.root / "session.json"
        data = json.loads(main.read_bytes())
        write(main, dict(data, _bamboo_main_authority=dict(version=1, payload=dict(
            id="another", created_at=BIRTH, project_id="p1", authority_identity=dict(kind="ordinary")))))
        self.command("inspect", error="conflict")

    def test_rejects_unknown_fields_damaged_numbers_broken_tips_and_wrong_limits(self):
        duplicate = turn()
        invalid = [
            record(extra="NOT-PORTABLE"), record(model=dict(provider="test", model="m", api_key="NOT-PORTABLE")),
            record(model=dict(provider="", model="m")), record(source_revision=True), record(source_revision=0.0),
            record(turns=[]), record(turns=[turn(answer="")]), record(turns=[turn(secret="NOT-PORTABLE")]),
            record(turns=[turn(retry=True)]), record(turns=[turn(uid())]), record(turns=[turn(), turn()]),
            record(turns=[duplicate, dict(duplicate, previous_turn_id=duplicate["id"])]),
            record(turns=[turn(quote=dict(message_id="m1", text=" ", secret=True))]),
            record(turns=[turn(quote=dict(message_id="m1", text="啊" * 1366))]),
            record(turns=[turn(answer="a" * 16385)]), record(turns=[turn(message="b" * 4097)]),
            record(turns=[turn(status="unknown")]), record(turns=[turn(retry=0)]),
            record(id=str(uuid.UUID(int=0))),
        ]
        for index, data in enumerate(invalid):
            with self.subTest(case=index):
                write(self.side, data)
                self.command("inspect", error="unsupported")
        for data in [b"{}", b"{", b"x" * (2 * 1024 * 1024 + 1), json.dumps(record()).encode("utf-16"),
                     json.dumps(record()).encode("utf-8-sig"), json.dumps(record()).encode()[:-1] + b",}",
                     json.dumps(record()).replace('"source_revision": 0', '"source_revision": -0').encode(),
                     b'{"context":["NOT-PORTABLE"],' + json.dumps(record()).encode()[1:]]:
            with self.subTest(head=data[:10]):
                self.side.write_bytes(data)
                self.command("inspect", error="unsupported")
        self.assertFalse(self.native.exists())

    def test_links_late_replacement_and_changed_original_cannot_publish(self):
        original = self.side.read_bytes()
        self.side.unlink()
        self.side.symlink_to(self.root / "session.json")
        self.command("inspect", error="unsafe")
        self.side.unlink()
        os.link(self.root / "session.json", self.side)
        self.command("inspect", error="unsafe")
        self.side.unlink()
        self.side.write_bytes(original)
        old = self.preview(1, 0)["token"]
        write(self.side, record())
        self.command("import", old, "drafts-saved", error="conflict")
        self.begin()
        warmed(self.native)
        self.side.write_bytes(original)
        self.command("inspect-return", error="conflict")
        self.assertFalse(self.returned.exists())


class SideHistory42(SideHistory):
    """Apply every admission, lease and return invariant to the second reviewed writer."""
    version = "2026.12.42"

    def test_another_reviewed_version_is_still_a_different_engine(self):
        write(self.kernel / "state.json", dict(started_version=SideHistory.version, selection=None))
        self.command("inspect", error="version")
        self.assertFalse(self.native.exists())


@unittest.skipUnless(sys.platform == "darwin", "macOS preview")
class UnreviewedSideHistory(HandoffFixture, unittest.TestCase):
    version = "2026.12.43"

    def test_matching_pair_and_familiar_record_do_not_authorize_a_future_writer(self):
        side = self.root / "side-chat.json"
        write(side, record(source_project=None, turns=[turn(quote=None)]))
        before = fingerprint(self.original)
        self.command("inspect", error="version")
        self.assertEqual(fingerprint(self.original), before)
        self.assertFalse(self.native.exists())

        # A side chat can also be created after an import of Main history alone.
        data = side.read_bytes()
        side.unlink()
        self.begin()
        warmed(self.native)
        (self.native / side.relative_to(self.original)).write_bytes(data)
        before = fingerprint(self.native)
        self.command("inspect-return", error="version")
        self.assertEqual(fingerprint(self.native), before)
        self.assertFalse(self.returned.exists())
