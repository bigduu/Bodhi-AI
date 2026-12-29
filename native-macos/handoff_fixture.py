"""Disposable public-component fixtures. Never use a personal profile as test input."""
import json
import shutil

from handoff_pin import asset, digest


TARGET = "aarch64-apple-darwin"
CHROME = "chromium/chrome-headless-shell-mac-arm64/chrome-headless-shell"
TOOLS = {"node/node", CHROME}
SLOT = "browser-" + digest(b"published runtime archive")
OLD_SLOT = "browser-" + digest(b"previous runtime archive")
LOTUS = "lotus-npm-" + digest(b"published npm archive")


def synthetic_pair(root, version, engine):
    def put(path, data, executable=False):
        if root:
            file = root / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(data)
            file.chmod(0o700 if executable else 0o600)

    files = {"host.cjs": b"host", "package-lock.json": b"lock", "node/node": b"node",
             CHROME: b"browser", "node_modules/example/test": b"hidden in inventory"}
    for name, data in files.items():
        put(SLOT + "/" + name, data, name in TOOLS)
    inventory = "".join(f"{name}\0{digest(data)}\n" for name, data in sorted(files.items()))
    revision = "2" * 40
    receipt = json.dumps(dict(schemaVersion=1, target=TARGET, sourceRevision=revision,
                               hostSha256=digest(files["host.cjs"]), packageLockSha256=digest(files["package-lock.json"]),
                               filesSha256=digest(inventory.encode()))).encode()
    put(SLOT + "/receipt.json", receipt)
    runtime = dict(assetName=f"bamboo-browser-runtime-v1-{TARGET}.tar.gz",
                   archive=asset(b"published runtime archive"), receiptSha256=digest(receipt))
    artifact = dict(target=TARGET, assetName=f"bamboo-{TARGET}", executable=asset(engine), browserRuntime=runtime)
    bamboo = dict(version=version, sourceRevision=revision, manifest=asset(b"sidecar"),
                  browserHost=asset(b"host"), artifacts=[artifact])
    resources = []
    for name, data in [("index.html", b"home"), ("assets/main.js", b"javascript")]:
        put(LOTUS + "/dist/" + name, data)
        resources.append(dict(path=name, size=len(data), sha256=digest(data)))
    resource_hash = digest("".join(f"{r['path']}\0{r['size']}\0{r['sha256']}\n" for r in resources).encode())
    manifest = json.dumps(dict(schemaVersion=1, packageName="@bigduu/lotus-next", packageVersion="2026.12.39",
                               sourceRevision=revision, sourceDirty=False, entrypoint="index.html",
                               resourcesSha256=resource_hash, resources=resources)).encode()
    put(LOTUS + "/dist/lotus-next-manifest.json", manifest)
    lotus = dict(version="2026.12.39", sourceRevision=revision, tarball=asset(b"published npm archive"),
                 manifestSha256=digest(manifest), resourcesSha256=resource_hash)
    active = dict(sequence=10, bootstrap=False, producerRelease=True, accepts=[], bamboo=bamboo, lotus=lotus,
                  changes=dict(bamboo=["NOT-PORTABLE"], lotus=[]))
    journal = dict(active=active, trial=None, queued=None, history=[{"error": "NOT-PORTABLE"}],
                   lastCheck="NOT-PORTABLE")
    put("components-v1.json", json.dumps(journal).encode())
    put("component-download-settings-v1.json", b"NOT-PORTABLE")
    return active


def stage_public_components(root, kernel):
    # A dedicated public-only fixture may contain both a current receipt and a
    # prior browser slot. Copy only this test input, never app or browser state.
    if not root or root.is_symlink() or ".bamboo" in root.resolve().parts:
        raise ValueError("Supply a dedicated, public-only --components directory")
    names = ("components-v1.json", "component-check-policy-v2.json")
    for entry in root.iterdir():
        if entry.name not in names and not entry.name.startswith(("browser-", "bamboo-", "lotus-npm-")):
            raise ValueError("Use an isolated public fixture without profile state")
        if entry.is_symlink():
            raise ValueError("Only plain public fixture entries are allowed")
        if entry.name == "components-v1.json" or entry.name.startswith("browser-receipt-"):
            shutil.copyfile(entry, kernel / entry.name)
        elif entry.name.startswith(("browser-", "lotus-npm-")):
            shutil.copytree(entry, kernel / entry.name, symlinks=True)
