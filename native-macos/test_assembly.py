"""Run from native-macos. Set BODHI_NATIVE_APP to test an actual assembled application."""
import json
import fcntl
import os
from pathlib import Path
import select
import shutil
import socket
import sys
import subprocess
import tempfile
import time
import unittest
from urllib.request import build_opener, ProxyHandler

import assemble

bundle = os.environ.get("BODHI_NATIVE_APP")


def listening():
    with socket.socket() as sock:
        sock.settimeout(1)
        return sock.connect_ex(("127.0.0.1", 49562)) == 0


def wait_for(condition, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if condition():
            return True
        time.sleep(0.1)
    return False


class InputTests(unittest.TestCase):
    def test_hash_size_and_link_rejection(self):
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "artifact"
            file.write_bytes(b"abc")
            sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            self.assertEqual(assemble.checked(file, sha, 3), file)
            link = file.with_suffix(".link")
            link.symlink_to(file)
            for path, digest, size in [(link, sha, 3), (file, sha, 2), (file, "0" * 64, 3)]:
                with self.assertRaises(ValueError):
                    assemble.checked(path, digest, size)

    @unittest.skipUnless(sys.platform == "darwin", "macOS publication")
    def test_output_race_keeps_both_directories_intact(self):
        with tempfile.TemporaryDirectory() as folder:
            source, target = Path(folder) / "New.app", Path(folder) / "Installed.app"
            source.mkdir()
            target.mkdir()
            (source / "version").write_bytes(b"two")
            (target / "version").write_bytes(b"one")
            with self.assertRaises(FileExistsError):
                assemble.publish(source, target)
            self.assertEqual((target / "version").read_bytes(), b"one")
            self.assertEqual((source / "version").read_bytes(), b"two")

    def test_output_must_be_new(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            path = root / "installed.app"
            path.symlink_to(root / "missing")
            for target in [path, root, root / "wrong.zip"]:
                with self.assertRaises(ValueError):
                    assemble.build(root, root, target)


@unittest.skipUnless(bundle, "needs offline native assembly")
class AppTests(unittest.TestCase):
    def setUp(self):
        self.work = tempfile.TemporaryDirectory()
        self.addCleanup(self.work.cleanup)
        self.root = Path(self.work.name)
        self.app = Path(bundle).resolve()
        self.host = self.app / "Contents/Resources/nsh/assets/@bodhi/host"
        self.env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(self.root),
                        TMPDIR=str(self.root) + "/", CFFIXED_USER_HOME=str(self.root))
        self.assertIsNone(shutil.which("node", path=self.env["PATH"]))

    def invoke(self, mode="serve", program=None):
        return subprocess.run([program or self.host, mode], cwd=self.root, env=self.env,
                              timeout=15, capture_output=True).returncode

    def test_rejects_foreign_engine_and_other_modes(self):
        self.assertEqual(self.invoke("start"), 64)
        unrelated = self.root / "host"
        shutil.copy2(self.host, unrelated)
        (self.root / "bamboo").write_bytes(b"wrong")
        self.assertEqual(self.invoke(program=unrelated), 65)

    def test_rejects_linked_profile(self):
        (self.root / "Bamboo").symlink_to(self.root, target_is_directory=True)
        self.assertEqual(self.invoke(), 73)

    def test_never_adopts_a_foreign_listener(self):
        with socket.socket() as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(("127.0.0.1", 49562))
            sock.listen()
            self.assertEqual(self.invoke(), 76)

    def test_start_lock_stop_and_restart(self):
        self.assertFalse(listening(), "Port already in use. No existing process was contacted.")
        engine = build_opener(ProxyHandler({}))
        version = assemble.lock["version"]
        for attempt in range(2):
            with subprocess.Popen([self.host, "serve"], cwd=self.root, env=self.env, stdout=subprocess.PIPE) as p:
                try:
                    self.assertTrue(select.select([p.stdout], [], [], 30)[0])
                    self.assertEqual(p.stdout.readline(), ("lotus-ready-v1 " + version + "\n").encode())
                    self.assertTrue(wait_for(listening))
                    with engine.open("http://127.0.0.1:49562/readyz", timeout=4) as response:
                        self.assertEqual(json.load(response), {"status": "ok", "version": version})
                    if attempt == 0:
                        self.assertEqual(self.invoke(), 75)
                finally:
                    if p.poll() is None:
                        p.terminate()
                    p.wait(timeout=18)
                self.assertEqual(p.returncode, 0)
            self.assertFalse(listening())
            self.assertFalse(list((self.root / "Bamboo/.bodhi-kernel").glob("*/ready")))

    def test_engine_retains_lease_after_supervisor_crash(self):
        self.assertFalse(listening(), "Port already in use.")
        with subprocess.Popen([self.host, "serve"], cwd=self.root, env=self.env, stdout=subprocess.PIPE) as p:
            try:
                self.assertTrue(select.select([p.stdout], [], [], 30)[0])
                self.assertTrue(p.stdout.readline().startswith(b"lotus-ready-v1 "))
                child = int(subprocess.check_output(["pgrep", "-P", str(p.pid), "-x", "bamboo"], timeout=3))
                lock = self.root / "Bamboo/.bodhi-kernel/writer.lock"
                files = subprocess.check_output(["lsof", "-a", "-p", str(child), "-d", "0", "-Fn"],
                                                text=True, stderr=subprocess.DEVNULL, timeout=5)
                self.assertIn("n" + str(lock.resolve()), files.splitlines())
                with lock.open("r+b") as candidate:
                    p.kill()
                    p.wait(timeout=5)

                    def drained():
                        try:
                            fcntl.flock(candidate, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        except BlockingIOError:
                            return False
                        self.assertFalse(listening(), "lock released before the old engine stopped")
                        return True

                    self.assertTrue(wait_for(drained))
            finally:
                if p.poll() is None:
                    p.terminate()
                p.wait(timeout=18)
                self.assertTrue(wait_for(lambda: not listening(), 15))

    def test_complete_client_exit_releases_engine(self):
        self.assertFalse(listening(), "Port already in use. No existing process was contacted.")
        executable, = (self.app / "Contents/MacOS").iterdir()
        data = self.root / "Library/Application Support/com.bamboo.bodhi.native"
        with subprocess.Popen([executable], cwd=self.root, env=self.env) as p:
            try:
                self.assertTrue(wait_for(listening, 30))
                self.assertTrue(wait_for(lambda: any(
                    b"lotus.backend" in f.read_bytes() and b"127.0.0.1:49562" in f.read_bytes()
                    for f in data.glob("storage.*") if f.is_file()
                )))
                self.assertTrue(list(data.glob("Bamboo/.bodhi-kernel/*/ready")))
            finally:
                if p.poll() is None:
                    p.kill()  # Exercise loss of the client without a normal NSH unload.
                p.wait(timeout=10)
            self.assertTrue(wait_for(lambda: not listening() and not list(data.glob("Bamboo/.bodhi-kernel/*/ready")), 20))


if __name__ == "__main__":
    unittest.main()
