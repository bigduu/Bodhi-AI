# Bamboo desktop on Apple Silicon

This preview puts Lotus Kit, NSH AppKit, an API-only Bamboo process, native file
pickers and a dedicated Chromium in `Bamboo.app`. The interface runs without a
Node executable, WebView or web distribution. NSH runs the compiled application
bundle. Chromium is an out-of-process browser for the active chat. The client
uses the engine's authenticated page identity and frame protocol for that page.
The older Bodhi and standalone packages keep their own identities and data.

## Local assembly

Use trusted checkouts of Lotus Next and Bamboo-agent with the managed browser
changes, NSH 0.10.1 with its matching Mac runtime, Rust and the Xcode tools.
The following commands use separate new output paths. Build the local engine
in its own repository.

```sh
BAMBOO_FRONTEND_BUILD_MODE=api-only cargo build --locked -p bamboo-agent --bin bamboo
```

Build the desktop input from Lotus Next. For the prebuilt NSH runner, set
`NSH_RUNTIME` to the directory containing `macos/nsh-macos-app`.

```sh
python3 native/package-macos.py --bamboo --version 2026.12.1 --build 1 /tmp/BambooClient.app
```

From this directory, fetch the original [Chromium snapshot](https://storage.googleapis.com/chromium-browser-snapshots/Mac_Arm/1778589/chrome-mac.zip).
Pass the expected SHA-256 of your trusted local engine. The assembler checks
the pinned browser archive before extraction and rejects engines that ignore
the private browser configuration. It stages a separate application and
archive without modifying the installed app.

```sh
python3 desktop.py --client /tmp/BambooClient.app --chromium /tmp/chrome-mac.zip \
  --engine "$ENGINE" --engine-sha256 "$EXPECTED_ENGINE_SHA256" /tmp/BambooPreview
```

The preview uses an ad hoc signature and a development snapshot of Chromium.
Use disposable test accounts. The desktop has its own data under
`~/Library/Application Support/com.bamboo.desktop`. It does not copy existing
accounts, conversations or extensions. Keep the previous app and its data.

## Profile and controls

The supervisor pins sibling executables and reserves 127.0.0.1 port 49562.
Bamboo creates the fixed APFS volume and owns writer admission and shutdown.
The browser has a dedicated profile and a private debugging pipe. No debugging
port is opened. Shared tabs use one account and clean chats use transient browser
contexts. A shared login can affect all chats using the account. The application
never reads a system browser's profile or keychain database.

On a shared HTTPS page or a loopback test fixture, use Browser tools to choose
a host-only cookie JSON export or review a trusted unpacked Manifest V3 folder.
The native helper shows the host, grants and confirmation. It rechecks the active
session, tab, page revision and URL through a private local socket. Cancelling
leaves the profile alone. The helper never returns cookie bytes to Lotus. Reload
the page after import. Close all browser sessions and reopen the browser to
apply changes to extensions. Cross-site exports, clean conversations, remote
connections and extensions with broad permissions are rejected.

The host supports bounded downloads from verified direct HTTP(S) links.
Unverified script-created downloads are declined. Page evaluation requires the
engine's dedicated root authorization, a matching URL and a current document.
If process exit cannot be confirmed, preserve the original profile for recovery.
Do not clear launch markers manually.

## Validation

Run these from this directory. The full browser test creates a temporary APFS
image, serves a loopback fixture and verifies rejection paths, tab identity,
input, dialogs, clean isolation, extension loading and removal across restarts,
and the physical close receipt. It never selects files in a personal profile.

```sh
python3 -B -m unittest test_assembly.InputTests test_desktop
python3 -B browser-tools/tests/test_browser_tools.py
swiftc -warnings-as-errors -typecheck browser-host/*.swift browser-tools/ExtensionStore.swift browser-tools/Policy.swift
python3 -B test_browser_host.py "$APP/Contents/Resources/nsh/assets/@bodhi/browser-host" \
  "$APP/Contents/Frameworks/Chromium.app/Contents/MacOS/Chromium"
```

## Release candidate assembly

The developer preview has no default update endpoint. For an accepted release,
build the client with a fixed HTTPS `--update-url` ending in `/latest.json`
and the matching NSH `--update-public-key`. Keep the private key offline.
Use a dedicated key for this product and increase the three-part version for
every upgrade. NSH compares versions, so a build-number change alone will
not offer an upgrade.

`desktop.py --release` additionally needs the original `--engine-manifest`
matching the repository's sidecar lock, the full Developer ID Application
`--identity`, a configured `--notary-profile`, an owner-only NSH `--key` and
an immutable HTTPS `--base-url` for the archive. The old locked engine lacks
the native handshake. A new accepted upstream release and lock are needed
before enabling this path. The assembler signs nested code first, notarizes
and staples the final application, checks Gatekeeper and signs the manifest
against the complete archive. Preserve the supplied app, archive, checksum,
`latest.json` and `latest.json.sig` together. The intermediate NSH package
does not contain the managed engine.

Assembly does not publish. The [release policy](../docs/releasing.md) still
governs frozen source, asset retention, admission and publication. The current
five-target Bodhi release controller and existing update channel are unchanged.
Before production, verify the picker and Keychain prompts on an unlocked Mac,
test the actual download and restart on an installed signed copy, and verify
the served manifest, signature and immutable archive from the released channel.
