# Bodhi development and assembly

[Back to README](../README.md) · [中文](development.zh-CN.md)

The checkout selects its components through the [Bamboo sidecar lock](../scripts/bamboo-sidecar-lock.json) and [frontend package lock](../scripts/frontend-package-lock.json). Find packaged versions in [Bodhi Releases](https://github.com/bigduu/Bodhi-AI/releases).

### Native macOS development bundle

The opt-in AppKit assembly runs in a separate application and stores data in `~/Library/Application Support/com.bamboo.bodhi.native/Bamboo`. Build the managed input locally in a trusted Lotus Next checkout with `python3 native/package-macos.py --managed /tmp/LotusManaged.app`. Use NSH 0.10.1, Xcode Command Line Tools and Rust on the target Mac. The ad hoc signature checks integrity only. Supply the original manifest from the [sidecar lock](../scripts/bamboo-sidecar-lock.json) and the corresponding raw macOS executable together in one directory.

```sh
python3 native-macos/assemble.py /tmp/LotusManaged.app /path/to/published-assets "/tmp/Bodhi Native.app"
BODHI_NATIVE_APP="/tmp/Bodhi Native.app" python3 native-macos/test_assembly.py -v
```

Use a fresh destination on each build. The assembler checks the manifest, source, version, architecture, size and binary digest. The app uses Bamboo APIs on loopback port 49562. The supervisor waits for a private ready marker, keeps the profile locked through engine exit and requests cooperative shutdown on client loss. A conflict stops startup. The tests require that port to be free, launch under temporary homes and exercise forced exits.

Quit before switching builds and back up this separate profile before changing engine versions. The assembly is independent of the production installer, updater and profile. It has no local Node runtime, WebView, shared browser, cookie import or extension manager. Connect to a compatible Bamboo server to use streamed browser sessions.

### Managed sidecar process

Instead of linking and running the Bamboo HTTP server in-process, the shell spawns the standalone `bamboo serve` binary as a **Tauri sidecar** (`src-tauri/src/sidecar.rs`) and owns its lifecycle:

- **Bundled startup page**: Tauri's `frontendDist` is `../bodhi-splash`, not `.lotus-dist`. The webview stays on that local splash while the backend starts.
- **Default port `9562`** (`DEFAULT_WEB_SERVICE_PORT`, defined in `src-tauri/src/lib.rs`).
- **Default of 2 HTTP workers** for managed Bamboo. Set `BAMBOO_WORKERS` in the Bodhi launch environment to override it. Bodhi also preserves saved custom counts. A saved count of 10 is treated as the previous default.
- **Owned local backend**: Lotus Next builds reject an occupied port before spawning. They neither reuse nor kill another listener; the error recommends a different `BODHI_BACKEND_PORT`.
- **Health check and navigation**: Lotus Next builds require the managed child's `Unified server running on http://127.0.0.1:<port>` output, emitted after Bamboo binds, then health and the expected index hash. Errors or termination stop startup. This existing producer signal is also checked during real desktop acceptance when updating Bamboo. Debug builds keep Lotus Next's HMR `devUrl` unless `BODHI_SIDECAR_FRONTEND` is set.
- **Runtime endpoint**: the shell injects its numeric `__BAMBOO_BACKEND_PORT__` before any frontend module evaluates. Lotus Next's existing runtime uses it ahead of persisted browser endpoints; no machine-specific backend URL is compiled into the artifact.
- **Crash-safe orphan guard**: the sidecar is spawned with `--parent-pid <shell_pid>`, so if the app dies *without* running cleanup (SIGKILL, force-quit, panic), the backend self-exits. On the clean path, `RunEvent::Exit` / `ExitRequested` kills the recorded child.
- **No `bamboo-agent` crate dependency**: the shell links no Bamboo crate. `bamboo` is declared as an `externalBin` in `tauri.conf.json` (`"externalBin": ["binaries/bamboo"]`).

The explicit legacy rollback assembly retains its existing external-backend reuse behavior. All Lotus Next assemblies use the owned-process checks above.

### Native desktop integrations

The following Tauri commands are registered in `src-tauri/src/lib.rs` (`invoke_handler`), each with a real implementation:

| Tauri command | Source | Purpose |
|---|---|---|
| `copy_to_clipboard` | `command/copy.rs` | Native clipboard write (falls back to the Web API on Linux) |
| `show_desktop_notification` | `command/notification.rs` | System desktop notification |
| `set_window_theme` | `command/window.rs` | Set window theme (light/dark/system) |
| `is_main_window_focused` | `command/window.rs` | Query whether the main window is focused |

Enabled Tauri plugins: `dialog`, `fs`, `global-shortcut`, `shell`, `process`, `notification`.

Global shortcut: **macOS** `Cmd+Shift+Space`, **Windows/Linux** `Ctrl+Shift+Space` — toggles the main window show/hide.

### Install the bamboo command-line tools

The bundled `bamboo` engine binary lives inside the app bundle (e.g. `Bodhi.app/Contents/MacOS/bamboo` on macOS), so a terminal can't find it. The **Help → 安装 bamboo 命令行工具…** menu item (`src-tauri/src/cli_install.rs`) exposes it on your PATH — after that, `bamboo --help` and `bamboo tui` work from any terminal. A one-time dialog also offers this on first launch.

Per OS:

- **macOS** — creates the symlink `/usr/local/bin/bamboo` → bundled binary. If that needs privileges, a single admin prompt (`osascript … with administrator privileges`) is shown.
- **Windows** — appends the install dir (where `bamboo.exe` sits next to `bodhi.exe`) to the *user* `PATH` (`HKCU\Environment`, `REG_EXPAND_SZ`-safe, deduped) and broadcasts `WM_SETTINGCHANGE`; open a new terminal to pick it up. No admin needed.
- **Linux** — creates the symlink `~/.local/bin/bamboo`; if that dir is not on `$PATH`, the success dialog shows the `export PATH=…` line to add.

Safety: the installer never overwrites a real file or a symlink it doesn't own (only links pointing at a bamboo inside a Bodhi install are refreshed); conflicts abort with a dialog naming the offending path. Re-running when already installed just reports "已安装,指向当前版本".

### How Lotus Next reaches a packaged app

Bodhi consumes sibling `../lotus-next` for local development and `@bigduu/lotus-next` for package assembly. Every local production build runs Lotus Next's build and package-content checks, verifies the production index and asset-manifest references, and hashes every resource. Package assembly additionally verifies the canonical universal manifest, clean source revision, complete inventory, per-file sizes and SHA-256 values, combined digest, and manifest hash against `scripts/frontend-package-lock.json` before replacing generated output. The current lock selects `@bigduu/lotus-next@2026.10.19` from source `4eaec0e7b14243e453878d9ff82ec1efee49e012`.

`.bodhi-frontend/receipt.json` records the package name/version, source revision, dirty-source flag, published-artifact digests where applicable, per-file SHA-256 hashes and a deterministic combined hash. A source identity change during build or staging aborts before the prior generated output is replaced. Dirty local checkouts remain usable and are labeled as dirty; published artifacts must be clean and match the committed lock exactly.

The verified dist is staged in `.lotus-dist/` for inspection and `.bodhi-frontend/dist/` for Tauri resources. Only the latter is bundled at `frontend/dist`; `frontendDist` remains the small splash. The executable pins the exact receipt at compilation and checks resource identity and all file hashes on startup. Missing files, changed bytes, unexpected files and symlinks fail visibly. The resolved resource directory is passed to Bamboo through its existing `--static-dir` option, so moving the app away from the checkout preserves startup. Bodhi reuses the standard full Bamboo executable, including its normal embedded frontend. The locked release manifest must accurately declare `buildMode=embedded` and `embeddedFrontend=true`. Bamboo gives the explicit `--static-dir` precedence over its embedded frontend, so Bodhi retains its own locked Lotus Next resources and current UI. Local source builds default to `BAMBOO_FRONTEND_BUILD_MODE=api-only` because Bodhi supplies its own verified frontend resources. Set it explicitly to `embedded` to include Bamboo's validated frontend package; the removed `auto` mode is rejected before preparation.

Before Tauri copies resources, the build script replaces only the generated `<Cargo profile>/frontend` directory, after validating its Cargo output ancestry. This prevents deleted hashed assets from surviving a later dev/build copy and falsely failing startup verification. Other build resources and any symlink targets are preserved.

Local production artifacts explicitly clear `VITE_BACKEND_BASE_URL`, including values from frontend `.env` files. A nonempty value supplied by the caller is rejected. Lotus Next's own public-variable schema, bundle budgets and chunk-ownership checks remain authoritative.

| Variable | Default | Description |
|---|---|---|
| `LOTUS_SOURCE` | `local` | Local Lotus Next source; `package` selects a published package. `auto` is rejected |
| `LOTUS_LOCAL_PATH` | `../lotus-next` | Lotus Next Git checkout root; missing or mismatched source fails without fallback |
| `LOTUS_PACKAGE_NAME` | `@bigduu/lotus-next` | Package mode defaults to the locked Lotus Next artifact; explicit `@bigduu/lotus` selects the rollback embed |
| `BAMBOO_SIDECAR_SOURCE` | `release` in production; `local` in debug when available | Download an accepted executable, or explicitly build local Bamboo source |
| `BAMBOO_LOCAL_PATH` | `../bamboo` | Bamboo checkout used only by explicit local builds and debug development |
| `BAMBOO_SIDECAR_TARGET` | Tauri target, then Rust host | Must equal the Tauri build target; only the four locked release targets are accepted for downloads |
| `BAMBOO_SIDECAR_OFFLINE` | unset | `1` requires the exact verified Bamboo manifest, executable and host archive in the cache |

### Published-package and rollback boundary

CI and release jobs default to `LOTUS_SOURCE=package LOTUS_PACKAGE_NAME=@bigduu/lotus-next` and the exact version in the committed lock. They carry the verified dist as the sole frontend, download the accepted full Bamboo executable for each declared target, and reject placeholder or wrong-architecture binaries. They neither checkout Bamboo source nor compile it; Cargo builds the Tauri shell only. Package/version mismatch, malformed manifests, corrupt bytes and incomplete bundle output fail closed. Dispatches for the same version are serialized without cancelling an active assembly. Each run uploads only to its own draft tag; after every target and post-build assembly gate succeeds, the final job refuses to overwrite an existing public version and promotes only that run's isolated draft.

The legacy `@bigduu/lotus@2026.8.28` rollback remains available with explicit `BAMBOO_SIDECAR_SOURCE=local`. The shared full Bamboo executable carries its own standard frontend, not the pinned legacy rollback package. Release reuse therefore retains Bodhi's locked Lotus Next Tauri resources and rejects the legacy choice before compilation. Local rollback retains its stale, partial, ambiguous and symlinked producer-output checks. It is never an automatic fallback; its removal is tracked by [Zenith #187](https://github.com/bigduu/Zenith/issues/187).

### Accepted Bamboo release assets

`scripts/bamboo-sidecar-lock.json` fixes the Bamboo repository, release version, full source revision, standard embedded frontend mode, exact target set, manifest asset name and SHA-256. The lock container retains schema version 1: `bamboo-sidecars-v1.json` selects the frozen four-target manifest schema 1, while `bamboo-sidecars-v2.json` selects manifest schema 2 with ARM macOS, Windows x64 and Linux x64. Name, schema and target set must match; v2 cannot install Intel or reuse a v1 cache filename. The selected manifest fixes every executable's target, mode, name, SHA-256 and byte size, plus the unchanged browser host archive and exact three-file inventory. Assets come only from `https://github.com/bigduu/Bamboo-agent/releases/download/v<version>/`; moving `latest`, custom download URLs and source-build fallbacks are not supported. Release derives Bamboo and Lotus Next identities from the committed locks, without dispatch overrides. Update official locks only after the new producer's real published bytes and native compatibility have been verified.

The four executable assets are `bamboo-aarch64-apple-darwin`, `bamboo-x86_64-apple-darwin`, `bamboo-x86_64-unknown-linux-gnu` and `bamboo-x86_64-pc-windows-msvc.exe`. `bamboo-browser-host-v1.tar.gz` contains only `browser-runtime/host.cjs`, `browser-runtime/package.json` and `browser-runtime/package-lock.json` as ordinary USTAR files. Links, traversal paths, extra or duplicate members, special entries, corrupt headers and oversized decompression are rejected before staging.

The content-addressed `src-tauri/.bamboo-sidecar-cache/` is checked on every reuse, including offline builds. Downloads require HTTPS redirects and bounded sizes, disable ambient curl configuration and supply no credentials. Verified executables are staged atomically at Tauri's `src-tauri/binaries/bamboo-<target>[.exe]`; the adjacent JSON receipt binds the release and browser host. Assembly rechecks that receipt, binary and host bytes before accepting a bundle. A missing or mismatched asset stops the build.

The native bundled-sidecar gate also launches the full executable with `serve --static-dir` and disposable data roots. It checks the CLI and HTTP versions against the accepted release, Bodhi's health API, exact external index and asset bytes, SPA fallback, and a unique file present only in the external directory. This proves the explicit directory wins over the embedded frontend. A JS HTTP fixture tests this harness and cleanup; only a run against the actual released executable establishes native compatibility.

The committed lock records an accepted official release. Each update requires a focused acceptance commit after downloading and verifying the real published version, source revision, manifest and platform assets. `node scripts/bamboo-sidecar.cjs check-lock` rejects incomplete identities. Fixture tests do not establish release availability or native runtime acceptance. Prefetch with `node scripts/bamboo-sidecar.cjs install <target>` and inspect with `node scripts/bamboo-sidecar.cjs verify <target>`; neither command invokes Cargo. Existing bundled sidecar and browser smoke gates remain required for the final app.

Bodhi owns [independent publishing and original-attempt recovery](releasing.md) in this repository. Zenith is not a release prerequisite. A successful Bodhi assembly alone does not publish Lotus Next or certify broader root/child Jiandu persistence. Historical or manual Bamboo checkouts with a rollback embed output symlink fail closed; the existing link and target are left untouched.

---

### Bundled browser runtime

`npm run tauri:dev` and `npm run tauri:build` prepare a pinned Node executable, `playwright-core`, Chromium headless shell and browser host. Release builds obtain the host from the accepted Bamboo release archive; explicit local builds obtain it from the selected Bamboo checkout. The generated `src-tauri/browser-runtime/` directory is bundled as an application resource and supplied to the managed sidecar with absolute paths. First builds download verified archives; later builds reuse the download cache and refresh changed host resources automatically. No separate browser dependency installation is needed. macOS source builds require 13.5 or newer, matching the bundled Node binary. Node, Playwright and Chromium license notices are retained in the runtime resource. macOS builds sign nested browser code using the same identity as the application. Linux machines still need Chromium system libraries; install them with the pinned Playwright CLI on the build runner.

## Quick Start & Development

> All commands below are verified to exist in `bodhi/package.json` / `Cargo.toml`.

### Prerequisites
- Node.js + npm (frontend toolchain)
- Rust toolchain (Tauri backend)
- a sibling `../bamboo` checkout for the real development sidecar
- a sibling `../lotus-next` checkout with dependencies installed (`npm ci` there)

### Develop

```bash
# from the bodhi/ directory
npm run tauri:dev
# Equivalent: npm run tauri dev
```

`npm run tauri:dev` and `npm run tauri dev` share the same startup sequence. Preparation finishes before Tauri starts waiting for the frontend, so a cold sidecar build does not consume its frontend timeout. It rejects an occupied `1420` before building, reports the listener and requested checkout, and leaves the existing service untouched. It then builds and verifies Lotus Next, stages its resources, builds a normal Bamboo debug sidecar from sibling `../bamboo`, and starts Vite on `127.0.0.1:1420` with strict-port behavior. Only this run's frontend process and source identity can release the native launch. The initial webview contains only a startup page; the existing managed-sidecar health and resource checks must pass before it navigates to Lotus Next for HMR. Normal exit, preparation failure, and interruption clean up owned development commands. The same verified resources are available when `BODHI_SIDECAR_FRONTEND` is set to exercise sidecar-served assets in a debug shell. Use `npm run tauri:dev -- <Tauri options>` for native options; this entrypoint reserves `--config` so its startup hook and URL cannot be replaced.

### Build

```bash
npm run tauri:build           # production bundle using accepted published Bamboo
BAMBOO_SIDECAR_SOURCE=local npm run tauri:build  # explicit source build
```

`tauri:build` runs `scripts/build-sidecar.cjs` through `beforeBuildCommand`: verified Lotus Next resources plus a locked, downloaded full Bamboo executable. The production default remains `release` even if a sibling Bamboo checkout exists. Tauri bundles the splash, resources and executable. Bare `cargo build` still supports CI shell compilation with inert placeholders; those are not runnable local app assembly.

### Build or preview the selected frontend

```bash
npm run web:build             # build, verify and stage Lotus Next
npm run web:source:info       # report the selected source, or fail with guidance
npm run dev                  # Lotus Next HMR on loopback :1420
npm run preview              # build/verify, then preview Lotus Next on :1420
npm run test:build            # focused source/artifact/assembly fixtures, no Cargo
```

These commands keep Tauri's splash entrypoint unchanged. Preview and HMR commands require a local source checkout; dist-only release packages do not provide a development server.

### Run frontend & backend separately

For browser-only debugging, run the backend and Lotus Next directly. Do not launch local Bodhi against this occupied backend port; the desktop app owns its own engine and will report the collision.

```bash
# Terminal 1: backend (in bamboo/)
cargo run --bin bamboo -- serve --port 9562

# Terminal 2: frontend (in lotus-next/)
npm run dev
```

Run `bamboo serve --help` for the current server options.

For automated desktop acceptance, use disposable Bamboo/Jiandu data, configuration and workspace roots, an isolated Foundation/user home, and an unused `BODHI_BACKEND_PORT`. Enforce denial of access to the user's real `.bamboo` and `.jiandu` stores. Launch the compiled test bundle without installing it, exercise the real app and managed Bamboo twice, verify the app's WebView navigation logs plus the same artifact and local setting/session, and verify the child exits after each complete app exit. Do not install over the user's app or treat a frontend-only browser mock as this acceptance test.

The opt-in managed restart gate packages that contract into one local macOS command:

```bash
npm run test:managed-restart -- --help
```

It is never called by ordinary development, build, package, or CI entrypoints. The command requires exact clean Bodhi and Bamboo revisions, verifies the committed Lotus Next package lock, allocates every mutable Bamboo/Jiandu/Project/provider path under one fresh temporary root, launches the compiled `.app` twice, and pauses on each launch for visual evidence. A deterministic child agent must execute `session_note` into that explicit Jiandu root before the restart, while Project memory and the root/child Session identities must remain readable afterward. The gate refuses dirty inputs and occupied ports, records only synthetic/redacted provider metadata, and preserves its machine-readable report and screenshots for inspection.

The visual record is an explicit headless black-box capture of the exact live managed URL; it is not represented as a native WebView screenshot. Each launch uses a fresh `agent-browser` session and must provide both `browser-launch-N.png` and `browser-launch-N.json`. The receipt binds the launch-specific challenge, exact URL, page title, browser session, observation time, and PNG SHA-256. The harness validates and locks both files while the matching Bodhi app and its exclusively owned Bamboo sidecar are still live, then revalidates them after teardown. The real app logs independently prove that its WebView navigated to that same managed URL.

`SIGINT` or `SIGTERM` at any phase, including dependency installation, Rust compilation, signing checks, API polling, and either capture prompt, aborts the gate with a nonzero result. Build commands run in owned process groups that are fully settled before failure is returned; request and polling work shares the same cancellation signal. The gate then closes any prompt, performs bounded identity-safe app/sidecar/provider cleanup, and writes a failed evidence report rather than silently succeeding.

### macOS WebView alignment

When the main WKWebView fills its parent, Bodhi checks two native origins. Its frame should start at the parent's bounds origin. Its own bounds should start at zero, even when the title bar overlaps the view. If either origin is off by at least two AppKit points for 300 ms, Bodhi realigns it in place, keeping the current page and input focus. After another 300 ms it checks the result. If the offset persists, it allows one retry after a five-second cooldown. Native view and window events drive these checks. Ordinary scrolling, page height changes and compositor-only shifts with unchanged native geometry are outside this detector.

Each attempt produces a local entry in `~/Library/Logs/com.bodhi.app/webview-layout.jsonl`. Bodhi keeps one previous file, with a 128 KiB limit per file. Entries include UTC time, version, trigger, outcome and native geometry before and after the attempt. Rectangles use `[x, y, width, height]` in points. Compare `web_frame` with `content_bounds` and check the first two numbers of `web_bounds`. The top safe area (`safe_top`) and the top inset reported by WebKit (`obscured_top`, available on macOS 26 and later) provide context only. An unavailable or ambiguous sample gives `unconfirmed`. The monitor reads no page text, URLs, keys or screenshots.

Run `cargo run --locked --manifest-path src-tauri/Cargo.toml --target aarch64-apple-darwin --example webview_alignment` in a macOS graphical session to exercise a transient offset, a 24-point frame shift, a 32-point bounds shift with a stationary frame and monitor cleanup in a disposable window.

### Inspect frontend logs

In the main Bodhi window, open **Help → Developer Tools** and select **Console** before reproducing the problem. Press `Option+Command+I` on macOS or `Ctrl+Shift+I` on Windows and Linux. Remove conversation text, secrets and local paths before sharing logs.

The inspector starts closed in both development and release builds. To diagnose startup on macOS, quit Bodhi completely and run `BODHI_OPEN_DEVTOOLS=1 "/Applications/Bodhi AI.app/Contents/MacOS/bodhi"` in a terminal. The next normal launch keeps the inspector closed.

On macOS, [Tauri uses a private inspector API](https://v2.tauri.app/develop/debug/#using-the-inspector-in-production). Builds with this feature enabled cannot be submitted to the Mac App Store.

### Runtime diagnostic env vars

> These are actually read and honored in `src-tauri/src/lib.rs`.

| Variable | Effect |
|---|---|
| `BODHI_OPEN_DEVTOOLS` | Open devtools on launch when truthy |
| `BODHI_WEBVIEW_DIAG` | Inject a diagnostics overlay if the frontend fails to mount, when truthy |
| `BODHI_BACKEND_PORT` | Override the sidecar backend port (default `9562`) |
| `BODHI_SIDECAR_FRONTEND` | Force the webview to use the sidecar frontend in debug/dev builds |

Frontend `type-check` / `test:run` / `test:e2e` belong to **Lotus Next**. Bodhi runs its focused `test:build` fixtures and the Rust shell tests.

---

## Native CEF browser on Apple Silicon

The desktop window keeps Lotus in WKWebView. An AppKit sibling hosts the selected CEF child directly. The shared browser Host creates a view for each tab over a private authenticated Unix socket and connects Playwright to that view. There is no listening CDP port. The two Lotus commands let the main loopback window position a page and request a user-mediated profile operation. File selection and confirmation happen in Bodhi. A lost presentation lease hides the view.

### Build and verify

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

### Scope

* The desktop pins the CEF writer independently across Host reconnects. After a crash or unconfirmed shutdown, opening the same profile or resetting it may require restarting macOS and opening Bodhi again. Startup can validate an earlier boot even on a full image. Never remove the writer marker by hand.
* The CEF profile is stored on the authenticated 384 MiB APFS account volume. Profile admission verifies the account identity, capacity and reset lock. Existing preview data is left untouched. Clean sessions use separate in-memory contexts. The extension registry stays under .bodhi-kernel/BodhiCEF. Remote viewers can request a bounded frame lease.
* The account menu accepts a JSON array of at most 180 unexpired host-only cookies for the current HTTPS host, up to 512 KiB. Loopback HTTP is permitted for local tests. Entries require name, value and either the exact domain or an origin-matching URL. Domain-wide cookies and mixed-site files are rejected. Example for a local test page follows.
* The tools menu manages up to 16 reviewed unpacked MV3 extensions, with explicit HTTP(S) sites, JS/CSS content scripts, a service worker, storage and alarms. Restart Bodhi to apply changes. There is no Web Store, extension popup UI or automatic update path.
* The signed desktop supplies the native Host, Node and Playwright. A compatible Bamboo executable must advertise protocol 1. A failed attachment cannot fall back to Headless Chromium.
* A user-initiated HTTP(S) popup opens as a managed tab in the same session. Reissued navigations do not preserve POST data or a script opener. Unsolicited windows and unsupported schemes stay blocked.
* Visible AppKit clicks can save HTTP(S) downloads via a native confirmation sheet. Agent downloads follow Bamboo's separate verified selector and size limits. The debug desktop test saves only the named loopback fixture to the scratch directory.
* See [split distribution](#split-cef-runtime-on-apple-silicon) for the installer and the interrupted-transfer test.

```json
[{"domain":"127.0.0.1","name":"sample","value":"synthetic","httpOnly":true,"path":"/"}]
```

## Split CEF runtime on Apple Silicon

The macOS arm64 desktop runs Lotus in the system web view and uses one CEF implementation for all managed browser tabs. Bamboo owns the session and the tab. The user's AppKit view and Agent commands address the same page. Node and Playwright remain necessary for the control channel. A CEF build requires a matching Bamboo executable and Host. Other targets keep their existing packages.

### Build and distribute

1. Build the complete desktop as described in [the native browser guide](#native-cef-browser-on-apple-silicon). A full CEF bundle requires `BAMBOO_SIDECAR_SOURCE=local` until a compatible Bamboo release is pinned. For a thin shell, set `BODHI_CEF_SPLIT=1`, request only the app bundle and stage the matching local Bamboo Host or pin the compatible release before invoking the Tauri wrapper. It stages Node and Playwright for the signed assembly and omits chrome-headless-shell. The ordinary thin DMG workflow remains separate. Its payload verifier continues to reject embedded components. The Playwright lock still describes the browsers supported by the library.
2. When signing an update, optionally set BODHI_CEF_PREVIOUS_APP to a trusted previous app. The signing hook will reuse a prior arm64 signature only if the freshly built executable and the old one both verify and have identical full SHA-256 CodeDirectory hashes and team identifiers. Otherwise a timestamp change can cause a new component hash.
3. Sign the complete app inside out, notarize and staple with the release identity. Keep the signed original. Run the publisher below on the same complete app without modifying it. The publisher handles ordinary files only, checks the signature and rejects links and Headless Chromium. The four archives contain the CEF framework and notices, Node, Playwright and its package locks, and the shell with its five helper bundles, Host and receipts. Updating a helper only changes the shell archive. Extraction restores the original signed bundle paths.

   For split builds, keep the Node.js Foundation signature on the exact executable from the pinned arm64 archive. The build verifies the archive digest, executable digest and signing team. When upgrading Node, refresh `nodeExecutableSha256` from the verified archive's `bin/node` along with `nodeSha256`. The shell embeds the resulting runtime receipt at build time. Re-signing Node later would break the receipt and prevent reuse.

4. Build a bootstrap executable with the manifest digest printed by the publisher and the Apple team ID pinned at compile time. Sign and notarize the installer independently. Ship the small installer and matching manifest over the trusted desktop distribution channel. Publish immutable archives at the chosen HTTPS origin or on a company mirror. These steps are independent of the current release jobs.

```sh
python3 scripts/pack-cef-runtime.py "$SIGNED_APP" "$FEED"
export BODHI_CEF_MANIFEST_SHA256="$MANIFEST_DIGEST"
export BODHI_CEF_TEAM_ID="$TEAM_ID"
export TAURI_CONFIG="$(cat src-tauri/tauri.thin.conf.json)"
unset BODHI_NATIVE_CEF BODHI_CEF_FIXTURE
cargo build --release --locked --features thin-shell,cef-installer --example bodhi-runtime
```

### Install and roll back

Use the separate executable from `target/release/examples/bodhi-runtime`. Use a dedicated per-user directory with mode 0700 on APFS. The parent directory must already exist. Start the installer before launching Bodhi and close the running desktop before upgrades. The installer never re-signs or overwrites a running managed app. It validates the manifest, downloads only missing components, and holds a local lock. It accepts a different HTTPS mirror with the same pins. After checking the private component cache, the installer can recover the exact framework and notices from the verified current app, including one produced before the helper split. It never copies the old helpers into the new framework archive.

Omit the last argument or pass `--auto` to look for Node and Playwright in the current app and then in the active Bamboo data directory (`BAMBOO_DATA_DIR` or `~/.bamboo`). The installer only reads `.bodhi-kernel/browser-<sha256>` slots and does not create a profile. Each component can come from a different slot. Only regular files with matching digests and permissions qualify. The legacy Headless subtree and browser profiles are never imported. A mismatch falls back to the pinned download. Pass an extracted runtime directory to restrict adapter import to that location, or `-` to try only the installed app.

```sh
bodhi-runtime "$PRIVATE_DIR" "$MANIFEST" "$HTTPS_ORIGIN"
bodhi-runtime "$PRIVATE_DIR" "$MANIFEST" --rollback
```

Rerun the same install after interruption. A partial archive is named by expected digest. Only a contiguous prefix is reusable. The response range, size and final hash are checked. A server ignoring Range requires a new full transfer. Repeated application launches do not run the installer. Cached components are verified before APFS cloning into a fresh sibling app. The installer verifies the merged inventory, full signature, expected identity and release Gatekeeper assessment before an atomic swap. A previous verified bundle is kept for an explicit rollback. An application rollback does not revert profile contents. Allow space for partial files, staging and previous versions. The installer does not delete old cache slots automatically.

### Local verification

Use two ad hoc signed fixture apps with distinct CFBundleVersion values and the staged CEF-only browser-runtime under Contents/Resources. Keep the framework, Node and Playwright identical. Helper builds may differ. The test checks the helper layout and requires the upgrade to request only the shell archive. Re-sign the complete fixtures on the publisher side after staging. Run the packer on both with the same feed. Build the installer as above without --release. Only debug builds accept a numeric loopback HTTP test origin and a supplied test digest.

```sh
python3 -B src-tauri/cef/experiment/interrupt.py "$INSTALLER" "$FEED" "$PIN_A" "$PIN_B" --auto
BODHI_CEF_TEST_APP="$FIXTURE_APP" PROBE_BAMBOO="$BAMBOO" node scripts/browser-bundle-smoke.cjs aarch64-apple-darwin
```

The interruption test kills its own installer mid-download, verifies the next Range start, upgrades, takes the server offline, reopens the cache, rolls back and rejects an incorrect pin. The desktop test uses synthetic data and a mock keychain. Its native save path is confined to the test directory. The test does not validate the system save panel, real account credentials or Developer ID notarization.

## Historical CEF component transfer probe

This optional experiment uses a separate `single/` checkout and the pre-CEF baseline. For the current installer, use the [local verification steps](#local-verification).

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

### Rebuild and run a local split bundle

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
bash "$p/desktop.sh" "$d" "$stage/split" stress  # opt-in CPU saturation
bash "$p/desktop.sh" "$d" "$stage/split"
```

The two publisher simulations vary CFBundleVersion. In each, sign the complete app with an ad hoc identity, split away the cached files, then assemble a fresh app from the shell plus APFS clones. The consumer checks the complete file inventory and the original signature. The helper sandbox blocked loading the framework from an external directory during the separate direct-load trial. Run the desktop tests sequentially with ports 39811 and 39812 free. Check both the assertions and the parent exit codes. The fixture uses synthetic credentials, a mock keychain and a visibility override for the Lotus driver when the screen is locked. No production distribution changes are made here.

For this historical ZIP experiment only, build the CEF archive with the matching helper from `prepare.sh`. A cached archive from before the shutdown fix lacks the network helper listener. Publish a new CEF component digest when the helper changes. The stress fixture starts up to 30 CPU workers at the six-page success marker and requires clean exit within eight seconds, network helper acknowledgement, no surviving observed helpers and a valid Cookie database with the synthetic HttpOnly cookie. The pressure generator stops on EOF or after 14 seconds.

During shutdown the browser and network service temporarily raise the scheduling priority of their own background Chromium pool workers. Chromium still owns shutdown and its watchdog. Embedded sites use Chromium notification handling instead of the blocking native macOS notification bridge, so site banners may no longer appear in Notification Center. Bodhi's own Tauri notifications are independent.
