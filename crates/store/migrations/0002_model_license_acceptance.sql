-- Model license acceptances (docs/design/16-model-manager.md §4 and §9).
--
-- One row per catalog entry. The row is bound to the exact license text digest
-- the user read; a changed text digest makes the stored row unusable and the
-- writer deletes it when a new text is accepted, so a reintroduced old text
-- cannot resurrect an earlier acceptance.

CREATE TABLE model_license_acceptance (
	catalog_id TEXT NOT NULL,
	license_text_sha256 TEXT NOT NULL,
	declaration TEXT NOT NULL CHECK(declaration IN ('region_applicable','region_restricted','private_use')),
	accepted_at TEXT NOT NULL,
	PRIMARY KEY (catalog_id, license_text_sha256)
) STRICT;

CREATE INDEX model_license_acceptance_catalog ON model_license_acceptance(catalog_id);
