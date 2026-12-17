#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
if [[ ! -f cef/include/cef_app.h ]]; then bash fetch.sh; fi
cmake -S cef -B obj -G 'Unix Makefiles' -DPROJECT_ARCH=arm64 -DCMAKE_BUILD_TYPE=Release
cmake --build obj -j 4
flags=(-Icef -fblocks -std=c++20 -fno-rtti -fno-exceptions -DCEF_USE_SANDBOX -DNDEBUG -mmacosx-version-min=13.5)
clang++ helper.cc "${flags[@]}" -framework Cocoa obj/libcef_dll_wrapper/libcef_dll_wrapper.a -o obj/helper
mkdir -p Frameworks
if [[ ! -d "Frameworks/Chromium Embedded Framework.framework" ]];then
  cp -R cef/Release/*.framework Frameworks/
fi
for t in '' ' (Renderer)' ' (GPU)' ' (Plugin)' ' (Alerts)';do
 n="bodhi Helper$t";d="Frameworks/$n.app/Contents"
 mkdir -p "$d/MacOS"
 cp obj/helper "$d/MacOS/new"
 mv -f "$d/MacOS/new" "$d/MacOS/$n"
 suffix=$(echo "$t"|tr -cd A-Za-z)
 cat > "$d/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.bodhi.app.helper$suffix</string>
<key>CFBundleName</key><string>$n</string>
<key>CFBundleExecutable</key><string>$n</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
done
