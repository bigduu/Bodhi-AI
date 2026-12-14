# Bodhi development and assembly

[Back to README](../README.md) · [中文](development.zh-CN.md)

The checkout selects its components through the [Bamboo sidecar lock](../scripts/bamboo-sidecar-lock.json) and [frontend package lock](../scripts/frontend-package-lock.json). Find packaged versions in [Bodhi Releases](https://github.com/bigduu/Bodhi-AI/releases).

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
