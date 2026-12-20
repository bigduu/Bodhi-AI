"""Build and exercise the native helper without a UI, a user profile, or Chrome."""

import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import unittest
import uuid

SOURCES = Path(__file__).resolve().parents[1]


class BrowserTools(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name).resolve()
        cls.tools = cls.root / "browser-tools"
        cls.tests = cls.root / "policy-tests"
        build = ["swiftc", "-warnings-as-errors"]
        common = ["Policy.swift", "ExtensionStore.swift", "HostChannel.swift", "Management.swift"]
        subprocess.run(
            build + common + ["tests/main.swift", "-o", cls.tests],
            cwd=SOURCES, check=True, timeout=120,
        )
        subprocess.run(
            build + ["-O"] + sorted(SOURCES.glob("*.swift")) + ["-o", cls.tools],
            cwd=SOURCES, check=True, timeout=180,
        )

    def setUp(self):
        self.dir = Path("/private/tmp") / ("bamboo-" + uuid.uuid4().hex)
        self.dir.mkdir(mode=0o700)
        self.addCleanup(shutil.rmtree, self.dir)
        self.path = self.dir / "browser.sock"
        self.request = {
            "socket": "/tmp/" + self.dir.name + "/browser.sock",
            "token": uuid.uuid4().hex + uuid.uuid4().hex,
            "action": "list", "locale": "zh-CN", "session_id": "isolated",
            "active_tab_id": "c" * 24, "page_epoch": 3, "url": "https://example.test/",
        }

    def server(self):
        host = socket.socket(socket.AF_UNIX)
        self.addCleanup(host.close)
        host.settimeout(5)
        host.bind(str(self.path))
        self.path.chmod(0o600)
        host.listen(1)
        return host

    def invoke(self, response=None, raw=None):
        listener = self.server() if response is not None else None
        with subprocess.Popen(
            [self.tools], cwd=self.root, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as helper:
            helper.stdin.write(raw if raw is not None else json.dumps(self.request).encode() + b"\n")
            helper.stdin.flush()
            if listener:
                with listener.accept()[0] as client:
                    client.settimeout(4)
                    with client.makefile("rb") as reader:
                        request = json.loads(reader.readline(65536))
                    expected = {key: value for key, value in self.request.items() if key not in ["socket", "locale"]}
                    self.assertTrue(request == expected, "Unexpected helper fields")
                    # A partial read cannot be mistaken for a complete frame.
                    client.sendall(response[:3])
                    client.sendall(response[3:] + b"\n")
            output, diagnostics = helper.communicate(timeout=8)
        self.assertEqual(helper.returncode, 0)
        self.assertEqual(len(output.splitlines()), 1)
        self.assertFalse(self.request["token"].encode() in output + diagnostics)
        self.assertFalse(b"private-test-marker" in output + diagnostics)
        return json.loads(output)

    def test_policy_and_consent(self):
        subprocess.run([self.tests], cwd=self.root, check=True, timeout=60)

    def test_direct_download_policy(self):
        spec = self.root / "download-tests"
        subprocess.run(
            ["swiftc", "-warnings-as-errors", "../browser-host/Download.swift",
             "tests/download/main.swift", "-o", spec],
            cwd=SOURCES, check=True, timeout=120,
        )
        subprocess.run([spec], cwd=self.root, check=True, timeout=30)

    def test_background_javascript_dialog(self):
        spec = self.root / "dialog-tests"
        scope = ["Protocol", "Session", "Actions", "Evaluation", "Interaction", "Download"]
        subprocess.run(
            ["swiftc", "-warnings-as-errors", "Policy.swift",
             *[f"../browser-host/{unit}.swift" for unit in scope],
             "tests/dialog/main.swift", "-o", spec],
            cwd=SOURCES, check=True, timeout=120,
        )
        subprocess.run([spec], cwd=self.root, check=True, timeout=30, stdout=subprocess.DEVNULL)

    def test_only_whitelisted_fields_reach_stdout(self):
        response = {
            "ok": True, "extensions": [], "token": self.request["token"],
            "cookies": [{"value": "private-test-marker"}],
        }
        self.assertEqual(self.invoke(json.dumps(response).encode()), {"ok": True, "extensions": []})

    def test_untrusted_diagnostic_not_disclosed(self):
        reply = self.invoke(b'{"ok":false,"code":"stale","message":"private-test-marker"}')
        self.assertEqual(reply, {"ok": False, "code": "stale"})

    def test_reject_bad_json_or_private_data_from_client(self):
        for raw in (b'{"action":"list","action":"import"}\n', b"x" * 65537 + b"\n"):
            self.assertFalse(self.invoke(raw=raw)["ok"])
        self.request["cookies"] = [{"value": "private-test-marker"}]
        self.assertEqual(self.invoke(), {"ok": False, "code": "invalid"})

    def test_reject_untrusted_endpoint(self):
        self.path.touch(mode=0o600)
        self.assertEqual(self.invoke()["code"], "forbidden")
        self.path.unlink()
        self.server()
        self.path.chmod(0o666)
        self.assertEqual(self.invoke()["code"], "forbidden")
        self.path.chmod(0o600)
        self.dir.chmod(0o755)
        self.assertEqual(self.invoke()["code"], "forbidden")
        self.dir.chmod(0o700)
        self.path.unlink()
        os.symlink("other", self.path)
        self.assertEqual(self.invoke()["code"], "forbidden")


if __name__ == "__main__":
    unittest.main()
