"""Derive a preview pair pin from independently verified public npm archives, never from a profile."""
import argparse
import hashlib
import json
from pathlib import Path
import tarfile


def digest(data):
    return hashlib.sha256(data).hexdigest()


def asset(data):
    return dict(sha256=digest(data), sizeBytes=len(data))


def member(archive, name):
    entry, = [m for m in archive if m.name == "package/" + name]
    if not entry.isfile() or not 0 < entry.size <= 1024 * 1024:
        raise ValueError("Expected one regular publisher manifest")
    return archive.extractfile(entry).read()


def releases(launcher, frontend):
    # Read publisher metadata only. Do not extract, import or run either package.
    with tarfile.open(launcher, "r:gz") as package:
        manifest = member(package, "bamboo-sidecars-v3.json")
        runtime = json.loads(member(package, "bamboo-desktop-browser-runtimes-v1.json"))
    bamboo = json.loads(manifest)
    if (bamboo["schemaVersion"] != 3 or runtime["bambooManifestSha256"] != digest(manifest)
            or any(bamboo[k] != runtime[k] for k in ("version", "sourceRevision"))):
        raise ValueError("Inconsistent Bamboo release manifests")

    def binary(binary):
        return dict(sha256=binary["sha256"], sizeBytes=binary["sizeBytes"])

    artifacts = []
    if len(bamboo["artifacts"]) != len(runtime["artifacts"]):
        raise ValueError("Inconsistent Bamboo inventory")
    for native, browser in zip(bamboo["artifacts"], runtime["artifacts"]):
        if native["target"] != browser["target"] or native["format"] != "raw":
            raise ValueError("Inconsistent Bamboo targets")
        artifacts.append(dict(target=native["target"], assetName=native["assetName"],
                              executable=binary(native), browserRuntime=dict(assetName=browser["assetName"],
                              archive=binary(browser["archive"]), receiptSha256=browser["receiptSha256"])))
    engine = dict(version=bamboo["version"], sourceRevision=bamboo["sourceRevision"],
                  manifest=asset(manifest), browserHost=binary(bamboo["browserHost"]), artifacts=artifacts)
    if not 0 < frontend.stat().st_size <= 32 * 1024 * 1024:
        raise ValueError("Expected a Lotus npm archive")
    with tarfile.open(frontend, "r:gz") as package:
        data = member(package, "dist/lotus-next-manifest.json")
    lotus = json.loads(data)
    if (lotus["packageName"] != "@bigduu/lotus-next" or lotus["schemaVersion"] != 1
            or lotus["entrypoint"] != "index.html" or lotus["sourceDirty"] is not False):
        raise ValueError("Expected a published Lotus manifest")
    return dict(bamboo=engine, lotus=dict(version=lotus["packageVersion"], sourceRevision=lotus["sourceRevision"],
                manifestSha256=digest(data), resourcesSha256=lotus["resourcesSha256"], tarball=asset(frontend.read_bytes())))


def pair_pin(pair):
    payload = {key: pair[key] for key in ("bamboo", "lotus")}
    return digest(json.dumps(payload, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bamboo", type=Path, help="Verified @bigduu/bamboo-agent launcher .tgz")
    parser.add_argument("lotus", type=Path, help="Verified @bigduu/lotus-next .tgz")
    args = parser.parse_args()
    print(pair_pin(releases(args.bamboo, args.lotus)))
