-- What the last property list was limited to, as JSON, so "show more" keeps it.
ALTER TABLE leads ADD COLUMN list_filter TEXT NOT NULL DEFAULT '';
