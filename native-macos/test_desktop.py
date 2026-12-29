"""Offline assembler tests. Set NSH_BIN to exercise the installed NSH manifest signer."""
import base64
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import desktop
import handoff_pin
from test_vault import VaultTests
from test_vault_channel import VaultChannelTests  # Include the isolated keychain checks in the macOS gate.

NSH = os.getenv("NSH_BIN") or shutil.which("nsh")
BASE = "https://downloads.example.test/releases/2026.12.1"
FEED = "https://updates.example.test/latest.json"
IDENTITY = "Developer ID Application: Fixture (0123456789)"
COMMANDS = ["asset:/@lotus/pdf", "asset:/@lotus/diagram", "asset:/@bodhi/host",
            "asset:/@bodhi/browser-tools"]


class DesktopTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.app = self.root / "Bamboo.app"
        self.resources = self.app / "Contents/Resources/nsh"
        (self.resources / "assets").mkdir(parents=True)
        self.meta = {"id": "com.bamboo.desktop", "name": "Bamboo", "version": "2026.12.1"}
        self.info = dict(CFBundleIdentifier=self.meta["id"], CFBundleExecutable="Bamboo",
                         CFBundleShortVersionString=self.meta["version"], CFBundleVersion="7")
        self.feed = dict(self.meta, build=7, url=FEED,
                         publicKey=base64.b64encode(bytes(range(32))).decode())
        self.engine = self.root / "bamboo"
        self.engine.write_bytes(b"fixture-engine")
        self.hash = hashlib.sha256(self.engine.read_bytes()).hexdigest()
        self.output = self.root / "result"
        self.configure()

    def configure(self, info=None, meta=None, feed=None, process=None):
        # Match the data NSH 0.10.1 writes. The build belongs to the updater
        # and the Info.plist, not to the runtime's app.json.
        (self.app / "Contents/Info.plist").write_bytes(plistlib.dumps(dict(self.info, **(info or {}))))
        (self.resources / "app.json").write_text(json.dumps(dict(self.meta, **(meta or {}))))
        caps = dict(process=dict({"execute": COMMANDS, "exit": False, "env": []}, **(process or {})))
        (self.resources / "capabilities.json").write_text(json.dumps(caps))
        (self.resources / "assets/nsh-updater.json").write_text(json.dumps(dict(self.feed, **(feed or {}))))

    def test_client_and_update_identity_are_bound_to_the_same_build(self):
        record = desktop.bundle_info(self.app)
        self.assertEqual(record, dict(self.meta, build=7, updater=dict(url=FEED, publicKey=self.feed["publicKey"])))
        desktop.production_feed(record)
        for change in [
            dict(info={"CFBundleIdentifier": "com.bamboo.bodhi.native"}),
            dict(info={"CFBundleExecutable": "Other"}),
            dict(info={"CFBundleShortVersionString": "2026.12.2"}),
            dict(info={"CFBundleVersion": "8"}),
            dict(meta={"id": "com.bamboo.lotus.native"}), dict(meta={"name": "Other"}),
            dict(feed={"id": "com.example.other"}), dict(feed={"version": "2026.12.0"}),
            dict(feed={"name": "Other"}), dict(feed={"build": 5}), dict(feed={"publicKey": ""}),
            dict(process={"execute": COMMANDS[:-1]}), dict(process={"execute": COMMANDS + ["/bin/sh"]}),
            dict(process={"env": ["HOME"]}), dict(process={"exit": True}),
        ]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.configure(**change)
                desktop.bundle_info(self.app)

    def test_rejects_non_fixed_update_sources(self):
        for field in ["allowHttp", "source", "github", "channels", "packages", "extensions"]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.configure(feed={field: "runtime"})
                desktop.bundle_info(self.app)
        (self.resources / "assets/nsh-updater.json").unlink()
        unsigned = desktop.bundle_info(self.app)
        self.assertNotIn("updater", unsigned)
        with self.assertRaises(ValueError):
            desktop.production_feed(unsigned)

    def test_production_requires_fixed_https_manifest(self):
        for url in [
            "http://localhost/latest.json", "https:///latest.json", "https://user@host/latest.json",
            "https://host:0/latest.json", "https://host:99999/latest.json", FEED + "?q=1", FEED + "#x",
            "https://host/patch.json", "https://host\\other/latest.json", "https://two hosts/latest.json",
        ]:
            with self.subTest(url=url), self.assertRaises(ValueError):
                desktop.production_feed(dict(self.meta, updater=dict(url=url, publicKey=self.feed["publicKey"])))

    def test_digest_and_symlink_rejections_precede_staging_and_execution(self):
        linked = self.root / "linked"
        linked.symlink_to(self.engine)
        with patch.object(desktop, "verify"), patch.object(desktop, "run") as run:
            for path, digest in [(linked, self.hash), (self.engine, "0" * 64)]:
                with self.subTest(path=path.name), self.assertRaises(ValueError):
                    desktop.assemble(self.app, path, digest, self.engine, self.output)
            with self.assertRaises(ValueError):
                desktop.copy_browser(self.engine, self.app, "-", self.root)
            run.assert_not_called()
        self.assertFalse(self.output.exists())

    def test_engine_protocol_probe_is_isolated_and_mandatory(self):
        expected = b"invalid native browser configuration"
        for status, diagnostic in [(0, expected), (2, b"legacy"), (1, expected)]:
            result = subprocess.CompletedProcess([], status, stderr=diagnostic)
            with patch.object(subprocess, "run", return_value=result), \
                    patch.object(subprocess, "check_output") as version, self.assertRaises(ValueError):
                desktop.check_engine(self.engine, self.root)
            version.assert_not_called()
        result = subprocess.CompletedProcess([], 2, stderr=expected + b"\n")
        with patch.object(subprocess, "run", return_value=result) as probe, \
                patch.object(subprocess, "check_output", return_value="Bamboo 2026.12.4\n") as version:
            self.assertEqual(desktop.check_engine(self.engine, self.root), "2026.12.4")
            self.assertEqual(probe.call_args.args[0], [self.engine, "--managed-update-protocol"])
            isolated = dict(PATH=desktop.SYSTEM_PATH, HOME=str(self.root), TMPDIR=str(self.root))
            self.assertEqual(probe.call_args.kwargs["env"], dict(isolated, BAMBOO_NATIVE_BROWSER_TOKEN="invalid"))
            self.assertEqual(version.call_args.kwargs["env"], isolated)
            version.return_value = 'Bamboo 1.2.3"\nunexpected'
            with self.assertRaises(ValueError):
                desktop.check_engine(self.engine, self.root)

    def invoke(self, *options, machine="arm64", system="Darwin"):
        argv = ["desktop.py", str(self.output), "--client", str(self.app), "--engine", str(self.engine),
                "--engine-sha256", self.hash, "--chromium", str(self.root / "chromium.zip"), *options]
        with patch.object(sys, "argv", argv), patch.object(desktop.platform, "system", return_value=system), \
                patch.object(desktop.platform, "machine", return_value=machine), contextlib.redirect_stderr(io.StringIO()):
            desktop.main()

    def test_release_requirements_cannot_leak_into_development(self):
        flags = ["--identity", IDENTITY, "--engine-manifest", "engine.json",
                 "--key", "fixture.secret", "--notary-profile", "fixture",
                 "--base-url", BASE]
        with patch.object(desktop, "assemble") as build, patch.object(desktop, "notarize") as notarize:
            for offset in range(0, len(flags), 2):
                rejection = (SystemExit, ValueError) if flags[offset] == "--engine-manifest" else SystemExit
                with self.subTest(missing=flags[offset]), self.assertRaises(rejection):
                    self.invoke("--release", *flags[:offset], *flags[offset+2:])
                with self.subTest(unexpected=flags[offset]), self.assertRaises(SystemExit):
                    self.invoke(*flags[offset:offset+2])
            with self.assertRaises(SystemExit):
                self.invoke("--release", "--identity", "-", *flags[2:])
            for machine, system in [("x86_64", "Darwin"), ("arm64", "Linux")]:
                with self.assertRaises(SystemExit):
                    self.invoke(machine=machine, system=system)
            self.output.symlink_to(self.root / "absent")
            with self.assertRaises(SystemExit):
                self.invoke()
            build.assert_not_called()
            notarize.assert_not_called()

    def test_handoff_pin_derives_from_linked_original_publisher_manifests(self):
        def archive(name, records):
            path = self.root / name
            with tarfile.open(path, "w:gz") as package:
                for filename, data in records:
                    member = tarfile.TarInfo("package/" + filename)
                    member.size = len(data)
                    package.addfile(member, io.BytesIO(data))
            return path

        revision = "1" * 40
        target = "aarch64-apple-darwin"
        binary = dict(target=target, format="raw", assetName=f"bamboo-{target}", **handoff_pin.asset(b"binary"))
        manifest = json.dumps(dict(schemaVersion=3, version="1.2.3", sourceRevision=revision,
                                   artifacts=[binary], browserHost=handoff_pin.asset(b"host"))).encode()
        browser = dict(target=target, assetName="runtime", archive=handoff_pin.asset(b"runtime"),
                       receiptSha256="d" * 64)
        runtime = dict(version="1.2.3", sourceRevision=revision, bambooManifestSha256=handoff_pin.digest(manifest),
                       artifacts=[browser])
        records = [("bamboo-sidecars-v3.json", manifest),
                   ("bamboo-desktop-browser-runtimes-v1.json", json.dumps(runtime).encode())]
        launcher = archive("engine.tgz", records)
        data = dict(schemaVersion=1, packageName="@bigduu/lotus-next", packageVersion="2.3.4",
                    entrypoint="index.html", sourceDirty=False, sourceRevision=revision, resourcesSha256="1" * 64)
        frontend = archive("frontend.tgz", [("dist/lotus-next-manifest.json", json.dumps(data).encode())])
        pair = handoff_pin.releases(launcher, frontend)
        self.assertEqual(pair["bamboo"]["manifest"], handoff_pin.asset(manifest))
        self.assertEqual(pair["lotus"]["tarball"], handoff_pin.asset(frontend.read_bytes()))
        self.assertEqual(handoff_pin.pair_pin(pair), handoff_pin.pair_pin(dict(pair, changes={})))
        for broken in [records + [records[0]], [(records[0][0], manifest + b" "), records[1]]]:
            with self.assertRaises(ValueError):
                handoff_pin.releases(archive("invalid.tgz", broken), frontend)

    def test_preview_handoff_pin_is_explicit_and_rejected_on_release(self):
        with patch.object(desktop, "assemble", side_effect=ValueError("reached assembly")) as build:
            for invalid in ["", "a" * 63, "z" * 64, "A" * 64, '0" + Swift']:
                with self.subTest(invalid=invalid), self.assertRaises(SystemExit):
                    self.invoke("--handoff-pair-sha256", invalid)
            with self.assertRaises(SystemExit):
                self.invoke("--release", "--handoff-pair-sha256", self.hash)
            build.assert_not_called()
            with self.assertRaisesRegex(ValueError, "reached assembly"):
                self.invoke("--handoff-pair-sha256", self.hash)
            self.assertEqual(build.call_args.kwargs["handoff_pair"], self.hash)
            with self.assertRaisesRegex(ValueError, "reached assembly"):
                self.invoke()
            self.assertEqual(build.call_args.kwargs["handoff_pair"], "")

    def test_a_failed_archive_cannot_publish_an_incomplete_application(self):
        with patch.object(desktop, "assemble") as build, \
                patch.object(desktop, "archive", side_effect=ValueError("failed")), \
                patch.object(desktop, "publish") as publish, self.assertRaisesRegex(ValueError, "failed"):
            self.invoke()
        self.assertEqual(build.call_args.args[-1], "-")
        self.assertFalse(build.call_args.args[-2].parent.exists())
        publish.assert_not_called()
        self.assertFalse(self.output.exists())

    def test_helper_signature_identifiers_are_stable_and_distinct(self):
        for name, role in [("host", "supervisor"), ("browser-host", "browser-host"),
                           ("browser-tools", "browser-tools")]:
            output = self.root/name
            with patch.object(desktop, "run") as run:
                desktop.compile_swift(output, [], IDENTITY)
            signature = next(c.args for c in run.call_args_list if "--sign" in c.args)
            self.assertEqual(signature[signature.index("--identifier")+1], "com.bamboo.desktop."+role)

    def test_renderer_is_signed_before_the_framework_and_jit_is_scoped(self):
        framework = self.app / "Contents/Frameworks/Chromium Framework.framework"
        helpers = framework / "Versions/162.0.8228.0/Helpers"
        renderer, generic = helpers / "Chromium Helper (Renderer).app", helpers / "Chromium Helper.app"
        renderer.mkdir(parents=True)
        generic.mkdir()
        with patch.object(desktop, "run") as run:
            desktop.sign_browser(self.app, IDENTITY, self.root)
        calls = [c.args for c in run.call_args_list]
        signed = {c[-1]: c for c in calls if "--sign" in c}
        self.assertEqual(list(signed)[-2:], [framework, self.app])
        self.assertIn(generic, signed)
        self.assertEqual({path for path, cmd in signed.items() if "--entitlements" in cmd}, {renderer, self.app})
        self.assertEqual(plistlib.loads((self.root / "jit.plist").read_bytes()), {"com.apple.security.cs.allow-jit": True})
        for args in signed.values():
            self.assertIn(IDENTITY, args)
            self.assertIn("--timestamp", args)
            self.assertIn("runtime", args)
            self.assertNotIn("--deep", args)
        self.assertEqual(calls[-1], ("codesign", "--verify", "--deep", "--strict", self.app))

    def test_notarization_and_stapling_must_finish_before_assessment(self):
        with patch.object(desktop, "run") as run:
            desktop.notarize(self.app, "test-only", self.root)
        commands = [c.args for c in run.call_args_list]
        self.assertIn("--wait", commands[1])
        self.assertEqual([cmd[:3] for cmd in commands[1:]], [
            ("xcrun", "notarytool", "submit"), ("xcrun", "stapler", "staple"),
            ("xcrun", "stapler", "validate"), ("codesign", "--verify", "--deep"),
            ("spctl", "--assess", "--type"),
        ])

    def test_symlink_and_world_readable_keys_never_reach_the_signer(self):
        key = self.root / "key"
        key.write_text("fixture")
        key.chmod(0o644)
        link = self.root / "linked"
        link.symlink_to(key)
        self.output.mkdir()
        with patch.object(desktop, "verify"), patch.object(desktop, "run", wraps=desktop.run) as run:
            for file in [key, link]:
                with self.subTest(file=file), self.assertRaises(ValueError):
                    desktop.archive(self.app, self.output, file, BASE, "nsh")
            self.assertFalse(any("update-manifest" in c.args for c in run.call_args_list))

    @unittest.skipUnless(NSH, "set NSH_BIN to the local NSH executable to exercise manifest signing")
    def test_actual_nsh_signs_the_exact_archive_and_rejects_a_foreign_key(self):
        # Use only disposable keys. No installed application, credentials,
        # network service, window or platform-specific runtime build is needed.
        nsh = str(Path(NSH).resolve())
        self.output.mkdir()
        env = dict(PATH=desktop.SYSTEM_PATH, HOME=str(self.root), TMPDIR=str(self.root))
        with patch.dict(os.environ, env, clear=True):
            for name in ["client", "other"]:
                subprocess.run([nsh, "keygen", self.root / name], check=True, timeout=15, capture_output=True)
                (self.root / (name + ".secret")).chmod(0o600)
            self.configure(feed={"publicKey": (self.root / "client.pub").read_text().strip()})
            with patch.object(desktop, "verify"):
                desktop.archive(self.app, self.output, self.root / "client.secret", BASE, nsh)
                wrong = self.root / "wrong"
                wrong.mkdir()
                with patch.object(desktop, "run", side_effect=lambda *cmd, **kw: subprocess.run(
                        cmd, check=True, capture_output=True, **kw)):
                    with self.assertRaises(subprocess.CalledProcessError) as error:
                        desktop.archive(self.app, wrong, self.root / "other.secret", BASE, nsh)
                    self.assertIn(b"publicKey", error.exception.stderr)
                self.assertFalse((wrong / "latest.json.sig").exists())
        filename = "Bamboo-2026.12.1-macos-aarch64.tar.gz"
        asset = self.output / filename
        sha = hashlib.sha256(asset.read_bytes()).hexdigest()
        self.assertEqual((self.output / (filename + ".sha256")).read_text(), f"{sha}  {filename}\n")
        record = json.loads((self.output / "latest.json").read_bytes())
        self.assertEqual(record["id"], self.meta["id"])
        self.assertEqual(record["version"], self.meta["version"])
        self.assertEqual(record["platforms"]["macos-aarch64"], dict(
            url=BASE + "/" + filename, sha256=sha, size=asset.stat().st_size))
        self.assertTrue((self.output / "latest.json.sig").read_bytes().strip())
        with tarfile.open(asset) as archive:
            self.assertEqual({Path(name).parts[0] for name in archive.getnames()}, {"Bamboo.app"})


if __name__ == "__main__":
    unittest.main()
