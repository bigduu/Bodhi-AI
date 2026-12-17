# Native CEF browser on Apple Silicon

The desktop window keeps Lotus in WKWebView. An AppKit sibling hosts the selected CEF child directly. The shared browser Host creates a view for each tab over a private authenticated Unix socket and connects Playwright to that view. There is no listening CDP port. The two Lotus commands let the main loopback window position a page and request a user-mediated profile operation. File selection and confirmation happen in Bodhi. A lost presentation lease hides the view.

## Build and verify

Use matching local Bamboo and Lotus Next checkouts next to Bodhi. Use a local filesystem outside iCloud Drive for the target directory. Synced Finder metadata can prevent code signing. The Apple Silicon build requires Xcode tools, CMake, curl, tar, shasum, Rust and Node. The wrapper prepares the pinned CEF 156 SDK, builds its helper apps and signs the nested code. Its license and credits ship under Contents/Resources/CEF. The SDK, wrappers and prepared Frameworks directory are generated locally.

From the Bodhi checkout, after installing Lotus dependencies, run the following for a local build.

```sh
npm ci
export APPLE_SIGNING_IDENTITY=-
export BAMBOO_SIDECAR_SOURCE=local
export LOTUS_SOURCE=local
npm run tauri:build -- --debug --bundles app
```

Set BODHI_SIDECAR_FRONTEND=1 to run the debug app with its verified frontend. Use a separate BAMBOO_DATA_DIR and BODHI_BACKEND_PORT for an isolated preview. Normal account storage needs an unlocked login keychain. Only ad hoc signing uses cef/adhoc.plist. Developer ID builds must sign the framework, helpers and enclosing application with the same identity.

The following checks use debug-only temporary profiles and synthetic test data.

```sh
bash src-tauri/cef/smoke.sh "$PWD/../bamboo/browser-runtime/cef-smoke.cjs"
bash src-tauri/cef/smoke.sh
```

The first command tests selector actions against the Bamboo Host. The second requires the staged local executable, runtime and Lotus dist from the debug build. It drives the Lotus workbench in a Tauri test window, sends AppKit events, checks the current tab through Bamboo HTTP, imports a test HttpOnly cookie, checks MV3 messaging and closes a second tab. The test reports if the display is locked and visibility was simulated. A debug fixture uses a mock keychain and a local server, and bypasses the interactive file picker. Verify the native picker, keychain consent, display scaling and focus on an unlocked Mac before distribution.

## Scope

* The CEF profile is stored on the authenticated 384 MiB APFS account volume. Profile admission verifies the account identity, capacity and reset lock. Existing preview data is left untouched. Clean sessions use separate in-memory contexts. The extension registry stays under .bodhi-kernel/BodhiCEF. Remote viewers can request a bounded frame lease.
* The account menu accepts a JSON array of at most 180 unexpired host-only cookies for the current HTTPS host, up to 512 KiB. Loopback HTTP is permitted for local tests. Entries require name, value and either the exact domain or an origin-matching URL. Domain-wide cookies and mixed-site files are rejected. Example for a local test page follows.
* The tools menu manages up to 16 reviewed unpacked MV3 extensions, with explicit HTTP(S) sites, JS/CSS content scripts, a service worker, storage and alarms. Restart Bodhi to apply changes. There is no Web Store, extension popup UI or automatic update path.
* The signed desktop supplies the native Host, Node and Playwright. A compatible Bamboo executable must advertise protocol 1. A failed attachment cannot fall back to Headless Chromium.
* A user-initiated HTTP(S) popup opens as a managed tab in the same session. Reissued navigations do not preserve POST data or a script opener. Unsolicited windows and unsupported schemes stay blocked.
* Visible AppKit clicks can save HTTP(S) downloads via a native confirmation sheet. Agent downloads follow Bamboo's separate verified selector and size limits. The debug desktop test saves only the named loopback fixture to the scratch directory.
* See [split distribution](../../docs/cef-runtime.md) for the installer and the interrupted-transfer test.

```json
[{"domain":"127.0.0.1","name":"sample","value":"synthetic","httpOnly":true,"path":"/"}]
```
