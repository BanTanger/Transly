-- Keyless machine translation: `google-web` (clients5.google.com) and
-- `microsoft-edge` (edge.microsoft.com).
--
-- SQLite cannot alter a CHECK constraint, so the table is rebuilt in the order
-- the SQLite documentation prescribes: create the replacement, copy every row,
-- drop the original, rename the replacement. `migrate()` turns foreign keys off
-- for the rebuild and runs `pragma_foreign_key_check` before the commit, so the
-- three tables that reference a profile keep their rows and their references.
--
-- Both seeded profiles are `auth_style='none'` with a NULL `api_key_ref`: the
-- adapters send no credential at all. Google's free endpoint becomes the
-- default so a fresh cloud call needs no key. The JSON columns use the same
-- shape a stored profile exports to, so the rows load through
-- `get_provider_profile` and pass `ProviderProfile::validate()`.

CREATE TABLE provider_profile_new (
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

INSERT INTO provider_profile (
	id, name, kind, revision, enabled, protocol, base_url, api_key_ref, auth_style,
	model_ref, models_json, capabilities_json, pricing_json, limits_json,
	defaults_json, transport_json, headers_json, runtime_json, created_at, updated_at
) VALUES
(
	'019ba100-0000-7000-8000-00000000b001',
	'Google 翻译（免费）',
	'cloud',
	1,
	1,
	'google-web',
	'https://clients5.google.com/translate_a/t',
	NULL,
	'none',
	NULL,
	'{"translate":"nmt","structured":null,"fast":null,"vision":null}',
	'{"stream":false,"json_object":false,"json_schema":false,"thinking_toggle":false,"effort_levels":[],"vision":false,"max_context":null}',
	'{"input":null,"output":null,"cache_read":null,"currency":"USD"}',
	'{"rpm":null,"tpm":null,"concurrency":null,"rpd":null}',
	'{"temperature":0.2,"max_tokens":4096,"thinking":false,"effort":"none","response_format":"none"}',
	'{"timeout_ms":60000,"max_retries":2,"proxy_ref":null}',
	'{"HTTP-Referer":null,"X-Title":null}',
	'null',
	'2026-12-08T00:00:00.000Z',
	'2026-12-08T00:00:00.000Z'
),
(
	'019ba100-0000-7000-8000-00000000b002',
	'Microsoft 翻译（免费）',
	'cloud',
	1,
	1,
	'microsoft-edge',
	'https://edge.microsoft.com/translate/translatetext',
	NULL,
	'none',
	NULL,
	'{"translate":"nmt","structured":null,"fast":null,"vision":null}',
	'{"stream":false,"json_object":false,"json_schema":false,"thinking_toggle":false,"effort_levels":[],"vision":false,"max_context":null}',
	'{"input":null,"output":null,"cache_read":null,"currency":"USD"}',
	'{"rpm":null,"tpm":null,"concurrency":null,"rpd":null}',
	'{"temperature":0.2,"max_tokens":4096,"thinking":false,"effort":"none","response_format":"none"}',
	'{"timeout_ms":60000,"max_retries":2,"proxy_ref":null}',
	'{"HTTP-Referer":null,"X-Title":null}',
	'null',
	'2026-12-08T00:00:00.000Z',
	'2026-12-08T00:00:00.000Z'
);

-- Only a database that has not selected a provider adopts the seeded engine;
-- an operator who already picked one keeps it. A fresh install starts with a
-- NULL selection, so it lands on a working engine with no setup.
UPDATE settings
SET default_provider_profile_id = '019ba100-0000-7000-8000-00000000b001',
    revision = revision + 1
WHERE id = 1
  AND default_provider_profile_id IS NULL;
