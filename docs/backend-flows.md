# Transly 后端流程

本文件把六条翻译管线与字幕条会话画成可逐段核对的调用图。模块边界和许可证见 [技术方案](tech-proposal.md)，实体与状态机见 [数据模型](design/15-data-model.md)，平台权限与进程见 [桌面集成](design/20-desktop-integration.md)。图只表示调用方向与数据所有权，不新增实体、Stage 或入口。

同一批图已导出为独立 SVG，便于不渲染 Mermaid 的编辑器查看：`ui/evidence/diagrams/01-system-architecture.svg` 到 `08-subtitle-bar-session.svg`。

## 1. 系统架构

```mermaid
flowchart TD
	W["WebView 启动器 / 文档 / 检查器"] -->|"受限 command 与分页"| A["Rust app 组装与调度"]
	A --> C["core 领域 / Stage 图 / cue 匹配"]
	A -->|"权限与文件授权"| N["capture 原生输入"]
	A -->|"短事务与原子提交"| S["store"]
	S --> D[("SQLite WAL")]
	S --> F[("Asset 文件")]
	A --> R["runtime 进程与资源"]
	R -->|"stdio JSONL 控制"| E["Python engine"]
	R -->|"录制音频 / 字幕条帧"| E
	R -->|"本机 HTTP 与 SSE"| L["llama-server 单进程"]
	E -->|"单元结果"| A
	L -->|"译文与用量"| A
	A -->|"摘要与有界事件"| W
	E --> P1["subtitle / asr / ocr / image / pdf / web"]
	E --> P2["video / hardsub / subtitle 归并"]
```

| 运行方 | 拥有的状态 | 不拥有 |
|---|---|---|
| Rust app | 数据根锁、canonical Job、数据库写线程、文件授权、捕获设备、运行时句柄、GPU 租约、模型安装记录、OS secret store | 不在 WebView 暴露 shell、socket、任意文件读写或原始日志 |
| Python engine | OCR、ASR、PDF、网页、视频解析、图像处理的模型 session 与临时计算；录制音频写入 `job_temp` | 不写 SQLite，不选全局资源，不启动 llama，不下载模型，不接触云 API key |
| llama-server | 当前单模型权重、KV、单 slot 推理与 SSE | 不拥有 Document、Job、模型目录或重试决策 |
| WebView | 视图状态与当前订阅游标 | 不保存 canonical Job，不持凭据、原始 URL、绝对路径或 llama 地址 |

失败边界统一为：Python 返回带 `job_id/generation/unit_key` 的单元结果，Rust 在提交事务内再验状态、generation 与 `cancel_requested`；未提交结果丢弃。进程崩溃使受影响 Job 变为 `interrupted`，显式 resume 才重放。

## 2. 字幕 `subtitle`

```mermaid
flowchart LR
	S1["ingest"] --> S2["parse_subtitle"] --> S3["segment"]
	S3 --> S4["screen_keywords"] --> S5["translate"]
	S5 --> S6["reflow_subtitles"] --> S7["export"] --> S8["cleanup"]
```

**数据所有权。** 源 SRT 先成为 persistent `Asset`，再建 `Document(kind=subtitle)` 与 queued `Job`。`parse_subtitle` 产出合法 `SubtitleCue`；`segment` 产出 `Segment` 与 `TextBlock`；`translate` 写不可变 `Translation`；`reflow_subtitles` 按选中版本重建目标 cue；`export` 原子写 srt/ass/vtt 或 `DocumentExport`。

**失败与取消。** 编码、格式或时间码非法时保留源文件并定位条目，不伪造空字幕；缺模型进入 `waiting_input`；QA 不过返回 `SUBTITLE_QA_FAILED`，保留可编辑译文；取消保留已提交 cue 与 Translation，未提交输出删除。

## 3. 音频 `audio`

```mermaid
flowchart LR
	A1["ingest"] --> A2["vad"] --> A3["transcribe"] --> A4["segment"]
	A4 --> A5["screen_keywords"] --> A6["translate"]
	A6 --> A7["reflow_subtitles"] --> A8["export"] --> A9["cleanup"]
```

**数据所有权。** 文件先复制为 persistent `Asset`；VAD 与 ASR 按源音频绝对毫秒和稳定 locator 提交 chunk，checkpoint 记录 `committed_until_ms` 与 `overlap_ms`；`segment` 之后与字幕管线共用翻译和导出。

**失败与取消。** 空文件、无音轨、加密或损坏媒体在转写前拒绝；静音不造句；缺模型等待；ASR OOM 只按 #16 的有界链做一次 GPU→CPU；断点从已提交边界加 overlap 重读，不重复台词；取消保留已提交转录。

## 4. 网页 `web_link`

```mermaid
flowchart TD
	W1["resolve_link"] --> W2["extract_web"] --> W3["fetch_images"] --> W4["segment"]
	W4 --> W5["screen_keywords"] --> W6["translate"] --> W7["export"] --> W8["cleanup"]
	W3 -.->|"正文图片子任务"| I1["detect_text"] --> I2["ocr"] --> I4["segment"]
	I4 --> I5["screen_keywords"] --> I6["translate"] --> I7["repair_image"] --> I8["typeset"]
```

**数据所有权。** 只提交清洗后的正文结构与无 query 来源；正文图片成为 `Asset`，DOM provenance、图位置与稳定顺序写 `TextBlock`。图片子任务仍属于同一 `Document` 与 `Job`。

**失败与取消。** 逐跳校验公网目标；登录墙、付费墙、反爬或动态渲染失败返回明确提取错误，并给粘贴正文、截图翻译、导入 PDF 三个入口；图片失败记 `ASSET_MISSING`，正文继续；OCR 低置信保留原图与警告，不用 VLM 伪造坐标；取消保留已提交正文与图片单元。

## 5. 语音录制 `speech`

```mermaid
flowchart LR
	R1["capture_audio（录制到 job_temp WAV）"] --> R2["ingest"] --> R3["vad"]
	R3 --> R4["transcribe"] --> R5["segment"]
	R5 --> R6["screen_keywords"] --> R7["translate"]
	R7 --> R8["reflow_subtitles"] --> R9["export"] --> R10["cleanup"]
	R9 -.->|"显式保存录音"| K["retain_recording：job_temp → persistent"]
```

**数据所有权。** 录制中只有临时 WAV 与 `capture_id`，不建 Document、Job 或 Segment。停止后登记 `job_temp` 音频 `Asset` 并入队；ASR 提交完整 chunk；`Segment`、`Translation` 与 `SubtitleCue` 是唯一结果。未调用 `retain_recording` 的音频在 cleanup 删除。

**失败与取消。** 权限拒绝、设备丢失或空间不足立即停止并保留已写部分；系统声音失败不自动切麦克风；4 小时或 2 GiB 上限在开始前拒绝；停止前不启动推理，也没有 partial 事件；取消保留已提交文本，音频按保存状态删除。

## 6. 截图与图像 `capture`

```mermaid
flowchart TD
	C1["capture_input"] --> C2{"输入类型"}
	C2 -->|"选中文本 / 剪贴板"| C3["segment"]
	C2 -->|"截图 / PNG / JPEG / WebP"| C4["detect_text"] --> C5["ocr"] --> C3
	C3 --> C6["screen_keywords"] --> C7["translate"]
	C7 --> C8["repair_image"] --> C9["typeset"] --> C10["export"] --> C11["cleanup"]
	PDF["PDF 文件"] --> P1["ingest"] --> P2["render_pages"] --> C4
```

**数据所有权。** 成功捕获才建立源 `Asset`、`Document` 与 `Job`；`Esc` 不建空 Document。`detect_text` 与 `ocr` 写 `TextBlock` 坐标、`writing_mode` 与阅读顺序；`repair_image` 写 mask 与 clean plate；`typeset` 写回填图或 PDF；`export` 写 png/webp/pdf 或 `DocumentExport`。

**失败与取消。** 密码框、高权限窗口与安全桌面不读取；剪贴板被用户更新后不覆盖；低置信保留原图与警告；LaMa 不可用进入等待，不用缩图冒充成功；PDF 溢出标出页与块，不裁字；取消保留已提交页与译文，未提交输出删除。

## 7. 视频 `video_link`

```mermaid
flowchart TD
	V1["probe_media"] --> V2{"来源"}
	V2 -->|"文本轨"| T1["select_subtitle"] --> T2["download_subtitle"] --> T3["parse_subtitle"]
	V2 -->|"图形轨"| B1["extract_bitmap_subtitle"] --> B2["ocr_bitmap_subtitle"]
	V2 -->|"画面字幕（仅本地）"| H1["detect_region"] --> H2["sample_frames"] --> H3["ocr_hardsub"]
	V2 -->|"都无有效 cue"| A1["download_audio（链接）/ extract_audio（本地）"] --> A2["vad"] --> A3["transcribe"]
	T3 --> M1["merge_cues"]
	B2 --> M1
	H3 --> M1
	A3 --> M1
	M1 --> F1["segment"] --> F2["screen_keywords"] --> F3["translate"]
	F3 --> F4["polish_translation（可选）"] --> F5["reflow_subtitles"] --> F6["export"] --> F7["cleanup"]
```

**数据所有权。** 两种输入进同一 Job 队列。链接只保留内存 cookie 与签名地址，只下载字幕或音频；本地文件走一次性 grant，不读浏览器会话。图形轨与画面字幕写 `SubtitleCue`，`source` 取 `srt`、`manual`、`automatic`、`bitmap`、`hardsub`、`asr` 或 `both`。`merge_cues` 是 core 纯函数，模型只拿到 `{id,text}` 并返回 `{id,译文}`；时间码与条数留在程序。帧只在内存，单帧 ≤256 KiB、在途 ≤2；SRT 是产物。`polish_translation` 默认关闭，只改单条译文。

**失败与取消。** 多 URL、频道、列表、直播在下载前失败；第二任务排队并显示位置，不返回 `VL_BUSY`；登录、地域、ABE、Keychain、Safari FDA 只给对应补救，不自动换浏览器或上云；区域无效、全黑或受保护内容停止；双路歧义按“都保留、双行”；清理未完成显示 `VL_CLEANUP_FAILED`，不报成功；取消释放 worker、FFmpeg、GPU 租约与临时媒体。

## 8. 字幕条会话

```mermaid
flowchart TD
	Q1["选择 SRT：Document 或一次性导入"] --> Q2["bar_session.start：内存 cue 表"]
	Q2 --> Q3["单调时钟播放"]
	Q3 --> Q4{"用户开启画面校准?"}
	Q4 -->|"否"| Q5["按当前时间显示 cue"]
	Q4 -->|"是"| Q6["请求屏幕权限并框选区域"]
	Q6 --> Q7["低频区域 OCR"]
	Q7 --> Q8["core 模糊匹配与时钟校准"]
	Q8 --> Q9["显示当前 cue / 标仅按时间 / 标字幕可能不对应"]
	Q9 --> Q10["bar_session.stop：释放识别会话与订阅"]
```

**数据所有权。** 只有 `bar_session_id`、内存 cue 表、可选区域坐标与单调时钟。没有 job_id、Stage、Document 或 SQLite 写入。导入的 SRT 只解析进内存，不复制文件、不记路径；要翻译它先走 F1 生成结果再挂载。

**失败与取消。** 只播放时不请求屏幕或辅助功能权限；开启校准后被拒绝只停止校准，播放继续；连续 10 秒无命中标“仅按时间”；画面有字连续两条对不上标“字幕可能不对应”；停止后释放识别会话与订阅，关闭主窗不留下不可退出的浮层。
