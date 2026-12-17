#!/bin/bash
# Local test-only fixture, with an existing verified cache and assembled apps.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../../.." && pwd)
cache=$(cd "$1" && pwd)/cold.json
apps=$(cd "$2" && pwd)
scratch=$(mktemp -d /private/tmp/cef-probe.XXXXXXXX)
trap 'rm -rf "$scratch"' EXIT
slot() {
  python3 -c 'import sys,json;print(json.load(open(sys.argv[1]))["paths"][sys.argv[2]])' "$cache" "$1"
}
export PATH="$(slot node)/node:$PATH"
export PLAYWRIGHT_BROWSERS_PATH="$scratch/empty"
export BAMBOO_BROWSER_EXECUTABLE="$scratch/none/chrome-headless-shell"
export PROBE_BAMBOO="${PROBE_BAMBOO:-$root/bamboo/target/debug/bamboo}"
export PROBE_HOST_DIR="$scratch"
export CEF_TEST_EXTENSION="$here/../test/extension"
ln -s "$(slot playwright)/node_modules" "$scratch/node_modules"
cp "$root/bamboo/browser-runtime/"{host,test-host-fixture,only-smoke}.cjs "$scratch/"
if [[ "${3:-}" == stress ]]; then
  clang++ -O2 -std=c++20 "$here/../test/shutdown_load.cc" -o "$scratch/shutdown-load"
fi
for v in 1 2; do
  app="$apps/Bodhi-$v.app"
  codesign --verify --strict --deep "$app"
  if [[ "${3:-}" == stress ]]; then
    python3 -B "$here/../test/shutdown_stress.py" "$app/Contents/MacOS/bodhi" "$scratch/only-smoke.cjs" "$scratch/shutdown-load"
  elif [[ "${3:-}" == scopes ]]; then
    "$app/Contents/MacOS/bodhi" "$scratch/only-smoke.cjs"
  else
    export CEF_TEST_DRIVER="$here/../test/lotus.js"
    export BODHI_BACKEND_PORT=$((39810+v))
    if [[ "$v" == 1 ]]; then export PROBE_BROWSER_MODE=shared; else export PROBE_BROWSER_MODE=clean; fi
    "$app/Contents/MacOS/bodhi" "$here/../test/desktop.cjs"
  fi
done
