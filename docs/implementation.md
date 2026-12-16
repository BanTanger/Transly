# Transly 实施计划
用 35 张依赖无环的实施票交付 M0–M6。UI 宿主先于消费方，M2/M4 分别交付可见结果和可停止字幕。每张票拥有实现、注册、场景与验收入口，共享生成器和打包入口按票号顺序交接。前端部分的 PR 拆分、依赖图与每 PR 验证见 [前端实施计划](implementation-frontend.md) 与 [前端架构](design/21-frontend-architecture.md)；真人素材的端到端验收见 [验收计划](verification-plan.md)。

## 决策

本文件是实施队列，不是已经执行的测试记录。范围与模块边界见 [技术方案](tech-proposal.md)，产品行为见 [产品规格](spec.md)。#15、#16、#17、#18、#20 已关闭，不重新发起方案投票。实现发现证据缺口时按技术方案的 [待测] 项取证，不把它改成自动上云、弱化权限或缩减语料的理由。

| 决策点 | 结论 | 理由 | 证据 |
|---|---|---|---|
| 切票单元 | 一票一个可运行能力或一条已固定的接口 | 一个 agent 会话可以围绕单一输入、输出和失败条件完成实现，不交付空接口 | `tech-proposal.md` §契约、§流程 |
| 依赖 | JSON 是票依赖的唯一清单；不隐含“前面全做完” | 管线、UI、语料准备可以在真实依赖满足后并行 | 本文 §实施票 |
| 共享写点 | 类型生成、app 组装、打包脚本有固定写入票；其他票交付本模块实现与测试 | 不靠同时修改同一注册表解决集成 | 本文 §共享写点 |
| 验证 | 每票交付未来可执行的命令及结果断言；平台证据绑定 build 和设备 | 命令存在不等于通过，模拟测试不替真机与产品评测 | #17 §运行请求、#20 §验收 |
| 范围边界 | T 编号是计划 ID；落地时按此表创建 GitHub issue，正文与票字段一致 | 设计包交付不含代码，但票本身要能直接领取 | 本文 §实施票 |

## 契约

### 1. 里程碑与出口

里程碑不按完成百分比判定。未达到出口时保留此前可运行产物，不把 placeholder 当成完成。

| 期 | 目标 | 可运行的出口标准 |
|---|---|---|
| M0，T01–T04 | 建立跨语言契约与最小桌面包 | macOS 和 Windows 本机构建产物启动受信窗口，完整 engine onedir 完成 hello/ping；正常退出无 engine 残留 |
| M1，T05–T10、T31 | canonical 持久化、本地翻译与 UI 宿主 | driver 完成真实本地翻译且重启可读；安装 App 的最小窗口经实际 IPC 可创建/取消文本 Job 和分页读结果；契约冻结后 feature 可独立接入，无云请求 |
| M2，T11–T14、T32 | 字幕与视觉输入闭环 | 字幕可导出 srt/ass/vtt；两端安装 App 经热键划词和截图显示真实原文/译文，缺模型/权限有可执行补救；漫画可导出实际回填图，driver 输出不能代替窗口 |
| M3，T15–T17、T34 | 文件、网页与跨能力资源交接 | 音频产出字幕；三类 PDF 产出逐页译文 PDF；静态和隔离 SPA 正文带图片可重新打开；真实 LLM/ASR/LaMa 竞争满足单 GPU 租约 |
| M4，T18–T20、T33、T35 | 视频、语音录制与字幕条 | 链接与本地视频按 文本轨→图形轨→画面→音频 判定；录制停止后入队并产出可导出 SRT；导入或生成的 SRT 可挂载字幕条，只播放不请求屏幕权限，开启画面校准才识别，关闭后释放识别会话与订阅；默认退出不落历史，driver 输出不能代验 |
| M5，T21–T25 | 完整启动器、统一文档与可移植数据 | 在既有宿主/浮层/录制视图上完成六入口、完整文档和检查器；五类设置、六主题、术语、历史、显式 BYOK 与备份可操作，P02/P14/P16/P25 从实际 App 断言 |
| M6，T26–T30 | 冻结安装产物与质量验收 | T29 先冻结签名 zip、NSIS 及 A/B 包摘要，T28 在同一包上完成权限/隐私/资源场景，T30 绑定 full 与人工证据；干净安装和手动替换保留数据 |

### 2. 实施票

`scope` 是本票独占的写入范围，包含本票实现、注册描述、fixture 与场景。相同路径只允许本文列明的前后票顺序交接，例如 T04 → T29 的审计器、T10 → T31 的构建入口。`parallel_group` 相同的票可并行，但各自依赖必须完成。批次字母不是里程碑，T26 可提前准备，新增票 T31–T35 按 milestone 与依赖插入，不按编号排到 M6 之后。路径和产品命令均为待实现契约，不声称当前已存在。

```json
{
  "tickets": [
    {
      "id": "T01",
      "title": "建立五 crate、前端与内部场景 driver",
      "milestone": "M0",
      "depends_on": [],
      "scope": ["Cargo.toml", "src-tauri/Cargo.toml", "src-tauri/src/main.rs", "crates/*/Cargo.toml", "crates/*/src/lib.rs", "frontend/package.json", "frontend/index.html", "frontend/vite.config.*", "frontend/tsconfig*.json", "frontend/src/main.ts", "frontend/src/seed/", "frontend/src/styles/", "engine/pyproject.toml", "engine/uv.lock", "engine/transly_engine/__init__.py", "tools/driver/Cargo.toml", "tools/driver/src/main.rs", "tools/driver/src/scenario_registry.rs", "tools/driver/src/scenario_manifest.rs", "scripts/check-dependencies.py", "tools/driver/build.rs", "engine/tests/test_bootstrap.py", "frontend/tests/seed/", "Cargo.lock", "frontend/pnpm-lock.yaml", "src-tauri/src/lib.rs", "src-tauri/build.rs", "src-tauri/tauri.conf.json", "src-tauri/icons/", ".gitignore"],
      "change": "建立 tech-proposal 的目标目录、Vite+TypeScript 前端与 transly-driver 开发工具。driver 场景由各自 scenarios/*.rs 的固定描述符自动发现，T01 实现发现与重复场景拒绝测试，后续票不改共享 main.rs 或 registry。前端仅建立 quiet 空窗口和 seed token，不占未来 feature 目录；建立测试命令，不加入 UI 框架。",
      "acceptance": ["cargo test --workspace、Python 包测试入口与前端 test 命令均可执行且返回 0", "依赖检查能拒绝 core 依赖 Tauri/SQLite 及同层 crate 互引，前端加载 quiet token 的受信空窗口"],
      "design_refs": ["docs/tech-proposal.md#2-可直接建立的仓库骨架", "docs/design/20-desktop-integration.md#1-进程拓扑与状态机"],
      "parallel_group": "A"
    },
    {
      "id": "T02",
      "title": "冻结领域、Stage、Settings 与协议生成契约",
      "milestone": "M0",
      "depends_on": ["T01"],
      "scope": ["crates/core/src/", "contracts/", "scripts/generate-contracts/", "engine/transly_engine/generated/", "frontend/src/generated/", "engine/tests/contracts/", "frontend/tests/contracts/"],
      "change": "实现 #15 权威类型、状态机和 JSON Schema 生成器，将 #20 外层信封与 #15 单元载荷按技术方案嵌套。完整纳入 #18 video_link 和 #20 桌面 Settings。theme 只含六个 data-theme ID，默认 quiet，没有 appearance_mode。",
      "acceptance": ["六种 Pipeline 的 Stage 路径可校验，未知枚举、非法状态迁移、重复或缺失单元 ID 被拒绝", "Rust/Python/前端使用同一组生成 fixture，theme 只接受 quiet/liquid/paper/swiss/terminal/bento，Settings 无 cookie、永久权限授权或第二配置源", "Settings 含 `desktop.speech_bar` 且默认值与范围同 #15；`Job.error` 只接受 ErrorCode，传输码不落库，VL_* 只作 `domain_code`"],
      "design_refs": ["docs/design/15-data-model.md#22-公共值类型与字段规则", "docs/design/15-data-model.md#27-job-阶段状态机与幂等", "docs/design/15-data-model.md#210-settingsglossarytermhistoryentry-的导入导出", "docs/tech-proposal.md#3-共享接口与契约冻结"],
      "parallel_group": "B"
    },
    {
      "id": "T03",
      "title": "实现 engine 控制面与父子进程生命期",
      "milestone": "M0",
      "depends_on": ["T02"],
      "scope": ["crates/runtime/src/engine/", "crates/runtime/src/containment/", "engine/entry.py", "engine/transly_engine/protocol/", "tools/driver/src/scenarios/engine.rs", "crates/runtime/tests/engine_protocol.rs"],
      "change": "建立 hello/ping/run/cancel/release/shutdown 协议、engine_generation、受限 stderr 分类、macOS EOF 自退和 Windows Job object。模型不在握手时加载；分离控制循环与工作执行。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["握手、1MiB 帧上限、旧代次和不兼容协议测试通过，模型计算阻塞时 ping 仍可响应", "五分钟三次 engine 崩溃仅自动重启两次，活动 Job 中断且已开始请求不重放；父死或退出后无已核验所属 engine 残留"],
      "design_refs": ["docs/design/20-desktop-integration.md#1-进程拓扑与状态机", "docs/design/20-desktop-integration.md#2-ipc事件与分页"],
      "parallel_group": "C"
    },
    {
      "id": "T04",
      "title": "产出可启动的本机 onedir 桌面包",
      "milestone": "M0",
      "depends_on": ["T03"],
      "scope": ["packaging/", "scripts/package-desktop.py", "scripts/audit-package.py", "engine/requirements-build.lock", "src-tauri/tauri*.conf.json", "src-tauri/capabilities/", "src-tauri/src/bootstrap.rs", "src-tauri/src/main.rs", "src-tauri/src/lib.rs"],
      "change": "在两端建立真实 PyInstaller onedir staging、build-manifest、resource_dir 定位和最小 Tauri 包。前端 dist 与 sidecar staging 分离；macOS ad-hoc 且关闭 Hardened Runtime，Windows 不签名，均不启用 updater。 本票创建 audit-package.py 的 resources/handshake/exit smoke 检查及测试，T29 顺序扩展同一脚本，不另建审计器。",
      "acceptance": ["在无系统 Python 的干净用户启动包，engine _internal 完整且 hello/ping 成功，Windows 无控制台闪窗", "包中无 externalBin 拆散的 engine、模型权重、updater artifacts 或用户数据，退出后子进程消失"],
      "design_refs": ["docs/design/20-desktop-integration.md#5-打包输入配置与可照抄步骤", "docs/design/20-desktop-integration.md#验收"],
      "parallel_group": "D"
    },
    {
      "id": "T05",
      "title": "实现 SQLite 写者、迁移与分页投影",
      "milestone": "M1",
      "depends_on": ["T02"],
      "scope": ["crates/store/src/database/", "crates/store/src/queries/", "crates/store/migrations/", "crates/store/tests/database.rs", "tools/driver/src/scenarios/pagination.rs"],
      "change": "落地 #15 DDL、外键与跨实体约束，单写线程与读连接，迁移前 backup、future schema 拒写、revision cursor 和 Unicode scalar 文本范围。",
      "acceptance": ["迁移中断回滚且备份可打开，future user_version 不发生任何写入，每个连接启用 foreign_keys", "十万 Segment 查询每页不超过 100 条及 768KiB，大正文以 text_ref 完整分块读取，结构变化使旧 cursor 返回 CURSOR_STALE"],
      "design_refs": ["docs/design/15-data-model.md#23-字段级持久化-schema", "docs/design/15-data-model.md#29-tauri-command事件与分页", "docs/design/15-data-model.md#211-sqlite-生命周期与迁移"],
      "parallel_group": "C"
    },
    {
      "id": "T06",
      "title": "实现授权文件、Asset 与原子单元提交",
      "milestone": "M1",
      "depends_on": ["T05"],
      "scope": ["crates/store/src/assets/", "crates/store/src/units/", "crates/store/tests/atomicity.rs", "src-tauri/src/file_grants.rs", "tools/driver/src/scenarios/file_grants.rs"],
      "change": "实现文件 picker grant、源 Asset 复制、私有暂存根、part/fsync/rename、commit_unit、孤立文件清理与输出授权。事务内复验 Job generation 和 cancel_requested。",
      "acceptance": ["rename 前、rename 后事务前、事务后三个崩溃点均不引用半文件、不重复 Translation 或 cue", "路径穿越、符号链接或 reparse point 越界、源文件替换、跨 Job grant 使用全部拒绝；取消后迟到结果不提交"],
      "design_refs": ["docs/design/15-data-model.md#27-job-阶段状态机与幂等", "docs/design/20-desktop-integration.md#2-ipc事件与分页", "docs/tech-proposal.md#9-安全与隐私边界"],
      "parallel_group": "D"
    },
    {
      "id": "T07",
      "title": "生成有真实摘要与许可的模型 catalog",
      "milestone": "M1",
      "depends_on": ["T02"],
      "scope": ["catalog/", "scripts/build-model-catalog.py", "crates/runtime/src/catalog/", "crates/runtime/tests/catalog.rs"],
      "change": "按 #16 manifest schema 对固定 revision 收集模型成员、大小、hash、模板与许可，覆盖 Qwen、ASR、OCR、检测和 LaMa；Hunyuan 需声明门禁。权重不提交到程序包。",
      "acceptance": ["删除任一成员、摘要、许可或最低硬件字段时 catalog 构建失败，所有已发布条目没有浮动 revision 或伪造 hash", "Hunyuan 受限地域声明、未同意许可或许可变更均不能启用；检测权重与 LaMa 转换产物具有独立权利证据"],
      "design_refs": ["docs/design/16-model-manager.md#2-manifest-schema", "docs/design/16-model-manager.md#3-内置清单与硬件最低值"],
      "parallel_group": "C"
    },
    {
      "id": "T08",
      "title": "实现模型下载续传与离线 GGUF 导入",
      "milestone": "M1",
      "depends_on": ["T06", "T07"],
      "scope": ["crates/runtime/src/model_install/", "crates/runtime/tests/model_install.rs", "src-tauri/src/model_operations.rs", "tools/driver/src/scenarios/model_import.rs", "tests/fixtures/gguf/", "src-tauri/src/command_specs/models.json"],
      "change": "实现空间预检、锁、Range/ETag 续传、成员校验、receipt、隔离坏文件和完整分片手动导入。操作完成交 app 提交 model Asset，runtime 不直写 SQLite。",
      "acceptance": ["206 续传不重复完整分片，200/416/ETag 变化执行规定重置，篡改文件不能进入 verified", "导入先预检再二次确认复制，缺 split、选择后源变更和未知模板均失败，删除托管模型不删原导入文件", "暂停、继续、取消与校验中→就绪按 #16 §10 六态投影，关闭设置不取消下载；许可文本哈希与声明落库，文本变化使旧接受失效"],
      "design_refs": ["docs/design/16-model-manager.md#4-下载续传与磁盘", "docs/design/16-model-manager.md#5-手动离线-gguf-导入", "docs/design/16-model-manager.md#9-tauri-command-api-与事件"],
      "parallel_group": "E"
    },
    {
      "id": "T09",
      "title": "实现本地运行时、租约、队列与有界故障恢复",
      "milestone": "M1",
      "depends_on": ["T03", "T07"],
      "scope": ["crates/runtime/src/llm/", "crates/runtime/src/scheduler/", "crates/runtime/src/hardware/", "crates/runtime/tests/runtime.rs", "tools/driver/src/scenarios/runtime_resources.rs"],
      "change": "实现实际二进制探测、llama guard/Job object、UDS/loopback HTTP、SSE、单 GPU 租约、CPU-heavy 槽、64 阶段队列、TTL、熔断和固定 OOM 配置链。 本票仅验收真实 LLM 生命周期和调度器授予/释放契约；真实 ASR/LaMa/LLM 跨能力竞争由 T34 在能力就绪后验收。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["真实本地 LLM 推理遵守 GPU 单租约；调度契约测试中第 65 阶段返回 QUEUE_FULL 且原单元可继续，batch 等待 30 秒后提升至 interactive 并按原入队时间执行；契约请求不冒充尚未实现的 ASR/LaMa", "900 秒空闲后进程实际退出；普通崩溃只重启两次，OOM 每配置最多一次且缺权重暂停，已提交输出后不自动重放，无云请求"],
      "design_refs": ["docs/design/16-model-manager.md#6-硬件探测与档位", "docs/design/16-model-manager.md#7-运行时gpu-租约与队列", "docs/design/16-model-manager.md#8-oom-的固定动作", "docs/design/20-desktop-integration.md#1-进程拓扑与状态机"],
      "parallel_group": "D"
    },
    {
      "id": "T10",
      "title": "接通 canonical Job 与真实本地文本翻译",
      "milestone": "M1",
      "depends_on": ["T04", "T06", "T08", "T09"],
      "scope": ["src-tauri/src/jobs/", "src-tauri/src/commands/jobs.rs", "src-tauri/src/command_specs/jobs.json", "src-tauri/src/pipeline_dispatch.rs", "src-tauri/src/pipeline_registry.rs", "src-tauri/src/pipeline_handlers/text.rs", "engine/transly_engine/pipelines/dispatch.py", "engine/transly_engine/pipelines/registry.py", "engine/transly_engine/pipelines/registrations/text.py", "engine/transly_engine/translate/", "engine/tests/pipelines/", "tools/driver/src/scenarios/text.rs", "tools/driver/src/scenarios/job_recovery.rs", "src-tauri/build.rs", "scripts/generate-pipeline-registry.py", "src-tauri/src/main.rs", "src-tauri/src/lib.rs"],
      "change": "实现幂等创建、阶段驱动、关键词拦截、上下文计划、术语指纹、版本、取消和显式 resume。T10 独占 Rust/Python 调度器及固定注册发现协议，按 T02 Stage 白名单读取各能力独占的 pipeline_handlers/<能力>.rs 与 pipelines/registrations/<能力>.py，注册键由既有 Pipeline、Stage 与必要的输入子型/输出格式组成，允许相同 Stage 的合法复用，拒绝重复路由键、未知 Stage 和不存在的处理函数。注册描述只含固定模块符号，不接收用户插件路径，未交付能力不能宣称可用。冻结 command_specs/jobs.json，接通真实文本 driver。T10 实现原文校正、人工译文提交、阅读顺序、版本选择及显式重译的 Rust command，依赖译文 stale 与旧版保留在本票验收；T21 只实现对应文档交互。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。 显式 resume 支持只重试失败的 export checkpoint，不重新翻译。",
      "acceptance": ["同 request_id 重试只得到同一 Job，相同重复台词有不同稳定 Segment ID，重翻译保留多个版本且重启可读", "关键词命中无模型调用，generation 旧结果和取消结果不落库；本地失败只返回原文与分类错误，不触发云端", "从真实 Job command 校正原文、提交人工稿、调序并显式重译后稳定 ID 不变，旧版本保留，依赖模型稿 stale，人工稿不被重译覆盖", "注册发现测试拒绝重复/越界/缺实现描述；真实 text-roundtrip 经同一 dispatcher 调用已注册处理函数，非文本能力未交付时不出现伪成功"],
      "design_refs": ["docs/design/15-data-model.md#26-稳定身份重翻译和术语失效", "docs/design/15-data-model.md#27-job-阶段状态机与幂等", "docs/design/15-data-model.md#28-最小关键词拦截"],
      "parallel_group": "F"
    },
    {
      "id": "T11",
      "title": "实现字幕解析、句 cue 对齐与三格式导出",
      "milestone": "M2",
      "depends_on": ["T10"],
      "scope": ["engine/transly_engine/subtitle/", "engine/tests/subtitle/", "tools/driver/src/scenarios/subtitle.rs", "src-tauri/src/pipeline_handlers/subtitle.rs", "engine/transly_engine/pipelines/registrations/subtitle.py"],
      "change": "本地入口仅接受产品白名单的 UTF-8 SRT；内部统一解析 SRT/ASS/VTT/json3/srv3/ttml，服务受支持平台字幕和容器文本轨。保留词级 offset，建立一对多映射与单语/双语重排，输出经 QA 的 srt/ass/vtt。 T11 独占 subtitle 的 Rust/Python 注册文件，按 T10 冻结协议接通实际 Stage 处理函数，不修改共享 dispatcher。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["五种平台格式和容器文本轨 fixtures 均产生合法源 cue，本地文件入口拒绝非 SRT；带 BOM 的 UTF-8 SRT 正常解析，非 UTF-8 在条目级报错；重翻译不改变源 cue 身份", "一 cue 两句和一句两输出 cue 均可导出；非法时间、重叠、CPS/行长/时长超限不输出伪成功文件且不截断文本", "本票 subtitle driver 从产品 Job 入口经 T10 的 Rust/Python 调度器执行真实能力，注册缺失/重复测试失败；不得直接调用能力函数绕过 Stage 路由冒充接通"],
      "design_refs": ["docs/design/15-data-model.md#27-job-阶段状态机与幂等", "docs/design/17-eval.md#指标计算与硬门限", "docs/design/18-video-link.md#yt-dlp-参数集"],
      "parallel_group": "G"
    },
    {
      "id": "T12",
      "title": "实现两端截图、划词、热键与显式剪贴板替代",
      "milestone": "M2",
      "depends_on": ["T10"],
      "scope": ["crates/capture/src/selection/", "crates/capture/src/screenshot/", "crates/capture/src/clipboard/", "crates/capture/src/permissions/", "crates/capture/src/shortcuts/", "crates/capture/tests/visual_input.rs", "src-tauri/src/capture_commands.rs", "src-tauri/src/command_specs/capture.json", "tools/driver/src/scenarios/visual_input.rs", "verification/visual-input/"],
      "change": "实现 #20 原生输入和授权时机、每显示器框选、AX/UIA、密码控件拒绝、热键注册事务与剪贴板 compare-and-restore。自动划词只做明确启用的安全事件路径。",
      "acceptance": ["双显示器负坐标、不同 DPI、热插拔与 Esc 场景不产生错位图或空 Document，画面不含本应用浮层", "密码框和高权限窗口不被读取或注入，剪贴板被用户更新后不覆盖；热键冲突保留旧绑定，拒绝权限不循环弹窗"],
      "design_refs": ["docs/design/20-desktop-integration.md#3-权限矩阵", "docs/design/20-desktop-integration.md#4-捕获快捷键与常驻行为"],
      "parallel_group": "G"
    },
    {
      "id": "T13",
      "title": "实现真实 OCR、检测、几何与漫画顺序",
      "milestone": "M2",
      "depends_on": ["T10"],
      "scope": ["engine/transly_engine/ocr/", "engine/tests/ocr/", "tools/driver/src/scenarios/ocr.rs", "src-tauri/src/pipeline_handlers/ocr.rs", "engine/transly_engine/pipelines/registrations/ocr.py", "tests/fixtures/visual/"],
      "change": "接入受校验的漫画 detector、manga-ocr 和常规 RapidOCR，输出规范化 bbox/polygon、容器顺序、writing_mode 与稳定 locator。使用 runtime 已授予资源，不自动取权重。 T13 独占 ocr 的 Rust/Python 注册文件，按 T10 冻结协议接通实际 Stage 处理函数，不修改共享 dispatcher。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["真实日文竖排漫画产生右到左可复算顺序，归一化 bbox 在缩放后不变，人工排序重做 OCR 后不被覆盖", "缺漫画必需模型时暂停，低置信度或空识别保留原图并告警，不生成成功空译文、不启用 VLM 坐标替代", "本票 ocr driver 从产品 Job 入口经 T10 的 Rust/Python 调度器执行实际路由；带 `--fixtures tests/fixtures/visual` 时用合成检测/识别输出验证几何与顺序，无 `--model-assets` 时以无 fixture seam 的新引擎验证缺失 `comic-text-detector-onnx` 返回 `DEPENDENCY_MISSING` 和 `stage.dependency_missing`，不声称真实漫画识别通过；注册缺失/重复测试失败，不能直接调用能力函数绕过 Stage 路由"],
      "design_refs": ["docs/design/15-data-model.md#25-坐标页与阅读顺序", "docs/design/16-model-manager.md#3-内置清单与硬件最低值", "docs/design/17-eval.md#运行请求adapter-与退出码"],
      "parallel_group": "G"
    },
    {
      "id": "T14",
      "title": "实现取色、LaMa 与 CJK 回填导出",
      "milestone": "M2",
      "depends_on": ["T13"],
      "scope": ["engine/transly_engine/image/", "engine/tests/image/", "tools/driver/src/scenarios/comic.rs", "assets/fonts/", "src-tauri/src/pipeline_handlers/image.rs", "engine/transly_engine/pipelines/registrations/image.py"],
      "change": "独立实现低纹理取色判定、原版 LaMa tile、mask 保护、横竖 CJK 排版、字号适配与 png/webp/pdf 图像输出，保留未裁剪字形诊断与字体许可。 T14 独占 image 的 Rust/Python 注册文件，按 T10 冻结协议接通实际 Stage 处理函数，不修改共享 dispatcher。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["纯色与纹理 fixture 分别实际经过取色和 LaMa，未译或关键词命中区域原字未被擦除", "长译文、竖排标点和缺字样本可定位 QA，未裁剪 mask 能发现溢出，不靠裁字、缩图或关闭修复显示成功", "本票 image driver 从产品 Job 入口经 T10 的 Rust/Python 调度器执行真实能力，注册缺失/重复测试失败；不得直接调用能力函数绕过 Stage 路由冒充接通"],
      "design_refs": ["docs/design/15-data-model.md#流程", "docs/design/16-model-manager.md#3-内置清单与硬件最低值", "docs/design/17-eval.md#指标计算与硬门限"],
      "parallel_group": "H"
    },
    {
      "id": "T15",
      "title": "实现文件音频、VAD 与平台 ASR adapter",
      "milestone": "M3",
      "depends_on": ["T11"],
      "scope": ["engine/transly_engine/asr/", "engine/tests/asr/", "tools/driver/src/scenarios/audio.rs", "src-tauri/src/pipeline_handlers/asr.rs", "engine/transly_engine/pipelines/registrations/asr.py"],
      "change": "接通受控音频规范化、Silero VAD、SenseVoice CPU 和 turbo 平台 variant，按源绝对时间 chunk 输出及恢复；有外挂或内嵌文本字幕的容器先转字幕路径。 T15 独占 asr 的 Rust/Python 注册文件，按 T10 冻结协议接通实际 Stage 处理函数，不修改共享 dispatcher。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["zh/yue 与其他语言分别命中规定 ASR adapter，有可用文本字幕时 ASR 调用数为零，纯静音不造字幕；空文件、无音轨、加密或损坏媒体在转写前拒绝，不把后缀当解码成功", "中断后从已提交边界加 overlap 恢复且不重复句；缺模型、GPU→CPU 失败、取消均不上传音频且不提交半成品", "本票 asr driver 从产品 Job 入口经 T10 的 Rust/Python 调度器执行真实能力，注册缺失/重复测试失败；不得直接调用能力函数绕过 Stage 路由冒充接通"],
      "design_refs": ["docs/design/15-data-model.md#27-job-阶段状态机与幂等", "docs/design/16-model-manager.md#3-内置清单与硬件最低值", "docs/design/17-eval.md#运行请求adapter-与退出码"],
      "parallel_group": "H"
    },
    {
      "id": "T16",
      "title": "实现三类 PDF、跨页句子与保布局导出",
      "milestone": "M3",
      "depends_on": ["T14"],
      "scope": ["engine/transly_engine/pdf/", "engine/tests/pdf/", "tools/driver/src/scenarios/pdf.rs", "src-tauri/src/pipeline_handlers/pdf.rs", "engine/transly_engine/pipelines/registrations/pdf.py"],
      "change": "使用 pypdfium2/pdfplumber/pypdf 逐页识别文本层、扫描与混合区域，复用 OCR 和图像回填；保存 CropBox、旋转、阅读顺序与跨页 source range。 T16 独占 pdf 的 Rust/Python 注册文件，按 T10 冻结协议接通实际 Stage 处理函数，不修改共享 dispatcher。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["born-digital、扫描、混合 PDF 都产出实际译文 PDF，没有 PyMuPDF 依赖或以空 OCR 冒充完成", "跨两页句子只有一个 Segment 和多个 TextBlock，90 度旋转及不同 DPI 的归一化位置和回填区域一致，坏页只撤销依赖单元", "本票 pdf driver 从产品 Job 入口经 T10 的 Rust/Python 调度器执行真实能力，注册缺失/重复测试失败；不得直接调用能力函数绕过 Stage 路由冒充接通"],
      "design_refs": ["docs/design/15-data-model.md#25-坐标页与阅读顺序", "docs/design/15-data-model.md#27-job-阶段状态机与幂等", "docs/design/17-eval.md#运行请求adapter-与退出码"],
      "parallel_group": "I"
    },
    {
      "id": "T17",
      "title": "实现静态与隔离动态网页正文和图片",
      "milestone": "M3",
      "depends_on": ["T14"],
      "scope": ["engine/transly_engine/web/", "engine/tests/web/", "tools/driver/src/scenarios/web.rs", "src-tauri/src/pipeline_handlers/web.rs", "engine/transly_engine/pipelines/registrations/web.py"],
      "change": "实现公网 URL 校验、Trafilatura、正文结构与图片、DOM provenance、受支持系统浏览器的新隔离上下文 SPA 渲染。正文图片调用既有处理能力，不附着用户 profile。 T17 独占 web 的 Rust/Python 注册文件，按 T10 冻结协议接通实际 Stage 处理函数，不修改共享 dispatcher。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["静态、SPA、表格列表图片 fixture 产生有序正文及图片位置，动态页面实际执行渲染而非测试注入结果；只抓当前页，不递归跟随目录、分页或站内链接；结果可按 output_format=json 导出 DocumentExport", "缺浏览器、私网 DNS/重定向、登录墙、图片失败各有确定结果；WebView 不执行原网页脚本，存储无原 HTML、cookie 或带 query URL", "本票 web driver 从产品 Job 入口经 T10 的 Rust/Python 调度器执行真实能力，注册缺失/重复测试失败；不得直接调用能力函数绕过 Stage 路由冒充接通"],
      "design_refs": ["docs/design/15-data-model.md#24-json-子结构与-161820-引用", "docs/design/17-eval.md#运行请求adapter-与退出码", "docs/tech-proposal.md#4-网页链接-web_link"],
      "parallel_group": "I"
    },
    {
      "id": "T18",
      "title": "实现视频会话内存读取与单 Job 文件授权",
      "milestone": "M4",
      "depends_on": ["T10"],
      "scope": ["engine/transly_engine/video/cookies/", "engine/tests/video/cookies/", "tools/driver/src/scenarios/cookie_audit.rs", "verification/cookies/"],
      "change": "锁定 yt-dlp 并实现内存 SQLite 快照、WAL/stat 拒绝、平台 cookie 解密和只读 Netscape 导入。遵守八格支持矩阵，不新建 cookie 副本、不改源库。",
      "acceptance": ["成功、失败、取消、崩溃四路径的 canary 在应用目录、日志、IPC 和导出中均零命中，文件访问跟踪没有新建 Cookie DB 或 Local State 副本", "非空 WAL、源 stat 变化、拒绝授权、非法 cookies.txt 和跨 Job grant 全部按 #18 分类；Windows Chromium 直接读取不能发起", "八格浏览器矩阵逐格断言：macOS Chrome/Edge 需 Keychain、Safari 需 Full Disk Access、Windows Chromium 直接读取禁用、未装 Firefox 不预选，匿名失败不自动读取任何浏览器"],
      "design_refs": ["docs/design/18-video-link.md#浏览器支持矩阵", "docs/design/18-video-link.md#不落盘的内存读取适配", "docs/design/18-video-link.md#手动-cookiestxt-入口与校验"],
      "parallel_group": "G"
    },
    {
      "id": "T19",
      "title": "实现视频探测、四类来源与受控音频回退",
      "milestone": "M4",
      "depends_on": ["T11", "T15", "T18"],
      "scope": ["engine/transly_engine/video/resolve.py", "engine/transly_engine/video/worker.py", "engine/tests/video/media/", "tools/driver/src/scenarios/video.rs", "src-tauri/src/pipeline_handlers/video.rs", "engine/transly_engine/pipelines/registrations/video.py", "tests/fixtures/video/"],
      "change": "实现链接与本地文件的单媒体探测、逐跳公网检查、源语言等待与候选选择、文本/图形字幕与音频下载、预算、错误映射及清理。按 文本轨→图形轨→画面字幕→音频 命中即停；画面字幕与双路合并由 T35 提供，本票只负责调度与合流。调用已有 subtitle/ASR 能力，不新写另一条字幕管线。 T19 独占 video 的 Rust/Python 注册文件，按 T10 冻结协议接通实际 Stage 处理函数，不修改共享 dispatcher。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["人工字幕存在时只下载一个允许语言的人工轨且不下音频；无文本轨才试图形轨，无图形轨且本地文件才试画面字幕；三者都无有效 cue 才本地 ASR。频道、entries、直播下载前被拒绝；8192 字节 URL、4 小时、2 GiB 与 60 秒冷却逐项拒绝；面板固定展示单条声明", "P29：第二个视频任务进入 queued 并显示位置，不返回 VL_BUSY；链接不下载视频画面，本地文件不读浏览器会话；`polish_translation` 默认关闭，只改单条译文，不参与合并、不改时间码与来源标记", "401/403/429、超时、空间不足和取消遵守 #18 次数/时限，登录失败不转 ASR 绕过；退出清 jar、临时媒体和 worker，恢复需重新输入及授权", "本票 video driver 从产品 Job 入口经 T10 的 Rust/Python 调度器执行真实能力，注册缺失/重复测试失败；不得直接调用能力函数绕过 Stage 路由冒充接通"],
      "design_refs": ["docs/design/18-video-link.md#yt-dlp-参数集", "docs/design/18-video-link.md#错误分类与用户动作", "docs/design/18-video-link.md#流程", "docs/design/22-hardsub-ocr.md#契约"],
      "parallel_group": "J"
    },
    {
      "id": "T20",
      "title": "实现两端录制音频、临时落盘与任务入队",
      "milestone": "M4",
      "depends_on": ["T12", "T15"],
      "scope": ["crates/capture/src/audio/", "crates/runtime/src/audio_transport/", "engine/transly_engine/protocol/audio.py", "src-tauri/src/speech/", "tools/driver/src/scenarios/speech.rs", "src-tauri/src/command_specs/speech.json", "tools/driver/src/scenarios/speech_backpressure.rs", "verification/speech/"],
      "change": "接通 SCK/WASAPI 与显式麦克风、UDS/named pipe PCM、录制临时 WAV、4 小时/2 GiB 预检、停止入队与显式保存录音。没有 MemoryId、partial/final 或常驻语音会话；停止后才登记 `job_temp` 音频 Asset 并进入普通 Job 队列。 T33 负责录制视图与字幕条窗口，T21 负责与统一启动器、托盘及历史整合。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["两端用户开始录制后才捕获指定源，系统声拒绝不换麦克风；写缓冲达到 2s 或磁盘低于 128 MiB 时停止并报 AUDIO_OVERRUN，保留已写部分，控制 ping 不阻塞", "停止前没有 Document、Job、Segment 或推理调用；停止后音频以 job_temp Asset 入队，转写只提交完整 chunk，没有 partial 事件；未显式保存时任务结束、取消和退出后音频删除，保存只转 Asset 保留类别", "4 小时、2 GiB 与磁盘空间不足在开始前拒绝或停止并保留已写部分；多个录制各自排队，关闭主窗或悬浮球不取消已入队 Job"],
      "design_refs": ["docs/design/15-data-model.md#212-语音录制的持久化模型", "docs/design/20-desktop-integration.md#2-ipc事件与分页", "docs/design/20-desktop-integration.md#4-捕获快捷键与常驻行为"],
      "parallel_group": "I"
    },
    {
      "id": "T21",
      "title": "完成六入口启动器与统一结果文档交互",
      "milestone": "M5",
      "depends_on": ["T16", "T17", "T19", "T33", "T22", "T23", "T24", "T25", "T32"],
      "scope": ["frontend/src/features/launcher/", "frontend/src/features/document/", "frontend/src/app/product.ts", "frontend/src/app/product-mounts.json", "tests/ui/document/", "tests/ui/launcher-document/"],
      "change": "在 T31 的可运行宿主与 IPC 上组装六模式启动器和完整结果文档，复用 T32 结果浮层和 T33 录制结果与字幕条。消费 T10 已实现的编辑/重译命令，交付原文校正、人工版本、排序、版本选择和显式重译 UI。实现文档检查器、来源标签、QA 定位与导出重试；集成设置、Provider、JSON、备份、录制停止、字幕条与历史，不再拥有底层 IPC、音频或编辑后端。",
      "acceptance": ["P02：对六模式的已就绪来源逐个在实际打包应用计数，首页最多三步开始；进度卡原地处理，完成切结果，返回首页，无侧栏或功能页；P03 六入口白名单及单来源校验通过", "完整文档通过 T10 命令编辑、调序和重译后稳定 ID、旧版本、stale 与人工稿保护均成立；长文虚拟阅读和检查器 QA 定位可用；P14 检查器宽 296px、默认关闭且关闭无占位，历史首屏最多六条且无分页/批量动作", "P16：六主题切换时输入、运行任务与焦点顺序保持，系统 reduced-motion 关闭非必要动效；组件色值扫描只允许语义 token，主题切换不改结构", "P25：launcher-document 实际应用套件逐域触发模型、权限、网络、字幕、OCR、导出及全部空状态，断言原因与可执行补救、持久阻断提示和敏感值零暴露；不接受原始异常或仅短暂 toast", "P07/P08/P15/P20：从启动器/托盘进入录制与字幕条，始终可停止；未保存录制无历史，显式保存录音后可从历史重开只读快照；五类设置、Provider、JSON 和备份从实际 UI 可执行；取消迟到结果不显示成新成功；挂载 SRT 只播放不请求屏幕权限", "P01：无模型启动仍显示六模式/设置且零下载、零权限申请、零云请求；SRT 缺模型时由卡片进入安装/导入，校验完成保留来源并继续到首个结果", "P29：字幕结果显示可选润色，默认关闭；条数、行数、时间码和来源标记不变；单条失败保留原译并可还原；模拟输出不作为模型质量证据", "文档导出按 output_format 分派 srt/ass/vtt/png/webp/pdf/json；json 使用 DocumentExport 形状并保留来源标记"],
      "design_refs": ["docs/design/15-data-model.md#29-tauri-command事件与分页", "docs/design/20-desktop-integration.md#2-ipc事件与分页", "docs/tech-proposal.md#1-系统总览与所有权", "docs/spec.md#验收", "docs/ui/DESIGN.md#13-验收", "docs/ui/components.md#6-检查器"],
      "parallel_group": "L"
    },
    {
      "id": "T22",
      "title": "实现五类偏好、六主题与桌面常驻入口",
      "milestone": "M5",
      "depends_on": ["T08", "T12", "T31"],
      "scope": ["frontend/src/features/preferences/shell/", "frontend/src/features/preferences/models/", "frontend/src/features/preferences/desktop/", "frontend/src/features/preferences/mount.json", "frontend/src/styles/", "src-tauri/src/desktop_windows.rs", "src-tauri/src/tray.rs", "src-tauri/src/settings_commands.rs", "src-tauri/src/command_specs/settings.json", "tests/ui/preferences/"],
      "change": "实现五类即时设置、通用中的模型与运行、安装进度、单字段六主题、热键、默认关闭的悬浮球及自动划词、托盘和隐藏/退出行为。通过 T31 冻结的 preference mount v1 嵌入已交付的 provider 子视图，T24 未完成时不显示假能力；最终组合由 T21 验收。T22 交付独立设置，不等待录音 T20；录制停止与字幕条历史整合归 T33/T21。",
      "acceptance": ["P14/P17：实际应用偏好为 720×520、五分类、无保存按钮，即时生效且重开保持；默认 Settings 与 spec 一致，改变目标/质量/Provider 不重启活动 Job，云关闭拒绝新请求", "P16：preferences-desktop 在六主题逐个切换时保持输入、活动 Job 与焦点顺序，布局不变且 reduced-motion 生效；扫描组件无独立硬编码色值，theme 只对应六个 data-theme ID、默认 quiet，无明暗开关", "P15：悬浮球关闭不停止 Job，截图不含球；托盘失败仍有入口，热键冲突保留旧绑定；录制停止与字幕条不在本票声称已验证，由 T33/T21 验证", "P25：preferences-desktop 在实际应用触发模型缺失/损坏/下载失败、权限拒绝、空列表与非法设置，逐项断言对应安装/导入/重试/系统设置动作，无原始异常、敏感值或短暂 toast 阻断；其余错误域由 T21 覆盖", "模型安装六态（未下载/下载中/校验中/就绪/运行中/失败）按 #16 §10 优先级投影，暂停/继续/取消与许可接受可操作，关闭设置不取消下载"],
      "design_refs": ["docs/design/15-data-model.md#210-settingsglossarytermhistoryentry-的导入导出", "docs/design/16-model-manager.md#10-ui-状态进入与退出", "docs/design/20-desktop-integration.md#4-捕获快捷键与常驻行为", "docs/spec.md#验收", "docs/ui/components.md#7-偏好窗口", "docs/ui/DESIGN.md#9-动效"],
      "parallel_group": "J"
    },
    {
      "id": "T23",
      "title": "实现术语、历史与可移植 JSON 合并",
      "milestone": "M5",
      "depends_on": ["T10", "T31"],
      "scope": ["crates/store/src/portable/", "frontend/src/features/glossary/", "frontend/src/features/history/", "src-tauri/src/portable_commands.rs", "tests/integration/portable/", "src-tauri/src/command_specs/portable.json", "frontend/src/features/glossary/mount.json", "frontend/src/features/history/mount.json", "tests/ui/glossary-history/", "crates/store/tests/portable.rs"],
      "change": "实现术语编辑与 fingerprint 失效、可搜索历史浮层、Settings/Glossary/History JSON 全量校验与合并，导出保密提示，不恢复 Job、来源或 secret。通过 T31 宿主直接挂载与验收，不等待 T20；本票以普通完成文档及 portable final 快照验证历史，录制保存/不保存集成归 T33/T21。",
      "acceptance": ["术语改变只标相关模型版本 stale，人工译文不被覆盖；无原 Document/Asset 的导入 final 历史仍可只读阅读且无续跑动作，历史首屏最多六条、可搜索且无分页/批量动作", "重复导入不重复术语或历史，单项非法使整份回滚，同键冲突保留本地并列清单；设置导入不启云、不改本机 Provider/设备选择"],
      "design_refs": ["docs/design/15-data-model.md#26-稳定身份重翻译和术语失效", "docs/design/15-data-model.md#210-settingsglossarytermhistoryentry-的导入导出", "docs/design/15-data-model.md#212-语音录制的持久化模型"],
      "parallel_group": "J"
    },
    {
      "id": "T24",
      "title": "实现显式 BYOK provider 与 OS 凭据",
      "milestone": "M5",
      "depends_on": ["T10", "T31"],
      "scope": ["crates/runtime/src/providers/", "crates/runtime/src/secrets/", "src-tauri/src/provider_commands.rs", "frontend/src/features/preferences/providers/", "tests/integration/providers/", "src-tauri/src/command_specs/providers.json", "frontend/src/features/preferences/providers/mount.json", "tools/driver/src/scenarios/cloud_consent.rs", "crates/runtime/tests/providers.rs"],
      "change": "实现 #15 ProviderProfile 所支持协议的请求与能力映射、SSE 和请求取消，macOS Keychain/Windows DPAPI secret reference，用户显式启用与选择的云端翻译。请求仅由 Rust 发起。 T24 实现 T31 已冻结的 preference mount v1 与 Provider fixture，在 T31 实际窗口宿主接通独占 command_specs/providers.json；不改偏好外壳或共享注册入口。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["四种协议 fixture 正确映射认证、thinking、结构化输出和能力不支持错误，真实用户授权 key 可完成选定 provider 的一次翻译", "默认与导入后 cloud_enabled=false 时请求在网络前拒绝，本地 Job 失败即使已开启云也不回退；key 不进入 Python、WebView、数据库明文、日志或导出"],
      "design_refs": ["docs/design/15-data-model.md#23-字段级持久化-schema", "docs/design/15-data-model.md#24-json-子结构与-161820-引用", "docs/tech-proposal.md#9-安全与隐私边界"],
      "parallel_group": "J"
    },
    {
      "id": "T25",
      "title": "实现一致性备份、恢复与本地包兼容检查",
      "milestone": "M5",
      "depends_on": ["T06", "T08", "T23", "T31"],
      "scope": ["crates/store/src/backup/", "src-tauri/src/backup_commands.rs", "src-tauri/src/package_check.rs", "tests/integration/backup/", "src-tauri/src/command_specs/backup.json", "frontend/src/features/backup/", "tools/driver/src/scenarios/backup_restore.rs", "tools/driver/src/scenarios/package_compatibility.rs", "tests/fixtures/packages/"],
      "change": "实现 SQLite backup API 与引用 Asset 快照、GC 冻结、partial 原子完成和停写恢复。实现用户选择本地新包清单的 SemVer/build/架构/协议/schema/hash 检查，只提示手动替换。",
      "acceptance": ["写入中备份可恢复最后已提交内容及全部引用 Asset，中途 partial 不可作为恢复源，ENOSPC 不破坏现有数据", "不兼容架构/协议/schema 或 hash 拒绝，未来库拒写；备份不含 cookie、key、cache 或默认模型，版本检查无网络和自动安装"],
      "design_refs": ["docs/design/15-data-model.md#211-sqlite-生命周期与迁移", "docs/design/20-desktop-integration.md#6-日志存储与备份", "docs/design/20-desktop-integration.md#手动检查版本与替换程序"],
      "parallel_group": "K"
    },
    {
      "id": "T26",
      "title": "建立固定原创语料、权利记录与人工 golden",
      "milestone": "M6",
      "depends_on": ["T02"],
      "scope": ["eval/corpus/", "eval/rights/", "eval/tools/build-fixtures.py", "eval/tests/test_corpus.py"],
      "change": "按 #17 固定 ID 和配额创建原创字幕、漫画、网页、PDF 与人工 golden，编写可重建非录音资源的工具，纳入有真实同意声明的真人录音。冻结 core/full 成员、所有资产 hash 与权利证据。suite 成员由 per-sample `manifest.json` 计算，不另建顶层清单。",
      "acceptance": ["manifest 可计算 full 恰 60、core 恰 40，语言、类型和现象配额满足 #17，缺任一资产、权利或 hash 的校验返回 E_INPUT", "全部转录、时间窗、正文、区域和参考译文有人工作者复核记录，录音具有再分发同意，不用 TTS、合成参考或模型 judge 冒充真人与人工 golden"],
      "design_refs": ["docs/design/17-eval.md#语料规模与-checklist", "docs/design/17-eval.md#采源与许可证", "docs/design/17-eval.md#目录与-manifest"],
      "parallel_group": "C"
    },
    {
      "id": "T27",
      "title": "实现真实评测 adapter、指标与报告闸门",
      "milestone": "M6",
      "depends_on": ["T15", "T16", "T17", "T26", "T34"],
      "scope": ["eval/run.py", "eval/adapters/", "eval/metrics/", "eval/policy/", "eval/tests/test_adapters.py", "eval/tests/test_metrics.py", "eval/tests/test_policy.py", "eval/requests/", "tools/driver/src/eval_host.rs"],
      "change": "实现 #17 run/finalize/baseline，四个 adapter 调产品 pipelines 和 Rust host，计算自动指标、校验人工记录与指纹、按固定 policy 生成 report/summary。COMET 校准前只标 uncalibrated。",
      "acceptance": ["四 adapter 都执行真实提取/识别/翻译/导出，gold 只由评测阶段读取，断网运行且 COMET 不与翻译并占 GPU", "失败、缺测、取消、口径不兼容、人工待审各返回规定退出码；finalize 不重跑推理，缺人工不能用模型评分补成 pass", "policy/v1.json 与 #17 Q01–Q07 门限逐项一致，缺任一项或数值被本地改写即失败"],
      "design_refs": ["docs/design/17-eval.md#指标计算与硬门限", "docs/design/17-eval.md#自动指标与人工分工", "docs/design/17-eval.md#运行请求adapter-与退出码"],
      "parallel_group": "K"
    },
    {
      "id": "T28",
      "title": "运行两端权限、资源、隐私与故障真机场景",
      "milestone": "M6",
      "depends_on": ["T29"],
      "scope": ["tests/desktop/", "tests/security/", "tools/driver/src/scenarios/desktop.rs", "verification/desktop/"],
      "change": "消费 T29 冻结的两端 A/B 安装包及 frozen-packages.json，不从工作树重建替代。建立并执行 #20 D01–D18、#18 cookie canary 和 #16 资源边界场景，覆盖最低 OS/架构、双屏、权限拒绝、设备丢失、父死、乱序和背压。所有结果记录包 SHA-256、build、OS 与设备；T29 任一包变更使对应 T28 证据失效。 本票同时实现 scope 内 driver 场景、独占描述符与本票 fixture，沿用 T01 自动发现，不修改共享场景表。",
      "acceptance": ["对 T29 冻结包逐个核验摘要并安装，各平台/架构具备真实 build/OS/设备结果，D15 使用同一 A/B 冻结包验证固定路径权限与替换；缺真机标缺测，不从终端代验 TCC", "所有必需场景 pass；日志/IPC/磁盘 canary 零泄漏，取消和父死无核验所属残留，拒绝权限无绕过或自动云请求", "日志按 #20 §6 轮转（每份 2 MiB、最多 5 份、7 天），崩溃记录最多 10 份、30 天"],
      "design_refs": ["docs/design/20-desktop-integration.md#验收", "docs/design/18-video-link.md#验收", "docs/design/16-model-manager.md#验收"],
      "parallel_group": "N"
    },
    {
      "id": "T29",
      "title": "冻结签名安装包与包审计证据",
      "milestone": "M6",
      "depends_on": ["T04", "T21", "T22", "T24", "T25", "T34"],
      "scope": ["packaging/", "scripts/package-desktop.py", "scripts/audit-package.py", "src-tauri/tauri*.conf.json", "verification/packaging/"],
      "change": "在 T04 的构建与 smoke 审计链上扩展 all 检查，完成嵌套签名、稳定 DR、zip round-trip、NSIS per-user 覆盖、notices/SBOM、兼容清单及干净用户安装审计。产出 verification/packaging/frozen-packages.json，逐平台/架构记录最终 A/B 包路径、SHA-256、build、签名/DR、安装路径与清单摘要；冻结后 T28 才验权限、隐私和 D01–D18。T29 不等待 T28，若改包必须重新冻结并使旧 T28 结果失效。",
      "acceptance": ["macOS codesign 验证全树通过且没有 runtime 标记，冻结 A/B 包具有稳定 DR 与固定安装路径记录，权限延续由后继 T28 实测；Windows 干净用户无 Python 可启动真实 OCR→翻译且无要求关闭系统保护", "安装包无未知许可/未声明 GPL 或 nonfree FFmpeg、无权重和 updater；手动覆盖后 Settings、术语、历史、Asset 与模型保持，程序包与数据根分离", "冻结清单中每个 A/B 包存在且 SHA-256 与签名/DR 审计吻合；T28/T30 只能消费该清单的安装产物，不以另一构建或开发启动结果代替"],
      "design_refs": ["docs/design/20-desktop-integration.md#5-打包输入配置与可照抄步骤", "docs/design/20-desktop-integration.md#ad-hoc-重建与-tcc-持久性验证-待测", "docs/design/20-desktop-integration.md#手动检查版本与替换程序"],
      "parallel_group": "M"
    },
    {
      "id": "T30",
      "title": "冻结匹配发行物的 full 评测与交付清单",
      "milestone": "M6",
      "depends_on": ["T27", "T28", "T29"],
      "scope": ["eval/baselines/", "eval/eval-runs/", "verification/release/", "scripts/release-gate.py", "docs/release-notes.md"],
      "change": "对实际发行构建及全部支持 backend 跑 #17 full，完成绑定实际哈希的人工复核，bootstrap 合格后才建立 baseline。汇总包摘要、场景证据、许可清单与本地手动替换说明，不推送或发布。",
      "acceptance": ["full 四类、全部启用质量档、所有必需 backend 与人工项都通过 #17，core-only、诊断变体、缺测或 review_required 均不能产出可放行清单", "release-gate 核对包、模型、prompt、template、corpus、policy 与实际工作树指纹全部匹配；更改任一受控文件后旧报告无法放行新包"],
      "design_refs": ["docs/design/17-eval.md#流程", "docs/design/17-eval.md#验收", "docs/design/20-desktop-integration.md#验收"],
      "parallel_group": "O"
    },
    {
      "id": "T31",
      "title": "前置可运行 UI 宿主、IPC 与独占挂载协议",
      "milestone": "M1",
      "depends_on": [
        "T10"
      ],
      "scope": ["frontend/src/app/host.ts", "frontend/src/app/mount-registry.ts", "frontend/src/app/mount-contract.ts", "frontend/src/ipc/", "src-tauri/src/ui_dispatch.rs", "src-tauri/src/ui_registry.rs", "src-tauri/build.rs", "scripts/generate-ui-registry.py", "tests/ui/host/", "tests/ui/fixtures/mount-v1/", "frontend/e2e.config.*", "frontend/tests/e2e-runner/", "frontend/src/components/host/", "frontend/src/components/primitives/", "frontend/src/main.ts", "frontend/src/seed/", "frontend/package.json", "frontend/tests/seed/", "src-tauri/src/main.rs", "src-tauri/src/lib.rs"],
      "change": "在 T04 真包上交付真实窗口宿主、受限 command 注册和 invoke/Channel adapter。按固定白名单发现各票 command_specs/<能力>.json 与 feature mount.json，构建时生成注册清单，拒绝重复命令、越权路径和缺实现，不允许用户插件。T31 注册已交付 T08/T10 命令，提供真实文本结果只读投影；Settings 实际读写命令由后继 T22 交付。冻结 feature mount v1、preference provider slot 的 mount/unmount、Settings 投影与事件接口，交付契约 fixture；未来 feature 由所属票写独占描述，不再等待 T21 改 main.rs。实现 test:e2e --suite 的统一实际应用 runner，各票拥有自己的套件目录。 T31 从 T01 接手 main.ts，将 seed 窗口替换为实际 host 并删除 seed 与旧测试，添加 package.json 的 test:e2e 脚本且不修改依赖版本；共用视图只通过 components 复用，不让 feature 互相导入。",
      "acceptance": [
        "安装后的真实 App 可经 IPC 创建本地文本 Job、取消、分页读结果；暂停消费出现 EVENT_GAP 后快照含终态，旧 generation/event_seq 不回退，读长文不越过分页/字节上限",
        "command/mount 注册生成检查拒绝重复或缺实现，隔离测试 fixture 验证 provider mount v1 的 Settings 与卸载语义；真实未安装 feature 不出现假可用动作，T22/T24 无须修改共享注册文件即可各自接入",
        "实际应用 host 套件验证受信窗口、invoke、ack、重订阅及错误分类，E2E runner 不以模拟 WebView 或 driver 输出替代界面"
      ],
      "design_refs": [
        "docs/tech-proposal.md#3-共享接口与契约冻结",
        "docs/design/20-desktop-integration.md#2-ipc事件与分页",
        "docs/design/15-data-model.md#29-tauri-command事件与分页"
      ],
      "parallel_group": "G0"
    },
    {
      "id": "T32",
      "title": "交付 M2 截图划词最小结果浮层",
      "milestone": "M2",
      "depends_on": [
        "T11",
        "T12",
        "T13",
        "T31"
      ],
      "scope": ["frontend/src/features/quick-result/", "src-tauri/src/quick_result.rs", "src-tauri/src/command_specs/quick_result.json", "tests/ui/quick-result/", "frontend/src/components/quick-result/"],
      "change": "把 T12 原生截图/划词接到真实 OCR 与本地翻译，在 T31 宿主挂载最小结果浮层，展示原文、译文、警告、进度、取消和关闭。成功划词直接文本翻译，明确 OCR 才走 T13，不另造入口或完整文档页；T32 把可复用结果组件放在 components/quick-result，T21 复用该组件并提供完整文档交互。",
      "acceptance": [
        "macOS/Windows 实际打包 App 经热键划词及截图均显示真实原文/译文；系统选区、同意复制、显式 OCR 按规定顺序，未授权不模拟复制，Esc 不留 Asset，捕获画面不含本应用浮层",
        "实际窗口显示 OCR 低置信、缺模型/权限补救、关键词命中原文及计数；取消后迟到结果不显示成功，失败仍可对照原图，关闭不残留窗口；不能以 driver 文本输出通过"
      ],
      "design_refs": [
        "docs/design/20-desktop-integration.md#4-捕获快捷键与常驻行为",
        "docs/design/15-data-model.md#28-最小关键词拦截",
        "docs/spec.md#验收"
      ],
      "parallel_group": "H"
    },
    {
      "id": "T33",
      "title": "交付 M4 录制结果与字幕条挂载界面",
      "milestone": "M4",
      "depends_on": [
        "T20",
        "T31"
      ],
      "scope": ["frontend/src/features/speech/", "tests/ui/speech/", "src-tauri/src/speech_window.rs", "src-tauri/src/command_specs/speech_window.json"],
      "change": "在 T31 宿主挂载真实录制视图，通过 T20 已注册 command 选择系统声或显式麦克风，显示声源、录制指示、计时、权限/设备错误与停止动作；停止后入口变为任务卡片。提供显式“保存录音”与关闭清理。 T33 独占原生字幕条窗口：挂载 Document 生成的 SRT 或一次性导入的 SRT，播放只读内存 cue 表，不请求屏幕权限；只有用户开启“画面校准”时才请求屏幕录制并框选区域。主窗隐藏仍保留可见字幕条/退出入口；关闭字幕条先停会话并释放识别订阅，不依赖 M5 托盘才能停止。",
      "acceptance": [
        "两端实际 App 在开始前可见声源，录制中有计时和可执行停止入口，停止后变为任务卡片；权限拒绝或设备丢失终止录制且不换麦克风，不出现 partial/final；不接受 driver 输出代验", "P27：挂载 SRT 只播放时立即按时钟显示，不请求屏幕或辅助功能权限；只有开启画面校准才请求屏幕录制并框选区域。字幕条宽 720、高 96–240、最高 320、同一时刻最多两行、退出点击区 ≥28px、宽度 360–1200、字号 0.85–1.6、不透明度 40–100%、四预设，全部写入 `desktop.speech_bar` 并重启保持",
        "开启校准后命中把时钟拉到 cue 起点，`←`/`→` 微调 0.5 秒，静止 2 秒判暂停；连续 10 秒无命中标“仅按时间”，画面有字连续两条对不上标“字幕可能不对应”。导入 SRT 只解析进内存，不复制文件、不写库、不记路径", "未显式保存退出后 SQLite、历史、音频文件与正文日志均无录音内容；显式保存只转音频 Asset，不复制业务数据；停止释放 OCR 会话与帧缓冲"
      ],
      "design_refs": [
        "docs/design/15-data-model.md#212-语音录制的持久化模型",
        "docs/design/20-desktop-integration.md#4-捕获快捷键与常驻行为",
        "docs/design/22-hardsub-ocr.md#6-字幕条一个时钟加可选识别校准",
        "docs/spec.md#验收"
      ],
      "parallel_group": "J1"
    },
    {
      "id": "T34",
      "title": "集成真实 LLM、ASR、LaMa 资源竞争与交接",
      "milestone": "M3",
      "depends_on": [
        "T14",
        "T15"
      ],
      "scope": [
        "tools/driver/src/scenarios/gpu_contention.rs",
        "tests/integration/runtime-contention/",
        "verification/runtime-contention/"
      ],
      "change": "在 T09 调度契约及 T14/T15 真实能力就绪后，交付独占 gpu-contention 场景与 T01 自动发现描述符。通过产品 Job 调用并发真实 LLM、GPU ASR 平台 variant 与 LaMa，核验单租约、释放后交接、队列公平性、取消与有界故障恢复；缺陷归 T09/T14/T15 修复，本票不改共享调度器。",
      "acceptance": ["真实 LLM/ASR/LaMa 并发场景采集进程/设备/lease 记录，全程最多一个 GPU 重任务，前一进程释放或 wait 后才授予下一能力；缺相应硬件/权重标缺测，不以 fake 或 CPU ASR 代替 GPU 竞争", "真实跨能力队列中 batch 等待 30 秒后提升至 interactive 并按原入队时间执行、第 65 阶段 QUEUE_FULL 后原单元可继续，取消或 OOM 不泄漏租约、不重复提交、不触发云请求；记录目标平台/backend/build 与模型摘要"],
      "design_refs": [
        "docs/design/16-model-manager.md#7-运行时gpu-租约与队列",
        "docs/design/16-model-manager.md#8-oom-的固定动作",
        "docs/design/16-model-manager.md#gpu-asr漫画与翻译切换"
      ],
      "parallel_group": "I"
    },
    {
      "id": "T35",
      "title": "交付离线画面烧录字幕识别与双路合并",
      "milestone": "M4",
      "depends_on": [
        "T11",
        "T13",
        "T15",
        "T19",
        "T33"
      ],
      "scope": [
        "engine/transly_engine/hardsub/",
        "engine/tests/hardsub/",
        "src-tauri/src/pipeline_handlers/hardsub.rs",
        "engine/transly_engine/pipelines/registrations/hardsub.py",
        "tools/driver/src/scenarios/hardsub.rs",
        "tests/fixtures/hardsub/",
        "verification/hardsub/"
      ],
      "change": "在 T19 的视频探测与 T13 的 OCR 之上实现离线画面字幕：用户框选区域是主路径，可选自动建议只抽样聚类候选且必须确认，绝不自动启用；按 PTS 以 2–3 帧/秒抽帧，32×8 差值哈希跳帧，连续 2 帧确认后归并 cue。实现图形字幕轨逐张识别与双路合并：语言判定、偏移估计、覆盖率诊断、相似度分流；模型不参与合并、不生成时间码。可选润色是独立阶段，默认关闭，只改单条译文。不新增 Pipeline；只新增画面字幕与合并 Stage 的 handler。",
      "acceptance": [
        "本地文件有文本轨时只走文本轨，无文本轨才试图形轨，无图形轨才由用户框选画面区域；三者都无有效 cue 才转写音频。链接路径没有画面字幕分支，也不下载视频画面；区域无效返回 VL_HARDSUB_REGION_INVALID",
        "自动建议只在用户请求时出现，且必须确认；不自动启用区域。cue 时间取自 PTS，边界误差 ±0.5 秒内；2 帧/秒下 24 分钟片 OCR 次数与总耗时记录在报告里，不用帧级算法冒充精度",
        "连续 2 帧相同才接受；淡入淡出、卡拉 OK 与快速对白不产生半截或重复 cue；损坏位图只跳过该条并计数。帧只在内存，单帧 ≤256 KiB、在途 ≤2，不写盘、不建 Asset",
        "双路合并按语言、偏移、覆盖率和相似度规则执行；同一句合一条，不同句双行，source=both；相似度 0.6–0.9 标待核对。模型调用数为零，时间码不由模型生成；润色默认关闭，只改单条译文，不参与合并、不新建 cue、不改条数或来源标记，单条失败保留原译",
        "字幕条只播放时不请求屏幕或辅助功能权限；只有开启画面校准才请求屏幕录制并框选区域。开启后命中把时钟拉到 cue 起点，±0.5 秒微调，静止 2 秒判暂停，连续 10 秒无命中标“仅按时间”，画面有字连续两条对不上标“字幕可能不对应”；导入 SRT 只解析进内存，不复制文件、不写库、不记路径",
        "未显式保存的录音只写临时 WAV，不转持久资产；所有画面帧不写盘。任务结束、取消或退出后无帧、无临时录音、无正文日志。与本地 LLM 并发时无 GPU 租约争抢，CPU 模式下 OCR 不占 GPU 租约"
      ],
      "design_refs": [
        "docs/design/22-hardsub-ocr.md#契约",
        "docs/design/15-data-model.md#27-job-阶段状态机与幂等",
        "docs/design/18-video-link.md#流程",
        "docs/design/20-desktop-integration.md#3-权限矩阵"
      ],
      "parallel_group": "J2"
    }
  ]
}
```

### 3. P01–P29 验收归属

本表继承 spec 的完整断言，不降低其门限。能力票负责真实处理及失败路径，T21/T22 的实际应用套件负责可见交互，T28 在 T29 冻结的安装包复验系统边界。表内场景名沿用下方命令及各票套件；场景、fixture 和注册描述均由承接票实现，不是额外隐含工作。

| P 编号 | 承接票 | 对应场景断言 |
|---|---|---|
| P01 | T08、T21、T22 | launcher-document 从无模型启动验证六模式/设置可见、零下载/权限/云请求；SRT 缺模型进入真实安装或导入，校验后保留来源并继续到首结果 |
| P02 | T21 | launcher-document 在实际两端 App 对六模式就绪来源逐一计数，首页最多三步开始，卡片原地进度、结果文档、返回首页，无侧栏/功能页 |
| P03 | T10、T21 | launcher-document 对六入口枚举合法/非法/空/多来源输入，解释性拒绝；多页 PDF 只有一个 Job，无第七模式 |
| P04 | T11、T21 | subtitle 真实产出原文/译文/时间码并导出 srt/ass/vtt；launcher-document 对坏编码和时间码定位条目，不丢 cue 假成功 |
| P05 | T15、T21 | audio 真实本地转写，静音零句且恢复不重复；launcher-document 缺 ASR 有安装动作，云 ASR 调用为零 |
| P06 | T17、T21 | web 静态/SPA 提取保持正文顺序、排除导航推荐，缺图不撤销正文；launcher-document 双提取失败提供粘贴/截图/PDF 动作 |
| P07 | T20、T33、T21 | speech 实际 App 开始录制前显示声源，录制中有计时与可执行停止入口；拒绝/设备丢失终止且不自动开麦；停止后入口变为任务卡片 |
| P08 | T20、T33、T21 | speech 未保存录制无历史/音频/正文日志，保存只转音频 Asset；关闭/退出清理临时音频，launcher-document 复验历史入口 |
| P09 | T12、T32 | visual-input 与 quick-result 实际 App 验选区→同意复制→显式 OCR，未授权零模拟复制，用户改剪贴板不覆盖，框选 Esc 无 Asset |
| P10 | T13、T14、T16、T21 | ocr/comic/pdf 真实处理与人工顺序保持；launcher-document 显示低置信/溢出位置及失败原图对照，重 OCR 不覆盖人工排序 |
| P11 | T11、T19、T35、T21 | video 有文本轨时 ASR 调用为零；无文本轨才试图形轨，无图形轨且本地文件才试画面，三者都无有效 cue 才取纯音频；launcher-document 来源标签正确，网络记录无视频画面下载 |
| P12 | T18、T19、T21 | video 拒播放列表/频道/直播且不迭代首项；第二个视频任务排队并显示位置，不返回 VL_BUSY；实际视频视图逐个触发登录/地域/ABE/429，只有规定补救，无自动换浏览器/云端 |
| P13 | T06、T10、T19、T21 | job-recovery/video 验迟到结果和 cleanup；launcher-document 验进度/等待/失败/中断/取消中/完成的 spec 元素，取消不跳新成功、未清理不报成功 |
| P14 | T21、T22、T23 | launcher-document 实际窗口检查器 296px 默认关闭且无占位，历史搜索且首屏最多六条无分页/批量；preferences-desktop 实测 720×520 五分类、无保存按钮 |
| P15 | T12、T22、T33、T21 | visual-input 与 preferences-desktop 验两个默认全局键及冲突保留；launcher-document 验 ⌘J/Ctrl+J、⌘,/Ctrl+,、Esc、关窗托盘恢复与录制停止 |
| P16 | T21、T22 | launcher-document/preferences-desktop 实际 App 六主题切换保持结构、输入、活动 Job 和焦点顺序；系统 reduced-motion 生效，组件扫描无独立硬编码色值 |
| P17 | T22、T24、T21 | preferences-desktop 验全部 Settings 默认值、外观即时生效及新配置不重启活动 Job；cloud-consent 与 launcher-document 验关闭云开关拒绝新云请求 |
| P18 | T10、T23、T21 | text-roundtrip 与 glossary-history 验对应语对模型稿 stale、不自动推理、不覆盖人工稿；launcher-document 显式重译保留版本并强制术语一致 |
| P19 | T23、T21 | glossary-history 对三种 JSON 验无凭据/来源路径、幂等导入、非法整份回滚、冲突保留本地、Settings 导入不启云；launcher-document 复验入口 |
| P20 | T23、T21 | glossary-history 导入无 Document/Asset 的历史快照仍可读，launcher-document 标只读无续跑；普通历史关闭提示不声称内容不落盘 |
| P21 | T18、T24、T28 | cookie-audit/cloud-consent 与 desktop-acceptance 注入 key/cookie/query/签名 URL/正文/路径，扫描可持久化字段、日志、诊断、历史与导出零禁止值；原 cookie 文件未复制/修改 |
| P22 | T24、T21 | cloud-consent 与实际 Provider 视图验 key 保存后前端仅配置状态、库仅 secret reference、无凭据库不退明文；仅发已说明文本，所有本地失败云调用零 |
| P23 | T10、T14、T32、T21 | text-roundtrip/comic 对命中处模型/擦除/回填计数为零，其余句继续；quick-result/launcher-document 显示原文、正确数量及全命中警告，不写全部已翻译 |
| P24 | T06、T11、T14、T16、T21 | file-grants 与导出能力故障注入验原子提交；launcher-document 导出失败保留可读结果，未提交无成功，修复目录/空间后只重试导出且推理计数不增加 |
| P25 | T21、T22 | launcher-document 在实际 App 逐域触发模型/权限/网络/字幕/OCR/导出及 spec 全部空状态；preferences-desktop 补模型/权限/设置空态。逐项检查原因、可执行动作、敏感值零暴露，阻断不只 toast |
| P26 | T21、T25、T28、T29 | desktop-acceptance 从冻结安装包验启动/空闲零遥测更新；backup-restore 与包审计验手动替换后设置/术语/历史/Asset/模型保留，launcher-document 无商店/账号/敏感模式/批量入口 |
| P27 | T35、T33、T21 | hardsub 产出带 PTS 的 SRT；launcher-document 挂载应用生成或用户自带的 SRT，只播放不请求屏幕权限；开启画面校准后模糊匹配容忍错字、丢标点与断行，命中把时钟校准到 cue 起点，歧义不跳；连续 10 秒未命中显示“仅按时间”，支持 ±0.5 秒微调与暂停判断 |
| P28 | T35、T19、T21 | 双路合并只按时间轴并集与相似度规则执行，模型不生成时间码；每条 cue 保留来源标记，同一句合并、不同句双行；润色不参与合并 |
| P29 | T19、T21 | 润色默认关闭，只有用户显式触发后才运行；完成后条数、行数、时间码和来源标记不变；单条失败保留原译文，可单条还原，不出现“全部已润色”的假成功 |

## 审查修订记录

1. T09 真实 GPU 竞争验收依赖后继能力 → T09 收口为真实 LLM 与调度契约，新增 T34 依赖 T14/T15 后跑真实 LLM/ASR/LaMa 竞争；M3、T27、T29 保留其出口。
2. T21 后置 IPC 却被 feature 实际 UI 验收依赖 → 新增 M1 T31 宿主/IPC/command 注册，T22/T23/T24/T25 显式依赖；T10 拥有编辑后端，T21 收口为六入口和统一文档交互。
3. T04 审计脚本和多个 driver 场景没有本票写权限 → T04 创建 smoke audit，T29 顺序扩展；T01 冻结场景发现，T02/T03/T05/T06/T08/T09/T10/T12/T20/T23/T24/T25 等补齐测试/场景/fixture 独占 scope，T31 提供 E2E runner。
4. T27 四 adapter 缺 ASR 依赖 → T27 新增 T15，间接纳入 T11，并依赖 T34 资源交接，不能在真实 ASR 就绪前报告四 adapter 通过。
5. 新阶段映射没有票号所有者 → T10 独占共享 dispatcher/registry 并冻结发现协议，T11/T13/T14/T15/T16/T17/T19 各占同名 Rust/Python 注册文件及产品 Job 调用检查，删除无票号整合动作。
6. M2/M4 界面到 M5 才实现 → 新增 T32 最小划词/截图结果与 T33 录制结果/字幕条界面，分别进入 M2/M4；两份文档出口明确安装 App 可见结果，driver 输出不算界面可用。
7. T28 和 T29 并行却需要最终包 → 改 T29 → T28 → T30，组 M/N/O 串行；T29 冻结 A/B 包与 frozen-packages.json，后继证据核对摘要，重建使旧证据失效。
8. P01–P29 无归属且缺实际 UI 断言 → 新增完整映射，P02/P14/P16/P25/P27/P29 写入 T21/T22/T33 的实际应用 acceptance 与 launcher-document/preferences-desktop 套件。
9. T22/T24 并行消费未冻结 mount → T31 先冻结 feature/preference mount v1 与 fixture，两票显式依赖 T31、独占子目录和描述；T21 负责最终组合回归。
10. 独立设置与 portable 数据被 T20 串行阻塞 → T22/T23 去掉 T20，改依赖实际安装/捕获/业务/UI 宿主；录制停止、未保存与历史集成明确归 T33/T21。
11. 实时字幕移出首版 → T20 改为录制临时 WAV 后入队，T33 改为录制视图与 SRT 字幕条，T35 改为离线画面字幕与双路合并；字幕条只播放不请求屏幕权限，开启画面校准才识别。spec v1.2 新增 P29 润色，默认关闭、按条改写、失败保留原译，归 T19/T21。

## 流程

### 1. 切分理由与并行批次

- T01–T04 先让真实桌面包和真实 engine 协议能运行。M0 不接空模型客户端冒充翻译。早期包只验证进程和资源，T29 沿同一构建链补发行验收，不新写第二套打包器。
- T02 冻结生成契约，T05/T06 分离 SQL 与 Asset 提交，T07/T08 分离 catalog 与安装。T09 先验真实 LLM 与调度契约，T10 接通文本及编辑后端。T34 在 T14/T15 后保留真实跨能力 GPU 竞争验收，不将后继能力塞回 T09。
- T31 在 M1 提供可运行 IPC、窗口和 mount v1，先于 T22/T23/T24 等实际 UI 消费方。T10 冻结调度注册发现协议，各能力票同时交付独占 Stage 注册和产品入口检查，不等待无票号的整合动作。
- T11–T20 按提取、输出和输入资源分包。T32 在 M2 交付划词/截图最小结果，T33 在 M4 交付录制结果/字幕条。T21 仅完成六入口、完整文档交互及跨功能回归，不再补早期里程碑缺失的界面。
- T22/T23 去掉 T20 依赖，独立设置与 portable 数据在真实前提满足后可开工。T24 消费 T31 冻结的 provider slot，T21 验证最终挂载、录制历史与托盘停止，不让独立功能为音频排队。
- T26 冻结语料与人工 golden，T27 依赖 T15 实现真实四 adapter。T29 先冻结包和摘要，T28 再从安装包取得平台证据，T30 最后绑定发行指纹。真人录音、人工评分和 OS 授权必须由真实操作者完成，不得伪造。

每票的实现、fixture 和本票失败处理在同一 agent 会话内闭合。需要 OS 授权、真人录音或人工评分时，票的代码部分可在该会话完成，验收保持未通过直到真实输入齐备，不增设“先通过再补证据”的子票。T28 只接受既有功能，发现缺陷由原能力票修复后重跑，不把一张验收票变成重写六条管线的会话。

| 并行组 | 票 | 可并行理由 |
|---|---|---|
| A / B | T01 / T02 | 两次顺序冻结基础工程和契约 |
| C | T03、T05、T07、T26 | engine、数据库、catalog、评测语料写不同目录 |
| D | T04、T06、T09 | 打包、Asset 提交、模型运行时分别实施；三者不抢 app 初始化文件 |
| E / F | T08 / T10 | 安装完成后业务协调按依赖闭合 |
| G0 | T31 | 业务闭环后先冻结可运行 UI 宿主、IPC 和挂载接口 |
| G | T11、T12、T13、T18 | 字幕、原生输入、OCR、cookie 及各自注册文件独占 |
| H | T14、T15、T32 | 图像、ASR、最小结果视图写不同目录，各自依赖完成后开工 |
| I | T16、T17、T20、T34 | PDF、网页、录制音频、真实 GPU 竞争场景无共享实现写点 |
| J | T19、T22、T23、T24 | 视频、偏好外壳、portable 数据、provider 以独占描述接入宿主 |
| J1 | T33 | T20 录制就绪后交付录制视图与 SRT 字幕条 |
| J2 | T35 | 复用视频探测与 OCR，独占离线画面字幕与双路合并 |
| K | T25、T27 | 备份与真实评测独立实现；二者不改共享注册表 |
| L | T21 | 六入口与完整文档，统一验证已挂载功能，不重写宿主 |
| M / N / O | T29 / T28 / T30 | 先冻结包，再安装真机验证，最后汇总同指纹证据 |

### 2. 每票验证命令形态

以下命令是将来实现时必须提供的可执行入口，不表示当前可运行。所有命令从仓库根执行。`transly-driver` 的场景名固定如下，票实现对应场景和 fixture；真实模型 smoke 传 `--model-assets <受校验模型目录>`，不能在测试里偷偷下载。单元测试可用 fake 只注入失败，不可替代表中明确的真实运行时路径。

| 票 | 必须提供并运行的命令 |
|---|---|
| T01 | `cargo test --workspace`；`python -m pytest engine/tests`；`pnpm --dir frontend test`；`python scripts/check-dependencies.py` |
| T02 | `cargo test -p transly-core`；`python scripts/generate-contracts/check.py`；`python -m pytest engine/tests/contracts`；`pnpm --dir frontend test -- contracts` |
| T03 | `cargo test -p transly-runtime --test engine_protocol`；`cargo run -p transly-driver -- scenario engine-lifecycle --faults all` |
| T04 | `python scripts/package-desktop.py --target <host-target> --profile smoke`；`python scripts/audit-package.py --package <本机包> --checks resources,handshake,exit` |
| T05 | `cargo test -p transly-store --test database`；`cargo run -p transly-driver -- scenario pagination --segments 100000` |
| T06 | `cargo test -p transly-store --test atomicity`；`cargo run -p transly-driver -- scenario file-grants --faults all` |
| T07 | `python scripts/build-model-catalog.py --verify --offline`；`cargo test -p transly-runtime --test catalog` |
| T08 | `cargo test -p transly-runtime --test model_install`；`cargo run -p transly-driver -- scenario model-import --fixtures tests/fixtures/gguf` |
| T09 | `cargo test -p transly-runtime --test runtime`；`cargo run -p transly-driver -- scenario runtime-resources --model-assets <目录> --faults all` |
| T10 | `cargo run -p transly-driver -- scenario text-roundtrip --model-assets <目录>`；`cargo run -p transly-driver -- scenario job-recovery --faults all` |
| T11 | `python -m pytest engine/tests/subtitle`；`cargo run -p transly-driver -- scenario subtitle --model-assets <目录> --formats srt,ass,vtt` |
| T12 | `cargo test -p transly-capture --test visual_input`；`cargo run -p transly-driver -- scenario visual-input --interactive --evidence verification/visual-input/<设备>` |
| T13 | `python -m pytest engine/tests/ocr`；`cargo run -p transly-driver -- scenario ocr --fixtures tests/fixtures/visual`（合成 fixture 验证几何与顺序，并以无模型根的新引擎证明 `comic-text-detector-onnx` 缺失时暂停，返回 `DEPENDENCY_MISSING` / `stage.dependency_missing`；不代表真实模型识别通过） |
| T14 | `python -m pytest engine/tests/image`；`cargo run -p transly-driver -- scenario comic --model-assets <目录> --routes color,lama` |
| T15 | `python -m pytest engine/tests/asr`；`cargo run -p transly-driver -- scenario audio --model-assets <目录> --cases silence,zh,ja,en,resume` |
| T16 | `python -m pytest engine/tests/pdf`；`cargo run -p transly-driver -- scenario pdf --model-assets <目录> --cases digital,scan,mixed,rotated,cross-page` |
| T17 | `python -m pytest engine/tests/web`；`cargo run -p transly-driver -- scenario web --model-assets <目录> --cases static,spa,images,blocked` |
| T18 | `python -m pytest engine/tests/video/cookies`；`cargo run -p transly-driver -- scenario cookie-audit --interactive --canary-file <仅测试用户文件> --evidence verification/cookies/<设备>` |
| T19 | `python -m pytest engine/tests/video/media`；`cargo run -p transly-driver -- scenario video --model-assets <目录> --fixture-server tests/fixtures/video --faults all` |
| T20 | `cargo run -p transly-driver -- scenario speech --interactive --model-assets <目录> --evidence verification/speech/<设备>`；`cargo run -p transly-driver -- scenario speech-backpressure --faults all` |
| T21 | `pnpm --dir frontend test -- document`；`pnpm --dir frontend test:e2e -- --suite launcher-document --app <本机应用>` |
| T22 | `pnpm --dir frontend test -- preferences`；`pnpm --dir frontend test:e2e -- --suite preferences-desktop --themes quiet,liquid,paper,swiss,terminal,bento --app <本机应用>` |
| T23 | `cargo test -p transly-store --test portable`；`pnpm --dir frontend test:e2e -- --suite glossary-history --app <本机应用>` |
| T24 | `cargo test -p transly-runtime --test providers`；`cargo run -p transly-driver -- scenario cloud-consent --provider <已授权profile-id> --assert-secret-boundaries` |
| T25 | `cargo run -p transly-driver -- scenario backup-restore --faults all`；`cargo run -p transly-driver -- scenario package-compatibility --fixtures tests/fixtures/packages` |
| T26 | `python eval/tools/build-fixtures.py --verify`；`python -m pytest eval/tests/test_corpus.py` |
| T27 | `python -m pytest eval/tests`；`python eval/run.py run --request eval/requests/diagnostic-core.json`；`python eval/run.py finalize --run-dir <run目录> --human <人工文件>` |
| T28 | `cargo run -p transly-driver -- scenario desktop-acceptance --frozen-packages verification/packaging/frozen-packages.json --app <同清单安装后的应用> --interactive --evidence verification/desktop/<设备>`；`python tests/security/audit-evidence.py verification/desktop/<设备>` |
| T29 | `python scripts/package-desktop.py --target <host-target> --profile release`；`python scripts/audit-package.py --package <包> --checks all --interactive --freeze verification/packaging/frozen-packages.json --evidence verification/packaging/<设备>` |
| T30 | `python eval/run.py run --request <实际backend的release-full.json>`；`python eval/run.py finalize --run-dir <run目录> --human <人工文件>`；首次合格另运行 `python eval/run.py baseline --run-dir <run目录> --baseline-id <id>`；`python scripts/release-gate.py --frozen-packages verification/packaging/frozen-packages.json --package <同清单包> --eval-run <run目录> --desktop-evidence <目录> --packaging-evidence <目录>` |
| T31 | `python scripts/generate-ui-registry.py --check`；`pnpm --dir frontend test -- host`；`pnpm --dir frontend test:e2e -- --suite host --app <本机应用>` |
| T32 | `pnpm --dir frontend test:e2e -- --suite quick-result --app <本机应用> --interactive` |
| T33 | `pnpm --dir frontend test:e2e -- --suite speech --app <本机应用> --interactive` |
| T34 | `cargo run -p transly-driver -- scenario gpu-contention --model-assets <目录> --faults all --evidence verification/runtime-contention/<设备>` |
| T35 | `python -m pytest engine/tests/hardsub`；`cargo run -p transly-driver -- scenario hardsub --model-assets <目录> --fixture-server tests/fixtures/hardsub --faults all`；`cargo run -p transly-driver -- scenario hardsub-merge --faults all` |

`<host-target>` 为实际本机架构的 `aarch64-apple-darwin`、`x86_64-apple-darwin` 或 `x86_64-pc-windows-msvc`。TCC、麦克风、系统声、cookie 授权和手动包替换必须在对应平台执行。`--interactive` 只展示本机用户所需 OS 动作与记录结果，不替用户发送消息、提权或修改系统隐私数据库。

### 3. 不可并行的共享写点

| 共享写点 | 唯一写入顺序 | 其他票的工作方式 |
|---|---|---|
| 根清单、workspace、锁文件 | T01 冻结含全部已定能力的依赖与锁文件；T29 核验发行锁定清单 | 能力票不改根清单；若真实依赖缺项则回 T01 修订并冻结新基线，再恢复消费者，不授予无票号写权限 |
| core、Stage、Settings、SQL 与生成类型 | T02 冻结；T05 唯一落实 SQL | 管线不加私有 Stage、别名或 config.json；契约缺项回 T02，迁移回 T05，再生成消费者 |
| IPC envelope 与 protocol | T02 定形，T03 控制面，T20 仅接已定录制音频面，T31 WebView adapter | 不在能力目录另发 stdout 协议 |
| app bootstrap、构建与 command 注册 | T01 → T04 → T10 → T31 顺序交接 Rust main.rs/lib.rs；T04 resource bootstrap，T10 Stage 注册生成，T31 接手前端 main.ts/seed/package 脚本与 build.rs 并加入 UI 注册生成，T21 仅产品视图组装 | T08/T10/T12/T20/T22/T23/T24/T25/T32/T33/T35 各写独占 command_specs 与实现；T31 的生成器自动纳入实际实现，拒绝缺实现，不需 T21 补命令；其他 feature 不改 main.rs/lib.rs 或构建入口 |
| Rust/Python Stage 调度映射 | T10 独占 dispatcher/registry 与生成器；T11 subtitle、T13 ocr、T14 image、T15 asr、T16 pdf、T17 web、T19 video、T35 hardsub 各拥有同名独占注册文件 | Rust `pipeline_handlers/<能力>.rs` 与 Python `pipelines/registrations/<能力>.py` 在所属票完成前不得宣称可用；本票产品 Job 场景验证实际映射，不靠无票号整合者 |
| driver 与 E2E 场景注册 | T01 冻结 driver 描述符发现；T31 冻结实际应用 E2E runner | 场景票创建 scope 中的场景/fixture 与独占描述符，不改共享场景表；脚本 scope 与本票验证命令必须对应 |
| speech feature 子目录 | T33 独占 `frontend/src/features/speech/` 与 `mount.json`；T35 只写 `engine/transly_engine/hardsub/` 与独占 handler/注册，不改前端 | T35 依赖 T33，按此顺序交接；T35 不预先创建前端子目录 |
| 偏好视图与 provider slot | T31 冻结 mount v1 与 fixture；T22 写 shell/models/desktop 及 mount.json，T24 独占 providers/；T21 最终组合回归 | 两票依赖 T31，按同一接口在真实宿主独立验收；Settings 持久化命令由 T22 实现，T24 使用既有 canonical Job/Provider 命令，不等待 T22 的设置外壳 |
| 打包、审计器、Tauri 配置、签名 | T04 实现 smoke 与 audit-package.py；T29 接手扩展 all、签名并冻结；T28 只消费包 | 不另写打包器；重新签名或重建使旧摘要/平台证据失效，按 T29 → T28 → T30 重跑 |
| corpus、policy、baseline | T26 冻结 corpus，T27 固定 policy 实现，T30 仅对合格运行建 baseline | 不在质量失败后改配额、门限或静默换参考；任何版本变更必须更新指纹并重跑 |

同组共享写点为零。范围交接仅发生于已有依赖边上的指定票，不是多人同时拥有同一路径。能力票验收包含自身注册与产品入口调用，T21 不承担补注册的隐含前置工作。依赖只以 JSON 为准；并行组不免除依赖。

## 验收

1. 唯一 JSON 代码块可用 `json.loads` 解析，顶层只有 `tickets` 数组，共 35 张，ID 唯一，schema 不变，依赖引用存在且拓扑排序覆盖全部票。
2. 每张票有目标 scope、实现 change、至少两条可判 pass/fail 的 acceptance、design_refs 与 parallel_group。
3. 同组无彼此依赖，按 §共享写点拆开并行修改路径。里程碑出口都是可启动、可翻译、可导出、可恢复或可安装的产物。
4. 未来执行票的验证报告只记真正运行的命令、build、设备与结果。缺模型、真人录音、人工评分或目标 OS 证据时写缺项，不能报告通过。
5. 最终没有临时兼容 API、空实现、重复业务管线或“后续再补”的出口。任何共享契约变更更新其所有生成消费者与测试。

### 队列漂移自查

从仓库根运行 `python3 scripts/audit-implementation.py --root . --github --output .audit/queue.json`。脚本精确比对 35 张 issue 的标题、scope、change、acceptance、设计引用、依赖正文与原生 GitHub 依赖，退出码 1 表示漂移，2 表示输入或查询失败。脚本不修改票据，不执行产品验收，不把 issue 关闭推断为测试通过；候选票只按计划依赖和 issue 状态计算。

长任务每小时运行一次，并记录实际工作票、PR head、阻塞原因和验收证据。唤醒机制由宿主提供；此命令不是常驻 agent，不会在会话结束后自行继续编码。阻塞超过两小时停止并记录原因，不降低产品验收门限。

### 本次结构自检

从仓库根运行下列命令。脚本只检查本计划、归属及引用，不构建产品，不声称未来的模型、桌面或质量验收已通过。`design_refs` 按 Markdown 实际标题生成锚点，忽略代码块内的伪标题。

```bash
python3 - <<'PY'
import json
import re
from collections import Counter
from fnmatch import fnmatchcase
from graphlib import TopologicalSorter
from pathlib import Path

root = Path.cwd()
text = (root / "docs/implementation.md").read_text()
blocks = re.findall(r"^```json\n(.*?)\n```", text, re.M | re.S)
assert len(blocks) == 1
obj = json.loads(blocks[0])
assert set(obj) == {"tickets"}
tickets = obj["tickets"]
assert isinstance(tickets, list) and len(tickets) == 35
fields = {"id", "title", "milestone", "depends_on", "scope", "change",
          "acceptance", "design_refs", "parallel_group"}
by_id = {t["id"]: t for t in tickets}
assert len(by_id) == len(tickets)
assert set(by_id) == {f"T{i:02}" for i in range(1, 36)}
for t in tickets:
    assert set(t) == fields, t["id"]
    assert t["milestone"] in {f"M{i}" for i in range(7)}
    for k in ("id", "title", "change", "parallel_group"):
        assert isinstance(t[k], str) and t[k].strip(), (t["id"], k)
    for k in ("depends_on", "scope", "acceptance", "design_refs"):
        assert isinstance(t[k], list)
        assert all(isinstance(v, str) and v.strip() for v in t[k])
    assert t["scope"] and t["design_refs"] and len(t["acceptance"]) >= 2
    assert len(set(t["depends_on"])) == len(t["depends_on"])
    assert set(t["depends_on"]) <= set(by_id)
graph = {t["id"]: set(t["depends_on"]) for t in tickets}
order = list(TopologicalSorter(graph).static_order())
assert len(order) == len(tickets)
ancestors = {}
for tid in order:
    ancestors[tid] = graph[tid] | set().union(*(ancestors[d] for d in graph[tid]))
    assert all(by_id[d]["parallel_group"] != by_id[tid]["parallel_group"]
               for d in ancestors[tid]), tid

def overlaps(a, b):
    return (a == b or fnmatchcase(a, b) or fnmatchcase(b, a)
            or (a.endswith("/") and b.startswith(a))
            or (b.endswith("/") and a.startswith(b)))

for i, a in enumerate(tickets):
    for b in tickets[i + 1:]:
        if a["parallel_group"] == b["parallel_group"]:
            assert not any(overlaps(x, y) for x in a["scope"] for y in b["scope"]), (a["id"], b["id"])

def anchors(path):
    result, seen, fence = set(), Counter(), None
    for line in path.read_text().splitlines():
        marker = re.match(r"^\s*(`{3,}|~{3,})", line)
        if marker:
            char = marker[1][0]
            fence = None if fence == char else char if fence is None else fence
            continue
        if fence:
            continue
        heading = re.match(r"^#{1,6}\s+(.+?)\s*#*\s*$", line)
        if not heading:
            continue
        slug = re.sub(r"[^\w\- ]", "", heading[1].lower()).replace(" ", "-")
        suffix = f"-{seen[slug]}" if seen[slug] else ""
        result.add(slug + suffix)
        seen[slug] += 1
    return result

refs = [ref for t in tickets for ref in t["design_refs"]]
for ref in refs:
    path, anchor = ref.split("#", 1)
    target = root / path
    assert target.is_file() and anchor in anchors(target), ref
mapping = text.split("### 3. P01–P29 验收归属\n", 1)[1].split("\n## ", 1)[0]
rows = re.findall(r"^\| (P\d{2}) \| ([^|]+) \| ([^|]+) \|$", mapping, re.M)
assert Counter(r[0] for r in rows) == Counter(f"P{i:02}" for i in range(1, 30))
for pid, owners, assertion in rows:
    owner_ids = re.findall(r"T\d{2}", owners)
    assert owner_ids and set(owner_ids) <= set(by_id) and assertion.strip(), pid
for pid, owners in {"P02": ["T21"], "P14": ["T21", "T22"],
                    "P16": ["T21", "T22"], "P25": ["T21", "T22"],
                    "P27": ["T33"], "P29": ["T19", "T21"]}.items():
    assert all(any(pid in a for a in by_id[tid]["acceptance"]) for tid in owners), pid
revision = text.split("## 审查修订记录\n", 1)[1].split("\n## ", 1)[0]
assert re.findall(r"^(\d+)\. ", revision, re.M) == [str(i) for i in range(1, 12)]
commands = re.findall(r"^\| (T\d{2}) \| `", text, re.M)
assert Counter(commands) == Counter(by_id.keys())
print(f"PASS json/schema/ids: {len(tickets)} tickets, 9 fields each")
print(f"PASS DAG: {len(order)}/{len(tickets)} topologically sorted")
print("PASS same-group dependencies: 0 direct or transitive; scope conflicts: 0")
print(f"PASS acceptance: min={min(len(t['acceptance']) for t in tickets)}")
print(f"PASS design_refs: {len(refs)} file/heading anchors")
print("PASS P01-P29: 29/29 exactly once; required actual-app assertions assigned")
print(f"PASS review revisions: 11/11; verification command owners: {len(commands)}/{len(by_id)}")
PY
```

2026-12-04 在仓库根实际执行上方 Python 命令，退出码 0。输出如下。

```text
PASS json/schema/ids: 35 tickets, 9 fields each
PASS DAG: 35/35 topologically sorted
PASS same-group dependencies: 0 direct or transitive; scope conflicts: 0
PASS acceptance: min=2
PASS design_refs: 111 file/heading anchors
PASS P01-P29: 29/29 exactly once; required actual-app assertions assigned
PASS review revisions: 11/11; verification command owners: 35/35
```

### 保留的取舍

- T31 在文本闭环后冻结宿主；T32/T33 只交付既定的最小结果与录制/字幕条，不提前承诺 M5 的完整启动器、检查器和编辑交互。
- 各票使用构建期固定白名单注册发现，避免并行修改共享总表。代价是 T01/T10/T31 必须先交付发现契约和拒绝测试；没有运行期插件或用户可写注册源。
- T29 → T28 → T30 不再并行冻结包与真机验收。它保证权限、安装、评测与最终摘要来自同一产物；改包必须重取对应证据。
- 模型、GPU、目标 OS、真人录音与人工评分仍是实施验收的真实前提。本次仅验证计划结构，不将缺硬件/人工输入当成通过。

## 证据与假设

- [已定] 所有行为验收继承 `docs/design/15-data-model.md` §验收、`16-model-manager.md` §验收、`17-eval.md` §验收、`18-video-link.md` §验收、`20-desktop-integration.md` §验收。表内只按实现单元引用，不另造质量门限。
- [已定] 只有 macOS 13+ 与 Windows 10 22H2+ 桌面双端，private 个人自用、默认全本地、无账号与遥测、BYOK 默认关闭、本地失败不转云。安装包与 cookie 边界不因排期而放松。
- [已定] `Settings.theme` 六取值与默认 quiet 来自最终设计语言和 #15 的统一契约。五类偏好、模型区域与桌面入口引用 handoff 和 #16/#20，没有新外观模式。
- [推断] 35 张票的路径、批次和产品命令是技术方案的实施组织，不是现有工程事实。driver 是长期内部工具，不替代实际 UI、真实模型或安装包证据。
- [推断] 各票只拥有一个能力和对应 fixtures。真实操作者输入是已知验收前提，不以虚构输入缩成可自动完成的假闭环。
- [待测] 模型后端、最低系统、许可证锁定、TCC、cookie 磁盘审计、布局、SPA、未签名安装和录制/画面字幕资源场景按 tech-proposal §风险与待测清单验证。这里没有声称它们已执行或通过。

## GitHub issue 映射

本表由计划 ID 映射到 `BanTanger/Transly` 的 GitHub issue（均带 `ready-for-agent`）。票字段以 issue 正文为准，改动先回写本文再同步 issue。

| 计划 ID | Issue | 里程碑 |
|---|---|---|
| T01 | #27 | M0 |
| T02 | #28 | M0 |
| T03 | #29 | M0 |
| T04 | #30 | M0 |
| T05 | #31 | M1 |
| T06 | #32 | M1 |
| T07 | #33 | M1 |
| T08 | #34 | M1 |
| T09 | #35 | M1 |
| T10 | #36 | M1 |
| T11 | #37 | M2 |
| T12 | #38 | M2 |
| T13 | #39 | M2 |
| T14 | #40 | M2 |
| T15 | #41 | M3 |
| T16 | #42 | M3 |
| T17 | #43 | M3 |
| T18 | #44 | M4 |
| T19 | #45 | M4 |
| T20 | #46 | M4 |
| T21 | #47 | M5 |
| T22 | #48 | M5 |
| T23 | #49 | M5 |
| T24 | #50 | M5 |
| T25 | #51 | M5 |
| T26 | #52 | M6 |
| T27 | #53 | M6 |
| T28 | #54 | M6 |
| T29 | #55 | M6 |
| T30 | #56 | M6 |
| T31 | #57 | M1 |
| T32 | #58 | M2 |
| T33 | #59 | M4 |
| T34 | #60 | M3 |
| T35 | #62 | M4 |

## 实施记录

### T01 基线

五个产品 crate 与开发 driver 已建立。driver 在构建时发现独占场景描述符，拒绝重复 ID；当前尚无能力场景，不宣称可翻译。依赖检查覆盖 core 的传递依赖、同层互引和前端 feature 边界。core 的序列化与 Schema、store 的 bundled SQLite、runtime 的 HTTP 与进程依赖由本票锁定，消费者不得自行改清单。

已运行 `cargo test --workspace --locked`、`python3 -m pytest engine/tests`、`pnpm --dir frontend test`、`pnpm --dir frontend build`、`python3 scripts/check-dependencies.py --self-test` 与 `cargo run -p transly-driver -- list`。macOS 原生窗口可启动；尚未验证 Windows、安装包、engine 或模型。T02–T10 的验收仍未通过。

独立复验发现最初基线依赖未提交的 `frontend/dist`，从纯提交内容运行 workspace 测试会失败。T01 补上开发 `devUrl`，使 debug 测试不依赖前端构建目录；release 仍须先构建真实前端。Windows 必需的 `icon.ico` 在 T01 建立，后续打包票接手。capture/runtime 用 `deny(unsafe_code)`，仅原生边界可局部放行 FFI；core/store 继续禁止 unsafe。Python 验收须使用符合 `>=3.12` 的解释器及锁定依赖，不能把系统 Python 3.9 的退出码当成该环境通过。

修正后的源码快照 `8f6f731965cb1751df5e2b6126fe7964ce121187` 经 `git archive` 导出，在没有 `frontend/dist` 的目录运行 `cargo test --workspace --locked`，8 个 driver 测试通过。Python 3.12.13 下运行 `uv run --project engine --python 3.12 --frozen --extra test python -m pytest engine/tests`，2 项通过；前端 4 项通过且生产构建成功；依赖正常检查与含传递同层互引、Tauri plugin 的自检通过。临时场景实际被 driver 自动发现并执行，重复 ID 的第二个场景被拒绝，未将探针提交为产品能力。修正后的原生 App 在开发服务器配合下已启动；原生截图捕获被系统拒绝，未绕过权限，浏览器的 seed 截图不作为原生截图。Windows 实机仍未验证。

补充修正：core 的禁止依赖包含 `windows-sys`；driver 构建脚本监听整个 `src`，既覆盖描述符生成器改动，也覆盖原本不存在的 `scenarios/` 首次创建，不依赖旧的构建缓存。

T03 接入时发现 suspended 子进程的初始线程枚举需要 `Win32_System_Diagnostics_ToolHelp`，由 T01 依赖基线补齐 pinned `windows-sys` feature，不在能力票里手写 SDK ABI 或升级版本。此项只补编译依赖，不代表 Windows 实机验证通过。

### T02 契约

Rust core 定义 canonical 实体、六类 Pipeline、Stage 路径、Job 迁移、Settings 与嵌套 engine 协议信封。`cargo run -p transly-core --bin export-contracts` 生成 Schema、默认设置和跨语言 fixture；`scripts/generate-contracts/generate.py` 生成 Python 与 TypeScript 消费者。`check.py` 从 Rust 临时重导出，拒绝契约及消费者漂移，不写回文件。

可空字段要求键存在，未知字段与枚举拒绝。`Job.error` 分离 ErrorCode、VideoLinkError 与传输码。请求/结果按稳定 Segment ID 对齐，拒绝重复、缺失、外来 ID 和 generation 变化。speech_bar 的宽度、字号和透明度边界与六主题共享验证，不保存 cookie 或永久权限授权。

验收入口仍为本文件 T02 命令；本票不宣称 engine、数据库、模型或文本 Job 已接通。

### T03 engine 控制面

Rust supervisor 与 Python 控制循环通过冻结的 JSONL 信封完成 hello、ping、run、cancel、release_gpu 和 shutdown。控制线程不等待工作线程；缺失管线返回明确错误，不伪造单元成功。进程代次变化中断已发出的 Job，不自动重放。

本机已运行 `cargo test -p transly-runtime --test engine_protocol` 的 12 项和 Python protocol 的 50 项；实际 `engine-lifecycle --faults all` 通过，覆盖帧上限、旧代次、两次重启预算、阻塞 worker、取消、父死与 EOF 退出。macOS 使用已核验身份的独立进程组；Windows 的 suspended/Job object 代码仍需目标机运行证据。

后续边界复验发现无 LF 的 EOF 帧、阻塞释放阻止会话关闭、缺释放回调仍确认成功、stdout 隔离失败回退，以及进程清理所有权与重复 Job 代次覆盖问题。T03 前向修补要求完整帧、实际 release 回调确认、单次关闭 claim 和有期限退出；Rust 持有未回收 Child，活进程须匹配创建时间、canonical 可执行路径与 group，已退出但未回收的子进程用于锚定其后代组。Windows 先建立 kill-on-close Job，再以 suspended/no-window 创建子进程、加入 Job 后恢复。未知身份不发送信号，不把尝试清理当成已观察到退出。

修补在 macOS/Python 3.12.13 上实际通过 runtime 单测 6 项、engine_protocol 14 项、Python protocol 61 项、`engine-lifecycle --faults all`、合入已验收 T05 修补后的 workspace 65 项及依赖闸门。未确认的 release 会立即标记进程失败、停止对外报告 ready/PID 并终止所属 engine；协程返回值不算完成 release。原先 `FrameReader(BytesIO(b'{}'))` 会接受 EOF 截断帧，修补后返回 `PROTOCOL_MISMATCH`。这些结果不包含 Windows 实机、真实模型或打包 App 验收。

### T05 canonical store

SQLite 完整 schema v1 由单写线程提交，读连接启用外键。迁移前备份并校验，future schema 在 SQLite 打开前只读拒绝。分页游标绑定 revision 与父实体，大正文通过 Unicode scalar 范围重建，不截断伪装完整。

已运行 `cargo test -p transly-store --test database`，15 项通过，另有 3 项迁移单测及 4 项执行失效回归通过；实际 `pagination --segments 100000` 写入并读取十万 Segment，输出 1000 页、最大页 36505 字节，101 个 text_ref 经 202 个范围块重建，Document revision 从 101 更新到 102 后旧游标拒绝。单页同时受 100 条与 768KiB 编码预算约束。

后续实际复验发现 `user_version=0` 的已有数据库也必须保留迁移前备份；启动前还要按数据文件、WAL 和 128MiB 工程预留做空间预检，写线程空闲与正常退出执行 passive checkpoint。修补后同一临时数据库回归通过：失败初始迁移返回可打开的 backup_path，原库仍可读；另一个连接持有期间提交的 Document 在 31 秒 idle 后已从 WAL checkpoint 到主库。现有 17 项 store database 测试、3 项 store 单测、100000 Segment driver 与 dependency gate 均通过。该证据仍不代表 Windows、打包 App 或真实用户数据目录通过。

独立公共 API 复验补齐编码后 TextBlock 预算、每事务一次结构 revision、warning event_seq、Settings compare-and-swap 与按 quality override 选择的 requested execution fingerprint。人工译文不因运行配置变化被覆盖，Provider 删除后的历史快照仍可读。

### T04 onedir smoke

本机 `package-desktop.py --target aarch64-apple-darwin --profile smoke` 生成完整 PyInstaller onedir 与 Tauri App。Tauri `--bundles` 按目标平台取值：macOS 用 `app`，Windows 用 `nsis`，与 `find_package` 唯一接受的产物一致；`--profile` 只接受 smoke，不可达的 release 分支已删除而不是留在代码里。host Homebrew 运行时按 `brew --prefix` 与 host 架构解析前缀（Apple Silicon `/opt/homebrew`，Intel `/usr/local`），没有证据时报前置缺失，不落到另一架构；`llama-server --version` 探针有 15s 超时边界并转成受控构建错误。

`audit-package.py --checks resources,handshake,exit` 对本次构建通过：清空 PATH 后包内 engine 完成 hello/ping、正常 shutdown，stdin EOF 后在 3s 契约内退出且无归属进程残留（POSIX 查进程组，Windows 查进程树，覆盖父进程已退出的子进程）。资源检查拒绝模型权重、用户数据、token/profile 等凭据文件、updater 产物与无法通过 `codesign --verify --deep --strict` 的包。manifest 绑定源码：`source_commit` 为完整提交、`build_id` 为 `<commit>-smoke-<UTC stamp>`，审计默认要求等于当前 head（`--expect-commit` 可显式指定），`source_dirty=true` 与带 `-dirty` 的 `build_id` 一律拒绝，过期或脏构建不能靠非空字段通过。`minimum_os` 只允许 schema 的 `13.0`／`10.0.19045`，越界即失败；host 运行时的实测值单独写入 `minimum_os_measured`，Rust 与审计都要求它不低于声明值。

包审计与 App bootstrap 测试覆盖上述故障：`python3 -m pytest packaging/tests` 36 项通过（含 stdin EOF 超时、3s 常量钉死与遗留子进程三项退出测试，以及脏构建反例），`cargo test --locked -p transly-app --lib` 覆盖 manifest schema、实测 minOS 下界、SemVer 与本机路径拒绝。实际 App 由 canonical `/private/tmp` 路径启动后观测到 `engine_ready` 与窗口，正常退出后无 engine 残留。

仅执行用户明确放行的本机 ad-hoc 签名，无证书、公证、上传或发布。host Homebrew llama 的 Mach-O 最低版本是 macOS 26：清单 `minimum_os` 保持 schema 声明值 13.0，`minimum_os_measured` 记录 26.0，Info.plist 抬到实测值，因此不能当 macOS 13 安装验收。Windows 与 Intel macOS 只实现了目标感知路径，均无本机运行证据。CLI 仅接受 smoke，T29 发布流程未实现或执行。

### T06 原子提交

文件授权按 Job 保存打开身份、大小与摘要，源复制复验；导出写入只经授权的目录句柄（`openat`/`renameat`），替换目录路径不能把写入引到授权根之外。路径授权拒绝符号链接/reparse 祖先；已存在的 Asset 符号链接被拒绝而不是跟随。输出先同目录 part/fsync/rename 并 fsync 到数据根，Asset、译文、cue 与 checkpoint 在同一单写事务复验 generation/cancel_requested 后提交。发布与清理通过数据根共享/排他门互斥，发布持共享门与每路径锁直到事务完成，清理持排他门，不能删除活动 `.part` 或 rename 后未提交的目录；已提交 Asset 的不同字节不能被冲突单元覆盖。`AssetContent::None` 只提交真实存在且摘要匹配的文件。

已运行 atomicity 的 14 项与实际 `file-grants --faults all`，覆盖三个崩溃边界、取消/旧代次、授权越界、符号链接祖先、导出目录替换、`AssetContent::None` 缺文件，以及清理与发布互斥的两个并发探针。结构 revision 从数据库读取，不假定 1；checkpoint 和 Job event_seq 同事务更新。尚无 Windows 实机文件授权证据。

### T07 受验证 catalog

14 个完整 manifest 使用固定 revision、真实成员摘要、许可全文与硬件门槛。manga-ocr safetensors、原版 LaMa ONNX 由受控转换生成，配方、源/输出 hash、工具链与实际离线加载对照记录入库，权重文件不进入 Git 或 App。`build-model-catalog.py --verify --offline` 完整覆盖通过，Rust catalog 31 项通过，实际产物逐文件 receipt 校验通过。

独立复验后收紧为：成员路径限可打印 ASCII（构建器与运行时同一折叠口径）；translate 模板摘要必须等于 `catalog/templates/<id>.jinja` 已审核字节；接受记录带 RFC3339 UTC `accepted_at`；私用许可即使 `requires_acceptance=false` 也必须带 PrivateUse 声明；Hunyuan 的许可接受绑定许可文本摘要，改写许可字段不能绕过摘要校验；evidence/receipt 结构精确且受控构建固定 fetch 脚本与许可 URL。新增 `catalog-negative-cases.py`，15 个变异全部被离线构建器拒绝。

SenseVoice 权重许可更正为 FunASR Model License；CTD 只记录作者允许的私用范围并要求 PrivateUse 声明，不冒称 GPL/Apache 权重再分发授权。Hunyuan 当初只保留元数据并禁用；后续按用户决定打开门禁，改为许可接受加适用地域声明，敏感文本与摘要校验不变。本次按用户后续要求不再下载 Qwen3-4B；DeepSeek 用于真实翻译链路验收，不替代本地资源证据。
