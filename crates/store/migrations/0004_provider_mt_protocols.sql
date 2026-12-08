-- Machine-translation protocols: `google-translate` and `azure-translator`.
--
-- SQLite cannot alter a CHECK constraint, so the table is rebuilt in the order
-- the SQLite documentation prescribes: create the replacement, copy every row,
-- drop the original, rename the replacement. `migrate()` turns foreign keys off
-- for the rebuild and runs `pragma_foreign_key_check` before the commit, so the
-- three tables that reference a profile keep their rows and their references.

CREATE TABLE provider_profile_new (
	id TEXT PRIMARY KEY,
	name TEXT NOT NULL,
	kind TEXT NOT NULL CHECK(kind IN ('local','cloud')),
	revision INTEGER NOT NULL CHECK(revision >= 1),
	enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
	protocol TEXT NOT NULL CHECK(protocol IN ('llama-server','openai-chat','openai-responses','anthropic-messages','gemini-native','google-translate','azure-translator')),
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

INSERT INTO provider_profile_new (
	id, name, kind, revision, enabled, protocol, base_url, api_key_ref, auth_style,
	model_ref, models_json, capabilities_json, pricing_json, limits_json,
	defaults_json, transport_json, headers_json, runtime_json, created_at, updated_at
)
SELECT
	id, name, kind, revision, enabled, protocol, base_url, api_key_ref, auth_style,
	model_ref, models_json, capabilities_json, pricing_json, limits_json,
	defaults_json, transport_json, headers_json, runtime_json, created_at, updated_at
FROM provider_profile;

DROP TABLE provider_profile;

ALTER TABLE provider_profile_new RENAME TO provider_profile;
