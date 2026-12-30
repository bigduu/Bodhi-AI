"""Headless round trip through the packaged supervisor and a matching Bamboo binary."""
import argparse
from contextlib import contextmanager
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import uuid

from desktop import digest
from handoff_fixture import stage_public_components
from test_handoff import fixture, install_receipt, write
from test_managed import ADDRESS, finish, read_ready, require, reserve_port, supervisor


MODEL = dict(provider="local-a", model="sample")
PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/9suB3gAAAABJRU5ErkJggg=="


class MockModel(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, body, mime="application/json"):
        data = body.encode() if isinstance(body, str) else json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.respond(dict(object="list", data=[dict(object="model", id="sample")]))

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        common = dict(id="fixture", created=int(time.time()), model="sample")
        if not request.get("stream"):
            self.respond(dict(common, object="chat.completion",
                              choices=[dict(index=0, message=dict(role="assistant", content="Sample"),
                                            finish_reason="stop")]))
            return
        self.server.turns += 1
        if not self.server.resume_stream.wait(45):
            self.send_error(504)
            return
        text = f"reply-{self.server.turns}"
        events = []
        for delta, reason in [(dict(content=text), None), ({}, "stop")]:
            data = dict(common, object="chat.completion.chunk",
                        choices=[dict(index=0, delta=delta, finish_reason=reason)])
            events.append("data: " + json.dumps(data) + "\n\n")
        self.respond("".join(events) + "data: [DONE]\n\n", "text/event-stream")


@contextmanager
def model_service(port=0):
    with ThreadingHTTPServer(("127.0.0.1", port), MockModel) as server:
        server.turns = 0
        server.resume_stream = threading.Event()
        server.resume_stream.set()
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join(timeout=5)


def configure(profile, model):
    # Independent opt-in setup per copy. No account file comes from the other side.
    conf = dict(setup=dict(completed=True, version=1), features=dict(provider_model_ref=True),
                provider_instances={"local-a": dict(provider_type="openai", label="Local only",
                    api_key="fixture-only", base_url=f"http://127.0.0.1:{model.server_port}/v1",
                    enabled=True, model="sample", fast_model="sample")},
                defaults=dict(chat=MODEL, fast=MODEL), default_provider_instance="local-a",
                memory=dict(auto_dream_enabled=False, gardener_enabled=False, ledger_gardener_enabled=False,
                            dedup_gardener_enabled=False, ledger_distillation_enabled=False,
                            project_first_dream=False, project_prompt_injection=False, relevant_recall=False),
                jiandu=dict(enabled=False))
    require(not (profile / "config.json").exists(), "unexpected imported configuration")
    write(profile / "config.json", conf)


def request(port, path, payload=None, key=None):
    # No proxy, redirect, ambient account or foreign listener.
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=25)
    headers = {"Content-Type": "application/json"}
    if key:
        headers["Idempotency-Key"] = key
    try:
        conn.request("GET" if payload is None else "POST", path,
                     None if payload is None else json.dumps(payload), headers)
        response = conn.getresponse()
        require(200 <= response.status < 300, f"{path} returned HTTP {response.status}")
        return json.load(response)
    finally:
        conn.close()


def wait_until(probe, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if probe():
            return
        time.sleep(0.2)
    raise AssertionError("timed out waiting for the disposable engine")


@contextmanager
def engine_session(binary, profile, env, port=0):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", port))
        port = probe.getsockname()[1]
    with tempfile.TemporaryDirectory(dir=env["TMPDIR"]) as control:
        ctl = Path(control)
        settings = dict(env, BAMBOO_MANAGED_SHUTDOWN_DIR=control, BAMBOO_DATA_DIR=str(profile))
        args = [binary, "serve", "--port", str(port), "--bind", "127.0.0.1", "--workers", "2",
                "--parent-pid", str(os.getpid()), "--data-dir", profile]
        with subprocess.Popen(args, cwd=profile, env=settings, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL) as child:
            try:
                wait_until(lambda: child.poll() is not None or (ctl / "ready").is_file(), 90)
                require(child.poll() is None, "engine exited without a ready marker")
                yield port
            finally:
                (ctl / "stop").touch()
                try:
                    require(child.wait(timeout=50) == 0, "unclean engine exit")
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)
                    raise


def history(port, sid):
    result = request(port, f"/api/v1/sessions/{sid}/history?projection=messages")
    return [m["content"] for m in result["messages"] if m["role"] in ("user", "assistant")]


def send(port, sid, turn):
    key = str(uuid.uuid4())
    data = dict(message=f"turn-{turn}", session_id=sid, message_id=key)
    if turn == 1:
        data["images"] = [dict(base64="data:image/png;base64," + PNG, name="point.png", type="image/png")]
    request(port, "/api/v1/chat", data, key)
    wait_until(lambda: history(port, sid)[-1:] == [f"reply-{turn}"], 45)
    time.sleep(1)  # allow the final activation receipt to commit before draining


def exercise(app, original_binary, components=None):
    assets = app.resolve(strict=True) / "Contents/Resources"
    host = assets / "nsh/assets/@bodhi/host"
    receipt = json.loads((assets / "desktop.json").read_bytes())
    version = receipt["engineVersion"]
    checksum = digest(original_binary)
    require(checksum == receipt["engineInputSha256"], "use the exact original engine input")
    require(receipt.get("handoffPairSha256"), "build a preview with its reviewed handoff pair digest")
    if components is None and original_binary.parent.name == f"bamboo-{checksum}":
        components = original_binary.parent.parent
    require(components, "supply --components with an isolated public component fixture")
    with tempfile.TemporaryDirectory(prefix="handoff-live-") as folder, model_service() as model:
        root = Path(folder).resolve()
        work, env = fixture(root)
        source = root / "home/.bamboo"
        source.mkdir(mode=0o700)
        original = install_receipt(source, version, checksum, original_binary.stat().st_size)
        stage_public_components(components, source / ".bodhi-kernel")
        shutil.copyfile(original_binary, original)
        original.chmod(0o700)
        native, returned = work / "Bamboo", work / "BodhiReturn"
        workspace = root / "workspace"
        workspace.mkdir()

        def handoff(*args, busy=False):
            result = subprocess.run([host, "handoff", *args], cwd=work, env=env,
                                    capture_output=True, timeout=90)
            reply = json.loads(result.stdout)
            require(not result.stderr and result.returncode == (75 if busy else 0), f"unexpected reply {reply}")
            if busy:
                require(reply == {"v": 1, "error": "busy"}, "active profile was admitted")
            return reply

        configure(source, model)
        with engine_session(original, source, env) as port:
            project = request(port, "/api/v1/projects", dict(name="Example", project_path=str(workspace)))
            sid = request(port, "/api/v1/sessions", dict(title="Original", workspace_path=str(workspace),
                          project_id=project["id"], model_ref=MODEL))["session"]["id"]
            send(port, sid, 1)
            require(model.turns == 1, "unexpected initial replay")
            handoff("inspect", busy=True)
        inspection = handoff("inspect")
        require(inspection["componentBytes"] == 0, "Native must not stage public components on import")
        require([inspection[k] for k in ("sessions", "projects", "attachments")] == [1, 1, 1],
                "preflight did not see the complete synthetic profile")
        imported = handoff("import", inspection["token"], "drafts-saved")
        configure(native, model)
        for first in [True, False]:
            with reserve_port():
                pass
            with supervisor(host, work, env, imported["profileId"]) as child:
                read_ready(child.stdout, version)
                port = ADDRESS[1]
                require(handoff("status") == imported, "unstable profile ID")
                handoff("inspect-return", busy=True)
                require(len(history(port, sid)) == (2 if first else 4), "history did not reopen")
                require(request(port, "/api/v1/projects/" + project["id"])["id"] == project["id"],
                        "project did not reopen")
                require(model.turns == (1 if first else 2), "a turn replayed on open")
                if first:
                    send(port, sid, 2)
                child.stdin.write(b"shutdown\n")
                child.stdin.flush()
                finish(child, 0, 50)
        latest = handoff("inspect-return")
        require(latest["componentBytes"] > original.stat().st_size, "missing offline component inventory")
        require(latest["attachments"] == 1, "attachment disappeared after native writes")
        result = handoff("return", latest["token"], "drafts-saved")
        require(result == dict(imported, state="returned"), "return was not committed")
        require(not (returned / "config.json").exists(), "configuration crossed over")
        copied = returned / ".bodhi-kernel" / f"bamboo-{checksum}" / "bamboo"
        require(digest(copied) == checksum and not copied.samefile(original), "invalid independent return executable")
        with engine_session(copied, returned, env) as port:
            items = history(port, sid)
            require(len(items) == 4 and items[-1] == "reply-2", "latest native reply was lost")
            require(model.turns == 2, "return replayed a delivered turn")
        print(f"PASS Bamboo {version} · 1 project, 1 image, 2 turns, native restart and return without replay")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("engine", type=Path)
    parser.add_argument("--components", type=Path, help="Public-only component fixture containing components-v1.json")
    options = parser.parse_args()
    exercise(options.app, options.engine, options.components)
