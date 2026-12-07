-- Tasks removed from the launcher list.
--
-- The Job row, its Document and its artifacts stay intact so a mistaken swipe
-- never destroys translation data. `list_jobs` excludes a hidden Job; the
-- launcher has no restore surface yet, so this is a one-way UI removal.

CREATE TABLE hidden_job (
	job_id TEXT PRIMARY KEY REFERENCES job(id) ON DELETE CASCADE,
	hidden_at TEXT NOT NULL
) STRICT;
