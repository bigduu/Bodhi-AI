#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export BODHI_NATIVE_CEF=1 BODHI_CEF_FIXTURE=1 CARGO_PROFILE_DEV_DEBUG=0
export TAURI_CONFIG="$(cat src-tauri/tauri.thin.conf.json)"
# Keep the network service helper in sync with the browser bridge.
bash src-tauri/cef/prepare.sh
cargo build --features thin-shell --example cef_desktop --locked
scratch=$(mktemp -d /private/tmp/bodhi-cef-smoke.XXXXXXXX)
trap 'rm -rf "$scratch"' EXIT
dir="$scratch/cef-fixture.app/Contents"
mkdir -p "$dir/MacOS"
if [[ ! -d "$dir/Frameworks" ]];then cp -RX src-tauri/cef/Frameworks "$dir/";fi
cp "${CARGO_TARGET_DIR:-target}/debug/examples/cef_desktop" "$dir/MacOS/new"
mv -f "$dir/MacOS/new" "$dir/MacOS/bodhi"
cat > "$dir/Info.plist" <<PLIST
<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>bodhi</string><key>CFBundleName</key><string>Bodhi CEF test</string><key>CFBundleIdentifier</key><string>local.bodhi.cef.fixture</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleVersion</key><string>1</string><key>NSHighResolutionCapable</key><true/></dict></plist>
PLIST
if [[ $# -eq 0 ]]; then
  export CEF_TEST_DRIVER="$PWD/src-tauri/cef/test/lotus.js"
  export CEF_TEST_EXTENSION="$PWD/src-tauri/cef/test/extension"
  export BODHI_BACKEND_PORT="${BODHI_BACKEND_PORT:-38765}"
  set -- "$PWD/src-tauri/cef/test/desktop.cjs"
fi
"$dir/MacOS/bodhi" "$@"
