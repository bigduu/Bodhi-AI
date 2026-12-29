"""Exercise the assembled supervisor and API-only engine: python3 -B test_managed.py /path/to/Bamboo.app."""
import argparse
from contextlib import contextmanager
import fcntl
import http.client
import json
import os
from pathlib import Path
import re
import select
import shutil
import socket
import stat
import subprocess
import tempfile
import time


ADDRESS = ("127.0.0.1", 49562)
READY = re.compile(rb"lotus-ready-v2 ([0-9]+\.[0-9]+\.[0-9]+) ([0-9a-f]{64}) (/tmp/bamboo-[0-9a-f]{32}/browser\.sock)\n")
START_SECONDS = 90
STOP_SECONDS = 50  # Supervisor drain, termination fallback and scheduling margin.


def require(condition, message):
    # Never include the readiness line, helper arguments or child output in failures.
    if not condition:
        raise AssertionError(message)


@contextmanager
def reserve_port():
    # Probe availability by binding, never by sending requests to an existing service.
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as server:
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        server.bind(ADDRESS)
        server.listen(1)
        yield server


@contextmanager
def supervisor(host, cwd, env, *selection):
    with subprocess.Popen([host, "serve", *selection], cwd=cwd, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                # Signal only this test's direct child. Never look up a process by port.
                child.terminate()
                try:
                    child.wait(timeout=STOP_SECONDS)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=5)


def finish(child, expected, timeout):
    code = child.wait(timeout=timeout)
    require(code == expected, f"supervisor returned {code}, expected {expected}")
    for pipe in (child.stdout, child.stderr):
        require(select.select([pipe], [], [], 2)[0] and not pipe.read(1), "unexpected supervisor output")


def read_ready(pipe, version):
    deadline = time.monotonic() + START_SECONDS
    line = bytearray()
    while b"\n" not in line:
        remaining = deadline - time.monotonic()
        require(remaining > 0 and select.select([pipe], [], [], remaining)[0], "no readiness announcement")
        part = os.read(pipe.fileno(), 256)
        require(part and len(line) + len(part) <= 256, "missing or oversized readiness announcement")
        line.extend(part)
    match = READY.fullmatch(line)
    require(match and match[1].decode() == version, "invalid v2 announcement or wrong engine version")
    return match[2], match[3]


def private_directory(path):
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid()
            and stat.S_IMODE(info.st_mode) == 0o700, "expected an owner-only directory")


def check_api(child, version, secret):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        require(child.poll() is None, "supervisor stopped before readiness")
        # Direct loopback connection, no environment proxy, redirects or authentication.
        conn = http.client.HTTPConnection(*ADDRESS, timeout=2)
        try:
            conn.request("GET", "/readyz")
            response = conn.getresponse()
            data = response.read(4097)
            public = response.msg.as_bytes() + data
            require(len(data) <= 4096 and not any(value in public for value in secret),
                    "oversized readiness response or leaked browser credential")
            if response.status == 200:
                require(json.loads(data) == {"status": "ok", "version": version}, "engine identity mismatch")
                return
            require(response.status == 503, "unexpected readiness status")
        except (ConnectionError, TimeoutError, socket.timeout):
            pass
        finally:
            conn.close()
        time.sleep(0.1)
    raise AssertionError("owned engine did not become ready")


def check_private_arguments(child, secret, env):
    # Restrict inspection to the directly launched supervisor and its Bamboo child.
    pid = subprocess.check_output(["/usr/bin/pgrep", "-P", str(child.pid), "-x", "bamboo"],
                                  env=env, timeout=5).strip()
    require(pid.isdigit() and child.poll() is None, "expected exactly one owned engine")
    for owned in (child.pid, int(pid)):
        argv = subprocess.check_output(["/bin/ps", "-ww", "-p", str(owned), "-o", "command="],
                                       env=env, timeout=5)
        require(argv.strip() and not any(value in argv for value in secret), "credential leaked into process arguments")


def check_private_files(root, secret):
    # Inspect only the disposable home and working directory, without following links.
    overlap = max(map(len, secret)) - 1
    for path in root.rglob("*"):
        if not stat.S_ISREG(path.lstat().st_mode):
            continue
        with path.open("rb") as file:
            tail = b""
            while chunk := file.read(128 * 1024):
                data = tail + chunk
                require(not any(value in data for value in secret), "browser credential persisted to disk")
                tail = data[-overlap:]


def cycle(host, cwd, env, version, previous):
    kernel = cwd / "Bamboo/.bodhi-kernel"
    lock = kernel / "writer.lock"
    with supervisor(host, cwd, env, *([] if previous else ["new"])) as child:
        secret = read_ready(child.stdout, version)
        if previous:
            require(all(old != new for old, new in zip(previous, secret)), "reused browser capability")
        private = Path(secret[1].decode()).parent
        controls = list(kernel.glob("*/ready"))
        require(len(controls) == 1 and stat.S_ISREG(controls[0].lstat().st_mode), "missing private ready marker")
        control = controls[0].parent
        for directory in (kernel.parent, kernel, control, private, cwd / "BrowserExtensions"):
            private_directory(directory)
        # No browser was opened. Its private socket must not already have a listener.
        require(not os.path.lexists(secret[1]), "browser socket unexpectedly present before a browser request")
        with lock.open("r+b") as candidate:
            try:
                fcntl.flock(candidate, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                pass
            else:
                raise AssertionError("writer lock not held by the launched supervisor")
        check_private_arguments(child, secret, env)
        check_api(child, version, secret)
        if not previous:
            with supervisor(host, cwd, env) as competitor:
                finish(competitor, 75, START_SECONDS)
            check_api(child, version, secret)
            # Keep stdin open so a host which handles only EOF cannot pass this test.
            child.stdin.write(b"shutdown\n")
            child.stdin.flush()
        else:
            child.stdin.close()
        finish(child, 0, STOP_SECONDS)
    require(not os.path.lexists(private) and not os.path.lexists(control), "private launch state was not removed")
    with lock.open("r+b") as candidate:
        fcntl.flock(candidate, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with reserve_port():
            pass
    check_private_files(cwd.parent, secret)
    return secret


def verify(app):
    resources = app.resolve(strict=True) / "Contents/Resources"
    host = resources / "nsh/assets/@bodhi/host"
    receipt = json.loads((resources / "desktop.json").read_bytes())
    require(receipt["client"]["id"] == "com.bamboo.desktop", "expected the assembled Bamboo desktop")
    require(host.is_file() and not host.is_symlink(), "missing packaged supervisor")
    version = receipt["engineVersion"]
    with tempfile.TemporaryDirectory(prefix="bamboo-managed-") as temp:
        root = Path(temp).resolve()
        cwd, home, scratch = root / "work", root / "home", root / "tmp"
        for path in (cwd, home, scratch):
            path.mkdir(mode=0o700)
        env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(home), CFFIXED_USER_HOME=str(home),
                   TMPDIR=str(scratch) + "/")
        require(not shutil.which("node", path=env["PATH"]), "test requires a PATH without Node")
        with reserve_port() as held:
            denied = root / "denied"
            denied.mkdir(mode=0o700)
            with supervisor(host, denied, env) as refused:
                finish(refused, 76, START_SECONDS)
            require(not select.select([held], [], [], 0)[0], "host contacted the existing listener")
        first = cycle(host, cwd, env, version, None)
        cycle(host, cwd, env, version, first)
    print("PASS managed v2 startup, private credentials, port and lock conflicts, shutdown and EOF restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    verify(parser.parse_args().app)
