"""Assemble Bamboo for Apple Silicon. Publishing is a separate release-owner action."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import shutil
import subprocess
import tempfile
from urllib.parse import urlsplit

from assemble import checked, lock, publish, root

CHROMIUM = "https://storage.googleapis.com/chromium-browser-snapshots/Mac_Arm/1778589/chrome-mac.zip"
CHROMIUM_SHA = "5013a320b69a4e1f97d68c0b2c4a4e76a7267425bdb5a573cd308f1523bd7092"
BUNDLE = "com.bamboo.desktop"
SYSTEM_PATH = "/usr/bin:/bin:/usr/sbin:/sbin"


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for part in iter(lambda: f.read(1024 * 1024), b""):
            h.update(part)
    return h.hexdigest()


def run(*args, **kwargs):
    subprocess.run(args, check=True, timeout=kwargs.pop("timeout", 300), **kwargs)


def verify(path):
    run("codesign", "--verify", "--deep", "--strict", path)


def bundle_info(client):
    info = plistlib.loads((client/"Contents/Info.plist").read_bytes())
    resources = client/"Contents/Resources/nsh"
    app = json.loads((resources/"app.json").read_bytes())
    caps = json.loads((resources/"capabilities.json").read_bytes())
    if (app["id"] != BUNDLE or app["name"] != "Bamboo" or info["CFBundleIdentifier"] != BUNDLE
            or info.get("CFBundleExecutable") != "Bamboo"
            or caps["process"].get("env") != [] or caps["process"].get("exit") is not False
            or app["version"] != info["CFBundleShortVersionString"]
            or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", app["version"])
            or set(caps["process"]["execute"]) != {"asset:/@lotus/pdf", "asset:/@lotus/diagram",
                                                   "asset:/@bodhi/host", "asset:/@bodhi/browser-tools"}):
        raise ValueError("Expected a Bamboo desktop NSH client")
    config = resources/"assets/nsh-updater.json"
    if config.exists():
        updater = json.loads(config.read_bytes())
        if any(updater[k] != app[k] for k in ("id", "name", "version")) or not updater.get("publicKey"):
            raise ValueError("Inconsistent signed update configuration")
        if str(updater["build"]) != str(info["CFBundleVersion"]):
            raise ValueError("Update build does not match the client")
        app.update(build=updater["build"], updater={"url":updater["url"],"publicKey":updater["publicKey"]})
        if any(updater.get(name) for name in ["allowHttp","source","github","channels","packages","extensions"]):
            raise ValueError("Expected a fixed feed")
    return app


def check_engine(binary, tmp):
    # Do not bundle an older engine that silently ignores the desktop capability.
    env = dict(PATH=SYSTEM_PATH, HOME=str(tmp), TMPDIR=str(tmp))
    probe = subprocess.run([binary, "--managed-update-protocol"], timeout=60,
                           env=dict(env, BAMBOO_NATIVE_BROWSER_TOKEN="invalid"), capture_output=True)
    if probe.returncode != 2 or probe.stderr.strip() != b"invalid native browser configuration":
        raise ValueError("The engine does not implement managed native browser startup")
    text = subprocess.check_output([binary,"--version"], env=env, text=True,timeout=15).strip()
    version = re.fullmatch(r"(?:[Bb]amboo(?:-agent)? )?([0-9]+\.[0-9]+\.[0-9]+)", text)
    if not version:
        raise ValueError("Unexpected engine version")
    return version[1]


def sign(path, identity, entitlements=None, *, identifier=None):
    flags = ["--options","runtime","--timestamp"] if identity != "-" else []
    if identifier:
        flags.extend(["--identifier",identifier])
    if entitlements is not None:
        flags.extend(["--entitlements",entitlements])
    run("codesign","--force","--sign",identity,*flags,path)


def sign_browser(app, identity, tmp):
    # Sign inside out, including standalone executables inside the framework.
    framework = app/"Contents/Frameworks/Chromium Framework.framework"
    version = framework/"Versions/162.0.8228.0"
    helpers = version/"Helpers"
    jit = tmp/"jit.plist"
    jit.write_bytes(plistlib.dumps({"com.apple.security.cs.allow-jit": True}))
    for path in [*sorted((version/"Libraries").glob("*.dylib")), helpers/"chrome_crashpad_handler",
                 helpers/"app_mode_loader", helpers/"web_app_shortcut_copier"]:
        sign(path,identity)
    for path in sorted(helpers.glob("*.app")):
        sign(path,identity,jit if "Renderer" in path.name else None)
    sign(framework,identity)
    sign(app,identity,jit)
    verify(app)


def copy_browser(zipped, app, identity, tmp):
    checked(zipped, CHROMIUM_SHA)
    run("ditto","-x","-k",zipped,tmp/"vendor")
    chromium = app/"Contents/Frameworks/Chromium.app"
    chromium.parent.mkdir(exist_ok=True)
    run("ditto",tmp/"vendor/chrome-mac/Chromium.app",chromium)
    sign_browser(chromium, identity, tmp)
    shutil.copy2(root/"chromium/LICENSE.txt",app/"Contents/Resources/Chromium-LICENSE.txt")
    return chromium/"Contents/MacOS/Chromium"


def compile_swift(output, sources, identity, *opts):
    run("swiftc","-O","-warnings-as-errors",*opts,*sources,"-o",output)
    # A build-specific Mach-O identifier would break keychain access on upgrade.
    role = {"host":"supervisor","browser-host":"browser-host","browser-tools":"browser-tools"}[output.name]
    sign(output,identity,identifier="com.bamboo.desktop."+role)
    verify(output)


def assemble(client, engine, source_hash, zipped, output, identity="-", *, handoff_pair=""):
    if handoff_pair and (identity != "-" or not re.fullmatch("[0-9a-f]{64}", handoff_pair)):
        raise ValueError("Expected an independently verified preview release pair digest")
    verify(client)
    info = bundle_info(client)
    if identity != "-":
        production_feed(info)
    checked(engine,source_hash)
    for exe in (engine,client/"Contents/MacOS/Bamboo"):
        run("lipo","-verify_arch","arm64",exe)
    with tempfile.TemporaryDirectory(dir=output.parent) as directory:
        tmp = Path(directory)
        app = tmp/"Bamboo.app"
        run("ditto",client,app)
        chromium = copy_browser(zipped,app,identity,tmp)
        assets = app/"Contents/Resources/nsh/assets"
        tools = assets/"@bodhi"
        tools.mkdir()
        for file in ("pdf","diagram"):
            sign(assets/"@lotus"/file,identity)
        staged = tools/"bamboo"
        shutil.copyfile(engine,staged)
        checked(staged,source_hash)
        staged.chmod(0o755)
        run("strip","-S","-x",staged)
        sign(staged,identity)
        verify(staged)
        version = check_engine(staged,tmp)
        shared = root/"browser-tools"
        compile_swift(tools/"browser-tools",sorted(shared.glob("*.swift")),identity)
        sources = [*sorted((root/"browser-host").glob("*.swift")),shared/"Policy.swift",shared/"ExtensionStore.swift"]
        compile_swift(tools/"browser-host",sources,identity)
        hashes = dict(sha256=digest(staged),host=digest(tools/"browser-host"),
                      tools=digest(tools/"browser-tools"),chromium=digest(chromium))
        pins = tmp/"Pinned.swift"
        pins.write_text("enum Sidecar {\n"+"".join(f'static let {k} = "{v}"\n'
                        for k,v in dict(hashes,version=version,inputSha256=source_hash,
                                        handoffPair=handoff_pair).items())+"}\n")
        supervisor = [root/"main.swift",root/"VaultChannel.swift",root/"VaultSecret.swift",
                      root/"browser-host/VaultClient.swift",*sorted((root/"handoff").glob("*.swift")),pins]
        compile_swift(tools/"host",supervisor,identity,"-D","BAMBOO_NATIVE")
        receipt = dict(client=info,engineVersion=version,engineInputSha256=source_hash,
                       engineArtifacts=hashes,chromiumSource=CHROMIUM,chromiumArchiveSha256=CHROMIUM_SHA)
        if handoff_pair:
            receipt["handoffPairSha256"] = handoff_pair
        (app/"Contents/Resources/desktop.json").write_text(json.dumps(receipt,sort_keys=True,indent=2)+"\n")
        sign(app,identity)
        verify(app)
        for file in (staged,tools/"browser-host",tools/"browser-tools",tools/"host",chromium,
                     assets/"@lotus/pdf",assets/"@lotus/diagram",app/"Contents/MacOS/Bamboo"):
            deps = subprocess.check_output(["otool","-L",file],text=True)
            if re.search(r"(?:WebKit\.framework|libnode\.|Electron\.framework)",deps):
                raise ValueError("Unexpected web shell dependency")
        publish(app,output)


def https(url):
    p = urlsplit(url)
    if (not p.hostname or p.scheme != "https" or p.username is not None or p.port == 0
            or p.fragment or p.query or re.search(r"[\s\\#]",url)):
        raise ValueError("Use a fixed public HTTPS address")


def production_feed(app):
    if not app.get("updater"):
        raise ValueError("A release requires a signed NSH feed")
    url = app["updater"]["url"]
    https(url)
    if not url.endswith("/latest.json"):
        raise ValueError("Expected an NSH latest.json URL")


def notarize(app, profile, tmp):
    archive = tmp/"submission.zip"
    run("ditto","-c","-k","--keepParent",app,archive)
    run("xcrun","notarytool","submit",archive,"--keychain-profile",profile,"--wait","--timeout","25m",timeout=1600)
    run("xcrun","stapler","staple",app)
    run("xcrun","stapler","validate",app)
    verify(app)
    run("spctl","--assess","--type","execute",app)


def archive(app, directory, key, base, nsh):
    """Every installer and update byte comes from the final app, after stapling."""
    verify(app)
    info = bundle_info(app)
    filename = "Bamboo-"+info["version"]+"-macos-aarch64.tar.gz"
    target = directory/filename
    run("/usr/bin/tar","-czf",target,"-C",app.parent,app.name,
        env=dict(os.environ,COPYFILE_DISABLE="1"),timeout=600)
    (directory/(filename+".sha256")).write_text(f"{digest(target)}  {filename}\n")
    if key:
        if key.is_symlink() or not key.is_file() or key.stat().st_mode & 0o077:
            raise ValueError("Expected a private local signing key")
        with tempfile.TemporaryDirectory(dir=directory) as tmp:
            (Path(tmp)/"nsh.json").write_text(json.dumps(info))
            run(nsh,"update-manifest","--entry",Path(tmp)/"nsh.json","--key",key,"--base-url",base,"--out",directory,target)
        record = json.loads((directory/"latest.json").read_bytes())
        entry = record["platforms"]["macos-aarch64"]
        if (record["version"] != info["version"] or entry["sha256"] != digest(target)
                or entry["size"] != target.stat().st_size or not (directory/"latest.json.sig").stat().st_size):
            raise ValueError("Signed manifest does not identify the assembled archive")


def admitted_engine(manifest, engine, source_hash):
    # A command-line checksum binds a development input only. Releases also
    # need the original, published, repository-locked producer manifest.
    if not manifest or manifest.name != lock["manifestAssetName"]:
        raise ValueError("A desktop release requires the locked Bamboo manifest")
    data = json.loads(checked(manifest,lock["manifestSha256"]).read_bytes())
    if any(data[name] != lock[name] for name in ("sourceRevision","version")):
        raise ValueError("Unrecognized Bamboo producer")
    artifact, = (a for a in data["artifacts"] if a["target"] == "aarch64-apple-darwin")
    if (artifact["format"] != "raw" or artifact["assetName"] != "bamboo-aarch64-apple-darwin"
            or artifact["sha256"] != source_hash):
        raise ValueError("Unrecognized Bamboo release artifact")
    checked(engine,artifact["sha256"],artifact["sizeBytes"])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output",type=Path,help="New directory for the complete application and archive")
    p.add_argument("--client",type=Path,required=True)
    p.add_argument("--engine",type=Path,required=True)
    p.add_argument("--engine-sha256",required=True)
    p.add_argument("--engine-manifest",type=Path)
    p.add_argument("--handoff-pair-sha256", help="Preview-only digest from reviewed Bamboo and Lotus releases")
    p.add_argument("--chromium",type=Path,required=True,help=CHROMIUM)
    p.add_argument("--nsh",default="nsh")
    p.add_argument("--release",action="store_true")
    p.add_argument("--identity")
    p.add_argument("--notary-profile")
    p.add_argument("--key",type=Path)
    p.add_argument("--base-url")
    opts = p.parse_args()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        p.error("Build on an Apple Silicon Mac")
    if opts.output.is_symlink() or opts.output.exists():
        p.error("Choose a new output directory")
    if opts.handoff_pair_sha256 is not None and (
            opts.release or not re.fullmatch("[0-9a-f]{64}", opts.handoff_pair_sha256)):
        p.error("The preview handoff pair requires a lowercase SHA-256 and cannot be used for publication")
    if opts.release:
        if not all([opts.identity,opts.notary_profile,opts.key,opts.base_url]):
            p.error("Production requires Developer ID, notary profile, signed feed key and immutable asset URL")
        if not opts.identity.startswith("Developer ID Application: "):
            p.error("Use the full Developer ID Application identity")
        https(opts.base_url)
        admitted_engine(opts.engine_manifest,opts.engine,opts.engine_sha256)
    elif opts.identity or opts.notary_profile or opts.key or opts.base_url or opts.engine_manifest:
        p.error("Signing and publication parameters require --release")
    destination = opts.output.absolute()
    with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
        stage = Path(tmp)/"complete"
        stage.mkdir()
        app = stage/"Bamboo.app"
        assemble(opts.client.resolve(),opts.engine.absolute(),opts.engine_sha256,
                 opts.chromium.absolute(),app,opts.identity or "-",handoff_pair=opts.handoff_pair_sha256 or "")
        if opts.release:
            notarize(app,opts.notary_profile,Path(tmp))
        archive(app,stage,opts.key,opts.base_url,opts.nsh)
        publish(stage,destination)


if __name__ == "__main__":
    main()
