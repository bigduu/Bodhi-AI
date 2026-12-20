"""Exercise the macOS supervisor/engine/browser process boundary without a keychain."""
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest


@unittest.skipUnless(sys.platform == "darwin", "requires macOS Unix peer credentials")
class VaultChannelTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        source = Path(__file__).resolve().parent
        directory = tempfile.TemporaryDirectory(dir="/private/tmp")
        cls.addClassCleanup(directory.cleanup)
        cls.bin = Path(directory.name)
        common = [source / "browser-host/VaultClient.swift", source / "browser-tests/channel/main.swift"]
        for binary, flags in [
            ("host", ["-D", "BAMBOO_NATIVE", source / "VaultChannel.swift"]),
            ("browser-host", []),
        ]:
            subprocess.run(["swiftc", "-warnings-as-errors", *flags, *common, "-o", cls.bin / binary],
                           timeout=120, check=True)
        for name in ["bamboo", "other-engine"]:
            shutil.copy2(cls.bin / "host", cls.bin / name)
        shutil.copy2(cls.bin / "browser-host", cls.bin / "other-client")

    def setUp(self):
        self.folder = Path("/tmp/bamboo-" + secrets.token_hex(16))
        self.folder.mkdir(mode=0o700)
        self.addCleanup(shutil.rmtree, self.folder)
        self.env = dict(HOME=str(self.folder), TMPDIR=str(self.folder), PATH="/usr/bin:/bin:/usr/sbin:/sbin")
        self.endpoint = self.folder / "vault.sock"

    def probe(self, mode, reads=0):
        result = subprocess.run([self.bin / "host", mode, self.folder], env=self.env, cwd=self.folder,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=22)
        self.assertEqual(result.returncode, 0, result.stderr)
        # Only the in-memory provider writes a byte, once per invocation.
        self.assertEqual(result.stdout, bytes([1]) * reads)
        self.assertFalse(self.endpoint.exists(), "listener survived supervisor shutdown")

    def test_repeat_access_exclusive_bind_and_shutdown(self):
        self.probe("valid", reads=2)

    def test_denied_requests_never_reach_provider(self):
        for mode in ["wrong-token", "wrong-socket", "short", "long", "stall"]:
            with self.subTest(mode=mode):
                self.probe(mode)

    def test_peer_must_match_binary_and_parent_even_with_token(self):
        for mode in ["foreign-client", "foreign-engine", "wrong-parent"]:
            with self.subTest(mode=mode):
                self.probe(mode)

    def test_provider_failures_cannot_return_a_key(self):
        for mode in ["short-key", "long-key", "provider-error"]:
            with self.subTest(mode=mode):
                self.probe(mode, reads=1)

    def test_client_sends_nothing_to_same_user_impostor(self):
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.settimeout(8)
            listener.bind(str(self.endpoint))
            self.endpoint.chmod(0o600)
            listener.listen(1)
            with subprocess.Popen([self.bin / "bamboo", "foreign-server", self.folder], env=self.env,
                                  cwd=self.folder, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as child:
                connection, _ = listener.accept()
                with connection:
                    connection.settimeout(4)
                    self.assertEqual(connection.recv(1), b"")
                output, _ = child.communicate(timeout=8)
                self.assertEqual(child.returncode, 0)
                self.assertEqual(output, b"")


if __name__ == "__main__":
    unittest.main()
