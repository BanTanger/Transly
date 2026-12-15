# 统一数据模型与管线契约
采用单机单库，以 Document 保存内容、Segment 保存翻译单元、TextBlock 保存源布局、Translation 保存不可变译文版本，Job 负责可恢复执行。语音入口先录制到临时音频，停止后作为普通 Job 排队转写；首版没有实时 partial 会话。

## 决策

本文是 #15 的实现契约，不是已实现代码。建模范围为单一翻译上下文的 tactical increment。固定实体名不变。字段、状态与 API 是本票的设计结论。

| 决策点 | 结论 | 理由 | 证据（research 文件 + §节） |
|---|---|---|---|
| 顶层容器 | 不引入 Project 或 Workspace。一个应用私有数据根，一个 SQLite 库 | 个人单机无账号，没有容器权限、团队或多库切换需求。代价是未来隔离多个库时要增加库选择和引用迁移，不能假装已有隔离 | `00-synthesis.md` §3、§4、§8；任务已定个人自用 |
| 内容所有权 | Document 为内容根。Segment 是句子或漫画气泡，TextBlock 是该单元的源布局片段 | 句子能跨 PDF 页，气泡能有多个竖排文字片段，不能把翻译单元等同于检测框 | `03-ocr.md` §2、§3.3；`05-pdf.md` §4、§6；`12-translation-quality.md` §一、§二 |
| Translation 归属 | 直接引用 Segment，不直接引用 TextBlock；同一 Segment 和目标语言保留多个版本 | 原文布局不随重翻译而复制。回填通过 Segment 的 TextBlock 定位，字幕通过范围映射定位 | `00-synthesis.md` §4；`06-asr-subtitles.md` §7.3 |
| 坐标 | 统一为正向页面或图片的左上角原点、0–1 归一化 bbox 和 polygon | 消除 PDF 点、截图像素、OCR crop 坐标差异，显示缩放不改业务数据 | `03-ocr.md` §2；`05-pdf.md` §4–§6 |
| 阅读顺序 | 显式保存 ordinal、容器路径与 writing_mode。漫画默认面板右到左，再气泡顺序 | bbox 的 x 值不等于整页阅读顺序；人工排序必须能覆盖检测结果 | `03-ocr.md` §3.3；`04-image-pipeline.md` §2、§4 |
| 关键词拦截 | Segment.flags 保存命中事实，Document.flags 只保存摘要，Job.warnings 保存本次处理结果 | 内容标记不能只活在某次 Job。命中不调用模型、不擦除原字，不引入敏感模式或绕过开关 | `00-synthesis.md` §8；任务已定最小关键词拦截 |
| 恢复 | Job 的输入快照、幂等键、generation 与分单元 checkpoint 一起决定是否续跑 | 进程重启不能凭百分比推断已完成内容，也不能接收旧进程迟到的译文 | `00-synthesis.md` §3、§4；`13-runtime.md` §2.1、§2.2 |
| 本地与云 | 每次 Job 固定一个 ProviderProfile 快照。默认本地；云必须显式启用且选中 | 本地失败只显示原文和错误，不自动切云。API key 只存 OS 凭据引用 | `00-synthesis.md` §4；`02-cloud-byok.md` §2.2 |
| 存储与边界 | Rust 是 SQLite 唯一写入者，Python 只返回带 generation 的结果；WebView 只收摘要或分页 | 防止多进程竞争写库与跨窗口重复执行，避免在事件中传整本内容 | `07-desktop-shell.md` §1.1、§2；`13-runtime.md` §2.1 |
| 语音录制 | 录制先写 `job_temp` 音频，停止后才建立普通 Job；未显式保存的录音随任务清理，不另建内存 Job | 没有一条显示链路需要在说话时出结果；录制不产生 partial，转写与翻译复用批量管线 | `00-synthesis.md` §3、§4；`06-asr-subtitles.md` §4、§5；`19-realtime-viability.md` §7 |

## 契约

### 2.1 关系、术语与一致性边界

```mermaid
erDiagram
	Document ||--o{ Segment : contains
	Document ||--o{ Asset : owns
	Document ||--o{ SubtitleCue : has
	Document ||--o{ Job : processes
	Document o|--o{ HistoryEntry : referenced_by
	Segment ||--o{ TextBlock : locates
	Segment ||--o{ Translation : versions
	Segment ||--o{ SubtitleCueSegment : mapped_by
	SubtitleCue ||--o{ SubtitleCueSegment : maps
	Translation o|--o{ SubtitleCueSegment : renders
	Asset o|--o{ TextBlock : coordinate_space
	Asset o|--o{ Asset : derived_from
	ProviderProfile o|--o{ Translation : produces
	ProviderProfile o|--o{ Job : executes
	Asset o|--o{ ProviderProfile : local_model
	Settings o|--o| ProviderProfile : default_selection
	Job o|--o{ Asset : creates
```

`SubtitleCueSegment` 只是 SubtitleCue 与 Segment 的有序关联表，不新增领域实体。Settings、GlossaryTerm、ProviderProfile 是全库配置，不挂 Document。Job 可在输入尚未形成 Document 时没有 document_id，归一化输入提交时再绑定。模型下载使用 #16 的技术任务与 models://progress，不塞入六类 Pipeline，也不创建内容 Document。

- Document 保护来源、结构 revision、内容标记和顺序。一个结构提交可同时写 Segment、TextBlock 和源 SubtitleCue。
- Segment 是翻译输入的稳定身份。普通正文按句成段，漫画按气泡成段，网页 image 与 code 可作为不翻译的结构 Segment。
- TextBlock 是源文本在某个页面、图片或网页结构块中的片段。一个 Segment 可有多个 TextBlock，一个 TextBlock 只归一个 Segment。跨句的原始段落由相同 `container_path` 关联，不复制成新业务实体。
- Translation 是一次成功译文的内容快照。内容字段只插入、不覆盖。选择哪个版本可修改，不修改版本正文。
- SubtitleCue 是显示或导出的时间轴单元，不是翻译单元。一个源 cue 可跨多个句子，一个句子可生成多个目标 cue。
- Job 是执行状态，不是内容状态。任务失败不删除先前成功版本，任务重试不生成第二份 Document。
- HistoryEntry 是用户保存或普通持久化任务完成时生成的文本快照。Document 删除后 HistoryEntry 仍能独立阅读。

### 2.2 公共值类型与字段规则

以下为语言无关 schema。`?` 表示 JSON 必须给出字段但可为 null，`[]` 允许空数组。DDL 的 `_json` 后缀只存在于 SQL 列名，JSON 载荷去掉后缀。

```text
Id = UUIDv7 lowercase string                         # 持久化实体
Time = RFC3339 UTC string，毫秒精度
Lang = BCP47 string                                  # 未识别源语言用 und，目标不允许 und
Hash = "sha256:" + 64 lowercase hex
Quality = fast | standard | refined
Pipeline = subtitle | audio | web_link | speech | capture | video_link
DocumentKind = subtitle | audio | web | speech | text | image | comic | pdf | video
Point = [x: number, y: number]                       # 两值均在 [0,1]
BBox = {x0:number,y0:number,x1:number,y1:number}       # 0<=x0<x1<=1，0<=y0<y1<=1
Range = {start:int,end:int}                          # Unicode scalar 索引，[start,end)
WritingMode = horizontal_ltr | horizontal_rtl | vertical_rl | vertical_lr

DocumentFlags = {
	keyword_blocked: bool, blocked_count: int>=0, keyword_rules_version: string
}
SegmentFlags = {
	keyword_blocked: bool, matched_rule_ids: [string], keyword_rules_version: string,
	needs_review: bool
}
Warning = {
	code: KEYWORD_BLOCKED | SOURCE_FALLBACK | OCR_LOW_CONFIDENCE | ASSET_MISSING |
	      ALIGNMENT_FALLBACK | SUBTITLE_QA_FAILED | CLEANUP_FAILED,
	stage: Stage, segment_ids:[Id], asset_ids:[Id], message_key:string
}                                                   # 不含原文、cookie、key、完整 URL
Progress = {completed:int>=0,total:int>=0|null,unit:segment|page|byte|millisecond|step}
```

所有 JSON 字段使用 snake_case。字符串以 UTF-8 存储。源文本保留换行和标点，不做 NFKC 覆盖。关键词匹配另用 NFKC、casefold 副本；匹配结果用 rule_id，不把副本写回原文。所有字符范围按 Unicode scalar 计数，不能用 JavaScript UTF-16 offset 直接传入。

`Document.revision` 仅在源文、结构、阅读顺序改变时递增。选择译文版本不改变分页 revision。`Segment.source_revision` 在该句源文或其身份映射改变时递增。两个 revision 均从 1 开始。

### 2.3 字段级持久化 schema

以下 DDL 是 schema v1 草案。SQLite 版本固定为支持 STRICT 与 JSON 函数的打包版本。DDL 定义所有实体字段。JSON 列的内部结构在本节后续小节定义，应用入口必须按相同 schema 校验，不能把任意字典写入 JSON 列。

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA synchronous = FULL;
PRAGMA busy_timeout = 5000;

CREATE TABLE document (
	id TEXT PRIMARY KEY,
	kind TEXT NOT NULL CHECK(kind IN ('subtitle','audio','web','speech','text','image','comic','pdf','video')),
	title TEXT NOT NULL,
	source_lang TEXT NOT NULL,
	target_lang TEXT NOT NULL,
	source_ref_json TEXT NOT NULL CHECK(json_valid(source_ref_json)),
	source_fingerprint TEXT NOT NULL,
	revision INTEGER NOT NULL DEFAULT 1 CHECK(revision >= 1),
	flags_json TEXT NOT NULL CHECK(json_valid(flags_json)),
	metadata_json TEXT NOT NULL CHECK(json_valid(metadata_json)),
	created_at TEXT NOT NULL,
	updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE asset (
	id TEXT PRIMARY KEY,
	document_id TEXT REFERENCES document(id) ON DELETE CASCADE,
	job_id TEXT REFERENCES job(id) ON DELETE SET NULL,
	parent_asset_id TEXT REFERENCES asset(id) ON DELETE SET NULL,
	kind TEXT NOT NULL CHECK(kind IN ('source','page','image','audio','subtitle','mask','clean_plate','text_layer','rendered','export','model')),
	retention TEXT NOT NULL CHECK(retention IN ('persistent','job_temp')),
	relative_path TEXT NOT NULL UNIQUE,
	sha256 TEXT,
	mime_type TEXT NOT NULL,
	byte_size INTEGER NOT NULL CHECK(byte_size >= 0),
	page_index INTEGER CHECK(page_index >= 0),
	width_px INTEGER CHECK(width_px > 0),
	height_px INTEGER CHECK(height_px > 0),
	duration_ms INTEGER CHECK(duration_ms >= 0),
	metadata_json TEXT NOT NULL CHECK(json_valid(metadata_json)),
	created_at TEXT NOT NULL,
	CHECK((width_px IS NULL) = (height_px IS NULL)),
	CHECK(retention <> 'persistent' OR sha256 IS NOT NULL),
	CHECK(kind <> 'model' OR (document_id IS NULL AND retention = 'persistent'))
) STRICT;

CREATE TABLE provider_profile (
	id TEXT PRIMARY KEY,
	name TEXT NOT NULL,
	kind TEXT NOT NULL CHECK(kind IN ('local','cloud')),
	revision INTEGER NOT NULL CHECK(revision >= 1),
	enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
	protocol TEXT NOT NULL CHECK(protocol IN ('llama-server','openai-chat','openai-responses','anthropic-messages','gemini-native','google-translate','azure-translator','google-web','microsoft-edge')),
	base_url TEXT,
	api_key_ref TEXT,
	auth_style TEXT NOT NULL CHECK(auth_style IN ('none','bearer','x-api-key','query-key')),
	model_ref TEXT REFERENCES asset(id) ON DELETE RESTRICT,
	models_json TEXT NOT NULL CHECK(json_valid(models_json)),
	capabilities_json TEXT NOT NULL CHECK(json_valid(capabilities_json)),
	pricing_json TEXT NOT NULL CHECK(json_valid(pricing_json)),
	limits_json TEXT NOT NULL CHECK(json_valid(limits_json)),
	defaults_json TEXT NOT NULL CHECK(json_valid(defaults_json)),
	transport_json TEXT NOT NULL CHECK(json_valid(transport_json)),
	headers_json TEXT NOT NULL CHECK(json_valid(headers_json)),
	runtime_json TEXT NOT NULL CHECK(json_valid(runtime_json)),
	created_at TEXT NOT NULL,
	updated_at TEXT NOT NULL,
	CHECK((kind='local' AND protocol='llama-server' AND model_ref IS NOT NULL AND api_key_ref IS NULL)
	   OR (kind='cloud' AND protocol<>'llama-server' AND model_ref IS NULL))
) STRICT;

`protocol` 的 `google-web`（`https://clients5.google.com/translate_a/t`，GET）与 `microsoft-edge`（`https://edge.microsoft.com/translate/translatetext`，POST）是免密钥的机器翻译端点：`auth_style='none'`、`api_key_ref` 为 NULL，适配器不发送任何凭据。两者都是未公开的公共端点，随时可能变更或下线，因此不构成能力承诺；迁移 0005 种下这两个 profile，并在库还没有选定 provider 时把 `Google 翻译（免费）` 设为默认，已选定的保持不动。

首次启动时，如果没有设置记录，也没有指定启动服务，应用按迁移 0005 的选择写入默认设置。云端翻译仍然关闭，启动时不探测网络。用户可在「设置 → 语言 → 云翻译服务」选择 Google 或 Microsoft，保存后开启云端，点击「测试连接」。测试只确认服务地址能否响应，不发送待译文本。切换服务后需重新发起翻译，失败的任务不会自动转发到其他服务。

CREATE TABLE segment (
	id TEXT PRIMARY KEY,
	document_id TEXT NOT NULL REFERENCES document(id) ON DELETE CASCADE,
	ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
	kind TEXT NOT NULL CHECK(kind IN ('sentence','bubble','heading','list_item','quote','code','table_cell','image')),
	source_text TEXT NOT NULL,
	source_lang TEXT NOT NULL,
	source_revision INTEGER NOT NULL CHECK(source_revision >= 1),
	origin_key TEXT NOT NULL,
	translatable INTEGER NOT NULL CHECK(translatable IN (0,1)),
	flags_json TEXT NOT NULL CHECK(json_valid(flags_json)),
	created_at TEXT NOT NULL,
	updated_at TEXT NOT NULL,
	UNIQUE(document_id, ordinal),
	UNIQUE(document_id, origin_key)
) STRICT;

CREATE TABLE text_block (
	id TEXT PRIMARY KEY,
	segment_id TEXT NOT NULL REFERENCES segment(id) ON DELETE CASCADE,
	asset_id TEXT REFERENCES asset(id) ON DELETE RESTRICT,
	page_index INTEGER CHECK(page_index >= 0),
	ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
	container_path_json TEXT NOT NULL CHECK(json_valid(container_path_json)),
	source_start INTEGER NOT NULL CHECK(source_start >= 0),
	source_end INTEGER NOT NULL CHECK(source_end >= source_start),
	bbox_json TEXT CHECK(bbox_json IS NULL OR json_valid(bbox_json)),
	polygon_json TEXT CHECK(polygon_json IS NULL OR json_valid(polygon_json)),
	writing_mode TEXT NOT NULL CHECK(writing_mode IN ('horizontal_ltr','horizontal_rtl','vertical_rl','vertical_lr')),
	order_source TEXT NOT NULL CHECK(order_source IN ('extractor','rtl_sort','user')),
	confidence REAL CHECK(confidence BETWEEN 0 AND 1),
	style_json TEXT NOT NULL CHECK(json_valid(style_json)),
	structure_json TEXT NOT NULL CHECK(json_valid(structure_json)),
	UNIQUE(segment_id, ordinal),
	CHECK(bbox_json IS NULL OR asset_id IS NOT NULL),
	CHECK(polygon_json IS NULL OR bbox_json IS NOT NULL)
) STRICT;

CREATE TABLE translation (
	id TEXT PRIMARY KEY,
	segment_id TEXT NOT NULL REFERENCES segment(id) ON DELETE CASCADE,
	target_lang TEXT NOT NULL,
	version INTEGER NOT NULL CHECK(version >= 1),
	text TEXT NOT NULL,
	origin TEXT NOT NULL CHECK(origin IN ('model','user')),
	quality TEXT NOT NULL CHECK(quality IN ('fast','standard','refined')),
	provider_profile_id TEXT REFERENCES provider_profile(id) ON DELETE SET NULL,
	provider_profile_revision INTEGER,
	job_id TEXT REFERENCES job(id) ON DELETE SET NULL,
	source_revision INTEGER NOT NULL CHECK(source_revision >= 1),
	input_fingerprint TEXT NOT NULL,
	execution_fingerprint TEXT NOT NULL,
	glossary_fingerprint TEXT NOT NULL,
	context_json TEXT NOT NULL CHECK(json_valid(context_json)),
	provenance_json TEXT NOT NULL CHECK(json_valid(provenance_json)),
	qa_json TEXT NOT NULL CHECK(json_valid(qa_json)),
	is_selected INTEGER NOT NULL CHECK(is_selected IN (0,1)),
	created_at TEXT NOT NULL,
	UNIQUE(segment_id, target_lang, version)
) STRICT;
CREATE UNIQUE INDEX translation_selected ON translation(segment_id,target_lang) WHERE is_selected=1;

CREATE TABLE subtitle_cue (
	id TEXT PRIMARY KEY,
	document_id TEXT NOT NULL REFERENCES document(id) ON DELETE CASCADE,
	track_key TEXT NOT NULL,
	role TEXT NOT NULL CHECK(role IN ('source','target','bilingual')),
	source TEXT CHECK(source IN ('srt','manual','automatic','bitmap','hardsub','asr','both')),
	ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
	start_ms INTEGER NOT NULL CHECK(start_ms >= 0),
	end_ms INTEGER NOT NULL CHECK(end_ms > start_ms),
	lines_json TEXT NOT NULL CHECK(json_valid(lines_json)),
	speaker TEXT,
	alignment TEXT NOT NULL CHECK(alignment IN ('source','vad_word','proportional','user')),
	fingerprint TEXT NOT NULL,
	settings_json TEXT NOT NULL CHECK(json_valid(settings_json)),
	UNIQUE(document_id,track_key,ordinal)
) STRICT;
CREATE TABLE subtitle_cue_segment (
	cue_id TEXT NOT NULL REFERENCES subtitle_cue(id) ON DELETE CASCADE,
	segment_id TEXT NOT NULL REFERENCES segment(id) ON DELETE CASCADE,
	ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
	translation_id TEXT REFERENCES translation(id) ON DELETE RESTRICT,
	source_start INTEGER NOT NULL CHECK(source_start >= 0),
	source_end INTEGER NOT NULL CHECK(source_end >= source_start),
	target_start INTEGER CHECK(target_start >= 0),
	target_end INTEGER CHECK(target_end >= target_start),
	PRIMARY KEY(cue_id,ordinal),
	CHECK((target_start IS NULL)=(target_end IS NULL)),
	CHECK(translation_id IS NOT NULL OR target_start IS NULL)
) STRICT;

CREATE TABLE job (
	id TEXT PRIMARY KEY,
	document_id TEXT REFERENCES document(id) ON DELETE CASCADE,
	pipeline TEXT NOT NULL CHECK(pipeline IN ('subtitle','audio','web_link','speech','capture','video_link')),
	state TEXT NOT NULL CHECK(state IN ('queued','running','waiting_resource','waiting_input','interrupted','cancelling','succeeded','failed','cancelled')),
	stage TEXT NOT NULL CHECK(stage IN ('ingest','resolve_link','extract_web','fetch_images','select_subtitle','download_subtitle','download_audio','parse_subtitle','probe_media','extract_bitmap_subtitle','ocr_bitmap_subtitle','detect_region','sample_frames','ocr_hardsub','extract_audio','merge_cues','capture_input','capture_audio','vad','transcribe','render_pages','detect_text','ocr','segment','screen_keywords','translate','polish_translation','repair_image','typeset','reflow_subtitles','export','cleanup')),
	attempt INTEGER NOT NULL CHECK(attempt >= 1),
	generation INTEGER NOT NULL CHECK(generation >= 1),
	client_request_id TEXT NOT NULL UNIQUE,
	idempotency_key TEXT NOT NULL UNIQUE,
	input_fingerprint TEXT NOT NULL,
	options_fingerprint TEXT NOT NULL,
	provider_profile_id TEXT REFERENCES provider_profile(id) ON DELETE SET NULL,
	provider_profile_revision INTEGER,
	execution_fingerprint TEXT NOT NULL,
	execution_json TEXT NOT NULL CHECK(json_valid(execution_json)),
	options_json TEXT NOT NULL CHECK(json_valid(options_json)),
	checkpoint_json TEXT NOT NULL CHECK(json_valid(checkpoint_json)),
	progress_json TEXT NOT NULL CHECK(json_valid(progress_json)),
	warnings_json TEXT NOT NULL CHECK(json_valid(warnings_json)),
	error_json TEXT CHECK(error_json IS NULL OR json_valid(error_json)),
	cancel_requested INTEGER NOT NULL CHECK(cancel_requested IN (0,1)),
	terminal_outcome TEXT CHECK(terminal_outcome IN ('succeeded','failed','cancelled')),
	event_seq INTEGER NOT NULL CHECK(event_seq >= 0),
	created_at TEXT NOT NULL,
	updated_at TEXT NOT NULL,
	finished_at TEXT
) STRICT;

CREATE TABLE glossary_term (
	id TEXT PRIMARY KEY,
	source_lang TEXT NOT NULL,
	target_lang TEXT NOT NULL,
	source TEXT NOT NULL,
	target TEXT NOT NULL,
	match_mode TEXT NOT NULL CHECK(match_mode IN ('exact','word','substring')),
	case_sensitive INTEGER NOT NULL CHECK(case_sensitive IN (0,1)),
	note TEXT NOT NULL,
	enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
	revision INTEGER NOT NULL CHECK(revision >= 1),
	updated_at TEXT NOT NULL,
	UNIQUE(source_lang,target_lang,source,match_mode,case_sensitive)
) STRICT;

CREATE TABLE history_entry (
	id TEXT PRIMARY KEY,
	document_id TEXT REFERENCES document(id) ON DELETE SET NULL,
	kind TEXT NOT NULL CHECK(kind IN ('subtitle','audio','web','speech','text','image','comic','pdf','video')),
	title TEXT NOT NULL,
	snapshot_json TEXT NOT NULL CHECK(json_valid(snapshot_json)),
	snapshot_hash TEXT NOT NULL,
	saved_at TEXT NOT NULL
) STRICT;

CREATE TABLE settings (
	id INTEGER PRIMARY KEY CHECK(id=1),
	revision INTEGER NOT NULL CHECK(revision >= 1),
	default_provider_profile_id TEXT REFERENCES provider_profile(id) ON DELETE SET NULL,
	value_json TEXT NOT NULL CHECK(json_valid(value_json)),
	updated_at TEXT NOT NULL
) STRICT;

CREATE INDEX document_recent ON document(updated_at DESC,id);
CREATE INDEX asset_document_page ON asset(document_id,page_index,kind);
CREATE INDEX asset_job_retention ON asset(job_id,retention);
CREATE INDEX text_block_asset ON text_block(asset_id,page_index);
CREATE INDEX translation_job ON translation(job_id);
CREATE INDEX cue_segment_lookup ON subtitle_cue_segment(segment_id,cue_id);
CREATE INDEX cue_translation_lookup ON subtitle_cue_segment(translation_id);
CREATE INDEX job_recovery ON job(state,updated_at);
CREATE INDEX job_document ON job(document_id,created_at DESC);
CREATE INDEX history_recent ON history_entry(saved_at DESC,id);
CREATE UNIQUE INDEX history_deduplicate ON history_entry(snapshot_hash);
```

`Stage` 的 DDL CHECK 与 §2.7 的共享枚举必须来自同一份注册表。外键不能表达的约束由 Rust 写事务验证，包括 TextBlock、Asset、SubtitleCue、Translation 必须属于同一 Document，以及 `model_ref` 必须引用 kind=model 的已校验 Asset。SQL 的 RESTRICT 保护仍被布局或输出 cue 引用的资产与译文。

### 2.4 JSON 子结构与 #16、#18、#20 引用

```text
Document.source_ref =
	{type:"asset",asset_id:Id}
	| {type:"web",canonical_url:string}                  # http(s)，移除 userinfo、fragment、query
	| {type:"video",origin:string,extractor:string,media_id:string}
	| {type:"capture",method:"selection"|"clipboard"|"screenshot"}
	| {type:"speech",session_label:string}
Document.metadata = {
	author:string|null,published_at:string|null,site_name:string|null,
	description:string|null,page_count:int|null,reading_direction:"ltr"|"rtl",
	extractor_version:string,pipeline_schema_version:1
}

Asset.metadata = {
	coordinate_space:null|{
		unit:"pixel"|"pdf_point",width:number,height:number,
		crop_box:[number,number,number,number],rotation_deg:0|90|180|270,
		source_to_upright:[number,number,number,number,number,number]
	},
	derivation:null|{tool:string,version:string,input_hash:Hash,options_hash:Hash},
	translation_ids:[Id],                             # clean_plate 不含译文，rendered/export 列出引用
	model:null|{
		catalog_id:string,
		format:"gguf"|"whisper-ggml"|"onnx"|"ctranslate2"|"safetensors"|"torchscript",
		role:"translate"|"asr"|"ocr"|"detect"|"inpaint",verified:bool,
		manifest_hash:Hash,files:[{path:string,sha256:Hash,byte_size:int}]
	}
}

TextBlock.container_path = [int>=0]                  # 例如 [page,panel,bubble,line]
TextBlock.style = {
	font_family:string|null,font_size_norm:number|null,foreground:string|null,
	background:string|null,stroke_color:string|null,stroke_width_norm:number|null,
	rotation_deg:number,align:"start"|"center"|"end",
	bubble_polygon:[Point]|null,mask_asset_id:Id|null
}
TextBlock.structure = {
	block_type:"text"|"heading"|"list_item"|"quote"|"code"|"table_cell"|"image",
	heading_level:int|null,list_ordered:bool|null,list_index:int|null,
	row:int|null,column:int|null,language:string|null,
	links:[{range:Range,href:string}],alt:string|null,title:string|null
}

ProviderProfile.models = {translate:string|null,structured:string|null,fast:string|null,vision:string|null}
ProviderProfile.capabilities = {
	stream:bool,json_object:bool,json_schema:bool,thinking_toggle:bool,
	effort_levels:["none"|"low"|"medium"|"high"|"max"|"xhigh"],vision:bool,max_context:int|null
}
ProviderProfile.pricing = {input:number|null,output:number|null,cache_read:number|null,currency:string}
ProviderProfile.limits = {rpm:int|null,tpm:int|null,concurrency:int|null,rpd:int|null}
ProviderProfile.defaults = {
	temperature:number,max_tokens:int,thinking:bool,effort:string,
	response_format:"none"|"json_object"|"json_schema"
}
ProviderProfile.transport = {timeout_ms:int,max_retries:int,proxy_ref:string|null}
ProviderProfile.headers = {"HTTP-Referer"?:string,"X-Title"?:string}
ProviderProfile.runtime = null|{
	backend:"auto"|"metal"|"cuda"|"vulkan"|"rocm"|"cpu",
	ctx_size:int,kv_type_k:"f16"|"q8_0",kv_type_v:"f16"|"q8_0",gpu_layers:int,
	parallel:1,runtime_version:string
}

Translation.context = {
	mode:"sentence_window"|"comic_page",segment_ids:[Id],source_revisions:[int],
	context_hash:Hash,prompt_template_version:string
}
Translation.provenance = {
	model_label:string,model_sha256:Hash|null,runtime_version:string|null,
	model_files:[{path:string,sha256:Hash}],template_hash:Hash|null,
	requested_execution_fingerprint:Hash,
	parameters:{temperature:number,top_p:number|null,top_k:int|null,thinking:bool,effort:string},
	usage:{input_tokens:int|null,output_tokens:int|null},
	provider_kind:"local"|"cloud"|"user",source_text_hash:Hash
}
Translation.qa = {back_translation:string|null,flags:[string],reviewed:bool}
SubtitleCue.source = null | "srt" | "manual" | "automatic" | "bitmap" | "hardsub" | "asr" | "both"
SubtitleCue.lines = [string]                         # 已排版纯文本，1 或 2 行
SubtitleCue.settings = {
	language:Lang,bilingual:bool,cps_limit:number,max_line_chars:int,
	min_duration_ms:int,max_duration_ms:int,gap_ms:int,qa_flags:[string]
}
```

#16 使用 `Asset(kind=model).id` 作为安装后模型引用。`catalog_id` 仅是模型目录中的技术键，不是新领域实体。`Settings.default_provider_profile_id` 和三档覆盖值均指向 ProviderProfile，不直接指模型文件。Profile 的 local `base_url` 为 null，由 Rust supervisor 注入回环地址；临时端口、PID、GPU 租约和 llama-server 内部 token 不入库。删除正在使用的模型先失败为 `MODEL_IN_USE`，不能悬空引用。

模型分片不是多个业务实体。一个完整安装 variant 对应一个 Asset，其 relative_path 指向模型目录中的技术 manifest，byte_size 为成员文件总量，sha256 为 `#16` §manifest 交叉校验第 3 条定义的 `aggregate_sha256`（按 path 字节序排序后逐文件拼接 `path + NUL + 十进制 size_bytes + NUL + sha256 + LF` 再取 SHA-256），本文件不另立编码。单文件仍保留 files[0].sha256。任何分片缺失都不能令 verified=true；Translation.provenance 的 model_sha256 使用 aggregate digest，模板 hash、各文件 hash 与 runtime build 都参与执行指纹。

#18 视频链接使用 Job 的 `generation`、`event_seq`、`checkpoint`，cookie 和签名 URL 只在内存。#20 桌面集成复用相同任务状态与分页，不另建 config.json。打包和资源定位不能把 `relative_path` 改成安装目录下的绝对路径。资源根为 Rust 的 `appLocalDataDir(com.transly.app)`，以下路径均相对此根。

```text
transly.sqlite3                   # 数据库，WAL/SHM 跟随 SQLite
assets/{asset_id}/{file_name}      # persistent 内容资产
cache/jobs/{job_id}/{generation}/  # job_temp，可清理，不作为源内容唯一副本
backups/schema-{version}/...       # 迁移前 SQLite backup
```

模型文件位于 #16 §1 所述的安装位置模型根目录，模型 Asset 的 `relative_path` 仍为根相对标签 `models/installed/<asset_id>/manifest.json`。

输入文件先复制到 persistent Asset，再创建可恢复 Job。网页原始 HTML、视频下载地址、cookie、浏览器 profile 路径、请求头不进入 Document.metadata。可保留的网页链接必须去掉凭据和查询参数。重新抓取若依赖原查询参数，在进程内使用临时请求上下文；重启后返回 `INPUT_REQUIRED`，不猜 URL。导入历史完全不带 source_ref。

### 2.5 坐标、页与阅读顺序

1. `page_index` 从 0 开始，表示原 Document 页序。普通图片只有第 0 页。网页正文和纯文本的 page_index 为 null，不能伪造分页。
2. 每个可定位页面或图片有一个作为坐标基准的 Asset。PDF 的 page Asset 可以是渲染缓存，但记录其原 PDF parent_asset_id、page_index 和正向页面尺寸。原 PDF 必须为 persistent；page Asset 缺失时可按 derivation 重建。
3. 先应用 PDF CropBox、页面旋转或图片 EXIF，得到正向画布，再归一化。`x'=x/upright_width`、`y'=y/upright_height`。PDF 底部原点先翻转 y，OCR crop 先加回 crop 偏移。`source_to_upright` 保存完整仿射变换，不在渲染器猜旋转。
4. bbox 是 polygon 的轴对齐外包矩形。polygon 顺时针，至少 3 个非共线点。坐标使用浮点数，不四舍五入到像素。仅允许容差 1e-6 的边界裁剪，超界返回 `INVALID_GEOMETRY`。
5. Segment.ordinal 是全 Document 的最终阅读序，0-based 且稠密。TextBlock.ordinal 是同一 Segment 内片段顺序。`container_path` 描述结构，不用数组字典序代替 ordinal。漫画路径为 `[page,panel,bubble,line]`，普通 PDF 为 `[page,column,paragraph,line]`，网页为 `[block_index,item_or_row,column]`。
6. 漫画排序先识别面板，再在同一水平带按面板右到左、带上到下排列。气泡同样先分水平带，再右到左、上到下。竖排文字内列右到左、列内上到下。最终保存 ordinal；排序器不确定时 `needs_review=true`，人工拖动后 `order_source=user`，再次 OCR 不覆盖人工顺序。
7. 跨 PDF 页的一句话保持一个 Segment，多个 TextBlock 分别指向不同 page Asset 和 page_index。跨页不是 bbox 跨页。漫画一个气泡为一个 Segment，所有文字片段与 bubble_polygon 共享气泡路径，整页上下文按 Segment.ordinal 组装。
8. 没有坐标的网页块仍有 TextBlock.structure 和 container_path。`image` Segment 的 source_text 为 alt 或空串、translatable=false、asset_id 指向图片。正文表格逐 cell 建 Segment，列表逐 item 成句，code 不翻译。由此保留 `09-web-extraction.md` §6 的 heading、paragraph、list、quote、code、table、image 顺序。

TextBlock.source_start/source_end 是该 Segment.source_text 内的范围。多片段范围按 ordinal 单调且不能重复覆盖同一个 scalar。排版时以 TextBlock 列表构成的同一气泡或段落区域分配译文，不要求目标文逐字对应 OCR 框。`mask_asset_id` 只给修复器使用，取色失败走 LaMa，不用 bbox 覆盖整块气泡代替文字 mask。

### 2.6 稳定身份、重翻译和术语失效

```text
origin_key = extractor_version + ":" + durable_source_locator
# durable_source_locator 示例：subtitle:track:cue_span；pdf:page:container:sentence；comic:page:bubble
# 同一 Document 内确定，不能只用原文 hash，重复台词必须有不同 locator。

input_fingerprint = SHA256(canonical_json({
	source_text, source_revision, source_lang, target_lang,
	context_texts_in_order, context_source_revisions,
	glossary_fingerprint, prompt_template_version
}))
execution_fingerprint = SHA256(canonical_json({
	provider_profile_id, provider_profile_revision, model_manifest_hash_or_cloud_model,
	model_file_hashes_sorted, runtime_version, template_hash, effective_parameters, quality
}))
glossary_fingerprint = SHA256(canonical_json(
	all_enabled_terms_for_language_pair_sorted_by_id
))
```

canonical_json 使用键排序、UTF-8、无空白、有限数字。术语 hash 不含 updated_at，但包含 id、revision、语言、source、target、match_mode、case_sensitive 和 note。语对内任何启用术语改变，都使该语对的模型译文失效。v1 采用保守失效，不维护一张可能漏掉隐含专名影响的依赖表。

- 重翻译沿用 Document.id、Segment.id 和 TextBlock.id，创建新 Translation.id 与 `max(version)+1`。同一 Segment、目标语言最多一个 is_selected=1，选中替换在一个写事务内完成。
- 编辑原文保留该 Segment.id 并递增 source_revision。拆句、合句或无法可靠匹配的新 OCR 结果创建新 Segment.id。旧 Segment 的内容在同一事务删除，其已引用的目标 cue 先删除；HistoryEntry 快照不受影响。不能按 ordinal 把旧句译文接到新句。
- 漫画上下文包含同页全部可译气泡。正文上下文包含前后各 2 个可译句子。改动上下文时，受影响版本通过 input_fingerprint 比较标为 stale，不只比较本句 revision。
- stale 是查询时计算的结果，返回 `stale_reasons=[source_changed|context_changed|glossary_changed|execution_changed]`，不额外维护容易漏写的布尔列。execution_changed 比较当前用户选择与 provenance.requested_execution_fingerprint，不拿自动 OOM 降级后的实际模型与 requested 直接比较。历史版本仍可查看，但 stale 版本不参加新的自动导出。
- 术语改变不自动启动推理。用户执行重翻译时，只调度缺少有效选中版本的 Segment。新调用的缓存复用要求当前 input_fingerprint 和计划的实际 execution_fingerprint 同时匹配；同一 Job 断点恢复则按已提交单元的实际指纹复用，不强制用最新模型重算先前成功单元。自动降级产生的有效选中版本可用于该 Job 导出，并记录实际配置。
- 用户编辑译文也创建 origin=user 的新版本。术语改变会显示 stale 提示，但不会自动覆盖人工版本；导出时需显式选择 `allow_stale_user=true`。源文改变后的人工版本不能作为当前原文的有效译文，需要重新编辑或重翻译。
- 显式“重新生成”使用新的 `rerun_nonce`，即使输入相同也允许新版本。网络重试或崩溃恢复沿用原 Job 和单元键，不创建重复版本。
- 旧 ProviderProfile 被删除时版本保留 provenance 快照，外键置空。新 Job 必须重新选择可用 profile，不能偷偷采用默认云端。

输出字幕的 track_key 包含 role、目标语言和选中 Translation ID 集合的 hash。重翻译保留源 cue ID，目标 cue 依其新 track_key 重建。双语输出由已有源文本与选中 Translation 拼接，不让模型生成双语行。源/目标范围分别保存在关联表，时间戳始终是毫秒整数。

### 2.7 Job 阶段、状态机与幂等

```text
Stage = ingest | resolve_link | extract_web | fetch_images | select_subtitle |
	download_subtitle | download_audio | parse_subtitle | probe_media |
	extract_bitmap_subtitle | ocr_bitmap_subtitle | detect_region |
	sample_frames | ocr_hardsub | extract_audio | merge_cues | capture_input |
	capture_audio | vad | transcribe | render_pages | detect_text | ocr |
	segment | screen_keywords | translate | polish_translation | repair_image | typeset |
	reflow_subtitles | export | cleanup

Job.options = {
	quality:Quality,target_lang:Lang,provider_profile_id:Id|null,
	output_format:"none"|"srt"|"ass"|"vtt"|"png"|"webp"|"pdf"|"json",
	bilingual:bool,polish:bool,allow_stale_user:bool,rerun_nonce:string|null,
	selected_segment_ids:[Id],keyword_rules_version:string,
	pipeline_schema_version:1
}
Job.execution = {
	requested_fingerprint:Hash,
	attempts:[{
		attempt:int,generation:int,effective_fingerprint:Hash,model_asset_id:Id|null,
		model_manifest_hash:Hash|null,model_file_hashes:[Hash],
		parameters:{runtime:ProviderProfile.runtime,defaults:ProviderProfile.defaults,quality:Quality},
		reason:"initial"|"resume"|"oom_downgrade",committed_any:bool
	}]
}
Job.checkpoint = {
	version:1,stage:Stage,input_fingerprint:Hash,options_fingerprint:Hash,
	document_revision:int|null,
	committed_units:[{key:string,generation:int,effective_fingerprint:Hash,output_asset_ids:[Id],translation_ids:[Id],output_hash:Hash}],
	asr:null|{asset_id:Id,committed_until_ms:int,overlap_ms:int},
	volatile_input_required:bool
}
Job.error = null|{
	code:ErrorCode,domain:null|"video_link"|"web_link"|"image",domain_code:string|null,
	stage:Stage,retryable:bool,message_key:string,
	details:{segment_id:Id|null,asset_id:Id|null}
}
# domain=null 时 domain_code 必须为 null。domain="video_link" 时 domain_code 取 #18 的封闭枚举
# VideoLinkError（VL_*）；domain="web_link" 时取 WebLinkError（WEB_*，网页链接校验拒绝）；
# domain="image" 时取 ImageError（IMG_*，图片无法解码）。
# 由 core 生成同一份 Rust/Python/前端校验；未知组合拒绝，不落自由文本。
# 用户可见文案由 domain_code 映射，code 仍表达通用类别，二者都要保留。带域码的失败不自动重试；
# 用户修改输入（换链接、补登录）后手动重试，不做无限重试。
# 传输与桌面码（20-desktop-integration.md §2 的表）只在 IPC 与用户动作选择时出现，不写入 Job.error。
# 需要结束 Job 时按该节映射表转成 ErrorCode；Warning.code 与 ErrorCode 是两套封闭枚举，不能互相顶替。
ErrorCode = INVALID_ARGUMENT | INVALID_GEOMETRY | NOT_FOUND | CURSOR_STALE |
	INPUT_REQUIRED | PERMISSION_DENIED | SOURCE_UNAVAILABLE | MODEL_UNAVAILABLE |
	MODEL_IN_USE | QUEUE_FULL | PROVIDER_DISABLED | LOCAL_INFERENCE_FAILED | CLOUD_REQUEST_FAILED |
	CHECKPOINT_INCOMPATIBLE | STORAGE_FULL | STORAGE_ERROR | REVISION_CONFLICT |
	SUBTITLE_QA_FAILED | CANCELLED | INTERNAL_ERROR

idempotency_key = SHA256(canonical_json({
	client_request_id,document_id,pipeline,input_fingerprint,options_fingerprint
}))
unit_key = SHA256(canonical_json({job_id,stage,stable_unit_locator,input_fingerprint,effective_execution_fingerprint}))
```

同一 client_request_id 携带不同参数时返回 `REVISION_CONFLICT`，不创建第二个 Job。创建 API 在事务中先查唯一 client_request_id、比较幂等键，再插入 queued Job。单位可以是页、句子、ASR chunk 或导出文件。`committed_units` 仅包含已事务提交且可校验的单元，不保存正在生成的 token。Job.execution_fingerprint 和 execution.requested_fingerprint 保留请求快照；每代实际执行值写 execution.attempts，Translation.execution_fingerprint 记录实际值。

| 管线 | 有序阶段及分支 |
|---|---|
| subtitle | ingest → parse_subtitle → segment → screen_keywords → translate → reflow_subtitles → export → cleanup |
| audio | ingest → vad → transcribe → segment → screen_keywords → translate → reflow_subtitles → export → cleanup |
| web_link | resolve_link → extract_web → fetch_images → segment → screen_keywords → translate → export → cleanup。正文图片子任务用 detect_text → ocr → segment → screen_keywords → translate → repair_image → typeset，仍归原 Job |
| speech | capture_audio → ingest → vad → transcribe → segment → screen_keywords → translate → reflow_subtitles → export → cleanup。停止录制才入队；没有 partial 或常驻会话 |
| capture | capture_input → 选中文本或剪贴板直接 segment；截图走 detect_text → ocr → segment；再 screen_keywords → translate → export → cleanup |
| video_link | probe_media → 文本轨 select_subtitle → download_subtitle → parse_subtitle；图形轨 extract_bitmap_subtitle → ocr_bitmap_subtitle；本地画面字幕 detect_region → sample_frames → ocr_hardsub；都无可用来源才 extract_audio → vad → transcribe。需要双路时 merge_cues。之后合流 segment → screen_keywords → translate →（可选 polish_translation）→ reflow_subtitles → export → cleanup |

图片、漫画、PDF 不新增第七个功能入口。它们作为 capture 的文件输入或 web_link 的图片子任务执行。PDF 前置 ingest → render_pages，文本层提取直接 segment，扫描页 detect_text → ocr → segment；后接 screen_keywords → translate → repair_image → typeset → export → cleanup。文本层无需 repair_image 的页跳过该阶段。每个阶段是否执行由管线图决定，不用伪造进度为 100% 表示跳过。

漫画文字检测将页面等比缩放、居中补边至 1024×1024。检测器读取 `seg` 掩码，先去除补边，再按有效区域的宽高将坐标归一化到原页。图片无法解码时返回 `IMG_UNSUPPORTED_FORMAT`。检测器推理失败或掩码无效时，`detect_text` 和 `ocr` 返回 `IMG_INFERENCE_FAILED`，对应 `LOCAL_INFERENCE_FAILED`，不可重试。

`polish_translation` 是可选阶段，默认关闭，只在 `Job.options.polish=true` 时对已定稿 cue 执行。它只改一条 cue 的译文，条数、行数、时间码与来源标记不变；单条失败保留原译，可单条重试或还原。润色不参与 `merge_cues`，也不新建、合并或拆分 cue；跨 cue 重写是另一个用户确认的动作，不属于本阶段。

```text
queued -> running                                  # 调度取得执行权
queued -> interrupted                              # 重启时临时输入已丢失，或本地队列已满
running -> waiting_resource -> queued              # 等待模型或 GPU 单租约
running -> waiting_input -> queued                 # 权限、原始 URL 或 cookie 上下文需用户重新提供
running -> interrupted -> queued                   # sidecar/应用退出，显式 resume
queued|running|waiting_resource|waiting_input|interrupted -> cancelling
cancelling -> cancelled                            # cleanup 尝试完毕
running -> succeeded|failed                        # cleanup 尝试完毕
failed -> queued                                   # 显式 retry，可恢复错误且输入仍匹配
succeeded|cancelled -> 无后继                       # 重新处理创建新 Job
```

取消时 state=cancelling、cancel_requested=1，stage 可以仍处于原阶段。实际开始清理才置 stage=cleanup。成功或失败准备收尾时仍为 running、stage=cleanup，并设置 terminal_outcome；取消的 terminal_outcome=cancelled。清理失败附 `CLEANUP_FAILED`，记录待清的 job_temp Asset，由下次启动清理，不能把已经产生的译文成功改成推理失败。

恢复规则如下。

1. Rust 在启动工作线程前把上次 `running` 的任务标为 `interrupted`，保留检查点，不设置取消标记。`cancelling` 的任务完成取消并清理临时资产。`queued` 的任务按原顺序重新入队，但 `web_link` 和 `video_link` 的原始输入只在内存中，重启后改为 `interrupted`，不尝试用缺少参数的 URL 重跑。任务卡和右栏都提示重新导入，重新导入会创建新任务。`waiting_input` 不自动获取新权限。
2. 显式 resume 校验管线版本、输入 hash、Document revision、Profile 快照和 checkpoint 输出资产 hash。任何必要输入已改，返回 `CHECKPOINT_INCOMPATIBLE`，调用者创建新 Job，不复用旧译文。
3. 原始输入没变、单个可重建输出缺失时，只撤销该单元及依赖单元 checkpoint，回到最早受影响阶段。失去视频临时音频或 cookie 时进入 waiting_input，重新选择输入后再运行，不保留 cookie 以实现恢复。
4. 新建 Job 的 attempt 和 generation 从 1 开始，首次取得执行权不再递增；恢复、重试、OOM 配置转换时两者加 1。仅等待同一资源后重新入队不增代。每个结果都带 job_id、generation、unit_key，Rust 在提交事务中再检查 state=running、cancel_requested=0 和 generation 相等。旧 sidecar 的结果丢弃。
5. ASR 按已提交音频边界续跑，并带 overlap_ms 重读。以源音频绝对毫秒和稳定 chunk locator 去重，重叠区只替换未提交尾部，不重复插句。
6. 一个单元的 Translation、cue、Asset 元数据和 checkpoint 在同一个 SQLite 事务中提交。未提交的流式结果永不写入成功版本。输出先写同目录 `.part`、flush/fsync、rename，再提交记录；崩溃产生的未引用文件可识别并在重启清理。
7. `cancel_job` 重复调用返回同一 Job。取消先阻止新单元，再取消 HTTP/sidecar 请求。已提交内容保留，未提交结果丢弃；无法中断的模型请求可等其返回但不得提交。取消不等于删除 Document。
   同一代任务的取消请求一旦落库，工作线程不能用旧快照覆盖它，即使两次写入的 `event_seq` 相同。只有库中仍为 `cancelling` 且 `cancel_requested=1` 时，工作线程才按库中记录递增 `event_seq`，以 `cancelled` 收尾，不写入错误。旧代结果不能改写新一代或已结束的任务。没有取消请求时，源文版本冲突仍报 `REVISION_CONFLICT`。
8. 导出只引用其快照中的 Translation ID。正式导出文件未原子提交前不能显示 succeeded。应用外目标目录由 Rust 文件授权句柄控制，绝不把任意路径交给 Python 或 WebView。

GPU 租约由 #16 的 Rust supervisor 管理。Job 只进入 waiting_resource，不持久化 lease ID 或占用标志。阶段切换先释放旧租约，再申请新模型，不允许 ASR、OCR、翻译各自认为自己占有 GPU。

#16 定义本地 OOM 降级链。它不修改 ProviderProfile 或 Job 请求快照，不触发云端。仅当当前 attempt 尚未提交任何单元时，才可增加 attempt/generation 并自动尝试下一个已安装且校验通过的本地模型配置；否则进入 interrupted，等待显式 resume。缺少候选模型进入 waiting_input，不自动下载。最多 5 次配置转换，耗尽返回 LOCAL_INFERENCE_FAILED。已提交的 Translation 保留各自实际指纹，未提交单元使用新 effective_fingerprint。恢复优先复用每个已提交单元所记执行快照，不能因混合模型结果而重写已完成句子。

### 2.8 最小关键词拦截

关键词规则是随应用发布的最小版本化表，不是 Settings 中可切换的模式。每次源文进入翻译阶段前重新计算 Segment.flags。规则 ID 与版本可记录，命中的具体字符串不写 Job 日志。

命中 Segment 的结果固定为 `keyword_blocked=true`。模型调用、回译、图片擦除和该 Segment 的目标回填均跳过。阅读与导出使用原文，Job.warnings 增加 KEYWORD_BLOCKED。其余 Segment 继续，Job 可 succeeded，但必须显式显示 blocked_count，不能显示“全部已翻译”。若所有可译 Segment 都被拦截，仍交付带警告的原文结果，不伪造空 Translation。

命中原文不能作为相邻句或漫画整页上下文送给模型。上下文组装保留该 Segment 的位置和 `[blocked]` 占位，不包含被拦截的文本，input_fingerprint 计算实际发送的上下文。规则版本改变同时使上下文 hash 改变。

Document.flags 的 blocked_count 等于当前所有 Segment 命中数，keyword_blocked 等于 blocked_count>0，在结构或规则重算事务中更新。Job.warnings 是运行快照，不能反过来作为 Document 当前标记。规则升级使旧筛查结果失效，导出前也校验规则版本。已有历史译文保留作版本记录，命中后不再作为当前自动输出。

### 2.9 Tauri command、事件与分页

边界统一用带版本的 JSON。Rust 校验 ID、枚举、范围、授权与 revision 后才调用 Python。Python 使用 stdio JSON lines 控制面，每条是一个完整 UTF-8 JSON 对象，单帧最多 1 MiB；stdout 只放协议。stderr 也只能产生结构化白名单诊断，不保存原始 traceback 中的输入、标题、路径或 URL。落盘日志只含事件 code、job_id、耗时与计数，crash 只含 stack 地址、module 与 build，不生成全内存 dump。大图片与音频传 Asset 引用，不传 base64。

```text
get_document(document_id:Id) -> Result<DocumentSummary>
list_segments(document_id:Id,cursor:string|null,limit:int=50,
              document_revision:int|null=null) -> Result<SegmentPage>
list_text_blocks(segment_id:Id,cursor:string|null,limit:int=50,
                 document_revision:int) -> Result<TextBlockPage>
read_text_range(entity_kind:segment|translation|history,entity_id:Id,field:string,
                version:int,offset:int,max_bytes:int=262144) -> Result<TextRange>
get_job(job_id:Id) -> Result<JobSummary>
list_job_warnings(job_id:Id,cursor:string|null,limit:int=50) -> Result<WarningPage>
list_history_items(history_id:Id,cursor:string|null,limit:int=50) -> Result<HistoryItemPage>
create_job(client_request_id:Id,document_id:Id|null,pipeline:Pipeline,
           input_ref:object,options:Job.options) -> Result<JobSummary>
create_text_job(client_request_id:Id,text:string,source_lang:Lang,options:Job.options) -> Result<JobSummary>
list_jobs(document_id:Id|null,cursor:string|null,limit:int=50) -> Result<JobListPage>
export_document(document_id:Id,output_format:OutputFormat|null) -> Result<JobSummary>
resume_job(job_id:Id) -> Result<JobSummary>
approve_job_model_download(job_id:Id,declaration:LicenseDeclaration|null) -> Result<JobSummary>
cancel_job(job_id:Id) -> Result<JobSummary>
select_translation(segment_id:Id,translation_id:Id,expected_source_revision:int) -> Result<TranslationSummary>
retain_recording(asset_id:Id) -> Result<AssetSummary>

Result<T> = {schema_version:1,ok:true,data:T}
          | {schema_version:1,ok:false,error:{code:ErrorCode,message_key:string,retryable:bool,detail:string?}}
```

create_job 的 input_ref 使用带 type 的联合。持久输入为 `{type:"asset",asset_id}` 或 `{type:"document",document_id}`；临时输入为 `{type:"web",url}`、`{type:"video",url,browser,profile_ref}`、`{type:"capture",capture_token}`、`{type:"speech",capture_token}`。后四类只在 Rust/Python 内存存活，browser 为白名单，profile_ref 是 Rust 已授权的选择句柄，不是任意路径。响应及事件从不回显 url、profile_ref 或 capture_token。

`approve_job_model_download` 只处理当前代次因等待下载确认而中断的 Job。若许可要求接受且用户尚未接受，`declaration` 必须是用户选择的 `region_applicable`、`region_restricted` 或 `private_use`，否则传 `null`。Rust 校验许可后将同一代 Job 重新入队。`resume_job` 不能代替下载确认。

`retain_recording` 只把当前 Job 的 `job_temp` 音频 Asset 转为 persistent；它不创建 Document、Segment 或 Translation。未调用的录音在任务结束、取消或退出后由 cleanup 删除，不进入历史、日志或导出。字幕条的 `bar_session.start / tick / stop` 是内存会话，不是 Tauri 持久命令：它没有 job_id、不写库、不产生 Document，时钟与 cue 选择只在 core 纯函数中运行。导入的 SRT 由 Rust 在内存解析，不复制文件、不记路径；要翻译它必须先走 F1 生成结果再挂载。

```json
{
	"schema_version": 1,
	"ok": true,
	"data": {
		"id": "019ba100-0000-7000-8000-000000000001",
		"kind": "pdf",
		"title": "样本",
		"source_lang": "ja",
		"target_lang": "zh-Hans",
		"revision": 4,
		"segment_count": 1200,
		"translated_count": 600,
		"stale_count": 2,
		"flags": {"keyword_blocked": false, "blocked_count": 0, "keyword_rules_version": "1"},
		"updated_at": "2026-12-04T00:00:00.000Z"
	}
}
```

DocumentSummary 不含正文、source_ref、绝对路径或 Provider 凭据。translated_count 只计有效选中版本，stale 单独计数。

```json
{
	"schema_version": 1,
	"ok": true,
	"data": {
		"document_id": "019ba100-0000-7000-8000-000000000001",
		"document_revision": 4,
		"items": [{
			"id": "019ba100-0000-7000-8000-000000000002",
			"ordinal": 0,
			"kind": "sentence",
			"source_text": "今日は晴れです。",
			"source_text_ref": null,
			"source_lang": "ja",
			"source_revision": 1,
			"translatable": true,
			"flags": {"keyword_blocked": false, "matched_rule_ids": [], "keyword_rules_version": "1", "needs_review": false},
			"block_count": 0,
			"selected_translation": null,
			"stale_reasons": []
		}],
		"next_cursor": "opaque-base64url"
	}
}
```

SegmentPage 返回上例投影，不嵌入 TextBlock 数组。selected_translation 为 null 或 `{id,target_lang,version,text,text_ref,quality,origin,input_fingerprint,execution_fingerprint}`。正文或译文超过 4 KiB UTF-8 时，对应 text 字段为 null，提供 `text_ref={entity_kind,entity_id,field,version,total_scalars}`，不能只截断正文并伪装完整。TranslationSummary 使用同一投影。JobSummary 包含 id、document_id、pipeline、state、stage、attempt、generation、progress、warnings_count、error、event_seq、updated_at，不把 options、全部 checkpoint 或 execution.attempts 嵌入事件和创建响应。

HistorySummary 为 `{id,kind,title,saved_at,item_count,snapshot_hash}`，不嵌入快照正文。历史阅读复用分页和文本范围预算，按 HistoryEntry.id 与 items.ordinal 分页返回历史条目；单个条目的 source、target 超过 4 KiB 时返回 text_ref，read_text_range 的 entity_kind 另允许 history，field 为 `items.{ordinal}.source` 或 `items.{ordinal}.target`，version 固定 1。HistoryEntry 快照不可变，因此此版本不能被原地覆盖。

HistoryItemPage 为 `{history_id,items:[{ordinal,source,target,source_text_ref,target_text_ref,start_ms,end_ms,keyword_blocked}],next_cursor}`，cursor 只包含 history_id、snapshot_hash 与最后 ordinal。list_job_warnings 返回 `{job_id,event_seq,items:[Warning],next_cursor}`，cursor 包含当前 Job 的 event_seq 和最后 warning 下标；警告集合变化时旧 cursor 报 CURSOR_STALE。它们都遵循 1–100 条、768 KiB 的响应预算。Job 事件的 warnings 只携带最近最多 10 条，另带 warnings_count，完整列表通过分页读取。

两个分页 API 的 limit 范围均为 1–100，实际响应 UTF-8 总量上限 768 KiB，达到字节预算可提前结束本页。Segment 排序固定 `(ordinal,id)`，TextBlock 排序固定 `(ordinal,id)`。cursor 包含所属 Document、revision、父 ID、last_ordinal 和 last_id。每页查询在一次读事务中完成；revision 不符返回 CURSOR_STALE，前端重新取第一页，不混合两个结构版本。最后一页 next_cursor=null。

TextBlockPage 形状为 `{segment_id,document_revision,items:[TextBlock],next_cursor}`，TextBlock 字段按 §2.3–§2.4。单个 block 的 polygon 与 bubble_polygon 各不超过 512 点、links 不超过 64 条、链接长度不超过 2048 UTF-8 字节、container_path 不超过 16 层。提取器把超量布局拆成同一 Segment 的多个 TextBlock；跨这些片段仍遵循 source range 不重复的约束。单个元数据项必须小于 64 KiB，否则入口报 INVALID_ARGUMENT，不允许一个大对象卡死分页。

read_text_range 的 offset 按 Unicode scalar 计数，max_bytes 范围为 4–262144；响应 `{text,next_offset,total_scalars,version}` 在完整 scalar 边界截取 UTF-8，末尾 next_offset=null。segment 只允许 source_text 且 version=source_revision，translation 只允许 text 且 version=Translation.version。版本不符报 REVISION_CONFLICT，offset 超界报 INVALID_ARGUMENT；text_ref 身份完整保留。Python 需要的大输入用授权 Asset 流式读取或此范围 API，不突破 stdio 帧上限。

max_bytes 是未转义文本的 UTF-8 上限，响应还必须满足 JSON 编码后 768 KiB 总预算；控制字符转义增大体积时提前截取，next_offset 指向实际最后一个 scalar 后，不依赖传输层截断。前端的范围 field 由 entity_kind 白名单解析，不作为 JSONPath 或 SQL 片段执行。所有 title、name、message_key、规则 ID 在入口限 1024 UTF-8 字节，Warning 的 segment_ids 与 asset_ids 各最多 100 个，批量警告拆为多条。

```json
{
	"schema_version": 1,
	"event": "job.progress",
	"job_id": "019ba100-0000-7000-8000-000000000003",
	"document_id": "019ba100-0000-7000-8000-000000000001",
	"generation": 2,
	"event_seq": 41,
	"state": "running",
	"stage": "translate",
	"progress": {"completed": 60, "total": 120, "unit": "segment"},
	"warnings": [],
	"warnings_count": 0,
	"error": null,
	"updated_at": "2026-12-04T00:00:01.000Z"
}
```

event_seq 是同一 Job 跨 attempt 单调递增序号，Rust 在状态提交后分配；进度最多每 100ms 合并发布一次，终态必发。前端丢弃较小 generation 或不大于已收 event_seq 的事件。进度不是持久结果依据，窗口重连先 get_job 取快照，不要求重放整个事件日志。

```json
{
	"schema_version": 1,
	"type": "unit_result",
	"request_id": "019ba100-0000-7000-8000-000000000004",
	"job_id": "019ba100-0000-7000-8000-000000000003",
	"generation": 2,
	"unit_key": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
	"stage": "translate",
	"result": {"segments": [{"segment_id": "019ba100-0000-7000-8000-000000000002", "text": "今天天气晴朗。"}]}
}
```

请求同样携带 schema_version、request_id、job_id、generation、unit_key、stage 和 payload。翻译请求还带 input_fingerprint 与 execution_fingerprint；Rust 比较已调度快照，不信任 Python 自报 Profile。返回 ID 缺失、重复或不属于请求时整个单元失败，不按数组位置回填。协议版本不兼容返回 CHECKPOINT_INCOMPATIBLE 并停止该 Job，不自行降级协议。

`output_format=json` 时 export 阶段按 `DocumentExport` 写临时文件并原子提交 Asset，目标目录由 Rust 授权句柄提供。

```text
DocumentExport = {
	schema_version:1,kind:"document_export",document_id:Id,
	source_lang:Lang,target_lang:Lang,quality:Quality,title:string,
	reading_direction:"ltr"|"rtl",
	items:[{
		ordinal:int,kind:DocumentKind,
		source_text:string,target_text:string|null,
		start_ms:int|null,end_ms:int|null,
		source:"srt"|"manual"|"automatic"|"bitmap"|"hardsub"|"asr"|"both"|null,
		keyword_blocked:bool,stale:bool,
		page:int|null,bbox:[number,number,number,number]|null
	}]
}
# 顺序固定 (ordinal,id)。不含 source_ref、绝对路径、cookie、原始 URL、模型或凭据。
# 单条 source_text 或 target_text 超过 4 KiB 时改走 text_ref 与 read_text_range，预算与分页相同。
```

图片结果仍导出 png 或 webp，PDF 仍导出 pdf；json 只描述文字、时间码与来源标记，不编码图片字节。

### 2.10 Settings、GlossaryTerm、HistoryEntry 的导入导出

仅做本地 JSON 文件。三个 kind 共用以下 JSON Schema 2020-12，文件一次只导出一种 kind，schema_version 与数据库 user_version 分开演进。Settings 的本地运行值在导出字段之外还包含 `quality_overrides`、`cloud_enabled`、`history_enabled`、`video_link`、`desktop`。默认 cloud_enabled=false、history_enabled=true；录制任务完成后仍生成结果文档与历史快照，但录音默认不保留，只有显式“保存录音”才转为持久 Asset。

导出文件只含上表的可移植子集（ui_language、target_lang、quality、bilingual、theme）；`video_link`、`desktop`（快捷键、悬浮球、自动划词、设备、登录启动）、quality_overrides、cloud_enabled、history_enabled 是本机运行值，写进 Settings.value 但不进导出。Profile、模型路径、API key、api_key_ref、cookie、热键授权、TCC 状态、默认 Provider 引用不跨机器导出。设置导入不启用云，不改本机 Provider 选择。OS 热键与设备选择由 #20 本机配置负责，不混入可移植设置；这些本机值仍存 Settings.value，不另建第二份配置文件。

Settings.value 的完整结构为 `{ui_language:Lang,target_lang:Lang,quality:Quality,bilingual:bool,theme:Theme,quality_overrides:{fast:Id|null,standard:Id|null,refined:Id|null},cloud_enabled:bool,history_enabled:bool,video_link:{browser_preference:Browser,declaration_version:uint32},desktop:{shortcuts:{launcher:string|null,selection:string|null,screenshot:string|null,speech:string|null},auto_selection_enabled:bool,floating_ball:{enabled:bool,x:float|null,y:float|null},audio_device_id:string|null,start_at_login:bool,speech_bar:{width_px:int,height_px:int,font_scale:number,opacity:int,text_color:"follow_theme"|"white"|"black"|"warm_yellow",position:{x:number,y:number}|null,locked:bool,calibration_enabled:bool}}}`。`speech_bar` 默认 `{width_px:720,font_scale:1.0,opacity:92,text_color:"follow_theme",position:null,locked:true,calibration_enabled:false}`，范围 360–1200 px、0.85–1.6 倍、40–100%；`position` 为 null 时主屏底部居中，显示器移除后夹回主屏可见区。默认 Provider 在 SQL 独立列中。三档覆盖引用必须存在且启用；删 Profile 时同事务将覆盖引用置 null。`Theme = quiet|liquid|paper|swiss|terminal|bento`，默认 `quiet`，取值与 UI `data-theme` 一致；六套主题只换 token，不换结构，不提供 light/dark 或跟随系统开关。热键每动作一个绑定，`null` 表示未绑定/禁用，默认值见 `#20` §4；`floating_ball` 默认关闭，`x/y` 为工作区归一化坐标，关闭时为 null；`auto_selection_enabled` 默认 false；`start_at_login` 默认 false。Browser 取 `#18` 的 `none|firefox|chrome|edge|safari`，默认 `firefox`。desktop 的快捷键规范与设备枚举由 #20 校验，OS 权限本身不写作已授权布尔值。

```json
{
	"$schema": "https://json-schema.org/draft/2020-12/schema",
	"$id": "transly://schemas/local-export/v1",
	"oneOf": [
		{"$ref": "#/$defs/settings_file"},
		{"$ref": "#/$defs/glossary_file"},
		{"$ref": "#/$defs/history_file"}
	],
	"$defs": {
		"id": {"type": "string", "format": "uuid"},
		"time": {"type": "string", "format": "date-time"},
		"lang": {"type": "string", "minLength": 2, "maxLength": 35},
		"settings_value": {
			"type": "object", "additionalProperties": false,
			"required": ["ui_language", "target_lang", "quality", "bilingual", "theme"],
			"properties": {
				"ui_language": {"$ref": "#/$defs/lang"},
				"target_lang": {"$ref": "#/$defs/lang"},
				"quality": {"enum": ["fast", "standard", "refined"]},
				"bilingual": {"type": "boolean"},
				"theme": {"enum": ["quiet", "liquid", "paper", "swiss", "terminal", "bento"]}
			}
		},
		"term": {
			"type": "object", "additionalProperties": false,
			"required": ["id", "source_lang", "target_lang", "source", "target", "match_mode", "case_sensitive", "note", "enabled", "revision", "updated_at"],
			"properties": {
				"id": {"$ref": "#/$defs/id"},
				"source_lang": {"$ref": "#/$defs/lang"}, "target_lang": {"$ref": "#/$defs/lang"},
				"source": {"type": "string", "minLength": 1}, "target": {"type": "string", "minLength": 1},
				"match_mode": {"enum": ["exact", "word", "substring"]},
				"case_sensitive": {"type": "boolean"}, "note": {"type": "string"},
				"enabled": {"type": "boolean"}, "revision": {"type": "integer", "minimum": 1},
				"updated_at": {"$ref": "#/$defs/time"}
			}
		},
		"history_item": {
			"type": "object", "additionalProperties": false,
			"required": ["ordinal", "source", "target", "start_ms", "end_ms", "keyword_blocked"],
			"properties": {
				"ordinal": {"type": "integer", "minimum": 0},
				"source": {"type": "string"}, "target": {"type": ["string", "null"]},
				"start_ms": {"type": ["integer", "null"], "minimum": 0},
				"end_ms": {"type": ["integer", "null"], "minimum": 1},
				"keyword_blocked": {"type": "boolean"}
			}
		},
		"snapshot": {
			"type": "object", "additionalProperties": false,
			"required": ["source_lang", "target_lang", "quality", "items"],
			"properties": {
				"source_lang": {"$ref": "#/$defs/lang"}, "target_lang": {"$ref": "#/$defs/lang"},
				"quality": {"enum": ["fast", "standard", "refined"]},
				"items": {"type": "array", "items": {"$ref": "#/$defs/history_item"}}
			}
		},
		"history": {
			"type": "object", "additionalProperties": false,
			"required": ["id", "kind", "title", "snapshot", "snapshot_hash", "saved_at"],
			"properties": {
				"id": {"$ref": "#/$defs/id"},
				"kind": {"enum": ["subtitle", "audio", "web", "speech", "text", "image", "comic", "pdf", "video"]},
				"title": {"type": "string"}, "snapshot": {"$ref": "#/$defs/snapshot"},
				"snapshot_hash": {"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"},
				"saved_at": {"$ref": "#/$defs/time"}
			}
		},
		"settings_file": {
			"type": "object", "additionalProperties": false,
			"required": ["schema_version", "kind", "exported_at", "data"],
			"properties": {
				"schema_version": {"const": 1}, "kind": {"const": "settings"},
				"exported_at": {"$ref": "#/$defs/time"}, "data": {"$ref": "#/$defs/settings_value"}
			}
		},
		"glossary_file": {
			"type": "object", "additionalProperties": false,
			"required": ["schema_version", "kind", "exported_at", "data"],
			"properties": {
				"schema_version": {"const": 1}, "kind": {"const": "glossary"},
				"exported_at": {"$ref": "#/$defs/time"},
				"data": {"type": "array", "items": {"$ref": "#/$defs/term"}}
			}
		},
		"history_file": {
			"type": "object", "additionalProperties": false,
			"required": ["schema_version", "kind", "exported_at", "data"],
			"properties": {
				"schema_version": {"const": 1}, "kind": {"const": "history"},
				"exported_at": {"$ref": "#/$defs/time"},
				"data": {"type": "array", "items": {"$ref": "#/$defs/history"}}
			}
		}
	}
}
```

导入器必须启用 format 校验，并额外校验 BCP47、UUIDv7、时间区间成对为空或 0<=start_ms<end_ms、items.ordinal 稠密、唯一主键和 term 业务唯一键。snapshot_hash 按 `{kind,title,snapshot}` 的 canonical_json 重算，禁止信任文件内的 hash。HistoryEntry.snapshot_json 就是上面的 snapshot，不包含外键、路径或抓取来源。目标文本缺失用 null，不用空串冒充已翻译。

导入模式固定为合并，不提供“清空后覆盖”。Settings 只覆盖 schema 白名单字段并递增 revision。GlossaryTerm 按业务唯一键合并，相同内容 no-op；同键冲突保留本地并输出冲突清单，用户编辑后可再次导入。同 id 不同业务键分配新 UUIDv7；同键更新成功时本地 revision+1，不信任外部 revision 作胜负。HistoryEntry 按重算 snapshot_hash 去重，同 ID 不同 hash 分配新 ID。导入历史 document_id=null，不重建可执行 Job 或资产。

整份文件先解析与校验，再单个写事务合并；JSON 有重复 key、未知字段、新 schema_version 或任何无效条目时整份拒绝。输入限 64 MiB、100000 条记录、单字段文本 1 MiB，这些是工程上限，不是性能实测。导出用临时文件原子 rename，导出前明确告知历史含原文和译文，不把“本地”写成“已加密”。

### 2.11 SQLite 生命周期与迁移

Rust 启动持有单实例数据根锁。另一个应用实例只唤醒现有窗口，不再打开写连接。一个写线程串行短事务，分页采用只读连接；每个连接都启用 foreign_keys、busy_timeout。WAL 不等于多写者调度器。

迁移按 PRAGMA user_version 顺序执行，脚本随版本内置，不接受任意 SQL 文件。启动先确认磁盘空间，用 SQLite backup API 建一致备份，再在 BEGIN IMMEDIATE 中迁移和设置 user_version。失败回滚并保留旧库，不进入写服务；给出 STORAGE_ERROR 和备份位置。新应用遇到更高 user_version 时拒绝打开写模式，不能自行降级。

备份和手动数据根复制必须关闭连接或用 SQLite backup API，不能只复制活跃的 transly.sqlite3 而丢 WAL。idle 和正常退出时做被动 checkpoint，长读连接不强制截断 WAL。资产清理先检查外键和 Translation 引用，再删除文件及记录；Document 删除、模型删除由明确用户命令执行，不由任务取消触发。磁盘满事务回滚，Job interrupted 或 failed，已提交的版本仍可读取。

### 2.12 语音录制的持久化模型

首版没有实时内存会话。语音入口先录制到临时音频，停止后才建立普通 Job；转写、分句、翻译和字幕导出全部复用批量管线。

```text
录制中：
	AudioCapture = {
		capture_id:string, source:"system_audio"|"microphone",
		device_id:string|null, started_at:Time,
		temp_asset:{kind:"audio",retention:"job_temp",mime_type:"audio/wav"}
	}
	每次开始录制使用新的 capture_id；同一时刻只有一个录制。

停止后：
	Document.kind = "speech"
	Document.source_ref = {type:"speech",session_label:string}
	Asset.kind = "audio", Asset.retention = "job_temp", Asset.job_id = 当前 Job.id
	Job.pipeline = "speech"
	Job.stage 路径 = capture_audio → ingest → vad → transcribe → segment
		→ screen_keywords → translate → reflow_subtitles → export → cleanup
```

- 录制中不建 Document、不建 Job、不启动任何推理，也没有 partial 事件。停止后才登记 `job_temp` 音频 Asset 并入队。
- ASR 以源音频绝对毫秒和稳定 chunk locator 提交已完成的 chunk；没有“当前句”可被覆盖。已提交的 Segment 与 Translation 是唯一结果。
- 用户显式“保存录音”调用 `retain_recording`，只把该 `job_temp` Asset 转为 persistent。未保存的录音在任务结束、取消或退出后由 cleanup 删除，不进入历史、日志与导出。
- 结果 Document 与 HistoryEntry 按 `history_enabled` 正常生成；历史快照不含音频、临时路径或捕获权限。
- 单个 WAV 最长 4 小时、≤2 GiB，开始前检查磁盘空间。权限拒绝、设备丢失或空间不足立即停止录制并保留已写部分；系统声音失败不自动切麦克风。
- 队列与批量任务同一套：多个录制各自成为 queued Job，同一时刻只运行一个重任务。关闭主窗口、隐藏托盘或关闭悬浮球都不取消已入队 Job。
- 字幕条不是 Job，也不属于本节模型。它的 `bar_session` 只有内存 cue 表、区域坐标与单调时钟，见 `20-desktop-integration.md` §4 与 `research/19-realtime-viability.md` §6.6。


## 流程

### 普通导入、翻译与导出

1. Rust 校验来源授权并将本地输入复制为 Asset。建 Document 与 queued Job，响应幂等结果。
2. Python 提取文本、时间轴和坐标。Rust 校验 origin_key、范围、页面引用和顺序，事务提交 Segment 与 TextBlock。结构提交后 revision+1。
3. screen_keywords 写入 Segment.flags 并更新 Document 摘要。命中项保留原文，进入 warnings。
4. 固定目标语言、质量、Profile revision、模型 hash、上下文和术语 hash。申请 GPU 租约。不可用进入 waiting_resource；本地推理失败记录 LOCAL_INFERENCE_FAILED，不切云。
5. 按页或句批次执行。漫画整页提供上下文但逐 Segment 返回 ID。Rust 拒绝重复或缺失 ID，原子插入 Translation、选择版本并推进 checkpoint。
6. 字幕根据选中版本重排 cue；图像根据 TextBlock mask 修复、排版。OCR 失败保留原图和 ASSET_MISSING 或 OCR_LOW_CONFIDENCE，不擦掉无法翻译的原字。
7. 导出前检查 stale、关键词规则、时间单调与几何引用。字幕 QA 不通过返回 SUBTITLE_QA_FAILED，保留可编辑结果，不输出带“成功”标记的无效文件。
8. 写临时输出并原子提交 Asset，运行 cleanup。按 history_enabled 保存文本快照，Job 进入终态并发布最后事件。

选中文本捕获失败按 #20 的用户动作链依次尝试剪贴板、截图 OCR，每次失败产生明确原因。OCR 没有可靠结果时显示原图及失败，不制造空 Segment 当成功译文。此降级只切换本机输入方式，不切换推理到云端。

### 断点恢复与取消

1. 应用启动恢复数据库并识别非终态 Job，不自动再次读 cookie、启动录音或请求云端。
2. resume 校验原输入及 checkpoint。可重建缓存缺失只重跑依赖阶段，输入变化要求新 Job，易失参数缺失进入 waiting_input。
3. generation 递增后重新调度未提交单元。已提交的 unit_key 直接复用，丢弃上次进程结果。
4. 取消事务先设置 cancel_requested，再撤销运行请求和 GPU 等待。未提交结果不落库。
5. cleanup 成功或记录清理警告后变 cancelled。用户已完成译文和源 Asset 保留，删除需要另一个显式命令。

### 术语更新与录制历史

1. 术语导入先完整校验再合并。成功更新使对应语对 glossary_fingerprint 改变，不自动推理。
2. Document 查询显示 stale 数量。用户重翻译时只调度失效模型版本；人工版本保留并提示。
3. 录制停止后任务入队，转写与翻译按普通 Job 提交 Segment 与 Translation。没有 memory Segment，也没有 partial 显示。
4. 未显式“保存录音”时，cleanup 删除 `job_temp` 音频；结果 Document 与 HistoryEntry 按 `history_enabled` 保留，历史快照不含音频或临时路径。
5. 导出历史按 schema 白名单生成 JSON。导入在另一台机器只恢复可读快照，不尝试恢复录音、cookie 或 Job。

## 验收

以下是实现票必须自动化覆盖的 pass/fail 断言，本设计票未运行实现测试。

1. 六类 Pipeline 都有合法入口、Stage 路径、失败分支和终态；未知 pipeline、stage、状态迁移被拒绝。
2. 同一 Document 包含重复台词时具有不同 Segment.id；同一句重翻译两次保留两个 Translation，Segment.id 与 TextBlock.id 不变。
3. 一句跨两页 PDF 只有一个 Segment、至少两个不同 page_index 的 TextBlock。两次以不同 DPI 渲染后，归一化位置不变；CropBox 和 90 度旋转样本回填落在原字区域。
4. 漫画面板右到左与竖排列右到左分别有排序 fixture。人工调序后再次 OCR 不覆盖 order_source=user。
5. 一个源 cue 能关联两句，一个句子能生成两个目标 cue。源 cue ID 不因重翻译改变。输出 start_ms<end_ms、单调且无重叠；超出 CPS、行长或时长上限时导出失败或显式 QA 标记，不静默截断。
6. 关键词命中后未产生对应模型调用、Translation 或修复 mask 应用。原文仍可读，Document.flags 与 Segment 命中计数一致，Job 发 KEYWORD_BLOCKED。不存在敏感模式设置字段。
7. 同 client_request_id 重复创建只返回同一个 Job；同 ID 不同输入报 REVISION_CONFLICT。一次已提交单元被重发不新增 Translation 版本或重复 cue。
8. 在输出 rename 前、rename 后事务前、事务后分别模拟崩溃。重启不引用半文件，不重复版本，孤立文件可清理，已提交 checkpoint 可复用。
9. Job generation=2 时收到 generation=1 的结果，SQLite 内容不变。取消请求后迟到结果同样不得提交，已提交内容保留。
10. 本地失败不触发任何云调用。cloud_enabled=false 时显式云 Job 也报 PROVIDER_DISABLED；开启云但本次选本地时仍不回退云。
11. 修改语对术语使对应模型版本 stale。相邻两句源文改变影响窗口内版本，漫画任一气泡改变影响同页版本；人工译文不被自动覆盖。
12. list_segments 最多返回 100 条且响应不超过 768 KiB，巨型正文用 text_ref 与 Unicode scalar 范围读取，不截断 ID 或正文冒充完整值。结构变更后的旧 cursor 返回 CURSOR_STALE。进度事件不含正文、绝对路径、cookie 或 key，乱序事件不倒退前端状态。
13. SQLite foreign_keys 在每个连接生效。迁移中断可回滚，较新 user_version 拒绝写入，活跃库备份可重开且不丢最后已提交事务。
14. 三种导出文件通过 schema 校验；重复导入不增加重复术语或历史。非法单项导致整份回滚，同键冲突报告且不覆盖本地。设置导入不启用云或恢复凭据。
15. 录制停止前没有 Document、Job、Segment 或任何推理调用；停止后音频以 `job_temp` Asset 入队，转写只提交完整 chunk。未显式“保存录音”时任务结束、取消和退出后音频文件被删除，历史与导出不含音频或临时路径；显式保存只转音频 Asset，不复制成第二份业务数据。
16. 达到 4 小时、2 GiB 或磁盘空间不足时在开始录制前拒绝，或停止录制并保留已写部分；系统声音失败不自动切麦克风。多个录制各自排队，关闭窗口或悬浮球不取消已入队 Job。
17. #16 能仅凭 Asset.id、ProviderProfile.revision、execution_fingerprint 管理模型；#18 视频链接仅使用通用 Job 与临时 Asset；#20 能凭 Job 快照与分页重建窗口，安装位置变化不影响持久相对资产引用。

## 待拍板

无。

## 证据与假设

- [已定] 个人自用、无账号、仅 macOS 与 Windows、默认本地、云 BYOK 默认关闭、本地失败不转云。来自任务约束与 `00-synthesis.md` §2–§4、§8。仓库早期 AGENTS.md 的四端范围不覆盖本次已定桌面范围。
- [已定] 六类入口和字幕优先取自 `00-synthesis.md` §3、`06-asr-subtitles.md` §0.3。视频 cookie 只用于单条当前登录态解析，不作为可持久化输入，参见 `10-browser-cookies.md` §一、§五。
- [已定] OCR 检测坐标、文字 mask、右到左及竖排是回填前提，见 `03-ocr.md` §2、§3；取色与 LaMa、气泡内排版见 `04-image-pipeline.md` §2、§3、§4。本设计不采用研究中列出的 AOT-GAN 或 PyMuPDF。
- [已定] PDF 页渲染、文本提取和装配采用宽松许可栈，见 `05-pdf.md` §2–§6。句级与整页上下文、三档质量、先译后拼双语见 `12-translation-quality.md` §一、§四。
- [推断] UUIDv7、单库、Rust 唯一写入者、版本 fingerprint、保守术语失效、原子 checkpoint 与 JSON 合并规则是本票设计，不是研究实测结论。选择单库时 Jev 返回 single_library，confidence=0.994；不据此声称实现已经验证。
- [已定] 实时字幕移出首版，语音入口改为录制后排队转写；录制、画面字幕和字幕条对齐以 `research/19-realtime-viability.md` §5–§7 为准。没有 memory Job、partial 发布或常驻识别会话。
- [推断] 导入大小限制、100ms 进度合并与 4 小时/2 GiB 录制上限是工程保护值。它们不替代真机转写耗时与磁盘预检。
- [待测] 归一化几何在旋转 PDF、扫描漫画和高 DPI 截图上的回填误差，按 `03-ocr.md` §5、`05-pdf.md` §11 验证。此项影响组件质量，不改变坐标契约。
- [待测] 两小时音频的 ASR chunk 重叠去重、字幕时间漂移和 SQLite 长任务内存，按 `06-asr-subtitles.md` §5、§7 验证。失败必须调整实现或参数，不放宽数据完整性规则。

## 新实体提议

无。BBox、Range、checkpoint、source_ref、provenance 是值结构，SubtitleCueSegment 是关联表，model catalog 是 #16 的技术配置。Project 与 Workspace 明确不引入。
