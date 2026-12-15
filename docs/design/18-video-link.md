# 视频链接抓取与浏览器会话集成
采用 Python sidecar 内的 yt-dlp 完成单条链接解析，默认预选 Firefox。视频先探测容器，再按文本字幕轨、图形字幕轨、画面烧录字幕、音频 ASR 的顺序判定，命中即停。链接下载音频，并缓存一份画面副本：它供结果页播放，同时作为画面字幕的采样源（字节上限由磁盘余量决定，不设固定 2 GiB 封顶）；本地文件与链接都可离线抽帧识别，并可与 ASR 双路合并。所有会话凭据只在任务进程内存中使用。

## 决策

| 决策点 | 结论 | 理由 | 证据（research 文件 + §节） |
|---|---|---|---|
| 浏览器默认值 | macOS、Windows 都预选已安装的 Firefox。未安装时不预选，不读取系统默认浏览器。可选择不使用登录态 | Firefox 不依赖 Keychain、DPAPI 或 ABE。系统默认浏览器不是凭据读取授权 | `research/10-browser-cookies.md` §一、§二、§5.3 |
| Windows Chromium | Chrome、Edge 的直接读取入口禁用，提供 Firefox 和一次性文件导入 | Chrome ABE 阻止跨应用解密。Edge 按同类风险采取保守支持策略，不承诺旧版可用 | `research/10-browser-cookies.md` §2.2、§3.2、§八 |
| 会话读取授权 | 每次开始任务时明确选择会话来源。浏览器选择可以记住，但不代表后续自动读取授权 | 避免静默访问另一个浏览器或账号 | `research/10-browser-cookies.md` §五、§七；[推断] |
| Cookie 所有者 | cookie 读取、解密、网络请求全部在同一个 Python 视频任务 worker 内。Rust、WebView 只接收白名单结果 | 减少明文凭据跨边界流动 | `research/10-browser-cookies.md` §5.1、§5.3；`research/07-desktop-shell.md` §2.2 |
| Cookie 不落盘 | 随包 yt-dlp 使用内存数据库快照适配，禁止上游默认的磁盘 SQLite 副本。不能安全读取就失败，不降级为磁盘副本 | 上游 `_open_database_copy` 会复制原库，Firefox 原库包含明文值。仅不设置 `cookiefile` 不足以满足不落盘 | `research/10-browser-cookies.md` §3.3、§4.2、§5.1；本机源码补证见「证据与假设」 |
| 临时 profile | 每个 Job 创建空的私有 `profile/` 目录，只用于隔离运行环境。不复制用户 profile，不启动带登录态的浏览器 | 防止把数据库、Local State、历史或扩展写入应用目录 | `research/10-browser-cookies.md` §四、§五；[推断] |
| 手动 cookies.txt | 允许用户已有文件的单 Job、只读、内存导入。应用不生成、不复制、不缓存、不修改源文件 | 保留 ABE、拒绝权限后的可用路径，又不新增明文凭据副本 | `research/10-browser-cookies.md` §六、§八。收紧 §6.3 的持久化建议 |
| 字幕与语言 | 在允许的源语言集合内，先人工、再自动。没有可用字幕才下载音频。目标语言不参与源字幕选择 | 避免已有原文字幕仍跑 ASR，或把平台机翻当原文 | `research/06-asr-subtitles.md` §0.3、§6.1 |
| 本地视频输入 | 单个 MP4/MKV/WebM/MOV，最长 4 小时。与链接进同一 Job 队列，先探测容器再判定来源 | 画面烧录字幕必须有画面；本地文件与链接下载的画面都可作为采样源 | `spec.md` F6；`research/19-realtime-viability.md` §6.5 |
| 图形字幕轨 | PGS/VobSub/DVB 位图轨逐张 OCR，时间取轨内 PTS | 位图轨自带时间码，比抽帧识别更便宜、更准 | `research/19-realtime-viability.md` §6.1 |
| 画面烧录字幕 | 本地文件与链接。用户框选区域是主路径；链接没有确认区域时使用下方默认带，画面无稳定文字则回落 ASR。可选自动建议只提供候选，必须确认，绝不自动启用。按 PTS 抽帧、哈希去重、识别后归并 cue | 链接的画面已经下载，抽帧不增加网络成本；默认带只是起点，识别不到稳定文字不算失败 | `research/19-realtime-viability.md` §6.2 |
| 双路合并 | 语言判定、偏移估计、覆盖率诊断后按时间轴并集与相似度规则合并；模型不参与合并 | 同一句取 OCR 文本加 ASR 时间，不同句双行保留，避免丢信息 | `research/19-realtime-viability.md` §6.7 |
| 润色 | 可选、默认关。只改一条已定稿 cue 的译文，条数、行数、时间码不变 | 合并、润色、重写是三种动作，混在一起无法回滚 | `research/19-realtime-viability.md` §6.7 |
| 下载范围 | 只接受一个明确媒体项目，不遍历频道、合集、播放列表或 multipart 集合。链接缓存的画面同时供结果页播放和画面字幕采样 | 固定单条范围；一次下载同时服务播放与字幕，不重复抓取 | `research/06-asr-subtitles.md` §6.2、§6.3；`research/10-browser-cookies.md` §七 |
| ASR 与模型 | ASR 使用本地 ProviderProfile，进入 GPU 单租约队列。本地失败终止，不回退上云 | 本票不能改变默认本地与 GPU 调度约束 | `research/06-asr-subtitles.md` §0.1、§3；[已定] |
| 发布与更新 | yt-dlp 随桌面应用锁定版本和适配补丁。更新只能安装新应用包，不自更新 yt-dlp、不运行 `-U` | 避免运行时更新破坏内存适配与错误归类 | `research/07-desktop-shell.md` §2.1；`research/10-browser-cookies.md` §九；[已定] v1 无自动更新 |

### 浏览器支持矩阵

“可用”指产品支持该路径，不表示已完成真机验证。“需授权”包含用户拒绝后的确定失败，不自动扩大权限。“不可用”是产品禁用的直接读取路径，不影响已有 cookies.txt 的独立入口。

| 系统 | Chrome | Edge | Safari | Firefox |
|---|---|---|---|---|
| macOS | 需授权。读取 Chrome Safe Storage 会触发 Keychain。用户可单次允许或拒绝，不强迫“始终允许” | 需授权。读取 Microsoft Edge Safe Storage 会触发 Keychain。拒绝后不尝试其他钥匙串项 | 需授权。读取 Safari cookie 文件需给打包后的 Transly.app 完全磁盘访问权限，未授予就失败 | 可用。读取本机 cookies.sqlite，无解密授权。非空 WAL 时要求完整退出浏览器后重试 |
| Windows | 不可用。产品禁用直接读取，Chrome 127+ ABE 无可靠的第三方解密链路，不引导关闭 ABE | 不可用。产品按 Chromium ABE 风险禁用，不尝试注入、提权或关闭保护 | 不可用。无受支持的 Windows Safari，不读取历史遗留安装 | 可用。读取当前 Windows 用户的 cookies.sqlite，无 DPAPI、Keychain、ABE 依赖。非空 WAL 时要求完整退出浏览器后重试 |

仅支持当前 OS 用户的默认稳定版安装目录。多 profile 由 yt-dlp 的最近修改 cookie 库规则确定，不接受 profile 路径输入，不跨 OS 用户查找。面板注明“读取最近使用的浏览器 profile；账号不符时在目标 profile 登录并完整退出浏览器后重试”。隐身会话、远程 profile、便携版与 Firefox Container 定向选择均不提供入口。无 profile 就返回 `VL_BROWSER_NOT_FOUND`，不切换浏览器。

## 契约

### IPC 与领域对象

使用 `docs/design/15-data-model.md` 的 Job、Document、Segment、SubtitleCue、Asset、Settings。以下是本票的命令与临时传输结构，不是新增持久化实体。JSON 使用 snake_case。

```text
Browser = "none" | "firefox" | "chrome" | "edge" | "safari"
SubtitleSource = "manual" | "automatic" | "bitmap" | "hardsub" | "asr" | "both"

# Rust -> Python，JSON lines 控制面。params 严格拒绝未知字段。
video_link.start {
  job_id: UUID,
  generation: uint32,
  params: { url: string, browser: Browser }
} -> { accepted: true }

# 本地视频文件由 Rust 原生 picker 发一次性只读授权，不读浏览器会话。
video_link.start_local {
  job_id: UUID,
  generation: uint32,
  params: { file_grant_id: UUID, source_language: string | "auto" }
} -> { accepted: true }

# 画面烧录字幕对本地文件和链接都可用。确认的区域整集复用；链接没有确认区域时用下方默认带。
video_link.confirm_region {
  job_id: UUID,
  generation: uint32,
  params: { region: { x: float, y: float, width: float, height: float }, display_id: string }
} -> { accepted: true }

# 手动文件路径是单独的原生文件授权流程，不塞入 browser 字符串。
# Rust 原生 picker 建立一次性只读授权；私有 Rust/Python 通道传授权路径，
# 前端只拿不透明 grant_id。Rust 不打开文件内容，不复制文件。
video_link.import_cookies_file {
  job_id: UUID,
  generation: uint32,
  params: { url: string, file_grant_id: UUID }
} -> { accepted: true }

# 仅可在当前 Job 的 select_subtitle 等待点调用。
video_link.choose_source_language {
  job_id: UUID, generation: uint32,
  params: { language: BCP47 }
} -> { accepted: true }

job.cancel { job_id: UUID, generation: uint32 } -> { accepted: true }

# Python -> Rust，只允许下面这些事件字段，不传原始 extractor info_dict。
# 字节进度走冻结的 EngineEvent（crates/core/src/ipc.rs）：kind=event，
# type=job.progress，payload={stage, completed, total}，不带 URL、请求头或文件路径。
# 总字节优先取响应 Content-Length，其次取所选格式的 filesize。两者都没有时
# total 为 null，只显示已下载字节和不确定进度条。每 100ms 最多合并发布一次，
# 单元返回前补发尚未送出的最后一条，未知总量也不丢失最终字节数。
# 字幕分支没有输入时发送 completed=0、total=0，显示「跳过」，不作为下载百分比。
# 启动器按最近 10 秒内至少 5 秒的字节变化估算剩余时间。连续 10 秒无新增字节
# 时显示停顿秒数，不再显示 ETA。换阶段或重新开始下载时清空采样窗口。
video_link.source_selected {
  job_id: UUID, generation: uint32, event_seq: uint64,
  source: SubtitleSource, language: BCP47?, title: string,
  duration_ms: uint64?
}
video_link.language_required {
  job_id: UUID, generation: uint32, event_seq: uint64,
  languages: list[BCP47], expires_in_seconds: 600
}
video_link.region_required {
  job_id: UUID, generation: uint32, event_seq: uint64,
  frame_count: uint32, suggested_regions: list[BBox]
}
video_link.merge_review {
  job_id: UUID, generation: uint32, event_seq: uint64,
  both_cues: uint32, low_similarity_cues: uint32, offset_ms: int
}
video_link.error {
  job_id: UUID, generation: uint32, event_seq: uint64,
  code: VideoLinkError, retry_after_seconds: uint32?
}

# Python 内部接口。参数不会成为 IPC 数据。
resolve_link(url: str, browser: Browser, cancel: CancelToken) -> MediaInfo
select_subtitle(info: MediaInfo, source_language: str | "auto") -> SubtitleChoice | None
import_cookie_jar(read_only_file: BinaryIO, url: str) -> YoutubeDLCookieJar
transcribe(asset_id: UUID, job_id: UUID, generation: int,
           source_language: str | "auto", provider_profile_id: UUID) -> list[SubtitleCue]
```

`VideoLinkError` 是下方错误表中所有 `VL_` 值组成的封闭枚举。错误动作由 Rust 根据 code 映射，不执行 worker 提供的任意按钮、URL 或命令。语言选择只接受当前 `language_required.languages` 中的值，不能携带新 URL 或改变会话来源。

`MediaInfo` 与 `SubtitleChoice` 是 worker 内存中的适配器值，含签名下载地址，禁止序列化进 IPC、Job.options、checkpoint、HistoryEntry 或异常文本。`SubtitleCue` 持久化按 15 票契约完成，进度事件不传整块字幕或音频。

```text
Job.pipeline = "video_link"
Job.stage 路径 =
  probe_media
    -> 文本轨：select_subtitle -> download_subtitle -> parse_subtitle
    -> 图形轨：extract_bitmap_subtitle -> ocr_bitmap_subtitle
    -> 画面字幕（已下载画面或确认区域）：detect_region -> sample_frames -> ocr_hardsub
    -> 语音：download_audio（链接）| extract_audio（本地）-> vad -> transcribe
  文本与图形轨命中即停；画面字幕可用时 -> merge_cues
    -> segment -> screen_keywords -> translate -> reflow_subtitles -> export -> cleanup

任意非终态 -> 取消请求 -> stage=cleanup -> state=cancelled
任意非终态 -> 不可恢复错误 -> stage=cleanup -> state=failed
正常完成 -> stage=cleanup -> state=succeeded
清理前保存 terminal_outcome，但不提前发送终态。

Asset.kind = "audio"               # 下载和规范化音频各自一个 Asset
Asset.retention = "job_temp"
Asset.job_id = 当前 Job.id
Asset.relative_path = job_id 内的相对路径
Asset.parent_asset_id = 原下载音频 Asset.id 或 null
Asset.metadata 不含原 URL、下载 URL、HTTP 头、cookie、profile 路径

# 烧录字幕只在内存抽帧，单帧 <=256 KiB、在途 <=2，不写盘、不建 Asset。
# 产出是 SubtitleCue 与用户选择的 SRT/ASS/VTT；帧不是资产。

Settings.video_link.browser_preference = Browser
Settings.video_link.declaration_version = uint32
# 不保存文件授权、cookie 内容、cookie 文件路径、profile 路径、画面区域。
```

通用 Job envelope 不属于抓取参数。常规抓取参数仅有 URL 与浏览器名，或本地文件的一次性 grant。源语言、目标语言、质量档与本地 ASR ProviderProfile 使用通用 Job 的非敏感配置快照。Job 的持久化输入只保留 `Document.id` 与输入指纹，不保存含 query 的原 URL。用户粘贴的原 URL 只用于当前 Job 的内存解析。HistoryEntry 只存显示标题与 Document 引用，不存可重新登录的链接。画面字幕区域只存在于当前 Job 内存，确认后整片复用，不写 Settings。

### 输入与会话读取边界

「视频」模式提交时会给省略协议的域名补上 `https://`，保留端口、路径、查询参数和片段。已有 `http://` 或 `https://` 的链接原样提交。首页仍把省略协议的输入当作文本。

1. Rust 只接受一个长度不超过 8192 字节的 `https` 或 `http` URL。拒绝换行、多 URL、URL userinfo、`file:`、shell 参数和裸主机路径。后端重复验证 IPC 输入，不信任 WebView。
2. 拒绝显式频道、播放列表、直播和直播回放尚未结束的链接。带单个 video ID 加 playlist query 的 URL 保留视频定位，删除 `list`、`index`、`start_radio` 后解析。没有明确视频 ID 的合集链接返回 `VL_NOT_SINGLE_MEDIA`。
3. 网络层拒绝 loopback、link-local、私有网段与本机文件协议。所有跳转和媒体下载请求同样检查目标，包括 DNS 解析后的地址。目标为公网才继续；除下文由 fake-IP 代理接管的域名外，不允许借 extractor 访问本机服务。TUN 代理的 fake-IP 模式（Clash/mihomo 默认 `198.18.0.0/15`）对任何域名都返回该网段的哨兵地址并自行完成连接：当一个域名解析出的**全部**地址都是该哨兵时按代理放行，URL 字面量写该网段、或与私网地址混答时仍然拒绝（见 `engine/transly_engine/net_targets.py`）。fake-IP 应答不携带真实目标，域名最终指向哪里由本地代理的路由规则决定（可能是 DIRECT），Transly 无法在本地复核，也不保证代理拒绝内网目标。
4. browser 使用固定枚举。Windows `chrome`、`edge`、`safari` 在 Rust 与 worker 两侧返回 `VL_BROWSER_UNSUPPORTED`。不接受 yt-dlp `+KEYRING`、`:PROFILE`、`::CONTAINER` 拼接语法。
5. browser=`none` 表示匿名解析，不读取任何 cookie 库。选择浏览器并点击“读取本机会话并解析”才读取该浏览器。失败不自动切换身份来源。
6. Rust 不运行系统 `yt-dlp`，不拼 shell 命令，不向前端授予任意 shell 或文件系统权限。Python 随包加载锁定的 `yt_dlp`，忽略用户 CLI 配置与插件目录。
7. 本地视频只接受单个 MP4/MKV/WebM/MOV 与原生 picker 的一次性只读 grant。拒绝目录、多文件、图片与音频文件。本地路径不读取任何浏览器会话，也不把文件授权写进 Settings。
8. 链接只用 `probe_media` 已下载的播放副本识别画面字幕，不为识别再次下载视频。没有播放副本、没有稳定对白或缺少 OCR 依赖时，自动识别回落到 ASR。禁止用“每 60 秒采样 5 秒”之类的隐藏降级绕过该边界。
9. 用户确认的区域优先于链接的默认带。本地文件只使用用户确认的区域。区域归一化后在当前 Job 内整片复用。确认的区域无效、全黑或内容受保护时停止，不伪造空 cue。
10. 双路合并先判语言，再估时间偏移，再做覆盖率诊断，最后按相似度规则合并。模型不参与合并，也不生成时间码。可选润色只改一条已定稿 cue 的译文，不新建或合并 cue。

### 不落盘的内存读取适配

不能直接使用未经适配的上游 `_open_database_copy`。本票的“cookie 不落盘”指 Transly 不新建任何 cookie 文件、数据库副本或凭据 dump。用户原浏览器数据库和用户已存在的 cookies.txt 不由本应用创建。

```python
# 放在随包 yt-dlp cookie 适配层，替换 SQLite 磁盘副本实现。
# 调用方仍使用 yt-dlp 的 profile 定位、解密与 CookieJar 组装。
def open_cookie_database_memory(source_path):
	assert_source_is_current_user_browser_database(source_path)
	assert_wal_absent_or_empty(source_path)  # 非空 -> VL_COOKIE_SNAPSHOT_BUSY
	before = source_identity_and_stat(source_path)
	with open(source_path, "rb") as source:
		data = source.read()
	after = source_identity_and_stat(source_path)
	assert_same_snapshot(before, after)       # 不同 -> VL_COOKIE_SNAPSHOT_BUSY
	assert_wal_absent_or_empty(source_path)
	# 已拒绝所有非空 WAL，主库完整，才在内存将 WAL 模式头改为 rollback 模式。
	# SQLite deserialize 不直接支持仍标记为 WAL 的数据库镜像。
	if data[:16] != b"SQLite format 3\x00":
		raise CookieSnapshotInvalid()
	image = bytearray(data)
	image[18:20] = b"\x01\x01"
	connection = sqlite3.connect(":memory:")
	connection.deserialize(image)
	connection.execute("PRAGMA temp_store=MEMORY")
	connection.execute("PRAGMA query_only=ON")
	return connection.cursor()
```

适配器读取前后比较源文件的设备、文件标识、大小、纳秒修改时间。数据库大小超过 256 MiB 直接返回 `VL_COOKIE_DATABASE_TOO_LARGE`。读取、schema 解析或 SQLite 完整性检查失败均停止，用户完整退出浏览器再手动重试。非空 WAL 不忽略、不复制、不 checkpoint、不以 `immutable=1` 绕过。这样宁可要求关闭浏览器，也不把未 checkpoint 的旧快照误报为有效登录态。仅对内存数据库设 PRAGMA，不打开源库 SQLite 写连接。

Safari 直接把原 `Cookies.binarycookies` 读入内存交给 yt-dlp 解析，不复制文件。Chromium 的 Local State 只读入内存。Keychain 调用只在 Python worker 内执行，输出直接供解密，不继承终端，不回显密码。Windows 不进入 Chromium 解密流程。

从解密结果构造无 `filename` 的 `YoutubeDLCookieJar`。只保留目标站点 cookie 域与 extractor 内置、固定的认证域白名单。认证域映射随版本维护，未知 extractor 只允许目标站点的 registrable domain，不接受服务器返回值扩展认证域。域匹配使用随包 Public Suffix List 与 Cookie Domain 规则，禁止字符串后缀拼接匹配。普通 CDN 请求不能获得不匹配其域的 cookie。

每个视频 Job 使用独立 Python worker，cookie 不发送给 Python 主控进程。worker 完成、失败或取消后退出，主控只接收结构化状态。Python 的对象释放不等于可证明的内存清零，不宣称安全擦除 RAM。禁用应用主动生成的 worker core dump、全内存崩溃包与网络调试转储。OS swap 与用户自行开启的系统级 dump 不属于应用能保证的范围，风险说明不得承诺物理内存永不写入系统交换文件。

### 临时目录与文件授权

```text
<应用私有临时根>/video-link/<随机 job_nonce>/
  profile/       空目录，仅隔离 worker HOME/USERPROFILE 和运行配置
  tmp/           TMPDIR/TEMP/TMP，全任务临时文件只能放这里
  media/         音频、字幕、.part、中间 WAV
```

创建顺序为原子创建 `job_nonce` 目录、设置访问控制、创建子目录、再启动 worker。macOS 目录权限为 0700，文件为 0600。Windows 使用仅当前用户和 SYSTEM 可访问的受保护 DACL，不把 POSIX mode 当作 ACL。所有路径由应用生成，文件名只用 UUID，不用标题、URL 或用户传入路径。不跟随清理根目录下的符号链接或 reparse point。

浏览器定位先按当前用户真实 home 与固定路径解析，再为 worker 设置隔离环境。不给 Rust 或前端返回解析出的 profile 路径。`profile/` 不作为 `cookiesfrombrowser` 的 profile 参数，绝不把用户 Cookie DB、Local State 或登录 profile 复制进去。随包适配也移除上游 cookie 提取器的 `TemporaryDirectory` 磁盘数据库分支。

正常完成与错误路径都在 `finally` 关闭网络、SQLite、文件句柄后删除整个 Job 临时目录。取消先通知 worker；2 秒内未退出则结束 worker 及 FFmpeg 子进程树，等待句柄关闭后删除。Windows 文件占用导致删除失败时，进入 `VL_CLEANUP_FAILED`，阻止成功终态；保留待清理路径，不含凭据，下一次启动先清理后允许新视频 Job。应用异常退出后，下一次启动只清理私有根下无活 worker 的目录，不扫描浏览器目录。

### 手动 cookies.txt 入口与校验

入口为视频链接面板的“会话来源 → 一次性导入 cookies.txt”。它也出现在 ABE、Keychain 拒绝、Safari FDA 拒绝的补救动作中。原生 picker 只选择一个本机常规文件，不接受目录、符号链接、网络共享或拖入文件内容。不从剪贴板粘贴 cookie。

导入前显示以下风险提示，并由用户点击“仅本次使用”。

> cookies.txt 是登录凭据，持有者可能访问你的账号。只选你本人从可信浏览器工具导出的目标站点文件。译界只在本机内存中用于当前这一个链接，不保存副本、不上传、不修改原文件。原文件仍在你选择的位置，请在任务后自行删除。不要通过聊天、邮件或云盘传递该文件。

Python 通过一次性文件授权只读打开文件。授权绑定 Job.id 与 generation，使用一次即失效，取消后立即失效。路径不进入日志或 Settings。校验规则固定如下。

- 文件最大 10 MiB，最多 10000 条 cookie，UTF-8 解码，拒绝 NUL 和非法编码。接受 LF 或 CRLF，在内存中规范化。
- 首行必须为 `# Netscape HTTP Cookie File` 或 `# HTTP Cookie File`。识别 `#HttpOnly_` 行，其他注释忽略。
- 每条 cookie 必须是 7 个 TAB 分隔字段。校验 domain、include_subdomains、path、secure、expiry、name、value，expiry 为非负整数秒。name、value、domain、path 禁 CR/LF 控制字符，单字段最多 64 KiB。
- 非会话 cookie 的 expiry 已过期就丢弃。expiry=0 视为会话 cookie。域不在目标站点与固定认证域白名单内就丢弃。
- 过滤后为零条时返回 `VL_COOKIE_FILE_NO_MATCH`。格式失败返回 `VL_COOKIE_FILE_INVALID`，只报告行号与规则，不报告该行内容。
- 在内存创建 CookieJar 并注入 worker 的 `ydl.cookiejar`。不设置 `cookiefile`，不调用 jar.save，不把源路径传给 yt-dlp。任务收到的 Set-Cookie 也只留在内存。

产品不提供导出扩展的自动安装、cookie 导出教程执行器、浏览器降级或 ABE 关闭向导。可在本地帮助中说明只使用用户信任的本地导出工具，不嵌入第三方扩展下载链接。

### yt-dlp 参数集

以下 Python options 是实际集成入口。不得把参数交给 CLI 后再解析 stdout。`work_dir` 是上述 `media/` 的绝对路径，`validated_proxy` 默认为空字符串，`cancel_hook` 在每次回调中检查取消令牌并只发白名单进度。自定义 logger 只在内存归类错误，绝不转发原文。

```python
import re
from pathlib import Path
from yt_dlp import YoutubeDL

BASE_OPTIONS = {
	"noplaylist": True,                 # --no-playlist
	"extract_flat": False,
	"ignoreerrors": False,
	"retries": 2,
	"fragment_retries": 2,
	"extractor_retries": 1,
	"file_access_retries": 0,
	"retry_sleep_functions": {
		"http": lambda n: min(2 ** n, 8),
		"fragment": lambda n: min(2 ** n, 8),
		"extractor": lambda n: min(2 ** n, 8),
	},
	"ratelimit": 2 * 1024 * 1024,       # 2 MiB/s，--limit-rate 2M
	"sleep_interval_requests": 1,
	"sleep_interval": 1,
	"max_sleep_interval": 3,
	"socket_timeout": 20,
	"http_chunk_size": 5 * 1024 * 1024,
	"concurrent_fragment_downloads": 1,
	"continuedl": False,
	"nopart": False,
	"cachedir": False,
	"cookiefile": None,                # 永远不设置 --cookies FILE
	"writeinfojson": False,
	"writethumbnail": False,
	"writedescription": False,
	"getcomments": False,
	"verbose": False,
	"debug_printtraffic": False,
	"dump_intermediate_pages": False,
	"write_pages": False,
	"quiet": True,
	"no_warnings": True,
	"geo_bypass": False,
	"hls_prefer_native": True,
	"enable_file_urls": False,
	"allow_unplayable_formats": False,
}

# 使用经内存 cookie 适配的随包版本，而非系统 Python 中的原版。
options = {
	**BASE_OPTIONS,
	"proxy": validated_proxy,          # 默认 ""，不隐式读取环境代理
	"paths": {"home": str(work_dir), "temp": str(work_dir)},
	"outtmpl": {"default": str(Path(work_dir) / "source.%(ext)s")},
	"logger": redacting_logger,
	"progress_hooks": [cancel_hook],
}
if browser != "none":
	options["cookiesfrombrowser"] = (browser, None, None, None)

# 不让 extract_info 自动处理 playlist，先看原始 extractor 结果。
with YoutubeDL({**options, "skip_download": True,
                "writesubtitles": False, "writeautomaticsub": False}) as ydl:
	if imported_jar is not None:        # 文件模式；browser 必须为 "none"
		ydl.cookiejar = imported_jar
	current_url, ie_key = url, None
	for _ in range(8):
		info = ydl.extract_info(current_url, download=False,
		                        ie_key=ie_key, process=False)
		kind = info.get("_type", "video")
		if kind in ("playlist", "multi_video") or "entries" in info:
			raise NotSingleMedia()
		if kind in ("url", "url_transparent"):
			current_url, ie_key = info["url"], info.get("ie_key")
			continue                  # 每次网络访问仍经过公网目标检查
		if kind != "video":
			raise UnsupportedMedia()
		break
	else:
		raise UnsupportedMedia()       # 透明跳转超过 8 层，不继续解析
	assert_not_live_and_within_duration(info)
	jar = ydl.cookiejar               # 同一个 worker 内保留，不跨 IPC
```

`noplaylist` 不是单条保证。worker 遇到 `_type` 为 `playlist` 或 `multi_video`、出现 `entries`，或 `is_live`/`live_status` 表明直播仍进行时立即拒绝，不迭代 entries、不先取第一集。extractor 内部允许解析当前媒体的透明跳转，但最终只能有一个 video 对象。所有阶段复用同一个内存 CookieJar，不为字幕和音频各自重读登录态。

字幕语言与格式按下面的确定顺序选择，不能使用 `subtitleslangs=["all"]`。

1. 用户指定源语言时，允许集合为该 BCP47 tag 的精确匹配、同脚本地区变体、同基础语言。显式脚本不同不匹配，例如 `zh-Hans` 不匹配 `zh-Hant`。
2. `auto` 时优先 `info.language`，没有则用 `automatic_captions` 中 extractor 标记的原始音轨语言。仍无可靠语言时，有且仅有一个人工字幕语言就用它。多语言无原始标记时，面板列出语言，让用户选择后才继续，不随机取第一项。最长等待 10 分钟，未选择则清理凭据并返回 `VL_TIMEOUT`，不自行进入音频下载。
3. 在允许集合内先遍历 `subtitles`，再遍历 `automatic_captions`，每层按精确、变体、基础语言排序，最后以规范化 tag 字典序打破同级并列。自动字幕排除 `live_chat` 与 extractor 明确标记的翻译轨。无法证明是原始自动字幕时不用该轨。
4. 每个候选只选一个语言。格式优先 `json3`、`srv3`、`vtt`、`srt`、`ttml`。本票解析器必须支持全部五种，保留 json3 的词级 offset，不先转换 SRT。无支持格式、空文件、无非空 cue 或时间字段非法时尝试同级下一候选，候选耗尽后才进入音频。
5. `auto` 在语言无法确定且没有可用候选时，直接进入本地 ASR 自动识别。目标翻译语言从不用于下载平台机翻字幕。

```python
# choice.language 是已经选定的实际 tag，re.escape 防正则扩展匹配。
subtitle_options = {
	**options,
	"skip_download": True,
	"writesubtitles": choice.source == "manual",
	"writeautomaticsub": choice.source == "automatic",
	"subtitleslangs": [f"^{re.escape(choice.language)}$"],
	"subtitlesformat": "json3/srv3/vtt/srt/ttml",  # --sub-format
	"format": "bestaudio/best",
}
# 在同一 worker 内注入已有 jar，并对已经验证为单媒体的 info 调用 process_ie_result。
# 字幕只允许当前 choice；不能重新启用另一类字幕来让 yt-dlp 隐式决策。

# 只有字幕候选耗尽后才构造这组参数。
audio_options = {
	**options,
	"skip_download": False,
	"writesubtitles": False,
	"writeautomaticsub": False,
	"format": "bestaudio[abr<=160]/bestaudio",  # 只允许纯音频，不退到含视频的 best
	"max_filesize": 2 * 1024 * 1024 * 1024,
	"postprocessors": [],              # 下载完再由受控 FFmpeg 规范化
}
```

字幕请求使用 worker 已验证的 info 的副本，删除未选中的字幕语言与格式 URL，调用 `ydl.process_ie_result(info, download=True)`。每次构造新的 `YoutubeDL` 时先注入同一个 `cookiejar` 并移除 `cookiesfrombrowser`，避免重读。字幕候选最多按上述顺序逐个尝试，不下载所有语言。下载失败属于登录、地域、限流、版本错误时立即停止，不用 ASR 绕过同一个访问限制。

音频格式先取 `abr<=160` 的最佳纯音频，没有就取最佳纯音频。没有纯音频格式返回 `VL_NO_AUDIO_FORMAT`，不下载整个视频兜底。不运行外部下载器，不执行任意 extractor 插件或 PO token 生成器，不接收用户自定义 yt-dlp 参数。

限速、超时与代理的应用级约束如下。

| 项目 | 固定值与行为 |
|---|---|
| 任务并发 | 同时最多一个 video_link worker 运行。第二个视频 Job 进入 queued 并显示等待位置，不返回 `VL_BUSY`，也不创建第二个 worker |
| 重试 | HTTP 与 fragment 各最多重试 2 次，extractor 最多 1 次。等待 2、4 秒，上限 8 秒。401、403 登录墙、地域限制、ABE、权限拒绝不自动重试 |
| 429 | 中止当前阶段并返回 `VL_RATE_LIMITED`，展示 60 秒冷却。60 秒后用户手动重试，不无限等候或更换 IP |
| 连接 | 单次 socket 超时 20 秒 |
| 元数据 | `resolve_link` 总墙钟 90 秒，包括授权等待。超时返回 `VL_TIMEOUT`，用户关闭残留系统授权框后重试 |
| 字幕 | 每个候选 60 秒，总字幕获取 180 秒。到总时限返回 `VL_TIMEOUT`，不把网络超时解释为“无字幕” |
| 播放副本 | `probe_media` 下载期间不设总墙钟。连续 60 秒无字节增长终止下载。宿主等待 300 秒，每次收到同一任务、同一代、同一阶段的新增字节后重新计时。分离的音视频流累计字节。超时后宿主取消本次请求，等它结束再清理。取消无响应时停止该引擎，清理 `media/probe-<job_id>/` |
| 音频 | 下载墙钟最多 45 分钟，连续 60 秒无字节增长终止。不设字节上限；媒体时长最多 4 小时，超限返回 `VL_MEDIA_TOO_LARGE` |
| 代理 | 默认直连。仅使用用户在 Settings 显式配置的 HTTP、HTTPS 或 SOCKS5 代理，不读取系统或环境代理。含认证的代理配置留在 sidecar 本地凭据存储，不出 IPC、不进日志。代理变化后必须重新显式开始 Job，不用于自动绕过地域限制 |
| 空间 | 下载前必须有 512 MiB 空闲。进入音频路径时估计 `E_audio` 为已知 filesize，否则按 320 kbit/s × duration；duration 也未知时估计为 0，仅保留 512 MiB 底限。要求空闲 ≥ E_audio + duration×32000 + 512 MiB，未知 duration 用 4 小时。运行中每写入 8 MiB 检查空闲，低于 128 MiB 停止并返回磁盘不足 |

墙钟与停滞超时由 Python 主控监督，不仅依赖 yt-dlp socket 参数。用户取消与墙钟超时可终止整个视频 worker。429、权限与登录类异常由 sidecar 的锁定版本适配器识别后立即中断，不交给通用重试循环。未知异常返回 `VL_EXTRACTION_FAILED`，不猜测为登录问题。

### 错误分类与用户动作

原始异常只在 worker 内短暂分类，不能进入 stdout JSON、日志、持久化错误、崩溃包或通知。用户文案由 Rust 按 code 映射。日志最多保存 `job_id / stage / code / browser / yt_dlp_version`，不保存 URL、HTTP 头、cookie、文件路径、下载标题或 yt-dlp warning 原文。

| 错误码 | 识别依据与重试策略 | 用户可见文案 | 确定补救动作 |
|---|---|---|---|
| `VL_LOGIN_REQUIRED` | extractor 明确登录、会员或年龄授权错误。普通 403 不单独据此认定。无自动重试 | “该链接需要有效登录或观看权限。译界不会代你登录。” | “打开原网页”让用户确认本人可播放；用原网页 host 校验后的原 URL 打开系统浏览器。登录后完整退出所选浏览器，点“重新读取会话”。仍无权播放则改用有权使用的本地媒体或字幕 |
| `VL_REGION_RESTRICTED` | extractor `GeoRestrictedError`。无自动重试，禁 geo_bypass | “该内容在当前地区不可用。译界不会绕过地域限制。” | “返回导入本地文件”。不提供换区、代理绕过或重复请求按钮 |
| `VL_COOKIE_ABE` | Windows Chromium 被旧请求或导入恢复路径触发，或解密器报告 ABE/DPAPI 失败。默认入口本已禁用 | “Windows 的浏览器保护阻止读取 Chrome 或 Edge 登录态。关闭浏览器不能解决此问题。” | “选择 Firefox”或“一次性导入 cookies.txt”。不得提示关 ABE、改注册表、管理员重试或安装旧浏览器 |
| `VL_SAFARI_PERMISSION` | Safari 文件读取 `PermissionError/EPERM`。无自动重试 | “译界没有读取 Safari 会话的完全磁盘访问权限。” | “打开系统设置”跳转隐私与安全性中的完全磁盘访问，用户手动添加 Transly.app 后退出并重启应用；另提供“选择 Firefox”和一次性文件导入 |
| `VL_KEYCHAIN_DENIED` | `security` 返回授权取消或拒绝。无自动重试 | “钥匙串访问已取消，未读取浏览器登录态。” | “再次授权”仅在用户点击后重新发起单次系统授权；或选择 Firefox、匿名解析、一次性文件导入 |
| `VL_YTDLP_OUTDATED` | 锁定版本适配器匹配已知 extractor 版本不兼容/签名解析错误。普通网络失败不得归此类 | “内置解析器与该网站不兼容，请安装较新的译界版本后重试。” | 展示当前应用与 yt-dlp 版本，打开固定项目发布页；用户手动安装新包。已是最新包时选择本地媒体或字幕，不执行在线自更新 |
| `VL_DISK_FULL` | 空间预检失败、写入 ENOSPC 或 Windows 磁盘空间错误。无自动重试 | “临时磁盘空间不足，任务已停止并清理临时下载。” | 展示所需空间与可用空间，“打开临时目录所在磁盘”用于用户释放空间，再由用户重新开始 |
| `VL_COOKIE_SNAPSHOT_BUSY` | 非空 WAL、读取期间源库变化或快照不一致 | “浏览器会话仍在写入。请完整退出该浏览器后重新读取。” | “我已退出，重试”。不得自动杀浏览器。仍失败可选择一次性文件导入 |
| `VL_COOKIE_DATABASE_TOO_LARGE` | 源数据库超过 256 MiB | “浏览器会话数据库过大，不能安全读取。” | 选择一次性目标站点 cookies.txt 或匿名解析，不增大内存上限反复尝试 |
| `VL_COOKIE_FILE_INVALID` | 文件编码、首行、字段或数值无效 | “cookies.txt 格式无效。错误位于第 {line} 行。” | 重新选择可信工具生成的 Netscape 文件，不回显行内容、不替用户编辑原文件 |
| `VL_COOKIE_FILE_NO_MATCH` | 无目标站点有效 cookie | “文件中没有该站点可用的登录态，或登录态已过期。” | 登录目标站点后重新选择文件，或选择 Firefox |
| `VL_BROWSER_NOT_FOUND` / `VL_BROWSER_UNSUPPORTED` | 未找到允许的本机 profile，或矩阵禁用组合 | “所选浏览器不可读取，请选择受支持的会话来源。” | 选择已安装 Firefox、匿名解析或一次性文件导入 |
| `VL_NOT_SINGLE_MEDIA` | 输入多链接、合集、频道、多媒体集合或直播 | “这里只接受一个已结束的视频链接，不支持合集、频道或直播。” | 返回单链接输入框，保留非敏感的校验提示，不开始下载 |
| `VL_NO_AUDIO_FORMAT` | 链接路径无可用字幕且无纯音频格式 | “没有可用字幕或独立音频，无法继续转写。” | 导入本地视频、音频或字幕文件；不下载整个视频兜底 |
| `VL_NO_AUDIO_TRACK` | 本地文件无音频轨，且文本轨、图形轨、画面字幕都无有效 cue | “这个文件没有音轨，也没有识别到可用字幕。” | 导入带字幕的文件或现成 SRT；不把无音轨当成转写失败 |
| `VL_HARDSUB_REGION_INVALID` | 用户确认的区域无效、整段全黑、受保护内容或没有稳定文字 | “这一区域没有识别到字幕。” | 重新框选、收紧区域，或改用音频转写；不把空白结果写成完成 |
| `VL_MEDIA_TOO_LARGE` | 时长超过 4 小时 | “该媒体超过单条处理上限，请导入裁剪后的本地文件。” | 返回本地文件导入入口，不自动分集或分批 |
| `VL_RATE_LIMITED` | HTTP 429 或 extractor 明确限流 | “站点暂时限制请求，请至少等待 60 秒后再试。” | 冷却结束后启用手动“重试”，不轮换浏览器、账号或代理 |
| `VL_TIMEOUT` / `VL_NETWORK` | 上述阶段超时、DNS 或 TLS 错误 | “连接未完成，当前任务已停止。” | 检查网络和显式代理设置后手动重试，不切换云端或会话来源 |
| `VL_ASR_FAILED` | 本地 ASR 异常、模型缺失或 GPU 租约执行失败 | “本地转写未完成，没有发送到云端。” | 模型缺失则打开本地模型管理，其他情况选择本地 CPU ProviderProfile 后手动重试，或导入现成字幕 |
| `VL_CLEANUP_FAILED` | worker 已停止但临时文件仍无法删除 | “临时文件清理未完成，请关闭占用文件的程序后重试清理。” | “重试清理”；成功前不显示任务成功、不开始新视频任务 |
| `VL_EXTRACTION_FAILED` | 未识别的解析或字幕解析错误 | “此链接暂时无法解析，请使用本地媒体或字幕。” | 返回本地文件入口，可在新的 Job 中人工重试；不展示原始堆栈 |

## 流程

### 从一个视频到可翻译字幕

链接与本地文件共用同一条 Job 路径，先探测再分支。

1. 用户打开视频面板。链接输入框展示单条声明、会话来源和源语言；本地文件走原生 picker。两种输入都在开始前显示来源摘要。链接只在用户点击后授权当前这一个 Job，不监听剪贴板。
2. Rust 校验输入。链接校验单 URL、browser 枚举与输入授权；本地文件校验单个媒体与一次性 grant。两种输入都建立 Job 与私有临时目录。链接启动随包 Python 视频 worker，通过 JSON lines 传 URL 与浏览器名；本地文件只传受限只读路径。
3. `probe_media` 用 ffprobe 只读容器，记录时长、音轨、文本字幕轨与图形字幕轨。无音轨、无字幕轨、超时长分别成为后续分支依据，不先下载音频。链接的 `resolve_link` 在 worker 内读取指定会话或匿名解析；浏览器库非空 WAL、权限拒绝、登录墙、地域限制立即返回对应错误。
4. 文本轨优先。`select_subtitle` 按源语言与人工优先规则选择，`download_subtitle` 只下载选中轨，`parse_subtitle` 规范化为 SubtitleCue。自动字幕在结果页明确显示“自动字幕”。单轨内容无效可试下一个候选；访问权限与网络错误不得冒充字幕缺失。
5. 无文本轨时试图形轨。`extract_bitmap_subtitle` 用 ffmpeg 解出 PGS/VobSub/DVB 位图与 PTS，`ocr_bitmap_subtitle` 逐张识别并写 cue。位图损坏跳过该条并计数，不丢整轨。
6. 无文本或图形轨时，链接默认检查已下载画面底部 72% 到 98% 的区域。候选区域内必须出现至少两条不同的稳定对白，否则只用 ASR。用户可在视频结果页确认区域并新建识别任务。`sample_frames` 按 PTS 抽帧，对相似帧复用 OCR 结果。`ocr_hardsub` 将连续两帧确认的文字归并为 cue。
7. 无文本或图形轨时也尝试音频转写，供画面字幕合并或单独使用。链接 `download_audio` 只下载纯音频，空间预检通过后注册 `retention=job_temp` 的 Asset；本地文件 `extract_audio` 直接抽音轨。随后引擎从 PATH 探测 `ffprobe` 与 `ffmpeg`：两者都在就用 `-nostdin -vn -ac 1 -ar 16000 -c:a pcm_s16le` 生成临时 WAV，`parent_asset_id` 指向原音频；缺失任一二进制则停止该阶段，以 `DEPENDENCY_MISSING` 失败并点名缺失的二进制，附分平台安装指引（macOS `brew install ffmpeg`，Windows `winget install Gyan.FFmpeg`），不提供阶段重试，因为重试永远满足不了安装问题。不随包分发 FFmpeg：打包审计（`FFMPEG_NAMES`、`GPL_MARKERS`）把 FFmpeg/ffprobe 二进制、`libav*`/`libsw*` 与 GPL 许可证文件判为违规，许可证与发布体积都不允许。 签名媒体 URL 必须连同 extractor 给出的 `http_headers`（Referer、User-Agent 等）一起请求；裸取会被 CDN 403，不能把这种 403 归类为登录墙。
8. `transcribe` 把 WAV 的 Asset.id 交给本地 ASR 调度，先等待 GPU 单租约。网络下载不占 GPU 租约。ASR 完成并持久化 SubtitleCue 后释放租约。不把 WAV 通过 IPC 传输，不让 ASR 再拿浏览器 cookie。
9. 需要双路时 `merge_cues` 先判语言，再按 1 秒桶估计时间偏移，再做覆盖率诊断，最后按相似度规则合并。同一句取 OCR 文本加 ASR 时间，`source=both`；相似度低于 0.9 标待核对。不同句双行保留。模型不参与合并，不生成时间码。可选润色只改一条已定稿 cue 的译文，不改变条数、行数或时间码。
10. 合流后进入 `segment → screen_keywords → translate → reflow_subtitles → export → cleanup`。成功、失败、取消都进入 `cleanup`。关闭 worker 网络会话，销毁 CookieJar，结束 FFmpeg，删除所有 job_temp 字幕、音频、WAV 与空 profile 目录，清除文件授权。仅保留最终 Document、SubtitleCue、Translation、用户选择导出的结果与无凭据 HistoryEntry。

### 取消、崩溃与恢复

- Job.cancel 按 Job.id 与 generation 匹配，旧 generation 的事件不能改变新任务。取消令牌进入 yt-dlp hook、字幕解析循环、FFmpeg 管理与 ASR 队列。等待 GPU 时取消即从队列移除，不等待获得租约。
- 取消时不得继续翻译或导出。若已经存在完整持久化阶段产物，按通用 Job checkpoint 保留；半写内容不成为可用 SubtitleCue。清理完成后才显示 cancelled。
- worker 崩溃不会自动重抓链接。恢复同一 Job 时提升 generation；若已有有效 SubtitleCue 则从后续阶段继续。需要源音频但临时 Asset 已删除时回退 `select_subtitle`，要求用户重新提供原链接并显式授权会话。匹配输入指纹后重新解析，不从数据库恢复签名 URL 或 cookie。
- 应用退出先停止视频 worker 与 FFmpeg 子进程树，再删除 Job 临时根。强制退出来不及删除时由下一次启动清理。不存在后台下载、开机恢复登录态或无 UI 批量补跑。

### 合规边界落地

面板固定显示以下声明，不能藏进外部隐私政策。

> 仅处理你本人有权访问并允许下载或转换的单条内容。登录态只在本机用于本次解析，不代表网站授权下载。译界不绕过 DRM、付费墙或地域限制，不导出、不上传会话凭据，不处理合集或频道。个人使用也必须遵守来源网站条款及适用法律。

声明版本存入 Settings，但不收集到服务器。此工具为 private 个人自用，不提供账号、遥测、商店分发或服务器代下载。研究中“cookie 机制本身不违法”的概括不能作为产品法律保证；是否允许下载仍取决于授权、网站条款与适用法律。

技术限制同时落在 UI、Rust 命令与 Python worker，不能只靠声明。

- UI 只有一个 URL 输入框，没有多行粘贴、列表文件、批量拖拽、频道订阅、定时任务或 cookie 导出入口。
- Rust 命令只接受标量 URL 和固定 browser 枚举。没有 `urls[]`、任意 yt-dlp 参数、cookie 读取结果查询、cookie 保存、cookie 导出、HTTP 头查询 API。
- Python 设置 `noplaylist=True`，拒绝所有集合结果，不遍历 entries。同一时刻只有一个 video_link worker 运行；第二个 Job 排队并显示位置，不进入批量下载。
- 凭据只允许发往 Domain 匹配的来源站点及固定认证域。不存在 Transly 服务端地址、上传命令、云 cookie 同步、云代理或远程下载器。网络直连来源站点并不等于“无网络发送 cookie”；允许发送的是目标站点认证所必需的请求头，禁止发送给第三方分析或应用服务器。
- Settings、术语表、HistoryEntry 导出器不访问 worker 内存，不打包临时目录或文件授权。结果导出只支持字幕、翻译文本与用户结果，不包含 cookie、完整 info_dict 或签名媒体 URL。
- 不接入 DRM 解密、PO token 生成服务、浏览器进程注入、ABE 绕过与关闭浏览器安全保护的指引。遇到技术访问限制停下，保留本地文件路径作为合法可用的替代入口。

## 验收

以下为实施票的 pass/fail 断言，不代表本设计阶段已完成运行验证。

| 场景 | Pass 条件 |
|---|---|
| 八格支持矩阵 | 两端四浏览器的 UI 状态与本票一致。Windows Chrome、Edge、Safari 不能发起直接 cookie 读取。Firefox 缺失时不会自动选系统默认浏览器 |
| 授权拒绝 | 打包后的 macOS App 中拒绝 Keychain 或 Safari FDA，显示指定文案与补救动作。没有 cookie 出现在 Rust、WebView、stderr 持久日志中，没有静默换浏览器 |
| Cookie 磁盘审计 | 用包含唯一 canary 值的 Firefox、Chromium、Safari 测试会话运行成功、失败、取消与崩溃路径。对应用临时根、应用数据目录、日志与导出文件做内容扫描，canary 命中为零。文件访问跟踪显示没有复制 Cookie DB、Local State、cookie 文件或生成凭据 dump |
| WAL 安全读取 | 非空 WAL 返回 `VL_COOKIE_SNAPSHOT_BUSY`，完整退出浏览器后重试可读。不存在忽略 WAL、写源库、checkpoint 或磁盘 copy 的 fallback。源文件 stat 变化必须拒绝该快照 |
| 手动导入 | 有效 Netscape 文件只在当前 Job 生效，源文件哈希与修改时间不变，应用无新 cookie 副本。取消或完成后授权失效。另一 Job 不能复用 grant_id |
| 导入校验 | 错误首行、超 10 MiB、超 10000 条、非法字段、NUL、过期或非目标域分别被拒绝或过滤。错误只含行号，不含 canary。LF 与 CRLF 文件均能在两端使用 |
| 字幕优先 | 同一允许源语言有人工与自动轨时只下载人工字幕且不下载音频。人工轨全无有效 cue 时尝试自动轨。源语言不匹配时不下载目标语言机翻轨 |
| 字幕格式 | json3、srv3、vtt、srt、ttml 各有一个固定 fixture，均生成合法 SubtitleCue。json3 词级 offset 保留。无效时间字段不能传入翻译阶段 |
| 单条限制 | 多 URL、频道、列表、entries、多媒体合集、直播都在媒体下载前失败。video+list query 只处理该 video。连续提交第二个任务进入 queued 并显示位置，不返回 `VL_BUSY`，没有第二个下载 worker |
| 来源顺序 | 同一文件同时有文本轨、图形轨、画面文字与音轨时，文本轨命中后不下载音频、不跑 OCR。无文本轨才试图形轨，无图形轨才试画面，三者都无有效 cue 才转写音频。每个阶段记录实际来源 |
| 图形字幕 | PGS/VobSub/DVB 位图 fixture 逐张识别并写 PTS；损坏位图只跳过该条并计数，不丢整轨 |
| 画面字幕 | 本地视频使用用户确认区域，链接可自动检测。每秒采样 2 帧，32×8 哈希距离 ≤3 复用识别结果，连续 2 帧确认后归并 cue。 |
| 无音轨 | 本地文件无音轨但有文本/图形/画面字幕时继续；三者都无有效 cue 返回 `VL_NO_AUDIO_TRACK`。链接无纯音频格式返回 `VL_NO_AUDIO_FORMAT` |
| 双路合并 | 语言不同不合并文本；偏移超过 1 秒时以画面为基准对齐 ASR 并记警告；覆盖率诊断按 80% / 10% 判定同台词、互补或不同语言。同一句相似度 ≥0.6 合一条，<0.6 双行保留，0.6–0.9 标待核对。模型调用数为零，时间码不由模型生成 |
| 润色 | 可选润色只改一条已定稿 cue 的译文，条数、行数、时间码不变；失败只重试该条或还原原译，不触发整片合并 |
| 下载参数 | 集成测试捕获的 YoutubeDL options 与本票参数集一致。只选一个字幕语言，音频无 `best` 视频 fallback，限速 2 MiB/s，fragment 并发为 1。未知 kwargs、用户配置文件和外部插件不能覆盖它们 |
| 网络限制 | DNS 指向 loopback、跳转到私网、媒体 URL 指向本机服务均被阻止；TUN fake-IP 哨兵（`198.18.0.0/15`）整组应答放行给本地代理，真实解析与内网目标的处理由代理路由决定（不保证拒绝）。默认直连且不读取环境代理。429 中止并冷却，不轮换 IP、账号或 browser |
| 无字幕 ASR | 链接无候选字幕时产生 job_temp 音频 Asset 与 16 kHz 单声道 WAV；本地文件无文本/图形/画面 cue 时抽音轨生成同一 WAV。两者都等待 GPU 租约后本地转写。ASR 失败不发送任何云端请求 |
| 慢速播放下载 | 模拟持续下载超过 45 分钟，仍能完成播放副本。重复报告同一字节数不能延长宿主等待。超时后不残留本次下载，下一代可再次提交到引擎 |
| 缺少 ASR 模型 | 无字幕直链在 `vad` 缺少模型时保留临时音频和输入引用。获准安装成功后，同一代只重试失败阶段，不重复探测或下载，完成后再清理 |
| 空间和超时 | 预留空间不足不开始下载。中途 ENOSPC、20 秒 socket 超时、90 秒解析上限、音频停滞均显示对应错误，结束 worker 并清理目录，不把网络错误认定为无字幕 |
| 取消与退出 | 下载、FFmpeg、等待 GPU、ASR 四阶段各取消一次。2 秒宽限后没有遗留 worker/FFmpeg，GPU 租约释放，临时 Asset 文件删除后才发 cancelled。清理失败显示 `VL_CLEANUP_FAILED` 而不是成功 |
| 恢复隔离 | 新 generation 拒绝旧事件，重试不恢复 cookie 或签名 URL。需要重下载时必须重新输入匹配链接并显式授权。Settings 与 History 导入导出均不含凭据与源文件路径 |
| 错误动作 | 登录墙、地域限制、ABE、Safari FDA、版本不兼容、磁盘不足各注入一次，错误 code、文案、按钮与本票表格一一对应。无错误路径向用户展示原始 yt-dlp warning 或栈 |
| 发布适配 | macOS 打包 App 与 Windows NSIS 安装产物各运行以上相关验收；仅开发终端通过不算通过。更换 yt-dlp 版本后必须重跑 cookie 内存适配与错误分类用例 |

## 待拍板

无。

## 证据与假设

- [已定] Tauri 2 + Python sidecar、macOS 与 Windows、private 个人自用、无自动更新、无账号与遥测、GPU 单租约、ASR 仅本地兜底均来自本轮固定决策。`research/07-desktop-shell.md` §2 提供打包和 JSON lines IPC 依据，其公证、商店与自动恢复建议不覆盖本轮已定范围。
- [已定] `research/10-browser-cookies.md` §二、§3.1、§3.3、§3.4、§4.1 提供浏览器路径、加密、FDA 与 profile 选择规则。§3.2 提供 Windows Chrome 127+ ABE 依据；Edge 同 ABE 结论在研究中标为推断，因此本票将其定义为产品禁用策略，不伪称所有 Edge 安装已实测失败。
- [已定] `research/10-browser-cookies.md` §4.2 明确 yt-dlp 复制 SQLite 原库。另读取本机 Homebrew yt-dlp `2026.3.17_1` 的 `cookies.py` §`_open_database_copy`，其中 `shutil.copy(database_path, temporary.sqlite)` 与 `sqlite3.connect(database_copy_path)` 构成直接源码证据；`YoutubeDL.py` §`save_cookies` 表明设置 `cookiefile` 会写回。没有运行登录态提取或下载测试。
- [推断] 内存 SQLite 适配与非空 WAL 拒绝策略，是满足严格不新增 cookie 落盘约束的设计，不是上游默认能力。收紧研究 §4.4 的“无需关浏览器”：无 WAL 时可读，活跃 WAL 时必须用户退出浏览器。SQLite `deserialize`、私有目录、取消与补丁均是必须实现的能力，不能用未适配上游替代。
- [推断] 一次性内存导入覆盖 `research/10-browser-cookies.md` §6.3 的应用目录持久 cookies.txt 建议。Jev 的该策略决策为 `memory_only`，confidence=0.998；默认浏览器决策为 `firefox`，confidence=0.970；严格内存快照策略为 `memory_snapshot`，confidence=0.998。Jev 只裁定取舍，不证明技术实现正确。
- [已定] `research/06-asr-subtitles.md` §6.1 给出字幕选项与 json3 时间信息，§6.2 给出请求休眠、限速、重试与 cookie 泄露风险。§6.3、`research/10-browser-cookies.md` §七与§八支持单条、本地、不上传、不批量的产品限制，不能替代对具体内容使用授权的判断。
- [已定] 链接复用播放画面，与本地视频共用识别和双路合并规则。合并是纯规则，模型不参与时间码。
- [推断] 抽帧 2–3 帧/秒、区域哈希距离 ≤3、连续 2 帧确认、相似度 0.6 与待核对 0.9 是工程初值。24 分钟片约 600–1200 次 OCR、1.5–4 分钟 CPU 是推算，不是实测。
- [推断] 20 秒 socket、90 秒解析、45 分钟音频、2 MiB/s 和 4 小时是确定的资源边界，不是吞吐测试结论。下载不设字节上限，磁盘余量、墙钟与停滞超时是真正的约束。首次实现可据本票直接编码；改变边界需改本文与验收，不在运行时猜测。
- [待测] `research/10-browser-cookies.md` §九列出的打包后 Keychain 归属、Safari FDA、Windows Firefox、ABE 失败识别与多 profile/WAL 行为均需两端真机验证。尤其 `security` helper 的系统提示归属以打包产物为准，不承诺固定弹窗文字。用户可单次允许，不要求永久钥匙串授权。
- [待测] 锁定 yt-dlp 版本的原始音轨语言标记、自动翻译字幕排除、五种字幕解析、2 秒取消清理与 Windows DACL/文件占用行为需要按本票验收。网站变更只会导致明确失败与手动安装新版，不开启不受控的自动更新或 cookie 导出。

## 新实体提议

无。浏览器枚举、SubtitleChoice、MediaInfo、文件授权与错误码都是适配层临时值，不新增领域实体或持久化表。
