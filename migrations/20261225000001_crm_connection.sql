-- Prices are now exact rupees, and a property can be a copy from a CRM. The name must
-- only be unique among the builder's own properties, and SQLite can't change that on a
-- table, so this makes the table again with the same ids.
PRAGMA defer_foreign_keys = ON;
CREATE TABLE old_projects AS SELECT * FROM projects;
DROP TABLE projects;
CREATE TABLE projects (
    id INTEGER PRIMARY KEY,
    -- Empty for our own properties, or the address of the CRM it was copied from.
    source TEXT NOT NULL DEFAULT '',
    -- The CRM's own id, as JSON: 12 or "A-12".
    crm_id TEXT,
    name TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'Available' CHECK (status IN ('Available', 'Sold', 'Hidden')),
    area TEXT NOT NULL,
    kind TEXT NOT NULL,
    bhk INTEGER,
    price_rupees INTEGER NOT NULL,
    size_sqft INTEGER,
    possession_date TEXT,
    UNIQUE (source, crm_id)
);
INSERT INTO projects (id, name, status, area, kind, bhk, price_rupees, size_sqft, possession_date)
    SELECT id, name, status, area, kind, bhk, price_lakh * 100000, size_sqft, possession_date
    FROM old_projects;
DROP TABLE old_projects;
CREATE UNIQUE INDEX projects_own_name ON projects (name) WHERE source = '';

-- requested: saved here, but the CRM has not accepted it yet.
ALTER TABLE site_visits ADD COLUMN state TEXT NOT NULL DEFAULT 'booked'
    CHECK (state IN ('booked', 'requested', 'refused'));

-- One row. source is empty in Built-in mode, or the CRM's address in Connected mode.
CREATE TABLE crm_connection (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    source TEXT NOT NULL DEFAULT '',
    url TEXT NOT NULL DEFAULT '',
    mapping TEXT NOT NULL DEFAULT '{}',
    last_sync_at TEXT,
    sync_ok INTEGER NOT NULL DEFAULT 1,
    sync_note TEXT NOT NULL DEFAULT ''
);
INSERT INTO crm_connection (id) VALUES (1);

-- The id that the CRM gave to each of our leads.
CREATE TABLE crm_leads (
    source TEXT NOT NULL,
    lead_id INTEGER NOT NULL REFERENCES leads (id),
    crm_id TEXT NOT NULL,
    PRIMARY KEY (source, lead_id)
);

-- Changes for the CRM, sent in order for each lead.
CREATE TABLE crm_queue (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('lead', 'visit', 'alert')),
    lead_id INTEGER NOT NULL REFERENCES leads (id),
    -- The id of the lead, visit or alert.
    item_id INTEGER NOT NULL,
    -- Sent with every try, so the CRM can see that it is the same change.
    request_id TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'failed', 'sent', 'refused')),
    -- Set just before the data is read. Later changes then need a new row.
    taken INTEGER NOT NULL DEFAULT 0,
    -- The exact request, kept while the CRM may already have received it.
    request TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_try_at TEXT,
    last_error TEXT
);
CREATE INDEX crm_queue_state ON crm_queue (state, lead_id);
