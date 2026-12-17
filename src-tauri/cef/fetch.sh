#!/bin/bash
set -eu
file='cef_binary_156.0.35+gee5e2fa+chromium-156.0.8078.149_macosarm64_minimal.tar.xz'
curl -fLsS --retry 2 --max-time 180 "https://cef-builds.spotifycdn.com/${file//+/%2B}" -o cef.tar.xz
echo "0e5581353f2afa0dcc514a11e64a69e3b168da04d5e85d92b8c820b69847d6fd  cef.tar.xz" | shasum -a 256 -c -
mkdir -p cef
tar xf cef.tar.xz -C cef --strip-components=1
