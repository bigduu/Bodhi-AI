# Bodhi 开发与装配

[返回 README](../README.zh-CN.md) · [English](development.md)

源码检出使用 [Bamboo sidecar 锁](../scripts/bamboo-sidecar-lock.json)和[前端包锁](../scripts/frontend-package-lock.json)选择组件。桌面安装包版本见 [Bodhi Releases](https://github.com/bigduu/Bodhi-AI/releases)。

### 原生 macOS 开发包

AppKit 版使用独立目录 `~/Library/Application Support/com.bamboo.bodhi.native/Bamboo`。在目标 Mac 安装 NSH 0.10.1、Xcode 命令行工具和 Rust，在可信的 Lotus Next 源码目录执行 `python3 native/package-macos.py --managed /tmp/LotusManaged.app`。本地临时签名仅用于检查完整性。把 [sidecar 锁](../scripts/bamboo-sidecar-lock.json)所指的原始发布清单和同一版 macOS 可执行文件放到同一目录。

```sh
python3 native-macos/assemble.py /tmp/LotusManaged.app /path/to/published-assets "/tmp/Bodhi Native.app"
BODHI_NATIVE_APP="/tmp/Bodhi Native.app" python3 native-macos/test_assembly.py -v
```

每次选择新的输出路径。装配时核对清单、源码版本、架构、大小和摘要。应用通过本机 49562 端口连接 Bamboo。宿主等待私有启动标记，让引擎在退出前一直持有目录锁。客户端退出时，宿主通知引擎正常关闭。端口或目录冲突会中止启动。集成测试需要端口空闲，使用临时目录验证强制退出和重启。

切换开发包前请退出应用，更换引擎前备份独立数据目录。此版本独立于正式安装包、自动更新和原有配置，不含 Node 运行时、WebView、本地共享浏览器、Cookie 导入或扩展管理。工作台的浏览器画面流需要连接支持该功能的 Bamboo 服务。

### 托管的 sidecar 进程

外壳不再把 Bamboo HTTP 服务以进程内方式链接运行，而是将独立的 `bamboo serve` 二进制作为 **Tauri sidecar** 拉起（`src-tauri/src/sidecar.rs`），并管理其生命周期：

- **内置启动页**：Tauri 的 `frontendDist` 是 `../bodhi-splash`，不是 `.lotus-dist`。后端启动期间，webview 保持在这个本地 splash。
- **默认端口 `9562`**（`DEFAULT_WEB_SERVICE_PORT`，定义在 `src-tauri/src/lib.rs`）。
- **默认使用 2 个 HTTP worker** 来运行托管的 Bamboo。可在 Bodhi 的启动环境中设置 `BAMBOO_WORKERS` 来覆盖默认值。Bodhi 保留已保存的自定义数量，保存的 10 视为旧默认值。
- **拥有自己的本地引擎**：Lotus Next 构建会在启动前拒绝已占用端口，不复用或终止其他监听进程。错误提示会建议用 `BODHI_BACKEND_PORT` 选择其他端口。
- **健康检查与导航**：Lotus Next 构建先要求托管子进程输出 `Unified server running on http://127.0.0.1:<port>`；该日志在 Bamboo 成功绑定端口后才产生。然后检查健康状态与预期首页哈希。启动错误或子进程退出都会中止启动。升级 Bamboo 时，真实桌面验收也需要覆盖这个已有日志约定。debug 构建保留 Lotus Next HMR 的 `devUrl`，除非设置 `BODHI_SIDECAR_FRONTEND`。
- **运行时地址**：外壳在任何前端模块执行前注入数字 `__BAMBOO_BACKEND_PORT__`。Lotus Next 的现有运行时优先使用它，避免浏览器曾保存的地址改变本次桌面后端；产物不编译机器专属后端地址。
- **崩溃安全的孤儿守护**：sidecar 拉起时带 `--parent-pid <shell_pid>`，若应用异常死亡（SIGKILL、强制退出、panic），后端会自行退出。正常退出路径中，`RunEvent::Exit` / `ExitRequested` 会 kill 已记录的子进程。
- **无 `bamboo-agent` crate 依赖**：外壳不链接任何 Bamboo crate。`bamboo` 在 `tauri.conf.json` 中声明为 `externalBin`（`"externalBin": ["binaries/bamboo"]`）。

显式选择的旧 Lotus 回滚流程仍沿用原来的外部服务复用行为。所有 Lotus Next 组装始终使用上述进程归属检查。

### 桌面原生集成

`src-tauri/src/lib.rs` 注册了以下 Tauri 命令（`invoke_handler`），均有实际实现：

| Tauri command | 源文件 | 作用 |
|---|---|---|
| `copy_to_clipboard` | `command/copy.rs` | 原生剪贴板写入（Linux 上回退到 Web API） |
| `show_desktop_notification` | `command/notification.rs` | 系统桌面通知 |
| `set_window_theme` | `command/window.rs` | 设置窗口主题（light/dark/system） |
| `is_main_window_focused` | `command/window.rs` | 查询主窗口是否聚焦 |

启用的 Tauri 插件：`dialog`、`fs`、`global-shortcut`、`shell`、`process`、`notification`。

全局快捷键：**macOS** `Cmd+Shift+Space`，**Windows/Linux** `Ctrl+Shift+Space` — 切换主窗口显示/隐藏。

### 安装 bamboo 命令行工具

内置的 `bamboo` 引擎二进制位于应用包内部（macOS 上是 `Bodhi.app/Contents/MacOS/bamboo`），终端找不到它。菜单 **Help → 安装 bamboo 命令行工具…**（`src-tauri/src/cli_install.rs`）会把它暴露到 PATH —— 之后任意终端都能运行 `bamboo --help`、`bamboo tui`。首次启动也会弹一次性的安装询问。

各平台行为：

- **macOS** — 创建软链接 `/usr/local/bin/bamboo` → 内置二进制；权限不足时弹一次管理员授权（`osascript … with administrator privileges`）。
- **Windows** — 把安装目录（`bamboo.exe` 与 `bodhi.exe` 同目录）追加到**用户** `PATH`（`HKCU\Environment`，保持 `REG_EXPAND_SZ` 类型、自动去重）并广播 `WM_SETTINGCHANGE`；打开新终端即可生效,无需管理员。
- **Linux** — 创建软链接 `~/.local/bin/bamboo`；若该目录不在 `$PATH`,成功对话框会给出要添加的 `export PATH=…` 行。

安全规则：绝不覆盖普通文件或不属于 Bodhi 的软链接（只会刷新指向 Bodhi 安装内 bamboo 的旧链接）;冲突时中止并在对话框中指明冲突路径。已安装时重复执行只提示「已安装,指向当前版本」。

### Lotus Next 如何进入打包应用

Bodhi 在本地开发时读取同级 `../lotus-next`，在 package 组装时读取 `@bigduu/lotus-next`。本地生产构建执行 Lotus Next 自身的 build 与 package-content 校验，再验证生产首页、asset-manifest 引用和所有文件哈希。package 组装还会在替换任何生成输出前，对照 `scripts/frontend-package-lock.json` 校验规范化 universal manifest、干净源码提交、完整文件清单、逐文件大小与 SHA-256、组合摘要和 manifest 哈希。当前锁定 `@bigduu/lotus-next@2026.10.19`，源码为 `4eaec0e7b14243e453878d9ff82ec1efee49e012`。

`.bodhi-frontend/receipt.json` 记录包名、版本、源码提交、dirty 标记、适用时的发布产物摘要、逐文件 SHA-256 和确定性的整体哈希。构建或装配期间身份变化会在替换已有生成输出前中止。本地有改动的检出仍可使用并明确标记 dirty；发布包必须来自干净源码且与提交锁完全一致。

校验后的 dist 同时装配到 `.lotus-dist/`（便于检查）和 `.bodhi-frontend/dist/`（Tauri 资源）。仅后者以 `frontend/dist` 打包；`frontendDist` 仍是小型启动页。外壳在编译时固定校验记录，启动时核对包内记录及所有文件；缺失、损坏、多余文件或符号链接都会产生可见失败。应用把自己解析出的资源目录通过现有 `--static-dir` 参数交给 Bamboo，因此应用移离源码目录后仍可启动。Bodhi 直接复用标准完整 Bamboo 执行文件，包含其正常内嵌前端；发布清单必须准确声明 `buildMode=embedded` 和 `embeddedFrontend=true`。Bamboo 优先使用显式 `--static-dir`，因此 Bodhi 继续使用自己锁定的 Lotus Next 资源和现有界面。本地源码构建默认使用 `BAMBOO_FRONTEND_BUILD_MODE=api-only`，由 Bodhi 提供已校验的前端资源。显式设为 `embedded` 可包含 Bamboo 自身校验后的前端包；已移除的 `auto` 模式会在准备工作开始前被拒绝。

Tauri 复制资源前，构建脚本先验证 Cargo 输出路径层级，再只替换生成的 `<Cargo profile>/frontend` 目录。这样连续 dev/build 不会保留上一次已经删除的哈希资源，避免正常重建被启动校验误判为损坏；其他构建资源和符号链接目标均保留。

本地生产构建显式清空 `VITE_BACKEND_BASE_URL`，也覆盖前端 `.env` 文件中的地址；调用方若直接设置非空值，则报错并要求改用运行时端口。Lotus Next 自身的公共变量规则、产物大小与分包校验继续生效。

| 变量 | 默认 | 说明 |
|---|---|---|
| `LOTUS_SOURCE` | `local` | 默认使用本地 Lotus Next；`package` 选择已发布包，`auto` 被拒绝 |
| `LOTUS_LOCAL_PATH` | `../lotus-next` | Lotus Next Git 检出根目录；缺失或身份不符时停止，不自动回退 |
| `LOTUS_PACKAGE_NAME` | `@bigduu/lotus-next` | package 模式默认使用锁定的 Lotus Next；显式 `@bigduu/lotus` 选择回滚 embed |
| `BAMBOO_SIDECAR_SOURCE` | 生产为 `release`；debug 有源码时为 `local` | 下载已接受的执行文件，或显式编译本地 Bamboo |
| `BAMBOO_LOCAL_PATH` | `../bamboo` | 仅用于显式本地编译和 debug 开发的 Bamboo 源码路径 |
| `BAMBOO_SIDECAR_TARGET` | Tauri 目标，其次 Rust host | 必须等于 Tauri 目标；下载仅支持锁定的四个平台 |
| `BAMBOO_SIDECAR_OFFLINE` | 未设置 | `1` 要求缓存中已有完整且校验通过的清单、执行文件和 host 归档 |

### 已发布包与回滚边界

CI/release 默认设置 `LOTUS_SOURCE=package LOTUS_PACKAGE_NAME=@bigduu/lotus-next` 并使用提交锁中的精确版本。它们只携带一份经过校验的 dist，为每个声明目标下载已接受的完整 Bamboo 执行文件，并拒绝占位或 CPU 架构错误的二进制。打包不再 checkout 或编译 Bamboo；Cargo 只构建 Tauri 外壳。包名或版本不匹配、manifest 异常、文件损坏和 bundle 输出不完整都会关闭式失败。同一版本的 dispatch 会串行执行，且不会取消正在组装的任务；每次运行只写入自己的独立 draft 标签。待所有目标与构建后组装门禁都通过，最后的 job 会拒绝覆盖已有公开版本，并且只提升本次运行的 draft。

旧 `@bigduu/lotus@2026.8.28` 回滚仍可通过显式 `BAMBOO_SIDECAR_SOURCE=local` 使用。共享的完整 Bamboo 携带自己的正常前端，与锁定的旧版回滚包并非同一产物。因此发布复用仍保留 Bodhi 锁定的 Lotus Next Tauri 资源，并在编译前拒绝旧前端选择。本地回滚保留旧产物、半成品、歧义输出和符号链接检查，绝不自动回退；移除由 [Zenith #187](https://github.com/bigduu/Zenith/issues/187) 跟踪。

### 锁定 Bamboo 发布资产

`scripts/bamboo-sidecar-lock.json` 固定仓库、版本、完整源码 SHA、正常 embedded 前端模式、精确目标集合、清单文件名和 SHA-256。锁文件容器仍采用 schema 1：`bamboo-sidecars-v1.json` 对应冻结的四平台清单 schema 1，`bamboo-sidecars-v2.json` 对应 ARM macOS、Windows x64、Linux x64 三平台清单 schema 2。文件名、schema 和目标集合必须配对；v2 不接受 Intel，也不回退读取 v1 缓存文件名。所选清单再固定各执行文件的目标、模式、文件名、哈希、大小，以及未改变的 browser host 归档和三个文件的完整清单。所有文件只从 `https://github.com/bigduu/Bamboo-agent/releases/download/v<version>/` 下载，不支持 `latest`、任意下载地址或源码构建回退。release 从已提交的 Bamboo 和 Lotus Next 锁读取精确身份，不提供 dispatch 覆盖值。官方锁仅在新生产者真实发布字节和原生兼容性完成核验后更新。

平台资产为 `bamboo-aarch64-apple-darwin`、`bamboo-x86_64-apple-darwin`、`bamboo-x86_64-unknown-linux-gnu` 和 `bamboo-x86_64-pc-windows-msvc.exe`。`bamboo-browser-host-v1.tar.gz` 仅含三个普通 USTAR 文件：`browser-runtime/host.cjs`、`browser-runtime/package.json`、`browser-runtime/package-lock.json`。链接、目录穿越、多余或重复成员、特殊条目、损坏 header 和超限解压都会在写入前被拒绝。

每次复用 `src-tauri/.bamboo-sidecar-cache/` 都会重新校验，包括离线构建。下载限制 HTTPS 重定向与文件大小，禁用用户 curl 配置且不传凭据。验证后的执行文件原子装配到 `src-tauri/binaries/bamboo-<target>[.exe]`，相邻 JSON 收据绑定版本与 host；组装门禁重新核对收据及二进制、host 字节。缺资产或身份、哈希不符都会停止构建。

原生 bundled-sidecar 门禁还会使用临时数据目录，真实运行完整执行文件的 `serve --static-dir`，核对 CLI 与 HTTP 版本、Bodhi 健康接口、外部首页与资源字节、SPA fallback，以及仅存在于外部目录中的随机文件，证明显式目录优先于 embedded 前端。JS HTTP fixture 只验证门禁逻辑与清理行为；真实发布执行文件通过该门禁才构成原生兼容证据。

已提交的锁记录了通过验收的官方发布。每次更新都必须先下载并核验真实发布版本、源码 SHA、清单和平台资产，再用独立提交接受新身份。`node scripts/bamboo-sidecar.cjs check-lock` 会拒绝不完整的身份。合成 fixture 测试不代表正式资产可用或原生运行验收。可执行 `node scripts/bamboo-sidecar.cjs install <target>` 预下载，或 `node scripts/bamboo-sidecar.cjs verify <target>` 检查；两者都不调用 Cargo。最终应用仍必须通过已有的 sidecar 和浏览器 smoke 门禁。

Bodhi 在本仓库中负责[独立发布与原始 attempt 恢复](releasing.md)，不再依赖 Zenith 发布编排。发布入口只接受明确的 Bodhi 版本与完整源码 SHA，保留 Apple Silicon macOS、Linux x64、Windows x64 三个平台的真实装配、actor 与 browser 门禁；本次不包含 Intel macOS 安装包，上游四目标 Bamboo 下载合同不变；恢复只复用原始运行的证据和资产，不重新构建。Bodhi 装配通过本身不等于发布 Lotus Next，也不代表完成更广泛的根/子 agent Jiandu 持久化验收。历史或手动 Bamboo 检出的回滚 embed 输出若为符号链接会关闭式失败，原有链接及目标保持不变。

---

### 内置浏览器 runtime

`npm run tauri:dev` 和 `npm run tauri:build` 自动准备固定版本的 Node、`playwright-core`、Chromium headless shell 和浏览器 host。release 从已接受的 Bamboo 发布归档获取 host，显式本地构建从所选 Bamboo 检出获取。生成的 `src-tauri/browser-runtime/` 作为应用资源打包，启动时用绝对路径传给 sidecar。首次构建下载并校验归档，后续复用下载缓存，并自动更新变化的 host 资源，无需另行安装浏览器依赖。macOS 源码构建要求 13.5 或更新版本，与内置 Node 一致。runtime 资源保留 Node、Playwright 和 Chromium 的许可证。macOS 中的浏览器代码使用与应用相同的身份签名。Linux 仍需 Chromium 系统库，构建机器应通过固定版本的 Playwright CLI 安装。

## 快速开始与开发

> 以下命令均已在 `bodhi/package.json` / `Cargo.toml` 中核实存在。

### 前置
- Node.js + npm（前端工具链）
- Rust toolchain（Tauri 后端）
- 同级 `../bamboo` 检出，用于构建真实的开发 sidecar
- 同级 `../lotus-next` 检出，并在该目录执行 `npm ci` 安装依赖

### 开发

```bash
# 在 bodhi/ 目录下
npm run tauri:dev
# 等价入口：npm run tauri dev
```

`npm run tauri:dev` 和 `npm run tauri dev` 共用完整启动流程。准备工作完成后，Tauri 才开始等待前端，因此 sidecar 冷编译不会占用前端等待超时。它在构建前检查 `1420`，占用时报告监听进程和当前检出路径，保留已有服务。随后构建并校验 Lotus Next、装配资源、从同级 Bamboo 编译正常的 Bamboo debug sidecar，再在 `127.0.0.1:1420` 启动禁止自动换端口的 Vite。只有本次前端进程与源码身份校验通过才启动原生应用。窗口先显示不加载前端模块的启动页，等现有 managed sidecar 的健康和资源校验通过后再进入 Lotus Next HMR。正常退出、准备失败和中断都会清理本次拥有的开发命令。设置 `BODHI_SIDECAR_FRONTEND` 后，也可在 debug 外壳中检验 sidecar 提供的同一份生产资源。原生选项使用 `npm run tauri:dev -- <Tauri options>`；该入口保留 `--config`，避免覆盖受控启动钩子与地址。

### 构建

```bash
npm run tauri:build           # 使用已接受的 Bamboo 平台资产打包
BAMBOO_SIDECAR_SOURCE=local npm run tauri:build  # 显式源码构建
```

`tauri:build` 通过 `beforeBuildCommand` 运行 `scripts/build-sidecar.cjs`，得到经过校验的 Lotus Next 资源和锁定下载的完整 Bamboo 执行文件。即使同级有 Bamboo 源码，生产默认也保持 `release`。Tauri 将启动页、资源和可执行文件一起打包。单独 `cargo build` 仍允许 CI 使用无功能占位文件检查外壳编译，但它不构成可运行的本地应用组装。

### 构建或预览前端

```bash
npm run web:build             # 构建、校验并装配 Lotus Next
npm run web:source:info       # 显示选定来源，缺失时给出错误指引
npm run dev                  # 回环地址 :1420 的 Lotus Next HMR
npm run preview              # 构建、校验后在 :1420 预览 Lotus Next
npm run test:build            # 来源、产物和组装测试，不调用 Cargo
```

这些命令保留 Tauri 的启动页入口。preview 和 HMR 需要本地源码；仅包含 dist 的发布包不提供开发服务器。

### 前后端独立调试

仅通过浏览器调试时，可单独启动 Bamboo 与 Lotus Next。此时不要让本地 Bodhi 使用相同端口；桌面应用拥有自己的引擎，会报告端口占用。

```bash
# 终端 1：后端（in bamboo/）
cargo run --bin bamboo -- serve --port 9562

# 终端 2：前端（in lotus-next/）
npm run dev
```

当前服务参数以 `bamboo serve --help` 为准。

真实桌面自动验收应使用一次性的 Bamboo/Jiandu 数据、配置和工作区根目录、隔离的 Foundation/用户主目录，以及未占用的 `BODHI_BACKEND_PORT`，并强制禁止读取用户真实 `.bamboo`、`.jiandu` 目录。直接启动编译后的测试 bundle，不安装或覆盖用户应用；真实启动应用及其托管 Bamboo 两次，验证应用的 WebView 导航日志、相同产物、本地设置或 session 的保留，并在每次完整退出后确认托管子进程已经消失。不要用仅运行前端的浏览器 mock 代替这个验收。

可选的托管重启门禁把这套约束封装为一个本地 macOS 命令：

```bash
npm run test:managed-restart -- --help
```

普通开发、构建、打包和 CI 入口都不会调用它。该命令要求 Bodhi 与 Bamboo 都是精确、干净的 Git 提交，校验仓库已提交的 Lotus Next 包锁，把所有可变的 Bamboo、Jiandu、Project、provider 数据放在同一个全新临时根目录中，真实启动编译后的 `.app` 两次，并在每次启动后暂停以采集视觉证据。重启前，确定性子代理必须通过 `session_note` 写入这个显式 Jiandu 根目录；重启后，Project memory 以及根/子 Session 身份必须仍可读取。门禁会拒绝脏源码和已占用端口，只记录合成且脱敏的 provider 元数据，并保留机器可读报告和截图供检查。

视觉记录明确采用无头黑盒浏览器抓取当次运行的精确托管 URL，不会把它描述成原生 WebView 截图。每次启动都使用全新的 `agent-browser` 会话，并同时提供 `browser-launch-N.png` 和 `browser-launch-N.json`。回执把本次启动的随机 challenge、精确 URL、页面标题、浏览器会话、观察时间和 PNG SHA-256 绑定在一起。门禁在对应 Bodhi 应用及其独占端口的 Bamboo sidecar 仍存活时校验并锁定这两个文件，退出后再次验证未被替换；真实应用日志则独立证明其 WebView 导航到了同一个托管 URL。

收到 `SIGINT` 或 `SIGTERM`（包括在任一截图提示处按 Ctrl-C）时，门禁会以非零状态中止、关闭提示、执行同一套有界且校验进程身份的应用/sidecar/provider 清理，并写入失败证据报告，不会静默返回成功。

### macOS 网页视图自动复位

主窗口中的 WKWebView 铺满容器时，Bodhi 会检查两处坐标。外框原点应与容器的内部原点重合，视图自身的内部原点应为零，标题栏覆盖视图时也一样。任一处偏移至少 2 点并持续 300 毫秒后，Bodhi 就地复位，保留当前页面和输入焦点。300 毫秒后再次检查结果。如果偏移仍在，冷却 5 秒后最多重试一次。检查由原生窗口和视图事件触发。普通滚动、网页高度变化，以及原生坐标不变的画面合成异常不会触发复位。

每次尝试都记在本机的 `~/Library/Logs/com.bodhi.app/webview-layout.jsonl`。当前文件和上一份文件各保留最多 128 KiB。日志包含 UTC 时间、版本、触发事件、结果和复位前后的原生布局。矩形按 `[x, y, 宽, 高]` 记录，单位为点。排查时对比 `web_frame` 与 `content_bounds`，再查看 `web_bounds` 的前两个数。顶部安全区高度 `safe_top` 和 WebKit 报告的顶部遮挡高度 `obscured_top`（macOS 26 起可用）只作排查参考。无法确认时标记为 `unconfirmed`。检测过程不读取聊天文本、网址、按键或截图。

在 macOS 图形会话中运行 `cargo run --locked --manifest-path src-tauri/Cargo.toml --target aarch64-apple-darwin --example webview_alignment`，可用临时窗口验证短暂偏移、外框偏移 24 点、外框不动而内部原点偏移 32 点，以及移除监听后的行为。

### 查看前端日志

在 Bodhi 主窗口选择 **帮助 → 开发者工具**，切到 **控制台（Console）** 后再复现问题。macOS 可以按 `⌥⌘I`，Windows 和 Linux 可以按 `Ctrl+Shift+I`。分享日志前请先去掉对话内容、密钥和本地路径。

开发版和发布版默认都不弹出控制台。排查启动问题时，可以完全退出 Bodhi 后，在 macOS 终端里运行 `BODHI_OPEN_DEVTOOLS=1 "/Applications/Bodhi AI.app/Contents/MacOS/bodhi"`。下次正常启动时控制台仍默认关闭。

macOS 版使用了 [Tauri 的私有检查器 API](https://v2.tauri.app/develop/debug/#using-the-inspector-in-production)，启用此功能的构建不能提交至 Mac App Store。

### 运行时诊断环境变量

> 以下变量在 `src-tauri/src/lib.rs` 中实际读取并生效。

| 变量 | 作用 |
|---|---|
| `BODHI_OPEN_DEVTOOLS` | 真值时启动后自动打开 WebView 开发者工具 |
| `BODHI_WEBVIEW_DIAG` | 真值时若前端未挂载，注入诊断覆盖层 |
| `BODHI_BACKEND_PORT` | 覆盖 sidecar 后端端口（默认 `9562`） |
| `BODHI_SIDECAR_FRONTEND` | 在 debug/dev 构建中强制 webview 使用 sidecar 前端 |

前端 `type-check` / `test:run` / `test:e2e` 属于 **Lotus Next**。Bodhi 运行自己的 `test:build` 测试及 Rust 外壳测试。

---
