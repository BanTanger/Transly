# Transly 技术方案
采用 Rust 单一所有者协调六条翻译管线、语音录制与屏幕字幕条会话，Python 负责提取与识别，llama-server 负责本地翻译，WebView 只呈现受限投影，按 M0–M6 交付可运行桌面产物。

## 决策

本文件是待实现的技术契约，不表示仓库已有应用。产品范围见 [产品规格](spec.md)，逐票执行见 [实施计划](implementation.md)。七份 `docs/design/`（15–18、20–22）是领域与平台细则的事实源。本文件只收口模块、调用方向和实施依赖。

| 决策点 | 结论 | 理由 | 证据 |
|---|---|---|---|
| 业务与系统所有权 | Rust 拥有 Job、SQLite、Asset、凭据引用、进程与资源调度。Python 和 WebView 不写库 | 状态迁移、取消与提交有唯一裁决者 | `15-data-model.md` §2.7、§2.11；`20-desktop-integration.md` §1 |
| 仓库组织 | 五个 Rust crate；Python 按阶段能力分包；前端采用 Vite + TypeScript，沿用现有 HTML 与 CSS 设计 | 以已定的捕获、存储、进程边界分模块，不再引入 UI 框架和第二套状态管理 | [推断] 本文 §契约；现有 handoff；Jev 本次组织选择 `five_vanilla`，confidence=0.998 |
| 调度方向 | Rust 驱动 Stage 图，Python 执行获准的阶段，LLM 请求始终由 Rust 发起 | Python 不启动 llama、不拥有 GPU 租约，也不成为第二个 Job 调度器 | `16-model-manager.md` §7；`20-desktop-integration.md` §1–§2 |
| 错误与恢复 | 最终单元原子提交，显式 resume 才恢复中断 Job。本地失败保留原文，不转云 | 不能把进程恢复等同于业务重放 | `15-data-model.md` §2.7；`16-model-manager.md` §7–§8 |
| 设置唯一来源 | 仅 canonical Settings；`theme` 使用 `quiet/liquid/paper/swiss/terminal/bento`，默认 `quiet` | 六套主题与 `data-theme` 一致，没有单独明暗开关；桌面设置与视频设置不能另建配置文件 | `15-data-model.md` §2.10；`18-video-link.md` §契约；`20-desktop-integration.md` §4；handoff `tokens.css` |
| 分发边界 | private 个人自用；macOS ad-hoc + 稳定 DR；Windows per-user NSIS 不签名；手动替换 | 不引入账号、遥测、商店、自动更新与发布服务器 | `20-desktop-integration.md` §5–§6 |
| 语音与画面字幕的算力边界 | 录制停止后入队转写；画面字幕离线抽帧；字幕条只做识别不做翻译 | 首版没有一条链路需要在说话时出结果，算力可以串行，质量可以升到批量档 | `spec.md` F4、F6；`research/19-realtime-viability.md` §5–§7 |
| 字幕条边界 | 会话，不是 Job；时钟与 cue 选择在 Rust 纯函数，Python 只返回识别文本 | 显示路径不能依赖 IPC 往返，常驻会话也不能进入 Job 状态机 | `spec.md` §2.3；`research/19-realtime-viability.md` §6.6 |

## 契约

### 1. 系统总览与所有权

下图只表示业务调用。平台进程树、macOS guard、Windows Job object、探针与退出状态机直接引用 [桌面集成 §1](design/20-desktop-integration.md#1-进程拓扑与状态机)，不另设一份状态机。

```mermaid
flowchart LR
	U[用户动作] --> W[受信 WebView]
	W -->|受限 command 和分页| A[Rust app 组装与调度]
	A --> C[core 领域与 Stage 图]
	A -->|权限与文件授权| N[capture 原生输入]
	A -->|短事务与原子资产提交| S[store]
	S --> D[(SQLite WAL 与 Asset)]
	A --> R[runtime 进程与资源]
	R -->|stdio JSONL 控制和分离音频流| E[Python engine]
	R -->|本机 HTTP 与 SSE| L[llama-server]
	E -->|受限阶段结果| A
	L -->|译文与用量| A
	A -->|摘要与有界事件| W
```

| 运行方 | 拥有的状态与职责 | 不拥有的能力 |
|---|---|---|
| Tauri Rust app | 数据根排他锁、canonical Job、数据库写线程、文件授权、捕获设备、运行时句柄、GPU 租约、模型安装记录、OS secret store | 不在 WebView 暴露 shell、socket、任意文件读写或原始日志 |
| Python engine | OCR、ASR、PDF、网页提取、图像处理的模型 session 与临时计算；视频任务中的 CookieJar；请求内取消令牌 | 不写 SQLite，不选全局资源，不启动 llama，不自动下载模型，不接触云 API key |
| llama-server | 当前单模型的权重、KV、单 slot 推理与 SSE | 不拥有 Document、Job、模型目录管理或重试决策 |
| WebView | 启动器、文档、检查器、偏好与历史的视图状态；当前订阅游标 | 不保存 canonical Job，不持凭据、原始 URL 会话、绝对路径或 llama 地址 |

六条管线的调用顺序、数据所有权与失败路径见 [后端流程](backend-flows.md)；本文件只保留模块边界与共享契约。

Rust 到 engine 的控制面用 stdio JSONL。录制音频与字幕条的区域帧用 macOS UDS 或 Windows named pipe 的二进制通道。Rust 到 llama 在 macOS 用私有 UDS 上的 HTTP，在 Windows 用随机 loopback 端口与随机 key。Python 不监听 HTTP，WebView 不直连任何运行时。具体权限遵循 #20 §3，nonce、字节预算与探针遵循 #20 §2。

字幕条不是 Job。它没有 Stage、不写库、不产生 Document，只有内存里的 `bar_session_id`、已解析 cue 表、可选区域坐标与一个单调时钟。播放本身不请求屏幕捕获；只有用户显式开启“画面校准”时才请求屏幕录制并框选区域。Python 只负责对区域帧做识别并返回文本与置信度，选哪一条 cue、什么时候显示、何时隐藏全部由 Rust 的纯函数决定，因此显示路径不依赖 IPC 往返。

### 2. 可直接建立的仓库骨架

下表是目标路径，不是当前文件清单。五个产品 Rust crate 的 workspace members 为 `src-tauri` 与四个 `crates/*`，另有不随用户包分发的 `tools/driver` 开发工具 member。`src-tauri` 就是 app crate，不另建同职能的 `crates/app`。

| 路径 / crate | 一句话职责 | 允许依赖 |
|---|---|---|
| `src-tauri/` / `transly-app` | Tauri command、窗口、托盘、原生动作、Stage 驱动与业务结果提交的组装点 | core、capture、runtime、store |
| `crates/core/` / `transly-core` | 实体、Stage 图、Job 合法迁移、指纹、关键词、上下文与来源校验、cue 匹配与字幕条时钟的纯逻辑 | 通用类型和序列化库；不依赖其他业务 crate、Tauri 或数据库 |
| `crates/capture/` / `transly-capture` | macOS 与 Windows 的截图、选区、剪贴板、音频、屏幕字幕区域、权限和显示器坐标实现 | core；原生 OS 库 |
| `crates/runtime/` / `transly-runtime` | engine 与 llama supervisor、模型安装、硬件探测、队列、租约、音频与视频帧传输、HTTP provider 和 secret adapter | core；不直接调用 store 或 capture |
| `crates/store/` / `transly-store` | SQLite 写线程、迁移、读投影、Asset 原子提交、导入导出与一致性备份 | core；SQLite 和文件系统库 |
| `tools/driver/` / `transly-driver` | 不随用户包分发的开发场景 runner；从产品 command 面驱动真实 app 组装并输出场景结果 | 五个产品 crate（含 app）；自身不被产品 crate 依赖，`check-dependencies.py` 只为它放行 app 依赖 |
| `contracts/` | 由 core 权威类型生成的 JSON Schema、前端类型和 Python 校验输入 | 生成工具读取 core；生成文件禁止手改 |
| `engine/entry.py` | PyInstaller 入口，只启动协议控制循环与生命周期监视 | `engine/transly_engine` |
| `engine/transly_engine/protocol/` | 解析协议、校验版本、管理取消、音频端点与白名单结果 | 生成契约；不依赖具体管线 |
| `engine/transly_engine/pipelines/` | T10 冻结 Stage dispatcher 与注册发现；能力票独占 `registrations/<能力>.py`，与 Rust `pipeline_handlers/<能力>.rs` 接通实际处理函数 | 下列能力包和生成契约；不写 Job 状态，不加载用户插件 |
| `engine/transly_engine/ocr/` | comic-text-detector、manga-ocr、RapidOCR、坐标与阅读顺序提取；字幕条会话的常驻识别入口 | 图像依赖与生成契约；不依赖 pipelines |
| `engine/transly_engine/asr/` | 音频规范化、VAD、SenseVoice、turbo 平台 adapter 与 chunk 边界 | 原生 ASR 库或受控 whisper 运行时；不依赖 pipelines |
| `engine/transly_engine/translate/` | 分句、上下文、术语输入和译文 ID 对齐的转换辅助 | 生成契约；不连接 llama 或云端 |
| `engine/transly_engine/image/` | 取色判定、LaMa tile、CJK 字体排版与图像导出 | 图像与字体依赖；不自行请求模型资源 |
| `engine/transly_engine/pdf/` | 逐页分类、字符坐标、渲染、回填与 PDF 装配 | ocr、image；不反向调用 pipelines |
| `engine/transly_engine/web/` | 静态正文、隔离动态渲染、正文图片与 DOM provenance | 网络与 HTML 依赖；图片处理交还 pipelines |
| `engine/transly_engine/video/` | 单媒体探测与解析（本地文件或链接）、字幕选择、cookie 内存适配与受控下载 | asr 的音频规范化能力；不反向导入 pipelines 或字幕业务 |
| `engine/transly_engine/subtitle/` | 本地与平台字幕解析、源 cue 映射、重排与格式输出 | translate 的纯文本辅助；不依赖 video |
| `engine/transly_engine/hardsub/` | 离线画面字幕：抽帧、区域哈希去重、逐帧识别、cue 归并与时间码生成 | ocr、subtitle；只做批量任务，不跑常驻环路，不依赖 video |
| `frontend/src/app/` | T31 前置窗口宿主与 mount 契约；T21 完成六入口、统一文档和跨功能组装 | features、components、ipc、generated |
| `frontend/src/features/` | T32 的 `quick-result`、T33 的 `speech` 先交付；其他 feature 在 T31 宿主独立接入，T21 完善 `launcher/document` | components、ipc、generated；各 feature 不互相导入，共用视图放 components |
| `frontend/src/components/` | handoff 定义的输入框、进度卡、检查器、开关与浮层 | styles、generated；不导入 features |
| `frontend/src/ipc/` | invoke、Channel ack、快照重连、分页与取消的单一 adapter | generated；不导入视图 |
| `frontend/src/generated/` | 由 core 生成的 TypeScript 类型与 command 描述；构建期生成，禁止手改 | 不依赖视图 |
| `frontend/src/styles/` | 本地纳入的 handoff token 与六主题样式 | 不依赖业务模块 |
| `eval/` | 固定语料、policy、真实业务 adapter 与报告工具 | 产品入口与测试 driver；产品不反向依赖 eval |
| `packaging/`、`scripts/`、`tests/` | 构建清单、分平台打包、跨进程场景与安装验证 | 调用产品命令；业务库不导入这些目录 |

依赖总方向为 `app → capture/runtime/store → core`。capture、runtime、store 是同层模块，禁止互相引用。runtime 产生模型安装完成事件，由 app 交 store 提交 Asset；store 的读取结果由 app 传 runtime。避免为打破循环引入全局 service locator。Python 的方向为 `protocol → pipelines → 能力包 → generated contract`。能力包之间只允许表内列出的边，hardsub 只依赖 ocr，不形成反向导入。

### 3. 共享接口与契约冻结

| 接口 | 实现与消费方 | 必须成立的条件 |
|---|---|---|
| canonical types 与 Stage registry | core 生成 Rust 校验、JSON Schema、Python 与前端投影 | 持久化形状以 #15 为准；新增字段同时更新生成器、SQL 检查与边界 fixture |
| 错误码分层 | core 定义 ErrorCode、Warning 与传输码；Rust 在边界映射 | `Job.error` 只落 ErrorCode；传输码只在 IPC 事件；#18 的 VL_* 只作 `domain_code`；未知组合拒绝 |
| `create_job / resume_job / cancel_job` | app 调 core 和 store，再提交 runtime | 同 request_id 幂等；generation、输入与执行指纹可核验；取消阻止迟到结果提交 |
| `engine.run` | runtime 发送，protocol 路由到 pipelines | #20 `v/kind/engine_generation` 是外层传输信封；#15 `schema_version/job_id/generation/unit_key/stage` 是内部单元契约，不保留两套相互转换的业务实体 |
| `acquire_runtime / release_runtime` | app 请求，runtime 唯一实现 | Python 只收到当前获准模型与能力；lease 不写数据库；释放确认或进程 wait 后才交接 |
| `commit_unit` | app 把已核验的单元交 store | 同事务提交 Translation、cue、Asset 元数据与 checkpoint；状态、generation、cancel_requested 在事务内再验 |
| `bar_session.start / tick / stop` | app 发起，runtime 转发；播放只读 cue 表，只有开启画面校准才由 capture 供区域帧、engine 的 ocr 常驻识别 | 有 `bar_session_id`，无 job_id、无 Stage、不写库；返回 `{text, confidence}`，不返回时间码或译文；stop 后释放识别会话与订阅。只播放时不请求屏幕或辅助功能权限 |
| `list_segments / list_text_blocks / read_text_range` | store 查询，app 暴露，ipc adapter 消费 | 使用 #15 分页、Unicode scalar 范围、revision 和字节预算，不在事件推全文 |
| `eval adapter` | `eval/run.py` 调用真实 pipelines 与 Rust host | 评测不得另写翻译或绕过真实 OCR / ASR；golden 仅由评测阶段读取 |

[推断] `engine.run.params` 统一为 `{job_id,generation,input_refs,options,unit}`。`options` 是 #15 的 Job.options 快照，`unit` 为 `{stage,unit_key,input_fingerprint,execution_fingerprint,payload}`。`payload` 是对应阶段的封闭联合，拒绝未知字段。外层 `request_id` 与内部单元请求一致。engine 的 response.result 返回 #15 的 `unit_result` 载荷。该封装只补齐 #20 方法签名和 #15 业务载荷的嵌套关系，不新增 Job 状态或 Stage。T02 先生成并冻结这些跨语言 fixtures，再编写消费方。

字幕条的 cue 匹配与时钟选择是 core 的纯函数：输入 `(cue 表, 当前指针, 时钟毫秒, 识别文本, 识别置信度)`，输出 `(目标 cue 序号, 分数, 状态)`。它不读文件、不调用模型、不碰窗口，因此可以用固定 fixture 单测误跳与漏匹配。Python 一侧只产出文本与置信度，时间码与译文都在 Rust 手里，边界与 §6.7 的合并规则一致。

Settings 也在 T02 一次收口。除了 #15 的语言、质量、历史和 Provider 引用，必须纳入 #18 的 `video_link`、#20 的桌面字段及 `desktop.speech_bar`（宽度、字号、不透明度、文字色、归一化位置、锁定、画面校准开关）。`desktop.shortcuts` 包含 `launcher/selection/screenshot/speech`，每项允许 null；两项默认全局快捷键按 #20，其余未绑定。悬浮球开关和归一化位置、自动划词开关、登录启动与音频设备选择留在本机 Settings。系统实际权限不存作永久授权。`theme` 是六主题单字段，不新增 `appearance_mode`。`Job.options.polish` 默认 false，只有用户显式触发才运行。设置导出只含可移植白名单，绝不导出 Provider 引用、设备、热键授权或会话凭据。

T10 冻结 Rust/Python Stage 注册发现协议，T11/T13/T14/T15/T16/T17/T19 拥有各自注册文件及产品入口调用检查。T35 独占 hardsub 注册，新增画面字幕 Stage 但不新增 Pipeline。T31 在消费方开工前交付可运行 UI 宿主、IPC、command 注册生成器、feature/preference mount v1 与 fixture。T22/T24 分别写偏好外壳与 provider 子模块，T21 只验最终组合。能力票拥有独占 command/mount 描述，不等待 T21 补注册。

### 4. 关键选型与许可证

精确版本、模型 revision、权重摘要与全部传递依赖必须进入锁文件和构建清单。研究没有给真实 SHA-256 时不能发布占位清单。下列许可是选型口径，不代替固定产物审计。

| 层 | 结论 | 许可证 / 分发限制 | 证据 |
|---|---|---|---|
| 桌面壳 | Tauri 2，系统 WKWebView / WebView2 | Tauri 为 MIT 或 Apache-2.0；系统 WebView 受各平台条款约束。精确随包 notices [待测] | `research/07-desktop-shell.md` §0.1、§1.1；`research/14-packaging.md` §1 |
| Python 运行 | CPython 3.12 + PyInstaller onedir | CPython PSF；PyInstaller GPL-2.0-or-later 及 bootloader exception，例外不替依赖授权。锁定发行物的 LICENSE [待测] | `research/07-desktop-shell.md` §2.1；`research/14-packaging.md` §2 |
| LLM 运行时 | 自托管单模型 llama-server，不用 router | MIT；相邻动态库 notices 一同保留 | `research/13-runtime.md` §0、§2、§5 |
| 翻译模型 | GPU 默认 Qwen3-8B Q4_K_M，CPU 默认 Qwen3-4B；Hunyuan 只显式选用 | Qwen3 Apache-2.0；Hunyuan 腾讯社区许可，有地域与用途限制，确认前禁启用 | `research/01-local-models.md` §二、§三、§六；`16-model-manager.md` §3 |
| 漫画检测与 OCR | comic-text-detector ONNX + manga-ocr；常规图片和扫描 PDF 用 RapidOCR | detector 代码 GPL-3.0，权重单独核验，仅本 private 集成；manga-ocr Apache-2.0，RapidOCR 代码 Apache-2.0，模型 PaddleOCR Apache-2.0，推理依赖逐项核验 | `research/03-ocr.md` §3、§6；`research/04-image-pipeline.md` §7；`16-model-manager.md` §3；RapidOCR README |
| PDF | pypdfium2 渲染、pdfplumber 提取、pypdf 装配；不用 PyMuPDF | pypdfium2 绑定 Apache-2.0，PDFium BSD-3-Clause；pdfplumber MIT；pypdf BSD-3-Clause | `research/05-pdf.md` §3、§5、§7、§9 |
| 图像修复与排版 | 纯色取色优先，否则原版 LaMa；CJK 排版独立实现 | LaMa Apache-2.0；不用许可未核清的漫画微调权重，不用 AOT-GAN，不复制 GPL 项目排版代码；字体逐文件保留许可 | `research/04-image-pipeline.md` §3.3、§4、§7；`16-model-manager.md` §3 |
| ASR / VAD | zh/yue 用 SenseVoice CPU；其余优先 turbo，macOS / Vulkan / CPU 用 whisper.cpp，Windows NVIDIA 可选 CT2（batch=1） | SenseVoice、Whisper、whisper.cpp、faster-whisper、CT2、Silero VAD 按 MIT 管理；转换权重及平台库单独入清单 | `research/06-asr-subtitles.md` §0.1、§1、§4；`16-model-manager.md` §3 |
| 网页提取 | Trafilatura 静态优先，SPA 用系统已安装的 Chrome/Edge 渲染 | Trafilatura 1.8+ 为 Apache-2.0；渲染走 DevTools Protocol，浏览器与自动化驱动都不随包，不附着用户 profile | `research/09-web-extraction.md` §0、§1、§3 |
| 视频解析 | 锁定 yt-dlp Python API，带本项目内存快照适配；FFmpeg 只做规范化 | yt-dlp 主项目 Unlicense，完整依赖独立审计；FFmpeg 取 LGPL 配置，禁入未声明 GPL/nonfree 构建。此二项固定产物许可 [待测] | `research/06-asr-subtitles.md` §6；`research/10-browser-cookies.md` §四、§五；`18-video-link.md` §yt-dlp参数集 |
| 本地打包 | macOS `.app` 后处理签名后 `ditto` zip；Windows per-user NSIS | 保留 Tauri、NSIS、Python 和全部动态库的 notices；无证书服务或 updater | `research/14-packaging.md` §0–§3；`20-desktop-integration.md` §5 |

表中标 [待测] 的许可字段是固定依赖产物的核验动作，不是允许采用未知许可组件。无法核清的产物不得进入安装包或模型 catalog。

## 流程

### 1. 每条管线共享的提交与失败规则

Stage 只能使用 [#15 §2.7](design/15-data-model.md#27-job-阶段状态机与幂等) 的枚举。下载模型、等待权限、租约与进程 starting 是操作或 Job 子状态，不能发明 `load_model` 等新 Stage。

1. app 校验用户输入与文件授权，固定 Job.options、Profile revision、输入指纹和执行指纹。持久文件先成为 Asset。临时 URL 和授权仅留内存。
2. runtime 按阶段申请资源。未获资源的 Job 进入 waiting_resource，不让 Python 自己排一份 GPU 队列。
3. Python 返回带 `job_id/generation/unit_key` 的阶段结果。Rust 校验稳定 ID、几何、来源、数量与版本，再提交单元。关键词在任何翻译前计算，命中项保留原文，不进模型或修复 mask。
4. 临时文件 `.part` 经 fsync 和原子 rename 后，store 才提交其 Asset 引用与 checkpoint。已提交单元复用，未提交结果只展示。
5. 失败只重试明确 retryable 且输入快照相符的阶段。崩溃、取消或已提交单元后的推理不自动重放。模型 OOM 只按 #16 的固定有界本地链处理。
6. export 成功必须先有完整原子输出。普通任务 cleanup 失败附警告并登记残留，不丢弃已提交译文；视频任务按 #18 的更严格规则，在临时会话清理未完成时不得显示成功，阻止新的 video worker 并提供重试清理。显式 resume 校验全部 checkpoint；易失输入缺失进入 waiting_input。

以下六张表的顺序就是调用链。表内“提交”均由 Rust 完成。

### 2. 字幕 `subtitle`

| Stage 序列 | 跨模块调用 | 持久化时机 | 失败、重试与降级 |
|---|---|---|---|
| `ingest → parse_subtitle → segment` | app → store 复制源字幕；runtime → Python subtitle / translate | 源 Asset + Document + queued Job；合法源 cue、Segment 与映射按单元提交 | 编码、格式或非法时间返回输入错误，保留源，不伪造空字幕；修改输入创建新 Job |
| `screen_keywords → translate` | core 关键词、上下文与术语 → runtime LLM → app | flags 先提交；每句最终 Translation 与 checkpoint 同事务 | 缺模型等待；本地失败保留原文；已提交单元后中断不自动重播 |
| `reflow_subtitles → export → cleanup` | Python subtitle → app QA → store 原子导出 | 目标 cue 引用 Translation 快照；最终 srt/ass/vtt Asset 后提交成功 | QA 不过保留可编辑译文，报 SUBTITLE_QA_FAILED；修正或显式重试，不静默截断 |

本地用户入口只接受 spec 的 UTF-8 SRT。ASS/VTT 与五种平台格式的内部解析服务容器字幕和视频来源，不扩展成本地导入或通用字幕编辑器。用户可校正源文、译文和阅读顺序，app 调 core 计算 revision 与 stale，再由 store 原子保存；重排与导出读取选定 Translation 快照，不隐式重新推理。

### 3. 音频 `audio`

| Stage 序列 | 跨模块调用 | 持久化时机 | 失败、重试与降级 |
|---|---|---|---|
| `ingest → vad → transcribe` | app → store；runtime → Python asr，必要时调用平台 whisper adapter | 持久源音频先提交；VAD 与 ASR chunk 按绝对时间及稳定 locator 提交，记录 committed_until_ms | VAD 静音不造句；缺模型 waiting_input；ASR OOM 仅 GPU→CPU 一次，输入保留 |
| `segment → screen_keywords → translate` | Python 分句 → core → runtime LLM | Segment、源 cue 映射与最终译文分单元提交 | 断点从已提交边界加 overlap 重读，只替换未提交尾部；旧 generation 不落库 |
| `reflow_subtitles → export → cleanup` | 复用字幕重排与导出，不另写音频专用字幕器 | cue QA 与最终文件原子提交 | 取消保留已提交转录和译文；已提交内容可继续读取，不隐式删除源 |

普通音频入口只接受 spec 的 WAV/MP3/M4A/FLAC 白名单；视频文件属于 §7 的入口，不混入音频路径。媒体 adapter 内部若收到已授权的带文本字幕容器，先取用户外挂或内嵌文本字幕并走 subtitle 路径；图形字幕不是文本，走 §7 的 `ocr_bitmap_subtitle`。这是媒体内部字幕优先路由，不新增 Stage。屏幕上烧录的字幕只在 §7 的本地文件分支处理，不存在实时环路。

### 4. 网页链接 `web_link`

| Stage 序列 | 跨模块调用 | 持久化时机 | 失败、重试与降级 |
|---|---|---|---|
| `resolve_link → extract_web` | app 校验 URL → Python web，静态提取不足且符合 SPA 条件时隔离渲染 | 只提交清洗后的正文结构与可保留的无 query 来源；不存原 HTML、登录态或签名 URL | 逐跳公网目标校验；登录墙、付费墙与访问限制停止；系统浏览器缺失则明确不可渲染，不伪称静态提取完整 |
| `fetch_images → segment` | Python web 下载正文图片；pipelines 保留 DOM provenance | 图片按 Asset 提交；正文块、图位置与稳定顺序提交后提高 revision | 图片失败记录 ASSET_MISSING，正文仍可译；不下载页面装饰、不无限重试 |
| `screen_keywords → translate` | core → runtime；正文图片子任务使用 `detect_text → ocr → segment → screen_keywords → translate → repair_image → typeset` | 正文句与图片气泡各按稳定单元提交，图片仍属于同一 Job / Document | OCR 不可靠时保留原图，不用 VLM 伪造坐标，不擦除未翻译文字 |
| `export → cleanup` | app 阅读投影与 Python 图像输出 → store；json 走 DocumentExport，图片走 png/webp | 形成可重新打开的文档与所选导出快照 | 原 URL 内存丢失且需重抓时 waiting_input；不从日志恢复 query |

[推断] 动态渲染仅启动新的无登录态临时上下文，不附着用户正在使用的浏览器，不安装反检测或绕过插件。受支持浏览器缺失时明确不可渲染，提供粘贴正文、截图翻译、导入 PDF 三个入口，不自动安装浏览器。

### 5. 语音录制 `speech`

| Stage 序列 | 跨模块调用 | 持久化时机 | 失败、重试与降级 |
|---|---|---|---|
| `capture_audio → ingest` | capture 原生回环或显式麦克风 → 二进制通道 → Python 边收边写临时 WAV | 录完才登记 `job_temp` 音频 Asset；未显式保存不转持久 | 权限拒绝、设备丢失或空间不足立即停并保留已录部分；系统声失败不自动换麦克风 |
| `vad → transcribe` | runtime → Python asr；按绝对时间与稳定 locator 提交 chunk | 已提交 ASR 边界可恢复，不改写已提交 cue | 缺模型 waiting_input；OOM 仅一次 GPU→CPU；录制期间不启动任何推理 |
| `segment → screen_keywords → translate` | Python 分句 → core → runtime LLM | 与 §3 音频管线相同的单元提交 | 断点从已提交边界加 overlap 重读，不重复台词 |
| `reflow_subtitles → export → cleanup` | 复用字幕重排与导出，不另写录音专用字幕器 | 结果文档与所选导出原子提交；临时 WAV 删除 | 取消保留已提交转录；录音默认不进入资产 |

与 §3 共用 ASR、分句、翻译与字幕导出，差别只在输入：文件来自 picker，录制来自设备。停止录制才入队，队列与批量任务同一套。`design/15-data-model.md` §2.12 已改为录制 Asset 与普通 Job 模型；没有环形缓冲、partial 或文本窗口。替代原因见 `research/19-realtime-viability.md` §7。

### 6. 截图划词及文件 `capture`

| Stage 序列 | 跨模块调用 | 持久化时机 | 失败、重试与降级 |
|---|---|---|---|
| `capture_input` | app → capture AX / UIA 或原生区域截图；文件 picker 发授权 | 成功捕获才建立源 Asset / Document / Job；Esc 不建空 Document | 按 #20 的显式动作链 AX / UIA → 经同意剪贴板 → 显式区域 OCR；密码框与高权限控件不绕过 |
| 文本直接 `segment`；图像 `detect_text → ocr → segment` | runtime → Python ocr；漫画右→左排序与竖排结构 | 持久图、归一化 TextBlock、容器顺序与 Segment 单元提交 | 缺任一漫画必需模型则暂停；OCR 低置信度保留原图和警告，不生成成功空译文 |
| `screen_keywords → translate` | core → runtime LLM，漫画提供整页上下文并按 Segment ID 返回 | Translation 保留版本和实际执行指纹，不改稳定布局身份 | 漫画一气泡变化使同页上下文 stale；人工顺序与人工译文不得被重算覆盖 |
| 图像回填 `repair_image → typeset`，随后 `export → cleanup` | Python image 取色或 LaMa → CJK 排版 → store | 页 / tile 产物及最终 png/webp/pdf；文字结果可导出 DocumentExport json | LaMa 不可用则等待，不用缩图或不修复冒充成功；溢出明确标 QA，不裁掉字形过关 |

PDF 是本入口的文件变体，不增加第七个入口。其前置 Stage 为 `ingest → render_pages`，逐页以文本层直接 `segment`，扫描区域走 `detect_text → ocr → segment`。之后使用相同关键词、翻译、回填与导出阶段。文本层不需图像修复时跳过 `repair_image`。Python pdf 保留正向页面 Asset、CropBox、旋转和跨页源范围，Rust 保证一个跨页句子仍是一个 Segment。每页提取和排版产物可提交，重试只撤销损坏页及依赖单元。

### 7. 视频 `video`

两个输入：本地文件与链接。都先探测再分支，命中即停，不重复消耗算力。

| Stage 序列 | 跨模块调用 | 持久化时机 | 失败、重试与降级 |
|---|---|---|---|
| `ingest → probe_media` | app 授权文件或 URL → Python video；ffprobe 只读容器，不下载 | 只提交安全媒体元数据与当前 Job；URL 与签名地址不持久化 | 无音轨、无字幕轨、超时长分别记录为后续分支依据；不先下音频 |
| 文本轨 `select_subtitle → parse_subtitle` | 内嵌、同名外挂或平台人工/自动字幕；subtitle 包解析五种格式 | 合法 cue 与映射完整后提交，命中即结束 | 无效候选按 #18 顺序试下一项；网络/登录错误不伪称无字幕 |
| 图形轨 `extract_bitmap_subtitle → ocr_bitmap_subtitle` | ffmpeg 解出 PGS/VobSub 位图流，Python ocr 逐张识别 | 每张位图与其 PTS 成为 cue 后提交 | 位图损坏跳过该条并计数，不丢整轨；不导出空白 cue |
| 画面字幕（仅本地） `detect_region → sample_frames → ocr_hardsub` | Python hardsub 以用户框选区域为主；可选自动建议只提供候选且必须确认。按 PTS 抽帧、32×8 哈希跳帧、识别、文本归一化去重并归并 cue | cue 按段提交，checkpoint 记录已处理 PTS | 区域无效、全黑或受保护内容停止；低置信行标注，不伪造文本；不自动启用区域 |
| 音频兜底 `extract_audio → vad → transcribe` | 本地抽音轨，或链接只下音频 → 同一 ASR 与资源调度 | 临时音频登记 job_temp；ASR 边界可恢复 | 只有既无字幕轨也无画面文字才走；链接播放画面不参与字幕判定 |
| 双路 `merge_cues` | core 纯函数：语言判定、偏移估计、覆盖率诊断、并集与相似度分流 | 合并结果作为一个单元提交，每条保留 source | 歧义按“都保留、双行”；模型不参与合并，不生成时间码 |
| 合流 `segment → screen_keywords → translate →（可选 polish_translation）→ reflow_subtitles → export → cleanup` | 复用字幕与翻译实现；润色只在显式开启时按条改写文本 | final Translation、cue 与输出原子提交，随后删临时媒体、销毁 jar / grant | 重试需重新提供匹配 URL 和当次授权；清理后才显示终态；单条润色失败保留原译 |

规则：

1. 两种输入进同一 Job 队列，同一时刻一个运行；第二个任务排队并显示位置，不返回 `VL_BUSY`。
2. 链接路径沿用的 yt-dlp 参数、浏览器矩阵、内存 cookie 与下载预算不变（`design/18-video-link.md` §yt-dlp 参数集）；本地路径不读任何浏览器会话。
3. 画面字幕只在本地文件执行。链接只缓存一份用于结果页播放的画面副本，没有画面字幕分支，也不存在“采样下载”的隐藏降级。
4. `probe_media`、`extract_bitmap_subtitle`、`ocr_bitmap_subtitle`、`detect_region`、`sample_frames`、`ocr_hardsub`、`extract_audio`、`merge_cues`、`polish_translation` 是新 Stage 名，必须先落 `design/15-data-model.md` §2.7 的枚举与 registry，再写 handler。Python 不自造 Stage，也不新增第七管线。`polish_translation` 默认关闭，只改单条译文，不参与合并、不新建 cue、不改时间码与来源标记。
5. 抽帧只在内存，单帧 ≤256 KiB、在途 ≤2；不写盘、不进 Asset。SRT 是产物，帧不是。

视频网络重试、候选数量、大小和时间上限直接使用 [#18 参数集](design/18-video-link.md#yt-dlp-参数集)，不能在通用网络层再叠一层自动重试。

### 8. 并发、背压与取消

| 资源 | 唯一规则与实现位置 | 失败可见性 |
|---|---|---|
| 应用实例与写入 | app 先 single-instance 再数据根 OS 锁；store 一个写线程、只读分页连接 | 第二实例只唤醒，不初始化设备、热键、迁移或子进程 |
| GPU 与 CPU | runtime 一个 GPU 重任务租约，另一个共享 CPU-heavy 槽；优先级和老化按 #16 §7 | 第 65 个待执行阶段 QUEUE_FULL，Job 可继续，不能丢 Segment |
| 模型生命周期 | 单 LLM 进程、单 slot，队列为空空闲 900s 后实际退出；切换等单元边界、stop + wait | 不以 UI idle 冒充释放；engine 2s 不确认释放则结束旧进程后再发新租约 |
| 进程恢复 | 普通崩溃五分钟最多重启两次，Job interrupted；OOM 使用 #16 固定转换表 | 已提交单元后不自动重放，不靠新建 Job 清除熔断 |
| 录制音频 | 单个 WAV 最长 4 小时、≤2 GiB；边收边写 `job_temp`，结束才登记 Asset | 空间不足即停并保留已录部分；超限在开始前拒绝 |
| 字幕条播放 | 只读内存 cue 表与单调时钟；不请求屏幕或辅助功能权限 | cue 缺失就不显示；不猜、不沿用上一句 |
| 字幕条帧 | 单会话；只有开启画面校准才在途 ≤2 帧、单帧 ≤256 KiB、32×8 哈希跳帧；识别 ≤5 次/秒 | 超限丢最旧帧并计数，不排队；会话不占 Job 队列 |
| 字幕条优先级 | 与批量 OCR 共用 CPU-heavy 槽，顺序为字幕条 > 前台交互 > 批量 | 排队超过 2 秒时字幕条降到 1 次/秒，不申请 GPU 租约 |
| ASR 内存 | 单次解码窗口 ≤30 秒，长文件顺序读；结果按 locator 提交 | 超限不接新窗口并显式告警，不无限缓冲整段音频 |
| WebView 事件 | 每订阅 64 个未 ack、256KiB；progress 按 100ms 合并 | 5s 无 ack 或超界断订阅并 EVENT_GAP；重连读取快照，不无限重放 |
| Job 队列 | 多 Job 排队，同一时刻一个 running；stage 队列仍 65 上限 | 第二个视频任务排队并显示位置，不返回 VL_BUSY；不丢已提交单元 |

取消顺序为 core 标 `cancelling` → 阻止新单元 → runtime 移除排队请求并关闭当前流 → Python 各阶段与 FFmpeg 观察令牌 → 超时 kill / wait → store 丢未提交输出并尝试 cleanup → 终态通知。已提交内容保留。订阅关闭、隐藏主窗、关闭悬浮球均不等于取消 Job。

### 9. 安全与隐私边界

- cookie 仅在 Python 视频任务 worker 内存。内存 SQLite 快照必须保留 #18 的 WAL / stat 检查，禁止调用上游磁盘复制 fallback。用户已有 cookies.txt 只读、单 Job、授权失效后不可复用，不变成 Asset。
- BYOK key 与只读更新令牌保存在 macOS Keychain 或 Windows DPAPI 保护的当前用户凭据记录中，ProviderProfile 只存 secret reference。系统凭据后端不可用时（当前所有非 macOS 构建）改存数据根 `config.env`（仅属主可读，只 `TRANSLY_*` 名称，进程环境优先），Rust 读文件优先、再读凭据库。Rust 按显式 cloud_enabled 和 Job 选定 Profile 调用；Python 和 WebView 不拿明文 key。启用云不改变本地失败策略。
- 日志只接收 #20 §6 白名单字段，轮转按每份 2 MiB、最多 5 份、最长 7 天；崩溃记录最多 10 份、最长 30 天。第三方 stderr 在内存归类后只输出 code，cookie 读取阶段不留原始 stdout/stderr 窗口。诊断导出无正文、路径、标题、URL、请求头或内存转储。
- 输入路径来自原生 picker 的不透明 grant。Rust 和 engine 都校验 canonical 路径、授权根、普通文件、符号链接、Windows reparse point、相对路径与 `..`；打开句柄后再次核验身份，防止校验后替换。导出目标只由 Rust 的授权句柄写入，Python 只写私有暂存目录。
- 网页与视频只允许 http/https，逐次 DNS、重定向与媒体地址检查公网目标。隔离渲染不得访问 file、本机服务或用户 profile。清洗后的文档按文本和安全结构渲染，不执行原网页脚本，不直接把源 HTML 注入 WebView。
- Tauri capability 只授权本应用受信窗口的 command。CSP 不开放任意远程脚本，禁 WebView shell / fs 全域能力。没有账户、遥测、后台浏览器扫描、自动更新或模型静默下载。
- OS secret store 和进程隔离不是同 OS 用户恶意进程的防护承诺。数据库与普通历史默认没有应用层加密。用户导出历史前必须看到原文和译文会写入本地文件的提示。

## 验收

### 1. 三层测试与运行位置

| 层 | 验什么 | 不验什么 | 运行位置 |
|---|---|---|---|
| 单测与契约测试 | core 状态机、指纹、关键词、坐标、cue 重排；SQL 约束与导入事务；协议 schema、分页、取消、队列预算和错误映射 | 不把假模型输出视为翻译质量，也不声称 OS 授权已验证 | 每次 PR 的 macOS / Windows CI，无外网依赖 |
| 集成与真机场景 | Rust host → Python engine → 真实本地运行时 → store → WebView；六入口、进程故障、canary 隐私、设备与权限、安装后行为 | mock 只用于确定性故障注入，不代替真实 OCR / ASR / 模型 smoke | 小模型 smoke 在可用 CI；GPU、TCC 与标准用户安装在实际目标设备 |
| 产品评测 | #17 四类 end_to_end adapter、固定 full/core、人工结果绑定哈希、baseline 与发布指纹 | 不把 #17 外的录制、字幕条对齐和 cookie 联网行为硬塞入语料门限；它们由集成层覆盖 | 默认本地离线运行；有已缓存合规权重的专用 runner 可执行同命令 |

`eval/run.py` 的 `run/finalize/baseline`、退出码、人工与发布门限全部引用 [#17](design/17-eval.md#运行请求adapter-与退出码)，不在这里复制数字。`eval/run.py` 调产品 Python pipelines，翻译与 canonical 提交经无 UI 的 `transly-driver` Rust host，使用相同 core/runtime/store。它不是第二个产品实现，不读取用户浏览器 cookie。COMET 在翻译进程释放 GPU 后运行。无模型的普通 CI 只能报告契约检查，不得生成“质量通过”。

未来统一命令形态为 `cargo test --workspace`、`python -m pytest engine/tests`、`pnpm --dir frontend test`、`python eval/run.py run --request <request.json>`。每票具体命令见 implementation。M0 创建永久内部 driver，用于真实场景和评测，不随用户包提供任意 CLI。请求文件、模型、policy 与实际工作树哈希必须写报告。

每票同时创建其验证入口和 fixture。T01 冻结 driver 场景自动发现，T31 提供实际应用 E2E runner，各能力票只写独占场景描述。T04 创建 `audit-package.py` 的 smoke 检查，T29 顺序扩展完整审计并冻结包；T28 消费同一冻结包，不从工作树重建。driver 输出不能证明桌面窗口已显示结果。

### 2. 总体验收断言

1. 依照模块表可建出五个 crate；业务依赖图无环，core 不链接 Tauri、SQLite、HTTP 或原生捕获库。Python 能力包不反向导入 pipelines。
2. 六类 pipeline 的每条正常、失败、取消和等待路径都有 Stage fixture，枚举全部来自同一 registry。PDF 与漫画不增加第七种 Pipeline。
3. 任一 Python 进程不能直接写 SQLite，任一 WebView 不能直接访问运行时、secret store 或任意文件。旧 generation 和取消后的结果不改变持久数据。
4. 模型、GPU、事件、录制和字幕条分别满足 #16 / #20 / #15 的上限；无限输入、长文档与挂起 WebView 不形成无界队列。
5. 许可不清、缺权重摘要、缺必须语料或人工待审时，构建或评测返回相应失败，不能用占位文件放行。
6. 六套主题的设置与 token ID 一致；桌面、视频和 Provider 设置使用同一 Settings 写入口，没有第二个配置文件或明暗开关。
7. M6 由安装后的 macOS App 和 Windows NSIS 产物分别跑真实本地 OCR→翻译，以及六入口相关集成场景。开发终端成功不代替安装验收。

## 实施顺序

| 里程碑 | 票 | 可运行的出口产物 |
|---|---|---|
| M0 协议与最小桌面包 | T01–T04 | 两端本机构建的桌面包可启动受信窗口、加载完整 engine onedir，完成 hello/ping，正常退出不留子进程 |
| M1 本地文本与 UI 宿主 | T05–T10、T31 | driver 完成真实本地翻译且重启可读；安装 App 的最小宿主经真实 IPC 可创建/取消文本 Job 并分页读结果，后续 UI 可独立挂载 |
| M2 字幕与图像闭环 | T11–T14、T32 | 字幕导出 srt/ass/vtt、漫画导出实际回填图；两端安装 App 经热键划词/截图显示真实原文与译文，缺模型/权限有补救，不以 driver 输出代验 |
| M3 文件、网页与资源交接 | T15–T17、T34 | 音频导出字幕、三类 PDF 逐页导出、静态与隔离 SPA 正文含图可重开；真实 LLM/ASR/LaMa 竞争满足单 GPU 租约 |
| M4 视频、录制与字幕条 | T18–T20、T33、T35 | 链接与本地视频按 文本轨→图形轨→画面→音频 判定；录制停止后入队并产出可导出 SRT；导入或生成的 SRT 可挂载字幕条，识别命中校准时钟，关闭后释放识别会话与订阅 |
| M5 产品交互与可移植数据 | T21–T25 | 在前置宿主/浮层/录制视图上完成六入口、统一文档/检查器、五类偏好、六主题、术语/历史、显式 BYOK 与备份；实际 App 覆盖 P02/P14/P16/P25 |
| M6 自用发行验收 | T26–T30 | T29 先冻结签名 zip、NSIS 与 A/B 包摘要，T28 在同一安装包验权限/隐私/资源，T30 绑定 full 报告和人工证据；干净安装和手动替换保留数据 |

里程碑是出口，不按票号串行。新增 T31–T35 分别插入 M1/M2/M4/M3/M4。精确依赖与 A–O 并行组见 implementation JSON；T22/T23 不依赖音频 T20，录制停止与字幕条整合归 T33/T21。T26 可提前准备，full 到 M6 才成为出口。共享 schema、注册生成器、构建和打包入口按指定票顺序交接。

## 证据与假设

### 已定来源

- [已定] 六类 Pipeline、Stage、持久化单元、版本、坐标与关键词以 `docs/design/15-data-model.md` §2.1–§2.11、§验收为准。§2.12 已改为录制 Asset 与普通 Job 模型，替代见下文。
- [已定] 模型 catalog、平台 variant、硬件准入、下载与导入、队列、TTL、OOM、熔断以 `docs/design/16-model-manager.md` §1–§9、§验收为准。
- [已定] 评测的语料、版权、真实 adapter、人工和发布闸门以 `docs/design/17-eval.md` §契约、§流程、§验收为准。
- [已定] 视频会话、八格浏览器矩阵、内存快照、下载预算与访问限制以 `docs/design/18-video-link.md` §契约、§验收为准。
- [已定] 系统范围、进程 containment、权限、音频、窗口、构建和升级以 `docs/design/20-desktop-integration.md` §1–§6、§验收为准。早期研究中的 externalBin、自动预热、自动更新、敏感模式或商用签名建议不覆盖这些结论。
- [已定] UI 的布局与六主题来自 `docs/ui/DESIGN.md` §3–§10、`components.md` 和 `tokens.css`（原型 handoff 的仓内镜像）。这不是给实施新增视觉方案。
- [推断] 五 crate、Vite + TypeScript、不带 UI 框架、Python 包布局、engine.run 单元封装、无 UI driver 和并行批次是对已定责任的组织方式，不新增产品实体、服务或入口。
- [推断] SPA 使用系统浏览器的新隔离上下文，缺浏览器则明确请求本机准备。该方案遵循 `research/09-web-extraction.md` §3，不读取视频会话或用户 profile。
- [已定] 实时字幕移出首版，录制、画面字幕与字幕条对齐以 `research/19-realtime-viability.md` §5–§7 为准。`design/15` §2.12 已改为录制 Asset 与普通 Job 模型，`design/22` 已改为离线批量识别；没有实时环路、partial 或常驻识别会话。
- [推断] §7 新增的 Stage 名与 §3 的 cue 匹配阈值（0.82 进入、0.6 退出、0.1 歧义余量、向后 120 秒）是工程初值，按 §验收和真机复测调整，不冒充实测结果。

### 风险与待测清单

| 待测项 | 验证动作 | 失败后果与既定处理 |
|---|---|---|
| [待测] Metal / Vulkan / CUDA / ROCm 真实预算及运行质量 | 在目标设备用实际二进制探测，再跑 8B/4B、OCR、ASR、LaMa 的串行加载、OOM 和资源交接场景，记录设备与产物哈希 | 后端不可用按 #16 回退受支持本地后端；不改预算假装成功，不转云，未通过 backend 不发布 |
| [待测] macOS 13、Intel Mac 与 Windows 10 22H2 的依赖基线 | 每种支持架构在最低系统干净用户安装，检查 Python、动态库、WebView、whisper 与捕获 API | 安装成功但启动失败即阻断该平台产物；修构建依赖，不静默抬高已定支持下限 |
| [待测] TCC 与 ad-hoc 稳定 DR 的跨重建行为 | 按 #20 §ad-hoc 验证在固定安装路径从 Finder 启动 A/B 版，逐项测截图、AX、系统声、麦克风和可选 Safari FDA | 权限失效保留明确重新授权与重启引导；记录 OS 差异，不修改 TCC 数据库，不添加证书服务 |
| [待测] 固定二进制、权重、转换产物、字体与 PyInstaller 例外 | T07/T29 逐产物收集 LICENSE、notices、原始来源、转换脚本和 SHA-256，检查 FFmpeg configure 与 detector 权重授权 | 不清楚即不打包或不入 catalog；private 不豁免许可；不换无许可证组件冒充完成 |
| [待测] Cookie 内存读取与系统授权归属 | 在打包 App 用 canary，覆盖 WAL、stat 变化、拒绝权限、取消、崩溃，检查磁盘写入与 IPC | 任一新凭据副本或 IPC 泄露即失败；停用不安全读取实现，必须修复后才达到 M4 / M6 出口 |
| [待测] 竖排、跨页、表格与 CJK 字体排版 | 跑 #17 的真实漫画和 PDF adapter，保存未裁剪字形 mask、阅读顺序与区域证据 | 不得通过截断文本、缩图或剔除困难样本过关；修布局实现后重跑 |
| [待测] SPA 渲染与正文图片覆盖 | 用冻结动态 fixture 和真实静态提取比较 provenance，缺浏览器与访问限制分别注入 | 明确提取失败或缺图警告；不注入 rendered_dom 替产品过关，不绕过登录墙 |
| [待测] Windows 未签名安装与 WebView2 离线缺失 | 干净标准用户测试 NSIS、SmartScreen、WebView2 缺失、退出和同目录覆盖 | 展示可理解的安装前提与系统警告，不能要求关闭系统保护；未满足依赖不伪称安装可用 |
| [待测] 录制转写、画面字幕与字幕条对齐 | 真机用固定音频与固定片源记录转写耗时、整片 OCR 次数、cue 边界误差、匹配命中率与误跳次数 | 命中率与误跳是调参依据；不达标先调匹配，不承诺帧级同步 |

上述待测项均已有实施票与失败动作，不是待拍板问题。本设计交付未声称这些设备、许可锁定或质量测试已经通过。
