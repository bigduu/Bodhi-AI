"""Round-trip one reviewed Bamboo engine using the native handoff command and isolated loopback services."""
import argparse
import json
from pathlib import Path
import random
import re
import shutil
import socket
import subprocess
import tempfile
import uuid

from desktop import digest
from handoff_fixture import stage_public_components
from test_handoff import compile_host, fixture, install_receipt
from test_handoff_live import (MODEL, configure, engine_session, history, model_service, request,
                               require, send, wait_until)


DEFAULT_VERSION = "2026.12.41"
REVIEWED_VERSIONS = (DEFAULT_VERSION, "2026.12.42")


def free_port():
    # Do not bind or talk to the managed desktop port, even for a probe.
    for port in random.sample(range(40000, 48000), 64):
        with socket.socket() as probe:
            try:
                probe.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
    raise RuntimeError("Unable to reserve a loopback port")


def ask(port, path, previous, mid, expected, accepted=None):
    tip = previous["side_chat"]
    if mid:
        items = request(port, path.removesuffix("/side-chat") + "/history?projection=messages")["messages"]
        quote = dict(message_id=mid, text=next(row["content"] for row in items if row["id"] == mid))
    else:
        quote = None
    body = dict(id=str(uuid.uuid4()), message="What changed?", quote=quote,
                source_generation=previous["source_generation"],
                expected_chat_id=tip["id"] if tip else None,
                previous_turn_id=tip["turns"][-1]["id"] if tip else None)
    request(port, path + "/turns", body)
    if accepted:
        accepted(body["id"])

    def complete():
        current = request(port, path)["side_chat"]
        return bool(current and current["turns"][-1]["id"] == body["id"]
                    and current["turns"][-1]["status"] == "completed")

    wait_until(complete, 45)
    result = request(port, path)
    observed = result["side_chat"]
    require(result["source_generation"] == previous["source_generation"], "source changed")
    if tip:
        require(observed["id"] == tip["id"] and observed["turns"][:-1] == tip["turns"], "side tip changed")
    require(observed["turns"][-1] == dict(id=body["id"], message=body["message"], quote=quote,
            status="completed", answer=expected, previous_turn_id=body["previous_turn_id"], retry=False),
            "side receipt mismatch")
    return result, body


def exercise(engine, components, checksum, pair, version=DEFAULT_VERSION):
    require(version in REVIEWED_VERSIONS, "unreviewed Bamboo version")
    require(re.fullmatch("[a-f0-9]{64}", pair), "supply the reviewed pair pin")
    require(digest(engine) == checksum, "wrong engine input")
    with tempfile.TemporaryDirectory(prefix="side-handoff-") as temp, model_service(free_port()) as model:
        root = Path(temp).resolve()
        work, env = fixture(root)
        source = root / "home/.bamboo"
        source.mkdir(mode=0o700)
        original = install_receipt(source, version, checksum, engine.stat().st_size)
        stage_public_components(components, source / ".bodhi-kernel")
        shutil.copyfile(engine, original)
        original.chmod(0o700)
        # The supervisor only runs its shipping handoff subcommand. Start the
        # exact engine independently on a different loopback port for each read.
        package = root / "test-host"
        package.mkdir()
        shutil.copyfile(original, package / "bamboo")
        host = compile_host(package, version, checksum, checksum, pair)
        native, returned = work / "Bamboo", work / "BodhiReturn"

        def handoff(*args, error=None):
            result = subprocess.run([host, "handoff", *args], cwd=work, env=env,
                                    capture_output=True, timeout=120)
            reply = json.loads(result.stdout)
            require(not result.stderr and reply.get("v") == 1, "invalid host protocol")
            if error:
                require(result.returncode != 0 and reply.get("error") == error, f"expected {error}, got {reply}")
            else:
                require(result.returncode == 0, f"unexpected reply {reply}")
            return reply

        workspace = root / "workspace"
        workspace.mkdir()
        configure(source, model)
        with engine_session(original, source, env, free_port()) as port:
            require(request(port, "/api/v1/bootstrap")["server"]["version"] == version, f"expected Bamboo {version}")
            project = request(port, "/api/v1/projects", dict(name="Example", project_path=str(workspace)))
            sid = request(port, "/api/v1/sessions", dict(title="Original", workspace_path=str(workspace),
                          project_id=project["id"], model_ref=MODEL))["session"]["id"]
            send(port, sid, 1)
            base = f"/api/v1/sessions/{sid}"
            path = base + "/side-chat"
            messages = request(port, base + "/history?projection=messages")["messages"]
            mid = messages[-1]["id"]
            user = next(row["id"] for row in messages if row["role"] == "user")
            first, first_request = ask(port, path, request(port, path), mid, "reply-2")
            # The clear endpoint is available before Main's first activation.
            # A side question alone does not activate the attached Main actor.
            other = request(port, "/api/v1/sessions", dict(title="Clearable", workspace_path=str(workspace),
                            project_id=project["id"], model_ref=MODEL))["session"]["id"]
            other_base = f"/api/v1/sessions/{other}"
            other_path = other_base + "/side-chat"
            prior, _ = ask(port, other_path, request(port, other_path), None, "reply-3")
            residue = Path("sessions") / other / "side-chat.json"
            old_bytes = (source / residue).read_bytes()
            request(port, other_base + "/clear", {})
            cleared = request(port, other_path)
            require(cleared["source_generation"] != prior["source_generation"] and not cleared["side_chat"],
                    "clear retained the old generation")
            handoff("inspect", error="busy")
        relative = Path("sessions") / sid / "side-chat.json"
        initial = (source / relative).read_bytes()
        # Simulate a cleanup interrupted after the clear committed. Only the
        # synthetic old side file is restored. Never rewrite Main or its epoch.
        (source / residue).write_bytes(old_bytes)
        require(model.turns == 3, "unexpected initial model turns")
        inspection = handoff("inspect")
        require(inspection["version"] == version, "wrong import engine version")
        require(inspection["sideChats"] == 1 and inspection["excludedSideChats"] == 1
                and inspection["excludedSessions"] == 0, "did not distinguish a cleared side conversation")
        handoff("import", inspection["token"], "drafts-saved", error="conflict")
        imported = handoff("import", inspection["token"], "drafts-saved", "accept-partial")
        profile_id = imported["profileId"]
        require((native / relative).read_bytes() == initial, "import rewrote side history")
        require(not (native / residue).exists(), "copied a cleared side conversation")
        configure(native, model)
        with engine_session(original, native, env, free_port()) as port:
            require(request(port, path) == first, "wrong original side history")
            require(request(port, other_path) == cleared, "the cleared side conversation became visible")
            request(port, path + "/turns", first_request)
            require(request(port, path) == first and model.turns == 3, "lost first replay receipt")
            # A POST receipt can precede the answer. Hold the model while
            # the service has a real turn in progress, without a timing race.
            def check_active(turn_id):
                turn = request(port, path)["side_chat"]["turns"][-1]
                require(turn["id"] == turn_id and turn["status"] == "running", "missing live side turn")
                handoff("check-return", profile_id, error="busy")
                require(request(port, path)["side_chat"]["turns"][-1] == turn, "check changed the turn")
                require(not returned.exists(), "live check created a copy")
                model.resume_stream.set()

            model.resume_stream.clear()
            try:
                second, second_request = ask(port, path, first, user, "reply-4", check_active)
            finally:
                model.resume_stream.set()
            require(handoff("check-return", profile_id) == dict(v=1, state="idle", profileId=profile_id),
                    "finished side turn still blocked return")
            handoff("inspect-return", error="busy")
        plan = handoff("inspect-return")
        require(plan["version"] == version, "wrong return engine version")
        require(plan["sideChats"] == 1 and plan["excludedSideChats"] == 0, "missing latest side turn")
        handoff("return", plan["token"], "drafts-saved")
        require((native / relative).read_bytes() == (returned / relative).read_bytes(), "wrong return bytes")
        require((source / relative).read_bytes() == initial, "changed original history")
        require((source / residue).read_bytes() == old_bytes and not (returned / residue).exists(),
                "cleared side file was removed from source or returned")
        configure(returned, model)
        copied = returned / ".bodhi-kernel" / f"bamboo-{checksum}" / "bamboo"
        require(digest(copied) == checksum and not copied.samefile(original), "invalid returned executable")
        with engine_session(copied, returned, env, free_port()) as port:
            require(request(port, path) == second, "wrong returned side history")
            request(port, path + "/turns", second_request)
            require(request(port, path) == second and model.turns == 4, "lost second replay receipt")
            require(history(port, sid) == ["turn-1", "reply-1"], "side turns changed the main history")
            require(request(port, other_path) == cleared, "return revived old history")
        require(model.turns == 4, "the real engine replayed a delivered message")
        print(f"PASS Bamboo {version} · live side return guard, quoted side chat, "
              "cleared side history, two replay receipts, four model turns")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", type=Path)
    parser.add_argument("--components", required=True, type=Path)
    parser.add_argument("--engine-version", choices=REVIEWED_VERSIONS, default=DEFAULT_VERSION,
                        help="Expected Bamboo version (default: %(default)s)")
    parser.add_argument("--engine-sha256", required=True)
    parser.add_argument("--handoff-pair-sha256", required=True)
    options = parser.parse_args()
    exercise(options.engine.resolve(strict=True), options.components, options.engine_sha256,
             options.handoff_pair_sha256, options.engine_version)
