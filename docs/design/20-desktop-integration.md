# 桌面系统集成与本地分发
Transly 由 Rust 统一管理原生捕获、Python engine 与独立 llama-server，以本地 IPC 连接，按需申请系统权限，并以保留数据目录的手动替换方式升级。

## 决策

| 决策点 | 结论 | 理由 | 证据（research 文件 + §节） |
|---|---|---|---|
| 支持范围 | macOS 13+，Apple Silicon 与 Intel 分架构包；Windows 10 22H2 / Windows 11 x64。无 Web、Android、商店、账号与遥测 | macOS 13 是无需驱动的 SCK 系统音频基线。旧系统不引入 BlackHole 安装路径。发布前验证依赖的最低系统版本 | [已定] 桌面双端；[推断] 版本下限，`research/07-desktop-shell.md` §3、§7、§11；`research/14-packaging.md` §1.2 |
| 进程所有权 | Rust 管理 engine 与 llama-server，engine 不拉起 llama。Windows直接spawn；macOS经同一Rust二进制的无UI生命管道guard启动llama。模型池不是llama.cpp router | 生命周期与GPU租约只有一个所有者。macOS父死不能仅依赖process group，guard处理父管道EOF，Jev选择confidence为0.997 | `research/13-runtime.md` §2.1–§2.4、§5；guard是[推断]；模型细则引用 `16-model-manager.md` |
| Rust ↔ engine IPC | 控制与进度用 stdio JSONL；音频用 macOS UDS / Windows named pipe。engine 不监听 HTTP | 控制探针不被音频阻塞，不增设 engine TCP 端口。Jev 对 split 方案的 confidence 为 0.989 | `research/07-desktop-shell.md` §2.2；`research/13-runtime.md` §2.4 |
| Rust ↔ llama | macOS 使用 UDS 上的 HTTP；Windows 使用 `127.0.0.1` 动态端口 HTTP，Rust 消费 SSE | 复用 llama-server 的健康与 OpenAI 接口。WebView 不持 API key，不直接访问端点 | `research/13-runtime.md` §2.2–§2.4 |
| 捕获边界 | 原生截图、AX / UIA、剪贴板、音频均在 Rust。engine 只做 OCR / ASR / 图像处理与视频解析 | 不把原生权限与 Python 依赖混在一起。默认没有后台监听 | `research/07-desktop-shell.md` §3–§8 |
| 划词 | 默认仅热键触发。可选“选中后显示”默认关闭，仅该模式安装鼠标事件 tap。链路 AX / UIA → 经同意的剪贴板 → 显式区域 OCR | 不为普通热键索要全局输入监听权限。不自动复制密码框，不后台轮询剪贴板 | `research/07-desktop-shell.md` §4–§6、§8；事件 tap 的细节是 [推断] |
| 打包 | Python 使用 PyInstaller onedir，完整目录进入 `bundle.resources`，不用 `externalBin`。llama-server 与相邻动态库也按完整资源目录打包 | `externalBin` 只复制单文件，会遗失 `_internal`。直接 spawn 后自行管理进程组 | `research/14-packaging.md` §0.2、§2.1–§2.6，优先于 `07` §2.1 的旧建议 |
| 签名 | macOS ad-hoc，关闭 Hardened Runtime，外层 App 与 engine 加稳定 DR；Windows NSIS per-user，不签名 | 个人自用不引入 Developer ID、公证或 Windows 证书。标识符稳定不等于真机 TCC 持久性已验证 | `research/14-packaging.md` §0.1、§3.2–§3.4 |
| 更新 | Rust 用用户配置的只读 GitHub 令牌查询 Releases latest；设置页“版本更新”可一键下载本平台安装包、按发布清单校验、做完整本地备份，退出后由脱离进程的助手替换同一个安装路径并重启 | 私有仓库必须带凭据，令牌存系统凭据；系统凭据不可用（非 macOS 构建）时存数据根的 `config.env`（`TRANSLY_UPDATE_TOKEN`，仅属主可读）。不进 WebView、不进日志、不随包分发。不注册 updater 插件、不产出 updater artifacts；下载只在用户点击后发生，不做后台轮询 | `research/14-packaging.md` §5.3、§6.2 |
| 数据与诊断 | `appLocalDataDir(com.transly.app)` 为唯一数据根；SQLite 和 Asset 归 `15-data-model.md`；日志仅白名单元数据，无正文与 cookie | Windows 不使用 Roaming 放模型。诊断不保留可恢复正文的内存转储 | `research/14-packaging.md` §6.2；`research/10-browser-cookies.md` §5 |

## 契约

### 1. 进程拓扑与状态机

```mermaid
flowchart TD
	W[WebView 启动器和文档] -->|受限 invoke 和 Channel| R[Rust Tauri app / 唯一 supervisor]
	R -->|spawn / stdio 控制 / 本地音频流| E[Python engine onedir]
	R -->|macOS spawn / 父生命管道| G[Rust 同二进制无UI guard]
	G -->|spawn / process group| L[llama-server 每模型一进程]
	R -->|Windows spawn / Job object| L
	R -->|HTTP / health| L
	R -->|唯一读写入口| D[(SQLite / Asset)]
	R -->|原生 API| O[系统捕获和权限]
	E -->|最终结果和临时产物引用| R
	L -->|SSE / 最终翻译| R
	E -.->|退出或连续三次探针失败| B[engine 退避 1s / 2s]
	B -->|预算内重新握手| E
	B -->|第三次失败| F[停止自动恢复 / Job interrupted]
	L -.->|退出或探针失败| C[模型恢复 / 预算与降级见16]
	C -->|仍有预算且持有GPU租约| L
	C -->|熔断或缺权重| F
	R -.->|异常退出 / 父管道EOF| X[子进程自退 / 下次启动核验清理]
```

以上箭头表示所有权或调用，不表示 engine 访问 SQLite。engine 只接收有限输入与暂存目录能力。Rust 校验后提交 Document / Segment / Translation / Asset，实体定义与事务边界见 [数据模型](15-data-model.md)。

```text
app_state = starting | ready | exiting
child_state = stopped | starting | ready | busy | stopping | backoff | failed

允许迁移：
	stopped -> starting -> ready <-> busy
	starting|ready|busy -> stopping -> stopped
	starting|ready|busy -> backoff -> starting
	backoff -> failed                         # 超出自动恢复预算
	failed -> starting                       # 用户点击“重试本地引擎”

engine：
	握手超时 15s；不在握手中导入大型模型
	ready 后每 5s ping，单次 deadline 2s
	连续 3 次超时、断管或协议错误 -> 终止旧进程再进入 backoff
	滚动 5min 最多自动重启 2 次，等待 1s / 2s
	第三次失败 -> failed，不再循环；成功稳定 5min 后清空窗口
	协议版本不兼容、资源校验失败 -> failed，不自动重试
	任何进程代次变化 -> 受影响运行态 Job 变为 interrupted；bar session 结束并释放识别会话

llama-server：
	启动 deadline 90s，启动期每 1s GET /health；ready/busy 期每 5s 探测（细则以 #16 §运行时并发与回收为准），单次 deadline 2s
	200 -> ready；503 -> loading，不计探针失败，但不延长启动 deadline
	连续 3 次超时/拒绝连接 -> 恢复
	同模型滚动 5min 最多重启 2 次，退避 1s / 2s
	第三次普通失败 -> failed，用户重试才清熔断
	OOM / GPU失效按16的有界profile转换，不原配置盲重启
	默认16K ctx + q8_0 KV；无本地失败转云端的边
```

“进程池”允许登记多个模型，但 GPU 常驻重任务最多一个。默认不预拉起所有模型。空闲 TTL 为 900s，到期结束进程并释放租约。`acquire_runtime(job_id, asset_id, generation)` 与 `release_runtime(lease_id)` 由 [模型管理](16-model-manager.md) 所有。engine 释放 GPU session 后必须确认；2s 未确认时 Rust 终止 engine，确认进程结束后才交出 GPU 租约。

进程 containment 契约如下。

- macOS 每个子进程建立独立 process group。Rust 持有 `Child`，正常退出逐组等待并按需 `killpg`。process group 不保证父进程被 SIGKILL 后自动消失。
- engine 的独立控制线程监听 stdin EOF。父进程死亡或控制管道断开后，停止采集消费者、关闭模型 session 并在 3s 内退出。
- llama-server 在 macOS 经同一 Rust 可执行文件的内部 `--supervise-llama` 模式启动。该模式在初始化Tauri、单实例与数据库之前分支，只持有唯一父生命管道读端，以spawn而非exec拉起独立组中的llama并等待。收到EOF即TERM该组，2s后KILL；所有无关继承写端在spawn时关闭，防止EOF永远不到。它只收结构化allowlist启动描述，不接受任意命令，也不使用 `externalBin`。
- Windows 在 spawn 前建立带 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的 Job object。子进程以 suspended + `CREATE_NO_WINDOW` 创建，纳入 Job object 后 resume，禁止 breakaway。控制台 stdin/stdout 管道仍存在。
- macOS 的guard不是常驻业务服务。Rust的直接子进程为engine与每模型guard，llama是guard的唯一子进程；Windows没有该guard。guard退出时Rust按所登记的llama身份清理，不能因guard已退出就认定GPU已释放。
- pid 记录必须包含 PID、进程创建时间、canonical 可执行路径、所属 session nonce 与 group / Job 标识。只能终止核验为本应用旧代次的进程，不按名字批量杀进程，不因 PID 存在就判断归属。

单实例先于日志、数据库、全局热键与子进程初始化。Windows 和 Linux 通过 Tauri single-instance 插件转交“显示启动器”。macOS 用当前登录会话的 `NSDistributedNotificationCenter` 发送无载荷通知，不创建或删除公共 `/tmp` 下的固定路径。数据根内 `runtime/app.lock` 的 OS 排他锁负责实际写入互斥，持有到进程退出。macOS 用 `flock`，Windows 用拒绝共享写入和删除的文件句柄。锁文件存在不代表锁被占用，不能靠删文件解锁。第二实例拿不到锁就不启动 engine、不迁移数据库、不抢快捷键，也不执行主实例的退出清理。不同 OS 用户的数据与锁各自隔离。

### 2. IPC、事件与分页

所有业务 JSON 用 snake_case。持久化 ID 为 canonical UUIDv7 字符串。下列是传输信封，不是新领域实体；Document、Segment、Job 等形状只引用 `15-data-model.md`，不复制定义。

```text
JSONL request：
	{"v":1,"kind":"request","request_id":"uuid","engine_generation":3,
	 "method":"engine.ping","params":{}}
JSONL response：
	{"v":1,"kind":"response","request_id":"uuid","engine_generation":3,
	 "result":{"state":"ready"}}
JSONL error：
	{"v":1,"kind":"error","request_id":"uuid","engine_generation":3,
	 "error":{"code":"ENGINE_NOT_READY","retryable":true,"domain_code":null}}
JSONL event：
	{"v":1,"kind":"event","engine_generation":3,"job_id":"uuid","generation":2,
	 "source_seq":42,"type":"job.progress",
	 "payload":{"stage":"ocr","completed":2,"total":8}}

stdio：UTF-8，每帧一个JSON对象+LF，单帧最大1MiB，无ANSI/原始日志
stdout：仅协议；第三方库原始stdout禁止写进该流
stderr：仅可分类诊断输入，Rust不直接落盘原文
domain_code是`TransportError`上的可选封闭域码：`video_link` 用 `VL_*`，`web_link` 用 `WEB_*`（链接校验拒绝），`image` 用 `IMG_*`（图片无法解码）。
带域码的 `ENGINE_NOT_READY` 不是模型缺失；Rust 按域码映射 `Job.error.code` 与 `message_key`，并保持 `retryable=false`
（用户修改输入后手动重试），只有无域码的 `ENGINE_NOT_READY` 才映射为 `MODEL_UNAVAILABLE`。
engine_generation是进程代次，generation是canonical Job代次，二者独立
engine.source_seq仅为该进程代次的消息序号；Rust在状态提交事务内分配canonical Job.event_seq，不能直接相信engine提供的持久事件序号
协议不兼容：PROTOCOL_MISMATCH，禁自动重启

Rust -> engine 方法：
	engine.hello(protocol_version, session_nonce, engine_generation, data_endpoint)
	engine.ping()
	engine.run(job_id, generation, input_refs, options)
	engine.cancel(job_id, generation)
	engine.release_gpu(lease_id, engine_generation)
	engine.shutdown(deadline_ms)

WebView -> Rust，禁止任意spawn、任意路径和socket访问：
	desktop_get_state()
	desktop_request_permission(capability)   # 必须由用户动作触发
	desktop_bind_shortcut(action, accelerator|null)
	desktop_start_capture(kind, options)
	desktop_stop_capture(capture_id)
	desktop_quick_result_start(kind, options)  # selection|clipboard|screenshot；快速结果会话
	desktop_quick_result_status()
	desktop_quick_result_cancel()
	desktop_quick_result_close()
	desktop_subscribe(channel, after_event_seq?)
	desktop_ack(subscription_id, event_seq)
	list_segments(document_id, cursor?, limit<=100, document_revision?)
	list_text_blocks(segment_id, cursor?, limit<=100, document_revision?)
	read_text_range(entity_kind, entity_id, field, version, offset, max_bytes)
	resume_job(job_id)                       # canonical Job命令，不另建状态
	approve_job_model_download(job_id, declaration) # 用户确认下载后继续当前代次的 Job
	retain_recording(asset_id)               # 显式保存录音，只转 Asset 保留类别
	bar_session_start(source, region)         # 挂载 SRT；source 为 document 或一次性 SRT grant
	bar_session_stop()                       # 释放识别会话与订阅
	glossary_list(source_lang?, target_lang?) # 术语表投影；transport primitive，不走 §2.9 业务表
	glossary_upsert(id?, source_lang, target_lang, source, target, match_mode, ...) # 新增或更新术语，省略 enabled 视为启用
	glossary_delete(id)                      # 删除术语，使该语对模型稿 stale
	history_list(query?)                     # 可搜索历史首屏，最多六条且无分页/批量
	portable_export(kind)                    # 导出 Settings/Glossary/History JSON，不含凭据/来源路径
	portable_import(kind, content)           # 全量校验后幂等合并，单项非法整份回滚
```

`kind` 是 `region_image | selection | screen_region | system_audio | microphone`。捕获 ID 是当前进程内标识，不持久化为新实体。大图、PDF、字幕文件与最终音频不用 base64 塞 JSON。Rust 发放仅本 Job 可用的 Asset / 暂存文件引用，engine 只可访问授权根内的 canonical 路径，拒绝符号链接越界和 `..`。cookie 的处理是例外边界，严格引用 [视频链接](18-video-link.md) 的内存读取契约，不经通用 Asset 暂存。

快速结果窗口由两个直接 Tauri 入口管理，不经 `ui_invoke`：`quick_result_trigger(kind, options)` 先按前台焦点读取选区/经同意的剪贴板/框选截图，再创建 Job 并显示浮层；`quick_result_close_window()` 清除会话并销毁窗口，已提交 Job 不受影响。`desktop_quick_result_*` 只读写该会话：选区失败进入 `needs_input`，截图只在显式 `screenshot` 时走 OCR，取消后迟到结果不落成新成功。OS 热键到 `quick_result_trigger` 的回调仍由 T22/T33 的 Carbon/UIA 处理器提供。

启动器在用户框选后调用 `quick_result_trigger("screenshot", { display_id, rect })`。`rect` 用物理像素表示左上角 `x`、`y` 和宽高 `width`、`height`，不使用字幕区域的归一化 `BBox`。`overlay` 只用于把本应用浮层从帧中排除。

视频任务的常规start.params只包含url/browser，不携带profile_id。用户既有cookie文件走Rust原生picker发出的单Job grant_id，Rust不读取内容，私有engine通道只传受限只读路径，前端不接原路径。resume视频Job必须重新提供与input_fingerprint匹配的URL和显式会话授权，不能从日志或数据库恢复原URL。完整安全读取与临时SQLite内存snapshot按18执行。

音频录制与字幕条帧传输契约如下。

```text
endpoint：
	macOS  $TMPDIR/transly-<随机短session>/engine.sock
	        目录0700、socket0600，路径UTF-8长度<100bytes
	Windows \\.\pipe\transly-<user_sid_hash>-<session_nonce>
	        DACL仅当前用户SID+SYSTEM，拒绝远端客户端
	stdio hello传一次性nonce；数据连接首帧回送nonce及generation
	旧generation连接拒绝，不复用到重启后的engine

binary header，little-endian：
	payload_len:u32 | stream_id:u32 | frame_seq:u64 | pts_us:u64
	payload_len 上限按 stream_id：audio 32768；video_frame 262144（单帧 ≤256 KiB）。缺帧按frame_seq识别
PCM：16kHz / mono / signed16LE；20ms一帧=640bytes
录制：Rust 边收边写 job_temp WAV；写缓冲最多 100 帧，即 2s
	写缓冲满或磁盘低于 128 MiB：停止录制，保留已写部分，报 AUDIO_OVERRUN
	不丢帧后继续假装完整，不上传云端；用户可再次开始
字幕条：video_frame 只在 bar session 存在时发送；在途 ≤2 帧
	超限丢最旧帧并计数，不排队；识别 ≤5 次/秒，排队超过 2 秒降到 1 次/秒
```

音频和控制使用独立通道。模型推理不得阻塞 engine 的控制读取与 ping。`cancel` 在 2s 内响应；不可中断的 native 调用超时后由 Rust 结束该进程，Job 留在 canonical 可恢复状态。录制只在用户停止后入队；停止前不启动推理，也没有 partial 事件。

进度不携带完整 Document、图片或不断增长的全文。engine 最多每 Job 10Hz 发进度，没有可覆盖 partial。Rust 转成 Tauri `Channel` 的 `job.progress | job.state | desktop.state | bar.state`。模型包进度用 `models://progress`，归模型文档，不混作正文流。

每个前端订阅最多 64 个未 ack 事件、总计 256KiB。进度按 100ms 合并为最新值。最终状态先提交 SQLite 再通知，不能因队列满而丢失持久状态。队列满或超过 5s 无 ack 时关闭该订阅，标记 `EVENT_GAP`；WebView 重新订阅并读取 Job / Document 快照，不要求后台存无限事件。订阅建立时同时返回快照及对应 `event_seq`，只流出其后的变化，避免读快照与订阅间丢事件。

分页返回 canonical 形状。

```text
list_segments(...) -> {
	document_id,
	document_revision,
	items: [Segment],
	next_cursor: string | null
}
排序：(ordinal,id)，ordinal为Document内0-based序
cursor：opaque，封装revision,last_ordinal,last_id
结构变更：CURSOR_STALE，调用方丢弃旧cursor并重新读取
limit：1..100；每页还受768KiB编码预算限制，可少于limit
```

分页的 `source_text` 超过4KiB时为 `null + source_text_ref`，selected_translation同样用 `text_ref`。Segment只带 `block_count`，TextBlock走 `list_text_blocks`。`read_text_range(entity_kind:segment|translation, entity_id, field:source_text|text, version, offset, max_bytes:4..262144)` 返回 `{text,next_offset|null,total_scalars,version}`；offset按Unicode scalar而非UTF-8字节，返回text受max_bytes编码预算限制。引用和ID不能截断。上述投影以 `15-data-model.md` 为唯一形状来源。UI文档虚拟滚动消耗这些页；历史仍是可搜索浮层，不出现分页控件。分页不改变历史交互结构。

```text
错误码                       行为
PERMISSION_DENIED            展示本能力的降级，不重试弹窗
PERMISSION_RESTART_REQUIRED   保存状态并提供“退出并重新打开”操作
HOTKEY_CONFLICT               保留原绑定，新绑定不生效
CAPTURE_CANCELLED            无Job、无Asset、无错误弹窗
SELECTION_UNAVAILABLE        进入显式剪贴板/OCR选择
CLIPBOARD_CHANGED            不恢复、不覆盖用户新剪贴板
PROTECTED_CONTENT            不绕过，允许选择其他合法来源
AUDIO_DEVICE_LOST            停止录制，允许重选设备
AUDIO_OVERRUN                停止本次录制，保留已写部分，不伪造连续音频
ENGINE_NOT_READY             暂停依赖任务，可用的文本编辑仍可使用
ENGINE_CRASHED / IPC_EOF      interrupted，按预算恢复引擎
PROTOCOL_MISMATCH             停止自动恢复，提示重装完整同版程序
IPC_FRAME_TOO_LARGE           拒绝该帧，调用分页/文本分块
EVENT_GAP                    重新订阅+快照
CURSOR_STALE                 重读Document revision与首屏
PACKAGE_INCOMPATIBLE         不替换程序、不迁移数据
DATABASE_TOO_NEW             拒绝写库，提示恢复配套备份
```

上表是传输与桌面码，只在 IPC 与用户动作选择时使用，不写入 `Job.error`。需要结束 Job 时按下表映射，`message_key` 仍由传输码决定。

| 传输码 | 结束 Job 时映射为 |
|---|---|
| PERMISSION_DENIED、PERMISSION_RESTART_REQUIRED | PERMISSION_DENIED |
| HOTKEY_CONFLICT、IPC_FRAME_TOO_LARGE | INVALID_ARGUMENT |
| CAPTURE_CANCELLED、AUDIO_OVERRUN | CANCELLED |
| SELECTION_UNAVAILABLE、CLIPBOARD_CHANGED | INPUT_REQUIRED |
| PROTECTED_CONTENT、AUDIO_DEVICE_LOST | SOURCE_UNAVAILABLE |
| ENGINE_NOT_READY | MODEL_UNAVAILABLE（仅当 `domain_code=null`；带域码时按域码映射） |
| ENGINE_CRASHED、IPC_EOF、PROTOCOL_MISMATCH | INTERNAL_ERROR |
| PACKAGE_INCOMPATIBLE | CHECKPOINT_INCOMPATIBLE |
| DATABASE_TOO_NEW | STORAGE_ERROR |
| EVENT_GAP、CURSOR_STALE | 不结束 Job，重订阅或重读 |

### 3. 权限矩阵

启动不集中索要权限。每项先显示用途说明，再由当前动作触发系统 API。系统文案由 OS 决定，表中“文案要点”是 Info.plist 与应用预提示，不承诺系统逐字一致。拒绝后不定时弹窗、不自动切换云端。

| 平台 / 能力 | 申请时机和检测 | 系统弹窗 / 应用说明要点 | 拒绝、限制或不支持后的降级 |
|---|---|---|---|
| macOS 屏幕录制 / SCK | 首次区域截图或首次 SCK 系统音频前检测 screen capture access；仅用户点“授权”后请求 | `NSScreenCaptureUsageDescription` 表达“在本机识别你选择的屏幕区域，不上传截图”；提示可能需重启 | 截图禁用，改为手动导入图片 / 粘贴文本。系统选择器仅在其自身支持的授权范围可用，不当作绕过 TCC 的路径 |
| macOS 系统音频 | 用户首次开始“系统声音”；SCK 配置 `capturesAudio`。14.2+ 可显式选择 CoreAudio process tap | `NSAudioCaptureUsageDescription` 表达“捕获你选择的系统声音，在本机生成字幕”；区分屏幕录制与系统音频设置项 | 提供导入已有音频 / 字幕；用户可另选麦克风并单独授权，不暗中切换麦克风。重启后仍拒绝则保持停止 |
| macOS 辅助功能 / AX | 首次热键划词先探测；用户启用“辅助功能读取”时调用 `AXIsProcessTrustedWithOptions` | 无自定义 usage key；说明“只在划词动作时读取当前选中文字，或按你的选择模拟复制”，不声称读全屏 | 不调用 AX、不模拟 Cmd+C。用户手动复制后点“翻译剪贴板”，或在已有屏幕权限下显式 OCR |
| macOS 输入监控 / CGEvent tap | 仅开启默认关闭的“选中后显示”时检查 listen-event access，并安装 listen-only mouse-up / drag tap | 无可替代授权的 AX plist key。说明“检测选区完成的鼠标动作，不记录按键与轨迹”；AX 与 Input Monitoring 分别显示状态 | 自动触发关闭，热键与按钮保留。tap 被 OS 禁用时尝试重新启用一次，失败后本会话不再自起。被拒不影响截图热键 |
| macOS 麦克风 | 用户明确选“麦克风”并开始时检查 AV capture authorization | `NSMicrophoneUsageDescription` 表达“录制你主动开始的麦克风声音，在本机生成字幕”；停止后释放设备 | 保留系统音频路径或文件导入，但系统音频需要自己的授权。无自动声源替换 |
| macOS Safari / Full Disk Access | 用户为当前单链接显式选 Safari，sidecar 读取失败后才显示设置引导。不扫描浏览器库猜授权 | FDA 没有普通可编程申请弹窗。说明“仅为本次链接读取本机 Safari 登录态，不导出、不上传 cookie”，用户手动给打包 App 授权 | 匿名解析；用户另选本机 Firefox；用户既有 cookie 文件只读内存路径按18执行；或导入本地媒体 / 字幕。均不自动切浏览器 |
| macOS Chrome / Keychain | 用户选当前浏览器解析单链接，sidecar 确有解密需要时触发 | 系统可能显示 Safe Storage 访问。允许单次允许、始终允许或拒绝，不强迫“始终允许” | 匿名解析、显式另选 Firefox或18允许的用户既有文件。拒绝后本Job不再次触发 |
| Windows 屏幕 / WGC | 首次截图使用系统 `GraphicsCapturePicker` 选择显示器或窗口，再框区域 | 无全局 TCC 申请。说明系统边框是 OS 捕获指示；不承诺关闭黄框 | picker 取消即取消；受保护画面报 `PROTECTED_CONTENT`，改导入图片 / 粘贴。不给 BitBlt 绕过受保护内容 |
| Windows UIA | 热键或选区触发时访问同权限桌面 `TextPattern.GetSelection()`；不请求管理员 | 无 TCC 弹窗。说明“高权限窗口、密码框和安全桌面无法读取” | 同权限环境下经同意复制；被 UIPI 阻止时让用户自行复制、导入图片或切回普通桌面。不自动提权，不启用 uiAccess |
| Windows WASAPI loopback | 用户开始系统声音时打开所选渲染端点，共享模式 LOOPBACK | 通常无麦克风授权弹窗。说明“默认为该输出设备的混合声音”；设备选择可见 | 端点丢失 / 独占占用则停止并重选；导入文件。若单应用回环不可用，仅由用户确认后切到全设备混音 |
| Windows 麦克风 | 用户选麦克风并开始前检测系统隐私设置和端点 | 桌面应用不保证出现逐应用权限弹窗。说明打开“允许桌面应用访问麦克风”，提供设置入口 | 系统音频或导入文件，不自动改声源 |
| Windows 防火墙 / llama TCP | 仅 llama-server 需要 loopback HTTP，绑定 `127.0.0.1` 与动态端口；engine named pipe 不触发TCP监听 | 不申请入站规则。若系统 / 安全软件弹窗，说明“仅本机模型，不需要公用或专用网络入站权限”，可取消 | 禁止改绑 `0.0.0.0`、提权加规则或转云端。显示本机推理被阻止，保留 OCR / 导入 / 编辑；用户修复后重试。是否弹窗为 [待测] |
| 两端普通全局热键 / 剪贴板 | 注册非媒体组合键不应申请额外权限；剪贴板只在用户触发后读取 | 粘贴提示属于 OS 行为。说明“读取你主动复制的内容”，不承诺无系统提示 | 热键冲突改键或用托盘；剪贴板拒绝改手动输入 / 导入。v1 不绑定媒体键 |

`capability` 枚举为 `screen_capture | system_audio | accessibility | input_monitoring | microphone | safari_cookie`。状态为 `unknown | not_required | granted | denied | restricted | restart_required | unsupported`。设置页只展示状态、申请入口与降级，不把 `denied` 当作功能崩溃。

### 4. 捕获、快捷键与常驻行为

| 能力 | 触发条件 | 主路径 | 失败 / 降级 |
|---|---|---|---|
| 区域截图 | 快捷键、托盘或悬浮球菜单中的“截图翻译” | Rust 记住当前前台窗口；macOS 捕获排除本应用，Windows先选捕获源；在各显示器覆盖独立原生透明浮层，框选后隐藏浮层并抓帧。macOS 14+ 用 `SCScreenshotManager`，13 用 `SCStream` 首帧 | `Esc` 撤销且不写资产；跨显示器拖动限制在起始显示器。显示器断开则取消；权限拒绝按矩阵降级。黑屏 / DRM 不伪装为OCR空结果 |
| 划词 | 默认热键；可选“选中后显示”在鼠标选区结束后触发 | macOS AX focused element selected text；Windows UIA selection。只处理非密码控件的非空选区。自动模式仅AX/UIA，读不到时给按钮，不自动发送复制键 | 热键模式可询问一次允许剪贴板辅助，接着显式 OCR；AX未授权不能靠模拟复制绕过。高权限窗口和安全桌面不尝试跨权限注入 |
| 剪贴板辅助 | 划词读不到，用户已选择本次“复制读取”；或显式“翻译剪贴板” | 原前台窗口仍在、权限允许时快照所有可恢复剪贴板格式，记录change count/sequence，再注入Cmd/Ctrl+C，最多等500ms获得新文本 | 快照任一格式不可恢复则不注入，提示用户手动复制。剪贴板被其他应用改动后不恢复。获取为空 / 未变化则进入显式OCR选项 |
| 系统音频 | 用户按“开始录制”，可见停止入口 | macOS SCK audio stream，排除本App；14.2+的CoreAudio process tap为独立可选来源，不与SCK同开。Windows WASAPI共享模式loopback，输出统一PCM，边收边写临时 WAV | 权限拒绝、设备丢失、写盘失败均停止并保留已写部分。设备变更不静默切到麦克风。文件源字幕优先，只有无字幕才 ASR |
| 麦克风 | 用户主动选麦克风并开始 | Rust采集，显示输入设备与录制状态，推送相同PCM通道 | 禁止因系统音频失败自动开始麦克风；取消 / 退出释放设备 |

剪贴板恢复必须比较本次复制后观察到的 sequence。只有 sequence 未再变化才恢复原内容。恢复失败给出非阻塞提示，不覆盖用户后来复制的内容。自动划词重复去抖用前台控件与选区指纹，间隔 300ms；指纹只在内存，不把选区正文写日志。剪贴板辅助获得的内容同样经过最小关键词拦截，不提供“敏感模式”或绕过开关。

Windows“选中后显示”只订阅当前前台UIA元素的TextSelectionChanged事件，不安装全局键盘钩子；前台变更时移除旧订阅。控件不实现事件或UIPI拒绝就退回热键，不靠无限轮询补足。macOS tap只观察鼠标选区完成，不观察键盘。两端只在识别到受支持、非密码控件时允许自动读取；无法判断控件是否敏感则要求用户手动复制或明确框选，不把“无法识别”当成安全文本。

截图浮层为瞬时工具，不新建常驻页面。框选坐标用每显示器物理像素，单独转换 DPI 与负坐标，最终 Asset 记录原图尺寸。OCR 结果形成 Document / Segment，图片与漫画的检测、右→左排序、整页上下文、取色回填 / LaMa 兜底引用相应流水线，不在桌面层另写算法。录制音频边收边写 `job_temp` 临时 WAV；只有用户明确“保存录音”才转为持久 Asset。

默认绑定刻意只保留两个全局入口，降低 OS 与输入法冲突。`CmdOrCtrl` 在 macOS 是 Cmd，在 Windows 是 Ctrl。

| 范围 | 操作 / 菜单项 | 默认快捷键 | 状态与行为 |
|---|---|---|---|
| 全局 | 显示 / 隐藏启动器 | `CmdOrCtrl+Shift+Space` | 显示时聚焦输入；隐藏不取消Job |
| 全局 | 翻译选中文字 | `CmdOrCtrl+Shift+Y` | 保留来源窗口焦点直到读取完成，不先聚焦WebView |
| 可选全局 | 截图翻译 | 未绑定 | 设置中用户显式绑定；托盘始终可用 |
| 可选全局 | 开始 / 停止系统声音 | 未绑定 | 绑定后仍先检查权限，不用媒体键 |
| 窗口内 | 历史 | `CmdOrCtrl+J` | 可搜索浮层，无分页控件 |
| 窗口内 | 设置 | macOS `Cmd+,`；Windows `Ctrl+,` | 即时设置浮层，不跳到新页面 |
| 窗口内 | 关闭当前浮层 / 撤销框选 | `Esc` | 不用Esc退出App，不取消已提交Job |
| App菜单 | 退出 Transly | macOS `Cmd+Q`；Windows `Alt+F4`仅关闭窗口，退出用托盘 | 执行退出顺序，不用系统强杀 |
| 托盘 / macOS菜单栏 | 显示启动器、翻译剪贴板、截图翻译 | 无附加默认键 | 左键显示窗口，右键打开上述菜单 |
| 托盘 / macOS菜单栏 | 开始 / 停止系统声音、显示 / 隐藏悬浮球 | 无 | 监听中标明录制状态与停止入口 |
| 托盘 / macOS菜单栏 | 历史、设置、关于、退出 Transly | 无 | engine失败时仍能打开与退出 |

新热键先试注册，成功才解除旧绑定并持久化。注册冲突或同应用动作重叠则报 `HOTKEY_CONFLICT`，保留旧值；首次启动默认键冲突则该动作保持未绑定，并展示改绑入口。不拦截 OS 保留组合键。每动作允许一个绑定，`null` 表示禁用。权限与热键设置归 canonical Settings，不另建热键配置文件。

悬浮球是默认关闭、由 Settings 控制的单个原生 always-on-top 小窗口。它不是另一个主页或监听开关。单击显示启动器，拖动移动位置，右键复用托盘菜单；位置按显示器工作区归一化保存，显示器移除时回到主屏可见区域。关闭开关立即销毁该窗口，不停止Job、不撤销权限、不关闭托盘。悬浮球不读剪贴板、不安装tap、不捕获声音。截图时排除 / 隐藏悬浮球；全屏或无可见工作区时暂时隐藏，恢复后显示。

字幕条是第二个 always-on-top 原生窗口，只在挂载会话存在时创建，结束即销毁。播放本身不请求屏幕捕获：导入的 SRT 点击“开始”后立即按一个单调时钟播放，应用生成的 SRT 也一样。只有用户显式打开“画面校准”时，才请求屏幕录制权限并框选区域，用低频 OCR 校准时钟。窗口按卡片高度收边（#76），没有留白区域，因此不再实现“默认鼠标穿透、只保留两个命中区”的旧规则：卡片就是唯一表面，点击由卡片自身接收；右下角常驻“退出挂载”（点击区不小于 28px）与悬停时出现的 24×24 拖动手柄；同一时刻最多两行，没有 partial。右键这两处可切换「锁定 / 解锁」，解锁后显示八向缩放手柄。出现与文本更新不抢焦点，不激活 Dock 或任务栏项。宽度 360–1200、高度 96–240，缩放后最高 320，拖动与缩放后按显示器工作区归一化保存。字号 0.85–1.6 倍、不透明度 40–100%、文字色为四个命名预设（跟随主题 / 白 / 黑 / 暖黄），预设各自映射到 `tokens.css` 的语义变量，组件不写十六进制。全部值写入 canonical Settings 的 `desktop.speech_bar`，不另建窗口配置文件。截图与录屏包含该窗口：它是用户要看、要反馈的内容，排除后截图只能得到一块黑色矩形（#78）；悬浮球仍保持截图排除；显示器移除后回到主屏可见区，越界时夹回工作区。

时钟规则如下。关闭画面校准时，SRT 当前时间没有 cue 就不显示，有 cue 就显示，不做任何猜测。开启校准后，时钟从 0 走，识别命中就把时钟拉回该条 cue 的起点；`←`/`→` 手动微调 0.5 秒；画面静止超过 2 秒判为暂停；连续 10 秒没有命中标“仅按时间”；画面有字却连续两条对不上，标“字幕可能不对应”，由用户选择继续按时间显示还是换文件。画面本来没有字时不做这个判断。导入的 SRT 只解析进内存，不复制、不落库、不记住路径。详细匹配算法见 `22-hardsub-ocr.md` §6。

关主窗口默认隐藏到托盘，后台Job继续；首次关闭说明一次。录制中在托盘保持录制指示，不能隐藏到毫无停止入口。托盘创建失败则关闭窗口不隐藏，改为展示明确退出动作，防止无入口常驻。默认不注册登录启动。

### 5. 打包输入、配置与可照抄步骤

本节是实施后的构建契约，不声称当前研究仓库已有可执行应用。输入为 `engine/entry.py`、带hashes的 `engine/requirements-build.lock`、前端与Tauri工程、按模型清单校验过的 `staging/llama/`，以及按下文schema生成的 `packaging/build-manifest.json`。每个平台在本机对应架构构建。首次构建或更换架构前清空专用 `build/desktop-resources/` 输出，不复用另一平台的残留文件。

资源布局固定为：

```text
build/desktop-resources/                    # 与前端dist隔离，防止前端build清空sidecar
	sidecar/transly-engine/
		transly-engine[.exe]
		_internal/...
	runtime/llama/
		metal/llama-server + 相邻dylib         # macOS对应架构
		vulkan/llama-server.exe + 相邻DLL      # Windows默认
		cpu/llama-server[.exe] + 相邻库        # 两端CPU兜底
	build-manifest.json

macOS：<App>/Contents/Resources/sidecar/transly-engine/transly-engine
Windows：<resource_dir>/sidecar/transly-engine/transly-engine.exe
llama：<resource_dir>/runtime/llama/<backend>/llama-server[.exe]
```

Rust 只通过 `app.path().resource_dir()` 解析资源，不使用 cwd、系统 PATH 或系统 Python。engine 启动参数禁止 shell 拼接。可选 CUDA / ROCm 包位于数据根的 `runtime/<build>/<backend>/`，模型文档负责校验；不写进已签名 `.app`。

公共Tauri配置与平台覆盖如下。前端仍输出自身的 `dist/`。先显式完成sidecar staging，再构建App；不设第二个隐式sidecar build hook，不把用户数据或最终zip放进资源目录。

```json
{
	"productName": "Transly",
	"identifier": "com.transly.app",
	"build": {"beforeBuildCommand": "pnpm build"},
	"bundle": {
		"active": true,
		"resources": {"../build/desktop-resources/": ""},
		"createUpdaterArtifacts": false
	}
}
```

```json
{
	"bundle": {
		"targets": ["app"],
		"macOS": {
			"minimumSystemVersion": "13.0",
			"signingIdentity": "-",
			"hardenedRuntime": false
		}
	}
}
```

```json
{
	"bundle": {
		"targets": ["nsis"],
		"windows": {
			"webviewInstallMode": {"type": "downloadBootstrapper", "silent": true},
			"nsis": {"installMode": "currentUser"},
			"bundleVCRuntime": true
		}
	}
}
```

macOS 配套 Info.plist 必须包含矩阵所列屏幕、系统音频与麦克风 usage description。Tauri capability 只给主窗口必要命令，不给远程导航页 invoke，不向 WebView 授予通用 shell spawn / 文件系统遍历。内容显示不执行导入文档的脚本。v1 不启用 App Sandbox，不申请跨权限 uiAccess，不做自动更新插件注册。

macOS 在仓库根执行以下步骤。`--console` 是 stdio 协议的前提，不能照搬研究示例里的 `--windowed`。

```bash
set -euo pipefail
python3.12 -m venv .venv-build
. .venv-build/bin/activate
python -m pip install --require-hashes -r engine/requirements-build.lock
python -m PyInstaller --onedir --console --clean --noconfirm \
	--name transly-engine --contents-directory _internal \
	--distpath build/desktop-resources/sidecar engine/entry.py
mkdir -p build/desktop-resources/runtime/llama artifacts
ditto staging/llama build/desktop-resources/runtime/llama
cp packaging/build-manifest.json build/desktop-resources/build-manifest.json
pnpm tauri build --bundles app

APP="src-tauri/target/release/bundle/macos/Transly.app"
# 资源Mach-O逐个ad-hoc签名，不能指望Tauri签Contents/Resources。
find "$APP/Contents/Resources" -type f -print0 | while IFS= read -r -d '' f; do
	case "$(file -b "$f")" in
		Mach-O*) codesign --force --sign - "$f" ;;
	esac
done
codesign --force --sign - --identifier com.transly.app.engine \
	-r='designated => identifier "com.transly.app.engine"' \
	"$APP/Contents/Resources/sidecar/transly-engine/transly-engine"
# 资源中存在framework/app bundle时，先完成内部Mach-O，再由内到外补封装签名。
find "$APP/Contents/Resources" -depth -type d \( -name '*.framework' -o -name '*.app' \) -print0 | while IFS= read -r -d '' b; do
	codesign --force --sign - "$b"
done
codesign --force --sign - --identifier com.transly.app \
	-r='designated => identifier "com.transly.app"' "$APP"
codesign --verify --deep --strict --verbose=2 "$APP"
codesign -d -r- "$APP"
ditto -c -k --keepParent "$APP" artifacts/Transly.zip
python -c 'import hashlib,json,pathlib; p=pathlib.Path("artifacts/Transly.zip"); m=json.loads(pathlib.Path("packaging/build-manifest.json").read_text()); m.update(artifact_name=p.name,artifact_sha256=hashlib.file_digest(p.open("rb"),"sha256").hexdigest()); pathlib.Path("artifacts/package-manifest.json").write_text(json.dumps(m,ensure_ascii=False,indent=2))'
shasum -a 256 artifacts/Transly.zip
```

不加 `--options runtime`，不拿 `--deep` 代替逐个签名。`codesign --verify --deep` 只验证。签名后不要再跑 Tauri 的 dmg target，否则会重建 App 并覆盖 DR；v1 只交付已签名 `.app` 的 zip。弱 DR 仅绑定 identifier，不证明发行者身份，不能把它描述为可信代码验证或推广给公开分发。

Windows 在对应架构 PowerShell 执行以下步骤。`CREATE_NO_WINDOW` 由 Rust 隐藏控制台，不能把 PyInstaller 改成 `--noconsole`，否则 stdio 可能为 `None`。

```powershell
$ErrorActionPreference = "Stop"
py -3.12 -m venv .venv-build
if ($LASTEXITCODE -ne 0) { throw "venv failed" }
$Python = ".\.venv-build\Scripts\python.exe"
& $Python -m pip install --require-hashes -r engine/requirements-build.lock
if ($LASTEXITCODE -ne 0) { throw "dependency install failed" }
& $Python -m PyInstaller --onedir --console --clean --noconfirm `
	--name transly-engine --contents-directory _internal `
	--distpath build/desktop-resources/sidecar engine/entry.py
if ($LASTEXITCODE -ne 0) { throw "sidecar build failed" }
New-Item -ItemType Directory -Force build/desktop-resources/runtime/llama | Out-Null
New-Item -ItemType Directory -Force artifacts | Out-Null
Copy-Item staging/llama/* build/desktop-resources/runtime/llama -Recurse -Force
Copy-Item packaging/build-manifest.json build/desktop-resources/build-manifest.json
pnpm tauri build --bundles nsis
if ($LASTEXITCODE -ne 0) { throw "NSIS build failed" }
$Manifest = Get-Content packaging/build-manifest.json -Raw | ConvertFrom-Json
$Installer = "src-tauri/target/release/bundle/nsis/Transly_$($Manifest.version)_x64-setup.exe"
$Package = Copy-Item $Installer artifacts -PassThru
$Manifest | Add-Member -NotePropertyName artifact_name -NotePropertyValue $Package.Name
$Manifest | Add-Member -NotePropertyName artifact_sha256 -NotePropertyValue ((Get-FileHash $Package.FullName -Algorithm SHA256).Hash.ToLowerInvariant())
$Manifest | ConvertTo-Json -Depth 10 | Set-Content artifacts/package-manifest.json -Encoding utf8
Get-FileHash $Package.FullName -Algorithm SHA256
```

Windows 不设证书配置，不调用签名命令。NSIS currentUser 不要求管理员。WebView2 bootstrapper 可能需要网络，离线安装由用户预装符合要求的 WebView2 Runtime，不联网时给出明确前置缺失错误，不能假称离线包完整。SmartScreen 或 Smart App Control 拦截时说明未签名限制，不自动关安全功能，不要求用户全局停用系统防护。

构建清单是包内只读资源，并随产物单独导出一份 `*.manifest.json` 供应用内更新比对。

```text
build-manifest.json：
	product = "Transly"
	version = SemVer，不含本机路径
	source_commit = 完整提交标识（40 位十六进制）
	source_dirty = true | false；true 表示工作树有未提交改动，不能作为审计证据
	build_id = 提交标识（12 位）+ profile + UTC 构建时间戳；脏构建带 -dirty，且审计拒绝
	profile = smoke；本票只产 smoke，T29 才扩展 release
	platform = darwin | windows
	arch = aarch64 | x86_64
	minimum_os = 13.0 | 10.0.19045（平台 schema 值，越界即失败）
	minimum_os_measured = 实测 staged 二进制的最高最低系统版本，如实记录主机运行时
	protocol_version = 1
	data_schema_version = 整数
	readable_schema_min / readable_schema_max = 整数
	engine_version / llama_build / backend_names
	runtime_provenance = { source, compatible_with_target_floor, notices }

外置package-manifest.json：以上字段 + artifact_name + artifact_sha256
	归档sha256在产物完成后生成，不能把归档自己的哈希塞回归档
	Rust读取本地JSON时接受UTF-8 BOM，兼容Windows PowerShell的Set-Content输出
```

### 6. 日志、存储与备份

```text
<appLocalDataDir(com.transly.app)>/
	transly.sqlite3                # Document / Segment / Settings 等canonical数据
	assets/                        # 持久Asset，细分与GC见15
	runtime/
		app.lock
		sessions/<session_nonce>/    # PID身份、短期运行清单，不是业务恢复事实源
		<build>/<backend>/          # 可选运行时，见16
	cache/jobs/<job_id>/<generation>/
	logs/                          # 结构化元数据日志
	crashes/                       # 无内存内容的崩溃记录
	backups/                       # 用户选择本机备份时的默认位置

macOS根：~/Library/Application Support/com.transly.app
Windows根：%LOCALAPPDATA%\com.transly.app
macOS UDS：$TMPDIR/transly-<short_session>/，不放长数据根路径
Windows cache只删除cache/，不对appCacheDir()根递归清空
```

模型根目录按 `16-model-manager.md` §1 从安装位置解析，不属于上面的数据根目录树。

正常设置、热键、悬浮球开关和权限引导已读标记只由 canonical Settings 保存。系统权限的真实来源是 OS，数据库不能把旧 `granted` 视为永久授权。云端 BYOK 密钥不进通用备份、日志或 `ProviderProfile` 导出，使用系统凭据存储，引用数据文档中的 secret reference。

日志字段限于 `timestamp, level, component, code, build_id, session_id, job_id, generation, duration_ms, byte_count, exit_code, stage, missing_component, activity_id, action, command, outcome, window, target_kind, target_id, error_code`。禁止标题、正文、选区、OCR / ASR 中间结果、提示词、cookie、Authorization、URL、文件路径、原始命令行与原始第三方异常文本。stderr 只在受限内存窗口内用于匹配已知错误分类，落盘只写分类码；yt-dlp cookie读取阶段不保留原始stdout/stderr窗口。不能先写全日志再用正则删敏感字段。

用户操作以 `activity_id` 串成审计链：一次点击写 `ui.click`，它触发的每个命令写 `ui.command`（含命令名、结果、耗时、错误码与目标对象），Job 阶段写 `jobs.stage_started / stage_finished / job_queued / job_failed / job_cancelled / dependency_missing`。`action` 是稳定控件名（如 `launcher.run`），`command` 是冻结命令名，`outcome` 只取 `ok / failed / cancelled`，`target_kind` 只取 `job / document / asset / settings / model / profile / update`，`target_id` 只接受规范 UUID。WebView 只能通过 `log_ui_event` 写入这些字段，未知字段整条丢弃；读取走 `get_diagnostics_log`，按 `job_id` / `activity_id` 过滤并同时限制条数与字节，只返回白名单结构体，不返回原始行。`desktop_reveal_logs` 在系统文件管理器中打开轮转目录。

日志每份上限 2MiB，最多 5 份，最长保留 7 天，触发任一条件就轮转 / 清理。默认不注册上传与遥测。用户导出诊断包前显示文件清单，包只含清单、脱敏结构化日志与 stack-only 崩溃记录，不含数据库、Asset、模型、cookie或凭据。

“崩溃转储”在本应用内特指记录模块 build ID、线程 ID、错误码与栈地址的 stack-only 记录。最多 10 份、最长 30 天。不得采集 heap、完整 minidump、Python locals、完整 traceback 参数或 core；macOS对子进程设置 `RLIMIT_CORE=0`，Windows不启用 WER LocalDumps。OS 自己产生的 `.ips` / WER 文件不归应用控制，也不自动拷入诊断包；不能承诺系统诊断绝无正文。Rust panic hook 与 Python异常处理均只输出安全分类和位置，不输出格式化输入。

备份与恢复分两类。

1. 用户可按 `15-data-model.md` 导入导出 Settings / GlossaryTerm / HistoryEntry。导出不是云同步，不包含凭据、浏览器登录态或原始录音。
2. 完整本地备份由 Rust 暂停新写入、停止提交者，用 SQLite backup API 产生一致性数据库，并复制该快照引用的持久 Asset。复制期间禁止对应Asset的GC。写入 `.partial` 目录，完成哈希清单后原子改名。恢复前停止 engine 与所有写入，校验 schema / hashes 后再切换。
3. 完整备份默认排除模型、可再获取的 runtime、cache、logs、crashes与凭据。模型可由用户另行选择本地复制，不重复下载也不是恢复业务数据的前提。
4. macOS 缓存与可再获取运行时标为 excluded-from-backup，不能把整个 Application Support 排除，避免丢失数据库与资产。
5. 磁盘不足则保留现有程序与数据，取消备份 / 替换，不继续执行数据库升级。未完成的备份目录不参与恢复候选。

## 流程

### 启动、故障与退出

1. Rust 获取 single-instance 与数据根 OS 锁。第二实例只唤醒已有窗口。
2. 解析资源与数据根。检查数据库版本；未来版本的库报 `DATABASE_TOO_NEW`，不写入、不覆盖。
3. 清理本应用旧 session 的已核验子进程与 socket。macOS只移除本用户私有运行目录内的陈旧 socket，不扫描删除其他用户目录。保留可续传模型 `.part`。
4. 注册托盘与本地 invoke 白名单，显示启动窗口。`ui_status` 返回 `kind`，值为 `starting`、`ready`、`unavailable` 或 `stopped`。仅 `ready` 挂载业务界面、应用已保存的快捷键和悬浮球设置。快捷键冲突不阻止启动。
5. 在后台启动 engine，等待 `hello`，握手期限为 15s。首次启动遇到超时等暂时性故障时，按监督器的首个退避间隔自动再试一次。失败后 `unavailable` 带 `message_key` 和 `retries_left`，界面显示原因、“重试”和“打开日志文件夹”，不传原始路径或错误文本。`engine_retry` 仅在失败且有剩余次数时重新解析安装包、启动引擎并打开同一数据根的宿主。每次运行最多手动重试两次，手动重试不触发自动重试。并发请求不替换已就绪的宿主。退出时拒绝新尝试，回收尚未挂载的启动结果。
6. 模型仅在确有本地任务与租约时拉起。`/health` 就绪后才提交推理。队列等待不得伪装成生成中。
7. 子进程崩溃后Rust丢弃未提交结果，受影响Job变为 `interrupted`。引擎恢复不等于自动重放。用户点“继续”后校验checkpoint / input fingerprint，再增加attempt与Job generation；engine_generation按进程重启独立增加。相同idempotency_key返回原Job，不生成第二条历史。OOM在尚未提交任何单元时可按16的有界链调整当前attempt；已提交单元则中断，等显式resume，不隐式重放。
8. 用户退出时进入 `exiting`，先禁用热键 / tap / 新任务，停止屏幕与音频采集，再取消运行中的Job并提交已确认结果。
9. JobHost 先取消 provider 请求，再给 engine 发 `shutdown(3000)`。引擎控制线程通知当前阶段取消。Rust 不等阶段返回，也不把确认帧当成进程退出。3s 内引擎未退出，就终止所属进程组或 Windows Job object，最多再等 3s 回收进程。
10. 引擎停止后最多等 2s 回收 Job 工作线程，再卸载本地模型。若工作线程仍未返回，退出线程不再等待它持有的模型锁。退出期间不再启动模型，总退出宽限不超过 10s。
11. 确认所有子进程退出后提交SQLite最后事务、关闭数据库，销毁悬浮球与托盘，释放锁。若进程被强杀，下次按checkpoint和PID身份恢复，不靠上次“正在退出”的标记推测完成。

### 一次划词与一次语音录制

1. 热键回调先记前台窗口，再读取AX / UIA，不先显示启动器抢走选区。
2. 成功后经最小关键词拦截创建Document与Job，结果按Segment展示。空选区不是整屏OCR指令。
3. 失败时显示“手动复制”与“框选识别”。仅用户已许可且平台权限允许时执行剪贴板快照 / 复制 / 条件恢复。
4. 用户选OCR后启动区域浮层；取消不创建空文档。拒绝屏幕权限则保留手动输入入口。
5. 用户开始系统音频或麦克风时选择源、检查对应权限并显示录制状态。Rust重采样后边收边写临时 WAV；录制中不启动推理，也不发布 partial。
6. 用户停止后释放SCK stream / CoreAudio tap / WASAPI client，关闭数据流，登记 `job_temp` 音频 Asset 并入队。设备丢失、权限撤销、engine崩溃、空间不足或 `AUDIO_OVERRUN` 都停止录制，保留已写部分并显示具体原因。
7. 转写与翻译按普通 Job 提交完整 Segment 与 Translation；没有“当前句”可被覆盖。关闭悬浮球或主窗口不是停止录制，托盘仍显示停止入口。用户显式“保存录音”才把音频转为持久 Asset，否则 cleanup 删除。

### 应用内更新与手动替换

设置页“通用 → 版本更新”填入只读令牌后，启动时与手动点“检查更新”都会读取 GitHub Releases 的 `latest`。发现更高版本时启动器弹出更新提示，显示版本与发行说明，提供“立即更新”和“稍后”；“稍后”只关闭本次提示。检查失败静默，不在后台轮询。私有仓库未配置令牌时通道不运行，设置页里仍可手动检查，手动替换也仍然可用。

1. 用户点“立即更新”。Rust 先判定当前运行副本能否被就地替换：开发构建、只读安装目录，以及从“下载”打开时 macOS 给的 `AppTranslocation` 只读副本，都在联网前直接拒绝，并说明改走手动替换。「检查更新」的回复同时带 `installable` 与阻断原因，界面据此禁用“立即更新”并给出“手动下载安装包”。判定可替换后才取该 release 中与本平台配对的两个资产：`*_aarch64.app.zip` / `*_x64-setup.exe` 与同名的 `*.manifest.json`；下载进度按 MB 回传 WebView，`updates/<version>/` 里已有且 SHA-256 与清单一致的包体直接复用。
2. 下载清单，按 SemVer、product、OS / 架构、协议、数据 schema 可读范围与包 SHA-256 比对运行中的包和活动数据库。只接受严格更高的版本；重建或降级不算更新。任一硬检查失败即停止，不下载包体。
3. 包体写入 `<data_root>/updates/<version>/`，先写 `.part` 再改名，哈希必须与清单一致。
4. 有非终态 Job 时拒绝更新。随后执行完整本地备份到 `<data_root>/backups/`，备份失败即停止。
5. 交替换手：助手进程先等本进程退出，再执行替换，日志写在 `<data_root>/updates/install-<version>.log`。
   - macOS：在暂存目录解压，核对 `codesign --verify --deep --strict` 与固定 DR（`identifier "com.transly.app"`），把旧 `Transly.app` 移到 `<data_root>/updates/previous/`，再用 `ditto` 放入新包并重启。替换只触及 `Transly.app`，保留同级 `Transly-models/`。替换失败时还原旧包并重启旧版。
   - Windows：以静默方式运行同安装目录的 per-user NSIS 安装器，完成后重启原可执行文件。安装器只覆盖程序文件，保留同级 `models/`，绝不删除 `%LOCALAPPDATA%\com.transly.app`。
6. 新版首次启动先备份待迁移数据库，事务执行版本迁移，再检查 engine 与模型。模型路径按 #16 §1 解析，其他 Asset 路径仍从数据根解析。从 App Translocation 或其他只读位置运行时无法写入安装位置模型根目录，按 #16 §1 回退，且不能自替换。
7. 回滚：旧包保留在 `<data_root>/updates/previous/`。旧版必须支持当前 schema 才可直接换回，否则先恢复更新前的完整备份。应用不做自动回滚。
8. 手动替换仍可用于自建包：同一套清单字段，用户自行解压并覆盖安装路径。应用内更新不覆盖位于只读位置或开发构建的进程，遇到时明确提示走手动替换。

## 验收

以下是实施后的 pass / fail 标准。本设计文档不声称已执行真机验证。

| 编号 | 操作 | 通过条件 |
|---|---|---|
| D01 | 连续启动两个App实例，第一实例正在翻译 | 仅一个数据库写者、一个托盘与一套热键。第二实例只显示第一实例，不新增engine或GPU租约 |
| D02 | engine正常启动后连续制造三次崩溃，间隔小于5min | 仅自动重启两次，分别等待1s / 2s；第三次为failed，Job为interrupted，无上云请求；用户操作前不再spawn |
| D03 | 阻断engine控制循环；另测录制写盘阻塞 | 三次2s探针失败能触发恢复；录制写缓冲达到2s或磁盘低于128 MiB时停止并报AUDIO_OVERRUN，保留已写部分，内存队列不随时长增长，ping不被音频流堵住 |
| D04 | llama返回503、连接拒绝、模型损坏与OOM | 503在90s启动期限内仅loading；连续三次拒绝连接触发恢复；损坏不盲重试，OOM遵循16的预算；任何路径不转云端 |
| D05 | 正常退出、强杀Rust、强杀supervisor分别测试 | 正常退出10s内无所属engine / llama残留。Windows父句柄关闭终止Job；macOS父管道EOF使正常supervisor清组。强杀supervisor后残留由下次启动按身份核验清理，不误杀同名进程 |
| D06 | 发送超大JSON、旧generation事件、越界路径与错误nonce | 在Rust / engine边界拒绝，不进入业务模型，不让旧流覆盖新结果，不暴露任意文件或spawn能力 |
| D07 | 10万Segment文档翻页；翻页中改变结构；暂停WebView消费 | 单页<=100且<=768KiB，正文用分块接口；结构变化报CURSOR_STALE。订阅不超过64条/256KiB，EVENT_GAP后快照含最终状态，无全文进度推送 |
| D08 | 每项权限分别拒绝，再重启App | 每项均出现矩阵中的可执行降级入口，无重复弹窗、无静默麦克风替代、无自动提权或权限绕过 |
| D09 | 两个应用注册同一快捷键；给现有动作改冲突键 | 显示HOTKEY_CONFLICT，旧绑定保留；首次默认键冲突仅禁用该键，托盘动作可用 |
| D10 | 在普通文本、密码框、高权限窗口、无AX控件分别划词；用户在复制期间又复制别的内容 | 密码框不读不复制；跨权限不注入；AX失败才进入显式替代；不覆盖用户新剪贴板。自动选区模式不发送复制键 |
| D11 | macOS 13与14.2+，Windows 10 22H2与11，测试系统音频和麦克风录制 | 每个源只在用户开始录制后打开。SCK / CoreAudio tap不同时捕获。WASAPI不请求不必要的入站权限；系统拒绝网络访问后不改绑公网地址 |
| D12 | 双显示器负坐标、不同DPI、热插拔、按Esc取消截图 | Asset尺寸与所框物理区域一致，结果不包含浮层 / 悬浮球；取消和显示器断开不留下空Document |
| D13 | 关闭悬浮球、隐藏窗口、托盘创建失败；挂载 SRT 只播放与开启画面校准分别测试 | 关悬浮球不停止Job；录制中始终有可见停止入口；托盘失败不留下不可见常驻App。挂载 SRT 只播放时不请求屏幕或辅助功能权限，只有开启画面校准才请求屏幕录制并框选区域 |
| D14 | 在无Python、无开发环境的干净OS用户安装 | engine onedir `_internal`完整，stdio握手成功，无Windows控制台闪窗，OCR→本地翻译可完成；只保留未联网下载模型的明确缺失状态 |
| D15 | 签名后zip往返、重建App后替换；Windows同目录NSIS覆盖 | macOS固定DR且无runtime标记，所有资源Mach-O验证通过；Windows无证书要求。覆盖后数据根、Settings / GlossaryTerm / HistoryEntry / Asset与已有模型不丢失 |
| D16 | 故障输入含选区正文、cookie、含token URL、文件路径与异常参数，导出诊断 | 日志与诊断包没有上述值、正文片段或原始stderr；没有heap/core/minidump。只出现白名单字段与stack地址 |
| D17 | 数据库写入中做备份；备份未完成时中断；跨schema回滚 | 完成备份可恢复，partial不可选为恢复源；旧程序拒绝未来schema。备份恢复保留引用Asset，不把凭据 / cookie打包 |
| D18 | 观察空闲网络；点“检查更新”与“立即更新”；检查打包配置 | 空闲时无外呼；检查只读 Releases latest，失败静默；安装只在显式点击后下载本平台资产，校验失败不替换，更新前有完整备份；无 updater 注册，`createUpdaterArtifacts=false` |

### ad-hoc 重建与 TCC 持久性验证 [待测]

不能把 `codesign` 的DR相同等同于TCC已通过。`research/14-packaging.md` §3.2–§3.3证实默认ad-hoc DR含cdhash及显式DR可稳定，但本项目完整签名树、安装位置和目标OS上的权限延续仍需实测。

1. 在干净标准用户下从固定安装路径双击A版 `.app`，不要从终端或IDE启动。分别授予屏幕录制、系统音频、AX、Input Monitoring、麦克风；Safari FDA与Keychain按用户明确选择单独测。
2. 记录各项实际捕获成功与系统设置中的App归属。记录A版 `codesign -d -r-`、bundle identifier、路径与OS版本，不记录捕获正文。
3. 改动Rust与engine各一次生成B版，执行本节完整嵌套签名和外层稳定DR步骤。确认cdhash变化、DR与identifier不变。
4. 完全退出A版后在相同路径替换为B版，从Finder双击。逐项再次捕获，分别记录是否再次弹窗、是否需要重启、是否出现重复App记录。不读取或修改TCC数据库。
5. 对照组用默认ad-hoc DR重建一次，再测“不同安装路径但稳定DR”与“engine单独变化”。对照组只在隔离测试用户运行，避免污染日常授权。
6. 通过标准为B版功能调用成功、无新增授权需求、无重复App身份。任一权限失效就记录该OS与能力为需重新授权，保留相应引导；不得通过修改TCC数据库修复。策略仍是稳定DR与手动授权，不把Developer ID或自动更新偷偷加入v1。

## 待拍板

无。支持基线、IPC、重启预算、权限时机、签名与手动更新策略已选定。文中的 [待测] 是验证任务，不是未决设计分叉。

## 证据与假设

- [已定] 个人自用private；Tauri 2 + Python；默认本地、云端BYOK默认关闭、本地失败不转云端；不做敏感模式或无审查模型；视频cookie不导出不上传不批量。它们优先于研究分册中的商用签名、自动更新、旧系统驱动与cookie导出建议。
- [已定] 一模型一进程、GPU单租约、8GB默认16K与q8_0 KV，依据 `research/13-runtime.md` §0、§2。普通崩溃重启次数、OOM有界转换、租约交接与TTL以 `16-model-manager.md` 为唯一细则。
- [已定] Python onedir走resources，ad-hoc关闭Hardened Runtime并后处理稳定DR，依据 `research/14-packaging.md` §0.2、§2、§3。`research/07-desktop-shell.md` §2.1及 `research/10-browser-cookies.md` §5引言中的externalBin路线已被后续打包证据取代。
- [推断] stdio JSONL上限、音频队列、事件背压、协议代次与macOS父管道supervisor是本票的实现约束。研究支持控制 / 数据分离与孤儿清理方向，未提供这些具体数值；依据 `research/07-desktop-shell.md` §2.2–§2.3，`research/13-runtime.md` §5。所有数值是边界配置，不是测得性能。
- [推断] Windows loopback监听通常不需要防火墙放行，但 `research/07-desktop-shell.md` §2.2与 `research/13-runtime.md` §2.3的概括不同，因此不承诺“绝不弹窗”，也不申请规则绕过。
- [推断] “选中后显示”的listen-only CGEvent tap与Input Monitoring分项、clipboard条件恢复、stack-only诊断是本票补足的边界设计，不能当作研究中已有实现。
- [待测] macOS稳定DR重建后各TCC项、Keychain ACL及FDA是否延续，需按上述步骤分别验证；依据 `research/14-packaging.md` §3.2–§3.6与 `research/10-browser-cookies.md` §5.2。系统弹窗文字、重启要求以打包App真机为准，不拿`tauri dev`结果代替。
- [待测] macOS 13 SCStream首帧、14.2+ process tap、Input Monitoring、Windows设备切换 / UIPI / 防火墙、双显示器DPI和干净安装，依据 `research/07-desktop-shell.md` §3–§8、§11以及 `research/14-packaging.md` §2.6。
- [已定] 浏览器cookie读取只在engine任务内，Rust / WebView不接cookie明文，依据 `research/10-browser-cookies.md` §5。用户既有cookie文件只读内存、SQLite内存snapshot及匿名 / Firefox降级的具体约束引用 `18-video-link.md`，不沿用研究§六中的应用导出cookie文件。
- [推断] 完整备份、迁移与手动替换的数据安全基于 `research/14-packaging.md` §6.2和 `15-data-model.md`。本票不建立第二套业务schema、自动更新服务或独立配置源。

### 新实体提议

无。协议信封、cursor、进程状态、运行清单、捕获ID与构建清单均为传输或本机运行结构，不是新增领域实体。
