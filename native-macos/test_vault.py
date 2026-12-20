"""Exercise file keychain setup only on a fresh private APFS disk image."""
from pathlib import Path
import os
import plistlib
import secrets
import shutil
import subprocess
import tempfile
import time
import unittest
import uuid

SOURCES = Path(__file__).resolve().parent


class VaultTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.root = Path(tempfile.mkdtemp(dir="/private/tmp", prefix="bamboo-vault-test."))
        cls.mount = cls.root / "browser-storage-v1/mounted"
        cls.addClassCleanup(cls.cleanup)
        cls.checker = cls.root / "vault-tests"
        subprocess.run(
            ["swiftc", "-warnings-as-errors", "browser-tools/Policy.swift",
             "browser-host/Protocol.swift", "browser-host/ProfileVault.swift",
             "VaultSecret.swift", "vault-tests/main.swift", "-o", cls.checker],
            cwd=SOURCES, timeout=120, check=True,
        )
        cls.mount.parent.mkdir(mode=0o700)
        image = cls.root / "vault.dmg"
        subprocess.run(
            ["hdiutil", "create", "-size", "128m", "-type", "UDIF", "-fs", "APFS",
             "-volname", "BambooVault_" + secrets.token_hex(6), image],
            stdout=subprocess.DEVNULL, check=True, timeout=45,
        )
        subprocess.run(
            ["hdiutil", "attach", "-nobrowse", "-mountpoint", cls.mount, image],
            stdout=subprocess.DEVNULL, check=True, timeout=30,
        )
        if not cls.mount.is_mount():
            raise RuntimeError("Missing isolated APFS mount")
        cls.mount.chmod(0o700)
        info = plistlib.loads(subprocess.check_output(
            ["diskutil", "info", "-plist", cls.mount], timeout=10))
        cls.home = cls.mount / "home"
        cls.home.mkdir(mode=0o700)
        cls.profile = cls.mount / "profiles" / secrets.token_hex(32)
        cls.profile.mkdir(parents=True, mode=0o700)
        cls.env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(cls.home),
                       CFFIXED_USER_HOME=str(cls.home), TMPDIR=str(cls.home),
                       BAMBOO_BROWSER_STORAGE_DATA_ROOT=str(cls.root),
                       BAMBOO_BROWSER_PROFILE_DIR=str(cls.profile),
                       BAMBOO_BROWSER_STORAGE_VOLUME_UUID=info["VolumeUUID"])

    @classmethod
    def cleanup(cls):
        for _ in range(5):
            if not cls.mount.is_mount():
                break
            subprocess.run(["hdiutil", "detach", cls.mount], timeout=30, stdout=subprocess.DEVNULL)
            if cls.mount.is_mount():
                time.sleep(1)
        if cls.mount.is_mount():
            raise RuntimeError("Disposable image still mounted")
        shutil.rmtree(cls.root)

    def invoke(self, password, *actions, expected=65, env=None):
        command = [self.checker, *actions]
        result = subprocess.run(command, env=self.env if env is None else env, cwd=self.home,
                                input=password, capture_output=True, timeout=12)
        self.assertEqual(result.returncode, expected)
        self.assertEqual(result.stdout, b"")
        self.assertTrue(password not in result.stderr)

    def test_isolated_profile_vault(self):
        password = secrets.token_bytes(32)
        keys = self.home / "Library/Keychains"
        db = keys / "login.keychain-db"
        self.invoke(password[:-1])
        self.invoke(password, env=dict(self.env, CFFIXED_USER_HOME=str(self.mount)))
        self.assertFalse(keys.exists())
        nested = self.profile / "other"
        nested.mkdir(mode=0o700)
        self.invoke(password, env=dict(self.env, BAMBOO_BROWSER_PROFILE_DIR=str(nested)))
        profile = self.profile / "native-v1"
        profile.mkdir(parents=True, mode=0o700)
        self.invoke(password)
        self.assertFalse((self.home / "Library").exists())
        keys.mkdir(parents=True, mode=0o700)
        keys.parent.chmod(0o700)
        self.invoke(password)
        self.assertEqual(list(keys.iterdir()), [])
        profile.rmdir()
        self.invoke(password, "--supervisor", expected=0)
        profile.mkdir(mode=0o700)
        initial = db.stat()
        self.assertEqual(initial.st_mode & 0o777, 0o600)
        self.assertEqual(initial.st_nlink, 1)
        self.invoke(password, "--supervisor", expected=0)
        self.invoke(secrets.token_bytes(32))
        self.invoke(password, "--supervisor", "--lock", expected=0)
        self.invoke(secrets.token_bytes(32))
        self.invoke(password, "--supervisor", expected=0)
        self.assertEqual(db.stat().st_ino, initial.st_ino)
        self.check_account(password)
        self.check_paths(password, keys)
        self.invoke(password, "--supervisor", expected=0)

    def check_account(self, password):
        identifier = self.home / "kernel/browser-vault-id"
        original = identifier.read_bytes()
        missing = str(uuid.uuid4()).upper().encode("ascii")
        identifier.write_bytes(missing)
        self.invoke(password, "--supervisor", expected=67)
        self.assertEqual(identifier.read_bytes(), missing)
        identifier.unlink()
        saved = identifier.with_name("saved")
        saved.write_bytes(original)
        saved.chmod(0o600)
        identifier.symlink_to(saved)
        self.invoke(password, "--supervisor", expected=67)
        self.assertEqual(saved.read_bytes(), original)
        identifier.unlink()
        saved.rename(identifier)

    def check_paths(self, password, keys):
        db = keys / "login.keychain-db"
        keys.chmod(0o755)
        self.invoke(password)
        keys.chmod(0o700)
        extra = keys / "hard-link"
        os.link(db, extra)
        self.invoke(password)
        extra.unlink()
        legacy = keys / "login.keychain"
        legacy.symlink_to(db)
        self.invoke(password)
        legacy.unlink()
        backup = keys / "saved"
        db.rename(backup)
        self.invoke(password)
        self.assertFalse(db.exists())
        db.symlink_to(backup)
        self.invoke(password)
        db.unlink()
        backup.rename(db)
        saved = keys.with_name("reserved")
        keys.rename(saved)
        self.invoke(password)
        self.assertFalse(keys.exists())
        keys.symlink_to(saved)
        self.invoke(password)
        keys.unlink()
        saved.rename(keys)
        prefs = keys.parent / "Preferences"
        prefs.mkdir(mode=0o700, exist_ok=True)
        plist = prefs / "com.apple.security.plist"
        self.assertFalse(plist.exists())
        plist.symlink_to(db)
        self.invoke(password)
        plist.unlink()
        plist.write_bytes(plistlib.dumps({}))
        plist.chmod(0o644)
        os.link(plist, extra)
        self.invoke(password)
        extra.unlink()
        self.invoke(password, expected=0)


if __name__ == "__main__":
    unittest.main()
