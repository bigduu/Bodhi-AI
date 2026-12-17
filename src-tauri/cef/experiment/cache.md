# CEF component transfer probe

Run on macOS arm64 with Python 3.9 or later from the workspace containing the previous debug ZIP and both source trees. Supply a freshly generated temporary directory. The publisher reads only the three selected components. The CEF archive contains the framework, helper bundles and credits. Node and Playwright are separate, and the Host script is supplied by the Bamboo checkout. The experiment omits chrome-headless-shell entirely.

```sh
d=$(mktemp -d /private/tmp/cef-cache.XXXXXXXX)
p=single/bodhi/src-tauri/cef/experiment
python3 -B "$p/cache_publish.py" Bodhi-CEF-arm64-debug.zip "$d/feed"
python3 -B "$p/cache_probe.py" "$d"
python3 -B "$p/cache_replay.py" "$d" bamboo/browser-runtime/host.cjs single/bamboo/browser-runtime/host.cjs bodhi/src-tauri/browser-runtime
```

The three runtime components are extracted into distinct SHA-256 slots under the temporary cache. The integrity inventory includes each file's bytes and mode. The replayer mutates only a disposable second copy. It checks package selection across different Host hashes by invoking the downloaded Node executable on each script with `--check`, verifies Playwright imports, checks reuse when the server is offline, verifies import of compatible legacy components, repairs a changed file and rejects a same-length archive with a wrong hash.

| Component | ZIP payload, bytes | Installed files, bytes |
| --- | ---: | ---: |
| CEF, helpers, notices | 147782965 | 350172824 |
| Node | 38621985 | 121575641 |
| Playwright | 3110466 | 13396318 |
| Total | 189515416 | 485144783 |

In this run the verified legacy Node and Playwright import reduced the one-time download to CEF alone. The warm runtime required zero archive requests after changing the Host. Damaging one byte of Playwright caused only its own archive to transfer again. These measurements exclude the small trusted metadata, Host source, transient extraction space and user profile.

The server listens only on loopback and the trusted manifest is local. Integration with released catalogs, production identity verification, update rollback, concurrent writers, partial network transfer resume and automatic retirement of old runtime slots are outside this probe. Do not use this experimental downloader on untrusted inputs. No release or installed profile is modified.

## Rebuild and run a local split bundle

The desktop fixture requires the matching CEF SDK and wrapper objects from prepare.sh, a built sibling lotus-next/dist and the matching sibling bamboo/target/debug/bamboo. Use the same temporary cache and workspace as above. Use a fresh staging directory on the same APFS volume. Do not point these scripts at an installed application.

```sh
set -eu
stage=$(mktemp -d /private/tmp/cef-stage.XXXXXXXX)
mkdir -p "$stage/only.app/Contents/MacOS" "$stage/split"
(
  cd single/bodhi
  export CARGO_TARGET_DIR="$stage/target" BODHI_NATIVE_CEF=1 BODHI_CEF_FIXTURE=1 CARGO_PROFILE_DEV_DEBUG=0
  export TAURI_CONFIG="$(cat src-tauri/tauri.thin.conf.json)"
  cargo build --features thin-shell --example cef_desktop --locked
  cp "$CARGO_TARGET_DIR/debug/examples/cef_desktop" "$stage/only.app/Contents/MacOS/bodhi"
  sed -n '/^<?xml/p' src-tauri/cef/smoke.sh > "$stage/only.app/Contents/Info.plist"
)
python3 -B "$p/assembly.py" "$stage/only.app" "$d" "$stage/split"
bash "$p/desktop.sh" "$d" "$stage/split" scopes
bash "$p/desktop.sh" "$d" "$stage/split"
```

The two publisher simulations vary CFBundleVersion. In each, sign the complete app with an ad hoc identity, split away the cached files, then assemble a fresh app from the shell plus APFS clones. The consumer checks the complete file inventory and the original signature. The helper sandbox blocked loading the framework from an external directory during the separate direct-load trial. Run the desktop tests sequentially with ports 39811 and 39812 free. Check both the assertions and the parent exit codes. We observed occasional shutdown watchdog exits and input timeouts under concurrent load. The fixture uses synthetic credentials, a mock keychain and a visibility override for the Lotus driver when the screen is locked. No production distribution changes are made here.
