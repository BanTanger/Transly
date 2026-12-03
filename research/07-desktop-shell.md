# 07 · 桌面外壳（Desktop Shell）技术选型

> 范围：macOS + Windows 桌面端（Transly 六项功能中的桌面侧能力）。
> 结论先行；关键结论标注 [实测] / [官方] / [推断]，未真机复测的明确列入第 11 节。
> 版本基线：Tauri 2.13.0、Electron 45.6.0、@tauri-apps/api 2.13.0、xcap 0.9.11、PyInstaller 6.22.3（均来自 crates.io / npm / PyPI 官方 registry，2026-12）。

---

## 0. 结论（TL;DR）

### 0.1 推荐壳

**推荐：Tauri 2（Rust 核心）+ Python sidecar（ASR/MT）**，WebView 用系统 webview（macOS WKWebView / Windows WebView2）。[官方]

理由（本项目的功能画像决定了这一点）：

| 维度 | 为什么是 Tauri 2 |
|---|---|
| 原生集成占比高 | 六项功能里截图、音频回环、全局热键、剪贴板、选中文本、悬浮窗全是原生 API。Rust 可直接调 ScreenCaptureKit / WASAPI / UIA / AX，无 FFI 边界、无 native addon 编译。 |
| 常驻后台 | 实时语音监听 + 热键 + 剪贴板是「全天常驻」形态，内存基线是硬指标。Tauri 用系统 webview，无内置 Chromium。 |
| 体积 | Tauri 官方：最小应用可 < 600KB；Electron 打包内置完整 Chromium，安装包通常 80–150MB 量级 [官方 + 推断]。 |
| 安全模型 | Tauri capabilities 把 webview 对 Rust 命令的访问显式收口，适合处理截屏/音频这类敏感权限。 |
| 性能临界路径 | 音频重采样、VAD、图像预处理（汉化回填）在 Rust 侧做，避免 JS 主线程抖动。 |

### 0.2 备选

**Electron** 作为备选，仅在以下任一成立时改选：
1. 团队是纯 JS/TS，无法承担 Rust + 原生 API 的开发成本；
2. 需要 `desktopCapturer` + `getDisplayMedia` 的统一「截屏 + 系统音频」高层管线（见 §7，Electron 在这一块确实省事）；
3. 必须统一 Chromium 渲染（避免 WKWebView/WebView2 差异）。

**原生（Swift + WinUI 3/WPF）不推荐**：两套 UI 双写，六项功能的 UI 层重复度极高，开发成本与 Tauri 的差距远大于收益，除非要挑战 60fps 级复杂动效合成。

### 0.3 两端权限与降级（速览）

| 能力 | macOS 权限 | Windows 权限/前提 | 降级 |
|---|---|---|---|
| 屏幕录制（截图） | 屏幕录制 TCC（ScreenCaptureKit） | 无 TCC，但 Win11 有系统隐私指示 | 走系统选择器 |
| 系统音频回环 | macOS 13+ 免驱动；14.2+ 走 CoreAudio Tap | 无（WASAPI loopback 系统自带） | 12.7.6 及以下需 BlackHole |
| 选中文本 | 辅助功能（Accessibility）TCC | 无 TCC，UIPI/跨权限限制 | 失败退化为剪贴板/OCR |
| 全局热键 | 无 TCC（媒体键在 10.14+ 需辅助功能） | 无 | 快捷键冲突即静默失败 |
| 剪贴板 | 无 TCC（后台读取 14+ 有粘贴提示） | 无 | — |
| 麦克风 | 麦克风 TCC | 麦克风（隐私设置） | — |

### 0.4 实时监听延迟区间（工程预算，非实测）

| 链路 | 本地 ASR | 云端 ASR |
|---|---|---|
| 端到端 partial（首字） | 约 200–700ms | 约 250–900ms |
| 稳定句（final 落定） | 约 0.5–1.5s | 约 0.6–2.0s |

> 均为 [推断]（由采集缓冲 + 帧化 + ASR/MT 推理 + 渲染逐段估算，见 §10），必须在真机复测，见 §11。

---

## 1. 候选对比：Tauri 2 vs Electron vs 原生

### 1.1 架构差异（决定性）

- **Tauri 2**：Rust 进程 + 系统 webview。macOS 走 WKWebView（Safari/WebKit，随系统更新，受 OS 版本约束），Windows 走 WebView2（Chromium/Edge，可自更新）。前端只拿到 `invoke` 命令和通道（Channel），原生能力全在 Rust 侧。[官方: tauri.app/reference/webview-versions]
- **Electron**：主进程（Node.js）+ 每个窗口一个 renderer（Chromium）+ 可选 utility process。原生能力通过主进程 Node API 或 native addon 暴露；renderer 默认无 Node，通过 preload + contextBridge 暴露。[官方: electronjs.org/docs/latest/tutorial/process-model]
- **原生**：Swift/AppKit（macOS）+ WinUI 3 / WPF（Windows）各写一套。

### 1.2 对比矩阵

| 维度 | Tauri 2 | Electron | 原生 |
|---|---|---|---|
| 安装包 | 小（最小 <600KB）[官方] | 大（内置 Chromium） | 最小 |
| 内存基线 | 低（系统 webview）[推断 30–80MB] | 高（Chromium+Node）[推断 150–300MB] | 最低 |
| 跨平台 UI 一致性 | WKWebView ≠ WebView2，有差异 | 统一 Chromium | 无（两套） |
| 原生 API 直调 | 极强（Rust 直调） | 中（Node addon / 高层 API） | 最强 |
| 截屏+系统音频高层管线 | 无统一封装，需各平台原生 | `desktopCapturer` 统一封装 | 原生 |
| 前端生态 | 好（任意前端框架） | 最好（最大生态） | 无 |
| 安全边界 | capabilities 显式授权 [官方] | contextIsolation + preload | 系统权限 |
| 团队门槛 | Rust + 原生 | JS/TS | Swift + C#/C++ |
| 自动更新 | 官方 updater 插件（签名强制）[官方] | autoUpdater / Squirrel [官方] | 自建 |

### 1.3 结论

本项目的重头是「原生能力 + 常驻低占用」，不是「复杂 Web UI 一致性」。Tauri 2 的 Rust 侧直调窗口在这一画像下收益最大；Electron 的统一 capture 管线是唯一明显优势，但可通过 Tauri + 原生封装补齐（见 §3、§7）。

---

## 2. Python sidecar：打包与 IPC

### 2.1 打包

| 方案 | 说明 | 结论 |
|---|---|---|
| PyInstaller（6.22.3） | `--onedir` 产目录，`--onefile` 产单文件（首启解压到临时目录） | **推荐 `--onedir`**：onefile 每次启动解压几十 MB，首启延迟明显；onedir 便于增量更新与签名 |
| python-build-standalone（Astral） | 自包含 CPython 发行版，可嵌入、可重定位 | 备选：需要精确控制 Python 版本/ABI 时用 |
| Nuitka | 编译为 C，启动更快、体积略小 | 可选：对启动时延敏感时评估 |
| 系统 Python | 依赖用户环境 | 不采用 |

打包要点：
- 必须按 `-$TARGET_TRIPLE` 命名（Tauri `externalBin` 约定），如 `binaries/transly-asr-aarch64-apple-darwin` / `transly-asr-x86_64-pc-windows-msvc`。[官方: tauri.app/develop/sidecar]
- macOS 侧 sidecar 二进制同样要被 codesign 并纳入公证（见 §9）。
- 模型权重不放安装包，首次启动下载到应用数据目录，避免安装包膨胀。

### 2.2 IPC 选型

| 方案 | 适用 | 取舍 |
|---|---|---|
| Tauri Channel（`ipc::Channel<T>`） | 结构化事件流（进度、partial 结果） | 官方推荐用于流式、保序；内部源自进程 stdout/WS 的同一机制 [官方: tauri.app/develop/calling-frontend] |
| stdio（JSON lines / length-prefixed） | sidecar 生命周期与简单请求响应 | 简单、跨平台；大二进制（音频帧）不适合 |
| 本地 HTTP / WebSocket | 音频流、gRPC | 灵活但需端口管理；localhost 可能触发防火墙弹窗，优先 Unix domain socket（macOS）/ named pipe（Windows） |
| gRPC（over UDS/named pipe） | 强类型、双向流 | 引入 proto 维护成本，重；仅当需要多语言客户端时 |

**推荐**：
- 控制面（启动/健康检查/配置）→ stdio JSON lines。
- 数据面（音频帧、ASR partial、MT 流）→ **本地 WebSocket 或 gRPC over UDS/named pipe**，避免 localhost TCP 的防火墙与端口冲突。
- Rust 侧不要用「事件系统」传音频（官方明确 event 系统不为低延迟/高吞吐设计），用 Channel 或本地 socket。[官方]

### 2.3 进程管理

- 由 Rust 侧 `spawn` 并持有 `Child`，应用退出时确保 kill（防孤儿进程）。
- 健康检查 + 崩溃拉起（指数退避），重启后重连 socket。
- 权限：sidecar 继承父进程 TCC 归属（macOS 权限归属于「负责进程」，从终端/IDE 启动时要给终端授权，打包后给 App 授权）[官方: Electron 文档对该机制的说明同样适用于 Tauri 调用系统 API]。

---

## 3. 截图

### 3.1 macOS：ScreenCaptureKit

- 框架：`ScreenCaptureKit`，macOS 12.3+（框架），`capturesAudio` 等特性 macOS 13+。[官方: developer.apple.com/documentation/screencapturekit]
- 单帧截图：`SCScreenshotManager`（配合 `SCScreenshotConfiguration`），适合「框选/悬停/截图翻译」的一次性抓帧。[官方]
- 连续流：`SCStream` + `SCStreamConfiguration` + `SCContentFilter`，可按 display / app / window 过滤，可排除本应用（`excludingApplications`）。[官方: Capturing screen content in macOS]
- 权限：`NSScreenCaptureUsageDescription` + 屏幕录制 TCC；首次授权后需重启 App 才生效。[官方]
- 系统选择器：`SCContentSharingPicker` 是 Apple 推荐的「让用户选源」方式，避免自建选择 UI。[官方]

### 3.2 Windows：Windows.Graphics.Capture

- 命名空间：`Windows.Graphics.Capture`。[官方: learn.microsoft.com]
- 流程：`GraphicsCapturePicker`（系统选择器）→ `GraphicsCaptureItem` → `Direct3D11CaptureFramePool.Create(...)` → `CreateCaptureSession` → `StartCapture` → `FrameArrived` 或 `TryGetNextFrame`。[官方]
- 像素格式：SDR 用 `DXGI_FORMAT_B8G8R8A8_UNORM`；HDR 用 `R16G16B16A16_FLOAT` 并做 tone mapping。[官方]
- **注意**：被捕获项会画黄色边框（系统行为）；`FrameArrived` 不要做重活，用后台线程 + `TryGetNextFrame` 拉取。[官方]
- 备选：老式 BitBlt/GDI 截屏（快但拿不到受保护/GPU 内容），仅在极低版本兜底。

### 3.3 选型

- Tauri 侧：`xcap`（0.9.11，跨平台截屏 crate）可做快速起步；但**系统音频 + 选择器 + 黄框语义**仍需自己封 ScreenCaptureKit / Windows.Graphics.Capture。生产建议直接用 `objc2`（macOS）/ `windows` crate（Windows）封装，避免 xcap 的抽象泄漏。
- Electron 侧：`desktopCapturer.getSources` + `getDisplayMedia` 是统一高层管线，跨平台一致，但拿不到「排除自身」以外的细粒度控制，且 macOS 音频受系统版本约束（见 §7）。

---

## 4. 全局热键

- **Tauri**：`tauri-plugin-global-shortcut`（2.4.1）。Rust 侧 `Shortcut::new(Some(Modifiers::CONTROL), Code::KeyN)`，JS 侧 `register('CommandOrControl+Shift+C', cb)`。默认不授权任何权限，需在 capabilities 白名单显式开启 `global-shortcut:allow-register` 等。[官方: tauri.app/plugin/global-shortcut]
- **Electron**：`globalShortcut.register(accelerator, cb)`，主进程注册，`app.whenReady` 之后可用；被占用时**静默失败**（OS 设计如此），必须用返回值判断并做冲突提示。[官方: electronjs.org/docs/latest/api/global-shortcut]
- 统一注意：媒体键（Play/Pause 等）在 macOS 10.14+ 需要「辅助功能」授权；Windows 上被其他应用占用时同样静默失败。**产品侧必须提供「热键注册失败」的可见反馈与改绑入口**。

---

## 5. 剪贴板

- **Tauri**：`tauri-plugin-clipboard-manager`（2.5.0），`writeText` / `readText` / `writeImage` / `readImage`，默认不开启，需 capabilities 授权。[官方: tauri.app/plugin/clipboard]
- **Electron**：`clipboard` 模块（主/渲染进程均可用），`readText` / `writeText` / `readImage` 等。
- 平台注意：
  - macOS 14+ 后台读取剪贴板可能触发系统「粘贴」提示横幅（隐私行为），产品需预期。
  - Windows 无特殊权限，但剪贴板历史/云同步可能被企业策略关闭。
  - 划词翻译若走「模拟 Cmd/Ctrl+C 再读剪贴板」，会污染用户剪贴板，需做「读取后恢复」或改用 Accessibility 直读（见 §6）。

---

## 6. 选中文本（划词）

### 6.1 macOS：Accessibility API

- 入口：`AXIsProcessTrustedWithOptions` 判断/请求「辅助功能」授权（`kAXTrustedCheckOptionPrompt`）。[官方: developer.apple.com/documentation/applicationservices]
- 取选中文本：`AXUIElementCreateSystemWide()` → `AXUIElementCopyAttributeValue(element, kAXSelectedTextAttribute, ...)`；失败再试 focused element 的 `kAXSelectedTextAttribute`。
- 限制：只有实现了 AX 的控件才拿得到；部分 Electron/Chromium 应用、游戏、远程桌面拿不到，需降级（OCR 框选 / 剪贴板）。
- 权限：辅助功能 TCC。**这是划词翻译的硬门槛**，必须做「未授权引导 + 降级」。

### 6.2 Windows：UI Automation

- `TextPattern.GetSelection()` 取当前选区文本范围；`RangeFromPoint` 做「鼠标位置附近」定位。[官方: learn.microsoft.com — System.Windows.Automation.TextPattern]
- 权限：无 TCC，但受 UIPI 限制（低权限进程读不到高权限窗口），跨位数/跨桌面（UAC 安全桌面）也拿不到。
- 降级：UIA 失败时走「Ctrl+C 读剪贴板 + 恢复」或 OCR。

### 6.3 统一抽象

建议在 Rust 侧定义 `SelectionReader` trait：`try_ax() -> Option<String>` / `try_uia() -> Option<String>` / `fallback_clipboard()` / `fallback_ocr()`，按平台实现，产品层只关心「拿到文本或明确失败」。

---

## 7. 音频回环（实时监听）

### 7.1 macOS

| 方案 | 版本 | 说明 |
|---|---|---|
| ScreenCaptureKit `capturesAudio` | macOS 13+ | `SCStreamConfiguration.capturesAudio = true`，`excludesCurrentProcessAudio` 排除自身；音频以 `CMSampleBuffer` 的 `AudioBufferList` 交付。[官方] |
| CoreAudio Tap | macOS 14.2+ | `AudioHardwareCreateProcessTap` + aggregate device，可按进程/进程组抓取，可 mute 原输出；需 `NSAudioCaptureUsageDescription` + 系统音频录制 TCC。[官方] |
| BlackHole | 全版本 | 虚拟 loopback 驱动，「零额外延迟」，需用户安装（`brew install blackhole-2ch`），工程上重、体验差。[官方: github.com/ExistentialAudio/BlackHole] |

**推荐**：macOS 13+ 走 ScreenCaptureKit（无需额外驱动），14.2+ 可选 CoreAudio Tap 做「按进程」抓取；BlackHole 仅作 ≤12.7.6 的兜底（Electron 官方文档同款结论）。[官方: electronjs.org/docs/latest/api/desktop-capturer]

### 7.2 Windows

- **WASAPI loopback**：`IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, ...)` 拿渲染端点 → `IAudioClient::Initialize` 传 `AUDCLNT_STREAMFLAGS_LOOPBACK` → `IAudioCaptureClient` 读样本。**仅共享模式**（`AUDCLNT_SHAREMODE_SHARED`）支持 loopback；Win10 1703+ 支持事件驱动 loopback（更早版本需 workaround）。[官方: learn.microsoft.com — Loopback Recording]
- 注意：默认抓「所有应用混音」；要按应用抓需 `IAudioClient` 的进程 loopback（Win10 2004+ 的 `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`）。

### 7.3 选型

- Tauri：Rust 侧直接封 `objc2`（ScreenCaptureKit）/ `windows` crate（WASAPI），音频帧走 §2.2 的本地 socket 进 Python ASR。
- Electron：`desktopCapturer` + `setDisplayMediaRequestHandler` 的 `audio: 'loopback'` 一行搞定（macOS 走 CoreAudio Tap / ScreenCaptureKit，Windows 走 WASAPI），但 macOS ≤12.7.6 不可用、14.2+ 需 `NSAudioCaptureUsageDescription`。[官方]

---

## 8. 权限

### 8.1 macOS（TCC）

| 权限 | 触发点 | 声明 |
|---|---|---|
| 屏幕录制 | ScreenCaptureKit / 截图 | `NSScreenCaptureUsageDescription` |
| 系统音频录制 | CoreAudio Tap / SCK 音频 | `NSAudioCaptureUsageDescription`（14.2+ 必需） |
| 辅助功能 | AX 划词 | 无 Info.plist key，走 `AXIsProcessTrustedWithOptions` 弹窗 |
| 麦克风 | 实时语音（可选） | `NSMicrophoneUsageDescription` |

**关键坑**：屏幕录制/系统音频授权后**需要重启 App 才生效**；从终端/IDE 直接跑时，TCC 归属「终端」而非 App，必须在打包后复测。[官方]

### 8.2 Windows

- 无 macOS 式 TCC 弹窗；屏幕捕获无全局许可，但 Win11 有系统「隐私指示器」（任务栏）。
- UIPI：低权限进程读不到高权限窗口（UIA/剪贴板都受影响）。
- 麦克风：走「设置 → 隐私 → 麦克风」。

### 8.3 降级策略（两端统一）

```
能力不可用 → 明确状态（UI 提示「需要 X 权限」+ 一键跳设置）
           → 降级路径（划词 AX 失败 → 剪贴板 → OCR）
           → 记录原因，不静默失败
```

---

## 9. 签名、公证、自动更新

### 9.1 macOS

- 证书：`Developer ID Application`（App Store 外分发）。本地用 keychain 身份，CI 用 `APPLE_CERTIFICATE`（base64 p12）+ `APPLE_CERTIFICATE_PASSWORD`。[官方: tauri.app/distribute/sign/macos]
- 公证：`APPLE_API_ISSUER` + `APPLE_API_KEY` + `APPLE_API_KEY_PATH`（App Store Connect API），或 `APPLE_ID` + `APPLE_PASSWORD`（app-specific）+ `APPLE_TEAM_ID`；构建后自动 notarize + staple。[官方]
- 硬门禁：sidecar 二进制、`Info.plist` 里的 usage description、Hardened Runtime 都要在公证前处理好；否则公证失败或运行被 Gatekeeper 拦。

### 9.2 Windows

- 证书：OV（组织验证）或 EV（扩展验证）代码签名证书；Win11 开 Smart App Control 时**未签名应用直接被拦**，且只能整体关闭，不能单独放行。[官方: tauri.app/distribute/sign/windows]
- 方式：本地 keystore（`certificateThumbprint` + `digestAlgorithm` + `timestampUrl`）；CI 用 `WINDOWS_CERTIFICATE`（base64 pfx）；或 Azure Key Vault / Azure Trusted Signing（`signCommand` 自定义）。[官方]

### 9.3 自动更新

- **Tauri**：`tauri-plugin-updater`（2.14.1）。**签名强制**（`pubkey` 校验，不可关闭）；`endpoints` 支持 `{{current_version}}/{{target}}/{{arch}}` 或静态 `latest.json`（GitHub Releases / S3）；Windows 有 `installMode`（passive 默认 / basicUi / quiet）。[官方: tauri.app/plugin/updater]
- **Electron**：`autoUpdater` + Squirrel（macOS `releases.json` / Windows `RELEASES` + `.nupkg`）；或用 `update.electronjs.org`（仅公开 GitHub 仓库 + 已签名）。[官方: electronjs.org/docs/latest/tutorial/updates]
- 建议：Tauri 走「GitHub Releases + 自建分发端点」，私钥离线保管（丢失即无法再发版）。

---

## 10. 实时监听延迟预算

> 下列为**工程估算**（[推断]），按「采集 → 预处理 → ASR → MT → 渲染」逐段列出，用于定 SLA 与选型，非实测。

| 阶段 | 预算 | 依据 |
|---|---|---|
| 采集缓冲 | 10–50ms | CoreAudio/WASAPI 共享模式缓冲，随设备驱动 [推断] |
| 重采样 / VAD 切帧 | 10–30ms | 16kHz 单声道，Rust 侧 [推断] |
| 帧化 / 编码 | 20–40ms | 20ms 帧 + 少量开销 [推断] |
| ASR partial 首字 | 本地 100–400ms / 云端 150–600ms | 流式 partial 模型 [推断] |
| 机器翻译 | 30–150ms | 短句，本地或小模型 [推断] |
| 渲染 | 16–33ms | 60fps [推断] |
| **partial 合计** | **本地 ≈200–700ms / 云端 ≈250–900ms** | |
| **final 落定** | **本地 ≈0.5–1.5s / 云端 ≈0.6–2.0s** | |

关键约束：
- 端到端 < 1s 是「可接受」体验线；< 500ms 需要本地 ASR + 本地 MT + 流式渲染。
- 云端 ASR 的 RTT 是最大不确定项，需按区域选点 + 连接复用。
- 「final 落定」允许更慢，但 partial 必须持续刷新，否则用户感知为卡顿。

---

## 11. 风险与真机复测项

### 11.1 已知风险

1. **WKWebView vs WebView2 渲染差异**（Tauri）：字体、滚动、`backdrop-filter` 等在两端口径不同，需真机截图对比。
2. **TCC 归属**：从终端/IDE 启动时权限归属错误，必须打包后复测（§8.1）。
3. **ScreenCaptureKit 授权后需重启 App**：产品要有「授权后引导重启」。
4. **Windows 黄框**：Windows.Graphics.Capture 会画黄框，悬浮窗/截图翻译需评估是否可接受（可用 `SetIsBorderRequired` 尝试关闭，需验证系统版本支持）。
5. **sidecar 孤儿进程**：崩溃/强杀后可能残留，需进程组管理 + 启动时清理。
6. **公证失败**：sidecar、`Info.plist`、Hardened Runtime 任一未处理都会阻塞发布。
7. **UIPI 跨权限**：Windows 下划词读不到管理员窗口，需明确降级。

### 11.2 必须真机复测（[待测]）

- [ ] macOS 13 / 14.2 / 15 三档：ScreenCaptureKit 音频 + CoreAudio Tap 可用性、TCC 弹窗文案。
- [ ] macOS 12.7.6 及以下：BlackHole 兜底链路。
- [ ] Windows 10 1703 / 10 2004 / 11：WASAPI loopback（含按进程 loopback）、黄框、UIPI。
- [ ] 两端：全局热键被占用时的失败反馈、媒体键授权。
- [ ] 两端：划词 AX/UIA 在 Chrome、Edge、VS Code、微信、Office 下的命中率。
- [ ] 端到端延迟：本地 ASR、云端 ASR 各跑一组语料，量化 §10 预算。
- [ ] 打包：macOS 公证 + 首启、Windows 签名 + Smart App Control 放行。
- [ ] 自动更新：macOS `.tar.gz` + 签名、Windows NSIS passive 模式全流程。

---

## 12. 参考来源

- Tauri 2 文档：`https://tauri.app/`（sidecar / global-shortcut / clipboard / updater / sign/macos / sign/windows / webview-versions / calling-frontend / calling-rust）
- Electron 文档：`https://www.electronjs.org/docs/latest/`（process-model / desktop-capturer / global-shortcut / updates）
- Apple：`https://developer.apple.com/documentation/screencapturekit`（SCStreamConfiguration.capturesAudio、Capturing screen content in macOS、SCScreenshotManager）、`https://developer.apple.com/documentation/coreaudio/capturing-system-audio-with-core-audio-taps`、AXIsProcessTrustedWithOptions
- Microsoft：`https://learn.microsoft.com/en-us/windows/`（Windows.Graphics.Capture screen-capture、WASAPI Loopback Recording、UI Automation TextPattern）
- BlackHole：`https://github.com/ExistentialAudio/BlackHole`
- 版本：crates.io（tauri 2.13.0、xcap 0.9.11、tauri-plugin-global-shortcut 2.4.1、tauri-plugin-clipboard-manager 2.5.0、tauri-plugin-updater 2.14.1）、npm（electron 45.6.0、@tauri-apps/api 2.13.0）、PyPI（pyinstaller 6.22.3）
