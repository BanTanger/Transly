# 前端架构与边界

决定 Transly 的 WebView 侧形状：与 Rust 的边界、视图状态的唯一所有者、模块与挂载契约、文档呈现方式。
本文件是 [技术方案 §2–§3](../tech-proposal.md) 中 `[推断]` 前端部分的落地细节，不新增产品入口或视觉方案。

## 决策

| 决策点 | 结论 | 理由 | 证据 |
|---|---|---|---|
| 边界 | WebView 只持有视图状态；canonical Job、Document、Asset、Settings 全部在 Rust | 唯一裁决者已有 [数据模型 §2.9](15-data-model.md#29-tauri-command事件与分页)；再存一份必然漂移 | #15 §2.9；`20-desktop-integration.md` §2 |
| 跨边界接口 | 单一 `ipc` adapter：`call` 返回判别联合，`subscribe` 负责 ack、去重、补快照 | 信封、`event_seq`、`EVENT_GAP`、`CURSOR_STALE` 只在一个文件里实现，视图层不感知传输 | 本文 §2；#15 §2.9 |
| 视图状态 | 每个打开的 Document 一个 projection store；快照替换，事件按帧合并成 patch | 10Hz 事件与 100 行/页分页用一个写入口，避免 6 个 feature 各写一套缓存 | 本文 §3；#20 §2 事件预算 |
| 模块形状 | `app` / `features` / `components` / `ipc` / `generated` / `styles`；feature 之间禁止互相导入 | 六入口独立交付，T32/T33 先于 T21 落地，共享视图下沉到 components | 技术方案 §2 骨架 |
| 挂载契约 | 构建期生成的 feature/preference 注册表 + 静态 `mount(ctx, el) → unmount` | 每个能力票独占描述文件，不改共享 `main.ts`；拒绝运行时插件 | T31 scope；本文 §4 |
| 文档呈现 | 一个文档壳 + 按 block kind 分派，不按 pipeline 分叉 | 六条管线在 #15 收敛成同一 Segment 投影，按管线分叉会复制文档头/检查器/返回语义 | #15 §2.1、§2.9 |
| 主题 | `data-theme` 在 `documentElement`，只换 token，不重挂载 | 六主题只覆盖 token 与少量圆角字族；重挂载会丢焦点与滚动位置 | `docs/ui/DESIGN.md` §7、§12 |
| 资源显示 | 自定义 URI scheme，按 grant 放行，禁止 `convertFileSrc` 直接暴露路径 | 路径不出 Rust；图片/PDF 页走流式响应，不做 base64 拷贝 | 本文 §5 |
| 实现语言 | TypeScript；**框架见 §6 的实测与结论** | 契约由 core 生成 TS 类型，手写 JS 无法在边界上校验 | T02 scope |

## 1. 分层与所有权

```mermaid
flowchart TB
  subgraph WebView
    V[视图层 components / features]
    S[投影 store]
    A[ipc adapter]
    G[generated types + registries]
  end
  R[Rust app command 层]
  V --> S --> A --> R
  G -. 编译期 .-> V
  G -. 编译期 .-> A
  R -->|Result 信封| A
  R -->|Channel 事件| A
```

| 层 | 拥有 | 不拥有 |
|---|---|---|
| `features/*` | 本功能视图状态（进度、选中项、抽屉开合）与交互 | canonical 数据副本、其他 feature 的 DOM |
| 投影 store | 当前打开 Document/Job 的分页数据、任务进度、订阅游标 | 临时未提交文本、凭据、原始 URL、绝对路径、模型地址 |
| `ipc` | 信封编解码、ack 批处理、`event_seq`/`generation` 单调守卫、重订阅 | 业务判断、渲染 |
| `components/*` | 纯展示与受控输入 | 任何 IPC 调用、全局单例 |

规则：canonical 数据只有一个写入方向 Rust → WebView。WebView 侧的编辑动作（校正原文、选择译文、手工顺序）都是 command，成功后再由返回/事件更新投影，不做乐观写入。

## 2. IPC adapter（唯一知道传输的模块）

```ts
type Result<T> = { schema_version: 1; ok: true; data: T }
               | { schema_version: 1; ok: false; error: { code: ErrorCode; message_key: string; retryable: boolean } };

interface Ipc {
  call<K extends keyof Commands>(name: K, args: Commands[K]['args']): Promise<Result<Commands[K]['data']>>;
  subscribe(channel: string, opts: { afterEventSeq?: number; onEvent: (e: JobEvent) => void }): Subscription;
}
interface Subscription { snapshot: unknown; ack(eventSeq: number): void; close(): void; resubscribe(): Promise<void>; }
```

必须成立：

1. `Commands` 由 `command_specs/*.json` 生成；未注册命令在编译期不存在，运行期 Rust 也拒绝。
2. `subscribe` 建立时拿快照与 `event_seq`，之后只流出更大的 `event_seq`；`event_seq` 不前进的事件直接丢弃。
3. `ack` 每帧最多一次，取已应用的最大 `event_seq`。未 ack 超过 64 条或 256KiB 由 Rust 断流；adapter 收到 `EVENT_GAP` 后重订阅并重新取快照，不重放历史。
4. `CURSOR_STALE` 只由分页查询产生，处理是丢弃 cursor、按 `document_revision` 重读第一页。
5. 错误码映射到可执行动作（PERMISSION_DENIED 展示降级、PERMISSION_RESTART_REQUIRED 提供重启、HOTKEY_CONFLICT 保留旧绑定），视图不自行重试。批次任务的临时输出不投影到视图；只有已提交单元进入结果。

adapter 不缓存业务数据，也不做重试。重试策略只存在于明确 retryable 的后端阶段。

## 3. 投影 store

每个打开的文档一个实例，不是全局单例：

```ts
interface DocumentProjection {
  summary: DocumentSummary;        // 无正文
  segments: Segment[];             // 按 ordinal 追加，页面来源 cursor
  byId: Map<string, number>;
  revision: number;
  nextCursor: string | null;
  job: JobProjection | null;
  subscribe(fn: (patch: Patch) => void): () => void;
}
interface Patch { pages: number; job: boolean; state: boolean; committed: number }
```

- 一帧一个 patch，`requestAnimationFrame` 合并；高频任务事件不会变成多次全量重绘。
- 快照（`get_job`/`get_document`/首屏分页）整体替换对应字段；事件只打补丁。
- 终态后不重放事件：重新读取已加载页，拿到已提交译文。
- 大于 4KiB 的正文只存 `text_ref`，视图需要完整文本时调 `read_text_range`，按 Unicode scalar 分块。

## 4. 模块与挂载契约

```
frontend/src/
  app/          host.ts（五块表面的路由与生命周期）、mount-registry.ts、mount-contract.ts
  features/     quick-result/、speech/、launcher/、document/、preferences/、history/
  components/   handoff 组件：输入、模式、进度卡、检查器、开关、浮层
  ipc/          envelope.ts、commands.generated.ts、subscription.ts、asset-url.ts
  generated/    contracts 类型、command 与 mount 注册表（生成，禁止手改）
  styles/       tokens.css 与六主题
```

`mount-contract.ts` v1（T31 冻结，后续票只实现不修改）：

```ts
interface MountContext {
  commands: Ipc;                       // 只含本 feature 声明的 command
  settings: Readonly<SettingsProjection>;
  onSettingsPatched(fn: (s: SettingsProjection) => void): () => void;
  theme: () => string;
  openDocument(documentId: string): void;
  toast(message: string): void;
}
interface FeatureMount {
  mount(el: HTMLElement, ctx: MountContext): () => void;   // 返回卸载
  surfaces: Array<'launcher' | 'document' | 'overlay' | 'window'>;
}
```

- 注册表由 `scripts/generate-ui-registry.py` 扫描 `command_specs/*.json` 与 `features/*/mount.json` 生成；重复 command、未知 surface、缺实现、越权路径直接构建失败。
- feature 只导入 `components`、`ipc`、`generated`；feature 互引由 `scripts/check-dependencies.py` 的规则拒绝。
- 卸载必须同步移除订阅、定时器与 DOM 监听；宿主在切换表面时调用。

### 4.1 feature 按表面切分，不按管线切分

六条管线共用同一个 Segment 投影与同一份文档交互，所以前端不设 `features/subtitle`、`features/comic`。
按管线切分会让文档头、检查器、返回语义、导出入口各复制一份，而它们本来只有一套。

| feature | 表面 | 首次落地票 | 说明 |
|---|---|---|---|
| `launcher` | 启动器、进度卡 | T21 | 六入口只决定 `pipeline` 与 `input_ref`，不决定视图 |
| `document` | 结果文档、检查器 | T21 | 按 `Segment.kind` 与 Asset 类型分派 block，不按管线 |
| `quick-result` | 划词/截图浮层 | T32 | 复用 `components/quick-result` 的最小结果组件 |
| `speech` | 录制控制、任务入口与字幕条 | T33 | 录制中显示声源、计时与停止；停止后转为排队任务，不显示实时译文。字幕条是独立原生窗口，只消费已生成的 SRT 或内存导入的 SRT，有自己的时长状态与时钟，不读写 Document projection |
| `preferences` | 偏好浮层 | T22 | 五类设置 + provider 子槽 |
| `history` | 历史浮层 | T23 | 搜索 + 六条首屏，不分页 |
| `glossary`、`backup` | 偏好内子视图 | T23、T25 | 通过 preference slot 挂载 |

新管线只增加 Stage 与 engine 能力；除非产品新增一个表面，否则不加 feature。

## 5. 资源显示

- Rust 注册 `transly://` scheme，URL 形如 `transly://asset/<asset_id>/<variant>`（媒体为 `transly://media/<document_id>/original`），只对当前 Job 已提交的 Asset 放行；响应带 `Cache-Control: immutable` 与正确的 `Content-Type`。
- URL 由 `frontend/src/ipc/asset-url.ts` 的单一 builder 产出平台正确的 origin（Windows/Android 为 `http://transly.localhost`，其余为 `transly://`）；PNG/JPEG/WebP 与 PDF 页都用该 builder，不使用 `convertFileSrc`，不把绝对路径交给 WebView，不走 base64 IPC。
- CSP：`default-src 'self'; img-src 'self' transly: http://transly.localhost; media-src 'self' transly: http://transly.localhost; connect-src 'self' transly: http://transly.localhost; script-src 'self'; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'`。样式放行 `'unsafe-inline'` 仅因为动态 token 覆盖需要写元素 style（[推断]，待 T31 用真实 WebView 验证；若可去掉则去掉）。

## 6. 实现语言与框架

**结论：Vite + TypeScript，不引入 UI 框架。** 视图层手写 DOM，状态只来自共享投影 store。

推翻这个结论需要的证据：高频任务事件下出现掉帧、或 12000 行以上文档的渲染/内存高于替代方案。当前实测两者都不成立（§7）。Jev 判定 `vanilla`，confidence 0.992（state 为 §7 表格与三条维护风险）。

手写 DOM 的约束（防止六个 feature 各写一套）：

1. 每个 surface 一个 `mount(el, ctx) → () => void`，返回卸载函数；更新只来自 `store.subscribe` 的 patch，surface 外部不查询该 surface 的 DOM。
2. 更新只来自 `store.subscribe` 的 patch：`pages` 追加、`job`/`state` 改进度。禁止定时轮询 store 字段。批量子任务没有逐句文本回填；字幕条只订阅自己的会话事件，不复用 Document projection。该 store 的接口，以及与后端和生成契约的边界，属于共享契约，不属于某个 feature。
3. 动态文本一律 `textContent`；`innerHTML` 只用于静态模板骨架。行元素带 `data-id`，用 Map 查行，不在循环里 `querySelector`。
4. 出现两次以上的视图下沉到 `components/`，形状固定为 `mount/update/destroy`。
5. 每块表面必须有可见状态更新的 e2e 断言：进度与步骤状态在 2 帧内更新，字幕条当前行在时钟前进后 2 帧内更新，防止更新纪律静默失效。

依赖检查：`frontend/package.json` 的运行依赖只允许 Tauri API 与类型工具；引入任何 UI 框架、状态库、CSS 框架需要先改本节。

## 7. 实测

方法：同一 mock host、同一投影 store、同一 probe，三个变体各实现全部六块表面；每个变体独立全新 Chrome 进程，12000 行后强制 GC 再读堆。脚本与原始结果：`/Users/zz/AiProjects/Transly-proto-frontend`（一次性仪器，不入库；`frontend/scripts/probe.mjs` 由 F03 按同一方法落地）。

| 指标 | vanilla TS | React 19 | Svelte 5 |
|---|---|---|---|
| 产物 gzip | 10.6 KB | 78.3 KB | 27.0 KB |
| 源码行 | 322 | 544 | 533 |
| 首帧可交互 | 406–433 ms | 412–424 ms | 419–424 ms |
| 10Hz 事件 6s p95 帧 | 16.9 ms | 18.7 ms | 18.2 ms |
| 6s 内 >24ms 帧 | 0 | 0 | 0 |
| DOM mutations（270 事件） | 147 | 147 | 147 |
| 12000 行追加+渲染 | 833 ms | 949 ms | 1279 ms |
| 12000 行后保留堆 | 4.8 MB | 22.6 MB | 19.4 MB |
| 12000 行 DOM 节点 | 84.2k | 84.1k | 108.3k |
| 主题切换节点保持 | 是 | 是 | 是 |

读法：

- 首帧在同一机器上跨次波动约 ±30 ms；vanilla 有一次 1429 ms 的机器冷启异常，复测 406/409 ms，未计入区间。
- 10Hz 事件下三者无差别，且 mutations 相同，说明差异不在「谁更快」，而在体积、每行状态成本与隐性契约数量。
- 每行保留成本：vanilla 0.4 KB，Svelte 1.6 KB，React 1.9 KB，随行数线性增长；10 万 Segment 时三种方案都要窗口化，但框架方案的窗口化压力与实现面更大。
- 主题切换三个变体都不重挂载文档，符合 §4 的要求。

不证明的事：headless Chrome 不是 WKWebView/WebView2；mock host 不是真实 IPC；probe 复现结构不追求像素一致；以上是单机单次测量，不是跨设备基准。真实 WebView 与真机数字由 F04、F12 的 perf 门禁给出。
