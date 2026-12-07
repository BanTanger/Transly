-- Canonical schema v1 from docs/design/15-data-model.md §2.3.
-- Every table, foreign key, CHECK and index in this file is part of the
-- frozen storage contract. Connection pragmas live in database/mod.rs; they
-- are per-connection settings and are not schema objects.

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
	protocol TEXT NOT NULL CHECK(protocol IN ('llama-server','openai-chat','openai-responses','anthropic-messages','gemini-native')),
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
