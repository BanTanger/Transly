# Transly 前端实施计划

> 只做人类评审时看 [review 单](implementation-frontend-review.md)，一页，13 行。

把 [前端架构](design/21-frontend-architecture.md) 落成 13 个可按序合并的 PR。每个 PR 一个改动、自带证据；
不实现后端票据已规定的能力，不新增产品表面，不改 `docs/ui/` 的设计语言。

范围：`frontend/`、前端相关的 `src-tauri/src/{ui_dispatch,ui_registry,speech_window,tray,desktop_windows}.rs`、
`scripts/generate-ui-registry.py`、`tests/ui/`、`frontend/scripts/`。后端票据（T05–T20、T23–T25 的 Rust/Python 部分）
按 [实施计划](implementation.md) 独立推进，本文件只消费它们的出口。

## 决策

| 决策点 | 结论 | 证据 |
|---|---|---|
| 实现 | Vite + TypeScript，无 UI 框架 | 架构 §6–§7；三变体实测，Jev `vanilla` 0.992 |
| feature 切分 | 按表面（launcher/document/quick-result/speech/preferences/history），不按管线 | 架构 §4.1 |
| 状态 | 一个文档一个投影 store，每帧一个 patch | 架构 §3 |
| 边界 | 只有 `ipc/` 知道信封；视图层不碰传输 | 架构 §2 |
| 验证 | 单元 + 真机实跑 + 数字门禁三箱齐全才算过 | 本文每节 |

## 排序与依赖

```mermaid
flowchart LR
  F01 --> F02 --> F03 --> F04 --> F05
  F05 --> F06
  F05 --> F07
  F05 --> F08
  F05 --> F09
  F08 --> F10
  F09 --> F11
  F06 --> F12
  F07 --> F12
  F08 --> F12
  F09 --> F12
  F10 --> F12
  F11 --> F12
  F12 --> F13
  T11 -.-> F06
  T12 -.-> F06
  T13 -.-> F06
  T20 -.-> F07
  T08 -.-> F08
  T12 -.-> F08
  T10 -.-> F09
  T10 -.-> F10
  T06 -.-> F11
  T08 -.-> F11
  T16 -.-> F12
  T17 -.-> F12
  T19 -.-> F12
```

所有 PR 从 `main` 切分支，按依赖顺序合并，不叠长期分支。每个 PR 只写自己那一节列出的路径。
交互类 PR（表格「交互评审」为「是」）在合入前等操作者 review 实际界面。

- F01–F05 串行：工程、契约、adapter、宿主、E2E 运行器，每步都为下一步提供可运行入口。
- F06–F09 在 F05 之后可并行，各自独占目录与 `mount.json`；F10 等 F08（偏好外壳），F11 等 F09（历史数据）。
- F04 从 F01 接手 `main.ts`，把 seed 窗口换成 host 与注册表；之后只有 F12 增加产品入口组装，F13 只加验收与空态。

| PR | 票据 | 依赖 | 主要写入 | 交互评审 |
|---|---|---|---|---|
| F01 | T01 | — | `frontend/{package.json,index.html,vite.config.ts,tsconfig.json}`, `src/main.ts`, `src/styles/` | 否 |
| F02 | T02 | F01 | `frontend/src/generated/`, `frontend/tests/contracts/` | 否 |
| F03 | T31 | F02 | `frontend/src/ipc/`, `frontend/src/app/store/`, `frontend/scripts/probe.mjs` | 否 |
| F04 | T31 | F03 | `frontend/src/app/{host,mount-registry,mount-contract}.ts`, `src-tauri/src/{ui_dispatch,ui_registry}.rs`, `scripts/generate-ui-registry.py` | 是 |
| F05 | T31 | F04 | `frontend/e2e.config.*`, `frontend/tests/e2e-runner/`, `tests/ui/host/` | 否 |
| F06 | T32 | F05 + T11/T12/T13 | `frontend/src/features/quick-result/`, `components/quick-result/` | 是 |
| F07 | T33 | F05 + T20 | `frontend/src/features/speech/`, `src-tauri/src/speech_window.rs` | 是 |
| F08 | T22 | F05 + T08/T12 | `frontend/src/features/preferences/`, `src/styles/themes.css`, `src-tauri/src/{tray,desktop_windows,settings_commands}.rs` | 是 |
| F09 | T23 | F05 + T10 | `frontend/src/features/{history,glossary}/` | 否 |
| F10 | T24 | F08 + T10 | `frontend/src/features/preferences/providers/` | 是 |
| F11 | T25 | F09 | 已移除（备份不再有视图；`backup_*` 命令仅由 Rust 侧使用） | 否 |
| F12 | T21 | F06–F11 + T16/T17/T19 | `frontend/src/features/{launcher,document}/`, `app/product.ts` | 是 |
| F13 | T21 | F12 | `tests/ui/launcher-document/`, 空态与错误态 | 是 |

---

## F01 前端工程与设计 token

- [ ] 依赖：无
- [ ] 写入：`frontend/package.json`、`pnpm-lock.yaml`、`index.html`、`vite.config.ts`、`tsconfig.json`、`src/main.ts`、`src/styles/{tokens.css,shell.css}`、`frontend/tests/seed/`
- [ ] 改动：Vite + TS 工程，quiet 主题 token 从 `docs/ui/tokens.css` 纳入，1180×708 空窗口与 38px 标题条；`check-dependencies.py` 增加前端规则（禁止 UI 框架、禁止 feature 互引、禁止 `src-tauri` 之外的路径别名）。
- [ ] 可见结果：`pnpm --dir frontend dev` 出空窗口；`build` 出 `dist/`。

验证

- [ ] 单元：`pnpm --dir frontend test` 返回 0；`python scripts/check-dependencies.py` 在植入 `import "react"` 的 fixture 上失败。
- [ ] 实跑：开发窗口渲染 1180×708、`data-theme=quiet`、六主题变量可读；截图留档，与 `docs/ui` 的结构对照（不要求像素级）。
- [ ] 数字：`dist` gzip ≤ 15 KB；probe 首帧 ≤ 150 ms。本 PR 建立这两项基线，后续 PR 与它比较。

## F02 消费生成契约

- [ ] 依赖：F01；后端 T02 产出 JSON Schema
- [ ] 写入：`frontend/src/generated/**`、`frontend/tests/contracts/**`
- [ ] 改动：生成 TS 类型（Document/Segment/Job/Settings/ErrorCode、command 参数与返回、六主题 `ThemeId`），来源是 `contracts/` 的 Schema；生成物禁止手改，`check.py` 校验漂移。
- [ ] 可见结果：任何页面可在编译期引用 `Settings`、`SegmentPage`；未知枚举直接编译失败。

验证

- [ ] 单元：`python scripts/generate-contracts/check.py` 通过；`pnpm test -- contracts` 对合法/非法 fixture 分别接受/拒绝。
- [ ] 实跑：改动 `theme` 枚举的 fixture（十六进制颜色、`appearance_mode`）后类型检查失败，报错指向生成文件。
- [ ] 数字：生成物 ≤ 200 KB；`tsc --noEmit` ≤ 30 s。本 PR 建立基线。

## F03 IPC adapter、投影 store 与探针工具

- [ ] 依赖：F02
- [ ] 写入：`frontend/src/ipc/{envelope,commands.generated.ts,subscription,asset-url}.ts`、`frontend/src/app/store/{document-store,job-projection}.ts`、`frontend/scripts/probe.mjs`、`frontend/tests/ipc/**`
- [ ] 改动：读 Result 信封并可判别；`call` 按生成表约束参数；`subscribe` 负责快照、`event_seq`/`generation` 单调、每帧一次 ack、`EVENT_GAP` 重订阅、`CURSOR_STALE` 重读首页；投影 store 实现「快照替换 + 每帧 patch」。`probe.mjs` 是 CDP 数字门禁工具，供后续每个 UI PR 复用。
- [ ] 可见结果：用一个假 transport 回放任务进度、分页与字幕条会话事件，store 的 patch 序列与帧数一致；不把批次任务的临时文本写成正式行。

验证

- [ ] 单元：6 条 — 信封解包、错误码透传、旧 seq 丢弃、每帧 ≤1 ack、`EVENT_GAP` 后快照对齐、`CURSOR_STALE` 读首页。
- [ ] 实跑：回放记录流 60 s，最终 Document/Job 投影与快照一致；订阅建立前不派发事件；关闭订阅后无残留定时器。
- [ ] 数字：600 事件/60 s 下 ack ≤ 1/帧、未 ack ≤ 64、patch 处理 p95 ≤ 2 ms、堆增长 ≤ 10 MB。本 PR 建立基线。

## F04 窗口宿主、生成注册表与挂载 v1

- [ ] 依赖：F03；后端 T10 的 command 与 T31 的 `ui_dispatch`
- [ ] 写入：`frontend/src/app/{host.ts,mount-registry.ts,mount-contract.ts}`、`frontend/src/components/host/`、`scripts/generate-ui-registry.py`、`src-tauri/src/{ui_dispatch.rs,ui_registry.rs}`、`src-tauri/capabilities/`
- [ ] 改动：五块表面的路由与生命周期；扫描 `command_specs/*.json` 与 `features/*/mount.json` 生成注册表；冻结 mount v1（`ctx` 与 `unmount`）；注册 `transly://asset/` scheme 并按 grant 放行。CSP 按架构 §5 落地。
- [ ] 可见结果：安装后的 App 打开真实窗口，未实现 feature 不出现假入口；文本 Job 可经真实 IPC 创建/取消/分页。

验证

- [ ] 单元：`python scripts/generate-ui-registry.py --check` 拒绝重复 command、未知 surface、缺实现；mount fixture 卸载后定时器与订阅清零。
- [ ] 实跑：真机 App 用 20 MB PNG 经 `transly://` 显示；DOM 与 DevTools 中不出现绝对路径；未知 command 被拒且不崩窗口。
- [ ] 数字：冷启到可交互 ≤ 300 ms；空闲堆 ≤ 60 MB；20 MB 图片首帧 ≤ 120 ms。冷启与堆门禁对照 F01 建立的空窗口基线。

## F05 安装包 E2E 运行器

- [ ] 依赖：F04
- [ ] 写入：`frontend/e2e.config.*`、`frontend/tests/e2e-runner/`、`tests/ui/host/`
- [ ] 改动：统一 `test:e2e -- --suite <name> --app <安装后的应用>`；host 套件覆盖受信窗口、invoke、ack、重订阅、错误分类；截图与日志成为证据。
- [ ] 可见结果：一条命令驱动真实安装包，失败时留下界面截图。

验证

- [ ] 单元：运行器用假 app 自测（启动、超时、退出码）。
- [ ] 实跑：`--suite host` 在两端安装包通过；`EVENT_GAP` 后读快照含终态，旧 generation 不回退。
- [ ] 数字：套件 ≤ 90 s；无未 ack > 64 的记录（日志断言）。

## F06 划词/截图结果浮层

- [ ] 依赖：F05；T11/T12/T13 真实链路
- [ ] 写入：`frontend/src/features/quick-result/`、`frontend/src/components/quick-result/`、`tests/ui/quick-result/`
- [ ] 改动：原生捕获 → 文本直接翻译或显式 OCR；浮层显示原文、译文、警告、进度、取消、关闭；可复用组件放 `components/quick-result` 供 F12 使用。
- [ ] 可见结果：两端安装包按热键划词、截图后显示真实原文/译文；Esc 不留 Asset。

验证

- [ ] 单元：低置信、缺模型、关键词命中三态渲染与动作。
- [ ] 实跑：系统选区 → 同意复制 → 显式 OCR 顺序正确；未授权不模拟复制；截图不含本应用浮层；取消后迟到结果不显示成功。
- [ ] 数字：选区完成到浮层可见 p95 ≤ 400 ms（沿用设计预算）；不出现第二个窗口闪烁（录像逐帧检查）。

## F07 录制、任务入口与字幕条

- [ ] 依赖：F05；T20 真实音频、T33 录制与字幕条命令
- [ ] 写入：`frontend/src/features/speech/`、`frontend/src/features/bar/`、`src-tauri/src/speech_window.rs`、`src-tauri/src/command_specs/{speech_window,subtitle_bar}.json`、`tests/ui/{speech,bar}/`
- [ ] 改动：开始前显示声源选择；录制中显示声源、计时、磁盘与停止；停止后入口转为排队任务卡，不显示逐句实时译文。主窗隐藏时仍保留停止入口。字幕条是独立窗口，可导入内存 SRT 或挂载已生成结果，导入后直接按时钟播放，不请求屏幕捕获；只有用户开启“画面校准”才请求区域与捕获。显示当前 cue、暂停与 ±0.5 秒微调，连续未命中标“仅按时间”，样式写入 `desktop.speech_bar`。
- [ ] 可见结果：两端 App 录制中、隐藏主窗、停止后都能看到正确状态；字幕条按 SRT 时间显示，空隙不出旧句，退出后停止会话；未保存退出无历史与录音。

验证

- [ ] 单元：停止后的任务卡不出现“识别中”假字；字幕条时钟、暂停、`←`/`→` 0.5 秒微调、无 cue 间隙与 10 秒未命中状态各有断言；样式改动不重建窗口。
- [ ] 实跑：权限拒绝与设备丢失终止且不换麦克风；停止后再次开始使用新会话；未保存退出 SQLite/历史/音频文件无内容；导入 SRT 后不复制文件、不记路径；只播放时不请求屏幕捕获，开启校准后才请求。
- [ ] 数字：单击停止到可见“已停止”≤ 200 ms；字幕条时钟前进到换句 ≤ 2 帧；隐藏主窗后停止入口仍可点击。

## F08 偏好与六主题

- [ ] 依赖：F05；T08 模型操作、T12 权限
- [ ] 写入：`frontend/src/features/preferences/{shell,models,desktop}/`、`mount.json`、`frontend/src/styles/themes.css`、`src-tauri/src/{tray,desktop_windows,settings_commands}.rs`、`command_specs/settings.json`
- [ ] 改动：720×520 五分类即时设置；单字段六主题；托盘与隐藏/退出；通过 preference mount v1 留出 provider 子槽。
- [ ] 可见结果：偏好浮层无保存按钮，开关即时生效；六主题切换不重挂载文档。

验证

- [ ] 单元：主题只写 `data-theme`；组件扫描无硬编码色值（`check-design.sh` + impeccable）。
- [ ] 实跑：实际应用 720×520、五分类、重开保持；改目标语言/质量不重启活动 Job；云关闭拒绝新请求。
- [ ] 数字：主题切换 ≤ 2 帧且文档行节点身份不变；抽屉 460 ms ± 1 帧。

## F09 历史与术语

- [ ] 依赖：F05；T10 编辑与重译命令
- [ ] 写入：`frontend/src/features/{history,glossary}/`、各自 `mount.json`、`tests/ui/glossary-history/`
- [ ] 改动：⌘J 可搜索浮层，首屏 ≤ 6 条；历史只读快照；术语编辑与 JSON 导入导出的界面部分。
- [ ] 可见结果：历史点击直接打开结果文档；无原 Document 的 final 快照可只读阅读。

验证

- [ ] 单元：搜索过滤；整份非法时回滚；同键冲突保留本地。
- [ ] 实跑：导入/导出三种 JSON 无凭据与路径；无续跑动作。
- [ ] 数字：60 条下单次按键过滤 ≤ 50 ms；1 万条 ≤ 100 ms。本 PR 建立基线。

## F10 Provider 子视图

- [ ] 依赖：F08；T10 与 T24 命令
- [ ] 写入：`frontend/src/features/preferences/providers/`
- [ ] 改动：显式启用与选择云端、key 保存后只显示配置状态；无假能力。
- [ ] 可见结果：key 不进前端状态、DOM 或日志；cloud 关闭时请求在网络前被拒。

验证

- [ ] 单元：视图状态类型不含 key（类型级断言）；错误码映射到动作。
- [ ] 实跑：保存后只显示状态；导入 Settings 不启云；key 撤销后新请求被拒。
- [ ] 数字：保存往返 ≤ 300 ms；打开该子页 ≤ 1 帧额外渲染。

## F11 备份与包兼容视图（已移除）

备份视图已从设置窗口删除：设置窗口只保留五分类面板，不在其下方堆叠任何区块。
备份作为数据操作仍由 Rust 侧（`crates/store/src/backup/`、`commands/backup.rs`）提供，
`update_install` 在替换应用前自行做一次完整备份。包兼容检查随视图一并移除。

验证

- [ ] 单元：不兼容架构/协议/schema 三种拒绝各有文案与动作。
- [ ] 实跑：恢复后设置、术语、历史、Asset、模型保留；手动替换后数据保留。
- [ ] 数字：200 MB 备份进度刷新 ≥ 4 Hz 且不阻塞输入。

## F12 启动器与统一结果文档

- [ ] 依赖：F06–F11；T16/T17/T19 真实网页/PDF/视频
- [ ] 写入：`frontend/src/features/{launcher,document}/`、`frontend/src/app/product.ts`、`app/product-mounts.json`、`tests/ui/{document,launcher-document}/`
- [ ] 改动：六入口启动器与原地进度卡；文档壳 + block kind 分派；检查器、来源标签、QA 定位、导出重试、编辑/调序/重译入口；字幕结果显示可选“润色译文”，默认关闭，按条显示进度与失败，条数与时间码不变；复用 F06 组件与 F07 字幕条入口。
- [ ] 可见结果：首页三步内开始；进度不跳页；完成切文档；返回回首页；无侧栏。

验证

- [ ] 单元：六入口白名单与单来源校验；block 注册表按 kind 分派，未知 kind 拒绝。
- [ ] 实跑：P02/P03/P09/P10/P13/P14/P16/P24 从实际打包应用断言；检查器 296 px 默认关闭无占位；长文虚拟阅读与 QA 定位可用。
- [ ] 数字：12000 行文档打开 p95 帧 ≤ 20 ms、保留堆 ≤ 30 MB（原型 vanilla 同规模为 4.8 MB）。10 万行是阻断线，超出则 F12 不合并，单开 F12b 做窗口化；F12 不带虚拟滚动。

## F13 集成验收与空态

- [ ] 依赖：F12
- [ ] 写入：`tests/ui/launcher-document/` 扩展、各 surface 空态与错误态
- [ ] 改动：P01/P07/P08/P15/P20/P25 的空状态、阻断提示与补救动作；两平台安装包跑全套。
- [ ] 可见结果：每个错误域有原因与可执行动作，不只 toast。

验证

- [ ] 单元：无新增（复用 F03/F12 的断言）。
- [ ] 实跑：两端安装包跑 `launcher-document`、`preferences-desktop`、`speech`、`quick-result` 全套；干净安装与手动替换后数据保留。
- [ ] 覆盖说明：P04/P05/P06/P11/P12/P29 的界面部分由 `launcher-document` 套件断言，其数据正确性由对应能力场景断言；P17/P19/P21/P22/P23 由 T22/T23/T24 的套件承担。P29 只验润色入口默认关闭、条数与时间码不变、单条失败保留原译，不把模拟结果当模型质量证据。
- [ ] 数字：全套 ≤ 10 min；连续 20 次开文档堆增长 ≤ 10%。

---

## 未证明

- WKWebView/WebView2 的真实帧与内存：Chrome 数字只用于淘汰方案，F04/F12 在真机给出门禁值。
- `transly://` + CSP `style-src 'unsafe-inline'`：F04 内先验证；若去掉内联样式可行则收紧，否则在架构 §5 记录理由。
- 10 万 Segment 的界面行为：F12 的门禁决定是否需要窗口化，本计划不预先承诺实现。
- 录制停止到任务卡、字幕条换句与划词结果的真实延迟：mock 只证明更新纪律，真值由 F06/F07 真机采集。
- 一次性仪器不入库：探针方法由 F03 的 `frontend/scripts/probe.mjs` 承接，原型目录不参与构建。

## 与既有票据的关系

本文件不重排 T01–T34，只把其中前端部分拆成可独立评审的 PR：F01/F02 对齐 T01/T02 的前端 scope，
F03–F05 是 T31 的三段，F06/F07 对齐 T32/T33，F08–F11 对齐 T22/T23/T24/T25 的界面部分，F12/F13 对齐 T21。
票据验收里的 P01–P26 断言仍由对应票据承担；本文件只在验证栏引用，不另立门限。
