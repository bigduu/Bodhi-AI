"""macOS debug-only shutdown regression. Run via experiment/desktop.sh stress."""
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def helpers(pid):
    rows = subprocess.check_output(["/bin/ps", "-axo", "ppid,pid,comm"], text=True)
    result = set()
    for row in rows.splitlines():
        fields = row.split(None, 2)
        if len(fields) == 3 and fields[0] == str(pid) and "bodhi Helper" in fields[2]:
            result.add(int(fields[1]))
    return result


def stress(executable, driver, load, scratch):
    # This bare scopes fixture never mounts a volume or reads a real profile.
    # Run its inner process directly so we can verify the persisted test cookie.
    env = dict(os.environ, BODHI_FIXTURE_SCRATCH=str(scratch))
    env.pop("CEF_TEST_DRIVER", None)
    started = None
    pids = set()
    workers = 0
    with subprocess.Popen([load], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as pressure:
        with subprocess.Popen([executable, driver], env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True) as proc:
            lines = []
            deadline = threading.Timer(90, proc.kill)
            deadline.start()
            try:
                for line in proc.stdout:
                    lines.append(line)
                    if "CEF-ONLY PASS " in line and started is None:
                        started = time.monotonic()
                        pressure.stdin.write(b"1")
                        pressure.stdin.flush()
                        workers = int(pressure.stdout.readline() or b"0")
                        if proc.poll() is not None:
                            workers = 0
                    if "CEF tab " in line:
                        pids.update(helpers(proc.pid))
                status = proc.wait()
                ended = time.monotonic()
            finally:
                deadline.cancel()
                pressure.stdin.close()
        pressure.wait(timeout=5)
        require(pressure.returncode == 0 and workers, "CPU load was not active")
    log = "".join(lines)
    print(log, end="")
    require(started is not None and pids, "missing scenario or helper processes")
    seconds = ended - started
    print(f"Shutdown with {workers} CPU workers took {seconds:.3f}s")
    require(status == 0 and "CEF shutdown completed" in log, "CEF did not exit cleanly")
    require("CEF pending at shutdown: 0" in log and
            "CEF drain sockets=1 cookies=1 clients=0" in log, "incomplete drain")
    require("CEF network shutdown hint received" in log, "missing network helper hint")
    require(seconds < 8, "insufficient headroom under the 10s watchdog")
    for pid in pids:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            continue
        raise RuntimeError(f"helper {pid} outlived its browser")
    path = scratch / "BodhiCEF/profile/Default/Cookies"
    db = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)
    try:
        require(db.execute("PRAGMA quick_check").fetchone() == ("ok",), "bad cookie database")
        rows = db.execute("SELECT count(*) FROM cookies WHERE host_key='127.0.0.1' "
                          "AND name GLOB 'probe_*' AND is_httponly=1").fetchone()
        require(rows == (1,), "missing synthetic HttpOnly cookie after shutdown")
    finally:
        db.close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="cef-exit-", dir="/private/tmp") as d:
        stress(*sys.argv[1:], scratch=Path(d))
