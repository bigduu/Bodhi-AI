"""Stage a native macOS development bundle. Does not modify any installed app or release channel."""
import argparse
import ctypes
import os
import hashlib
import json
from pathlib import Path
import platform
import plistlib
import subprocess
import tempfile

root = Path(__file__).resolve().parent
lock = json.loads((root.parent / "scripts/bamboo-sidecar-lock.json").read_text())


def checked(path, sha256, size=None):
    if path.is_symlink() or not path.is_file() or (size is not None and path.stat().st_size != size):
        raise ValueError(f"Expected regular artifact of the pinned size: {path.name}")
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(block)
    if digest.hexdigest() != sha256:
        raise ValueError(f"Digest mismatch for {path.name}")
    return path


def run(*args):
    subprocess.run(args, check=True, timeout=120)


def publish(bundle, output):
    """Move a verified bundle on the same volume without replacing a concurrent build."""
    rename = ctypes.CDLL(None, use_errno=True).renamex_np
    rename.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint]
    rename.restype = ctypes.c_int
    if rename(os.fsencode(bundle), os.fsencode(output), 0x00000004):  # Darwin RENAME_EXCL
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), output)


def build(client, assets, output):
    if output.is_symlink() or output.exists() or output.suffix != ".app":
        raise ValueError("Choose a new .app destination")
    run("codesign", "--verify", "--deep", "--strict", client)
    with (client / "Contents/Info.plist").open("rb") as f:
        if plistlib.load(f)["CFBundleIdentifier"] != "com.bamboo.bodhi.native":
            raise ValueError("Expected a managed NSH input")
    manifest = checked(assets / lock["manifestAssetName"], lock["manifestSha256"])
    published = json.loads(manifest.read_text())
    if any(published[field] != lock[field] for field in ("sourceRevision", "version")):
        raise ValueError("Source identity mismatch")
    target = {"arm64": "aarch64", "x86_64": "x86_64"}[platform.machine()] + "-apple-darwin"
    artifact, = (a for a in published["artifacts"] if a["target"] == target)
    if artifact["assetName"] != "bamboo-" + target or artifact["format"] != "raw":
        raise ValueError("Unexpected sidecar format")
    engine = checked(assets / artifact["assetName"], artifact["sha256"], artifact["sizeBytes"])
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        staging = Path(tmp) / "Bodhi Native.app"
        run("ditto", client, staging)
        dest = staging / "Contents/Resources/nsh/assets/@bodhi"
        dest.mkdir(parents=True)
        pinned = Path(tmp) / "Pinned.swift"
        pinned.write_text('enum Sidecar { static let version = "' + published["version"] +
                          '"\nstatic let sha256 = "' + artifact["sha256"] + '" }\n')
        run("swiftc", "-O", root / "main.swift", pinned, "-o", dest / "host")
        run("codesign", "--force", "--sign", "-", dest / "host")
        run("ditto", engine, dest / "bamboo")
        (dest / "bamboo").chmod(0o755)
        run("codesign", "--force", "--sign", "-", staging)
        run("codesign", "--verify", "--deep", "--strict", staging)
        checked(dest / "bamboo", artifact["sha256"], artifact["sizeBytes"])
        publish(staging, output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=Path)
    parser.add_argument("assets", type=Path, help="Offline published sidecar manifest and engine directory")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    build(args.client.resolve(), args.assets.resolve(), args.output.absolute())
