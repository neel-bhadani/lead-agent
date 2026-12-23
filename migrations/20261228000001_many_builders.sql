-- Many builders in one app. Every table with a builder's data gets a builder_id, and
-- everything saved so far belongs to the first builder, Demo Homes.
--
-- Rows that point to each other use both columns, such as (lead_id, builder_id). So the
-- database itself refuses a visit that joins a lead and a property of two builders.

CREATE TABLE builders (
    id INTEGER PRIMARY KEY,
    -- Our own label. Buyers see the name from the builder's settings.
    name TEXT NOT NULL,
    -- The chat link is /c/slug. It never changes.
    slug TEXT NOT NULL UNIQUE CHECK (slug <> '' AND slug NOT GLOB '*[^a-z0-9-]*'),
    active INTEGER NOT NULL DEFAULT 1,
    monthly_leads INTEGER NOT NULL DEFAULT 500,
    monthly_ai_calls INTEGER NOT NULL DEFAULT 5000
);
INSERT INTO builders (id, name, slug) VALUES (1, 'Demo Homes', 'demo-homes');

CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    -- Empty only for a platform admin.
    builder_id INTEGER REFERENCES builders (id),
    role TEXT NOT NULL CHECK (role IN ('admin', 'owner', 'staff')),
    name TEXT NOT NULL,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    -- Argon2, with its own salt.
    password_hash TEXT NOT NULL,
    -- Somebody else made this password, so the user must choose a new one.
    must_change INTEGER NOT NULL DEFAULT 0,
    active INTEGER NOT NULL DEFAULT 1,
    CHECK ((role = 'admin') = (builder_id IS NULL))
);
CREATE INDEX users_builder_id ON users (builder_id);

CREATE TABLE login_sessions (
    -- Only a hash of the cookie, like web_sessions.
    token_hash TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users (id),
    ends_at TEXT NOT NULL
);
CREATE INDEX login_sessions_user_id ON login_sessions (user_id);

-- One row for each builder and month, such as '2026-12'.
CREATE TABLE ai_usage (
    builder_id INTEGER NOT NULL REFERENCES builders (id),
    month TEXT NOT NULL,
    calls INTEGER NOT NULL,
    PRIMARY KEY (builder_id, month)
);

-- SQLite can't add these rules to an existing table, so every table is made again.
-- First copy everything, then remove the old tables, starting with those that point
-- to others.
CREATE TABLE old_leads AS SELECT * FROM leads;
CREATE TABLE old_messages AS SELECT * FROM messages;
CREATE TABLE old_lead_answers AS SELECT *, rowid AS position FROM lead_answers;
CREATE TABLE old_web_sessions AS SELECT * FROM web_sessions;
CREATE TABLE old_projects AS SELECT * FROM projects;
CREATE TABLE old_custom_fields AS SELECT * FROM custom_fields;
CREATE TABLE old_project_fields AS SELECT * FROM project_fields;
CREATE TABLE old_site_visits AS SELECT * FROM site_visits;
CREATE TABLE old_pending_visits AS SELECT * FROM pending_visits;
CREATE TABLE old_alerts AS SELECT * FROM alerts;
CREATE TABLE old_settings AS SELECT * FROM settings;
CREATE TABLE old_seeds AS SELECT * FROM seeds;
CREATE TABLE old_crm_connection AS SELECT * FROM crm_connection;
CREATE TABLE old_crm_leads AS SELECT * FROM crm_leads;
CREATE TABLE old_crm_queue AS SELECT * FROM crm_queue;

DROP TABLE crm_queue;
DROP TABLE crm_leads;
DROP TABLE crm_connection;
DROP TABLE seeds;
DROP TABLE settings;
DROP TABLE alerts;
DROP TABLE pending_visits;
DROP TABLE site_visits;
DROP TABLE project_fields;
DROP TABLE custom_fields;
DROP TABLE projects;
DROP TABLE web_sessions;
DROP TABLE lead_answers;
DROP TABLE messages;
DROP TABLE leads;

CREATE TABLE leads (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL REFERENCES builders (id),
    name TEXT NOT NULL,
    contact_name TEXT,
    phone TEXT,
    property_type TEXT,
    area TEXT,
    bhk INTEGER,
    budget_rupees INTEGER,
    created_at TEXT,
    -- Empty if the buyer only filled in the contact form. Counts for the monthly limit.
    chat_started_at TEXT,
    failed_searches INTEGER NOT NULL DEFAULT 0,
    failed_search_message INTEGER,
    list_start INTEGER NOT NULL DEFAULT 0,
    list_message INTEGER,
    list_filter TEXT NOT NULL DEFAULT '',
    -- Lets other tables point to a lead together with its builder.
    UNIQUE (id, builder_id)
);
CREATE INDEX leads_builder_id ON leads (builder_id, chat_started_at);
INSERT INTO leads (id, builder_id, name, contact_name, phone, property_type, area, bhk,
        budget_rupees, created_at, chat_started_at, failed_searches,
        failed_search_message, list_start, list_message, list_filter)
    SELECT id, 1, name, contact_name, phone, property_type, area, bhk,
        budget_rupees, created_at, created_at, failed_searches,
        failed_search_message, list_start, list_message, list_filter
    FROM old_leads;

CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    lead_id INTEGER NOT NULL,
    sender TEXT NOT NULL CHECK (sender IN ('buyer', 'ai')),
    body TEXT NOT NULL,
    sent_at TEXT NOT NULL,
    client_id TEXT,
    reply_to INTEGER,
    cards TEXT,
    UNIQUE (id, builder_id),
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (reply_to, builder_id) REFERENCES messages (id, builder_id)
);
CREATE INDEX messages_lead_id ON messages (lead_id, id);
CREATE UNIQUE INDEX messages_client_id ON messages (lead_id, client_id);
CREATE INDEX messages_reply_to ON messages (reply_to);
INSERT INTO messages (id, builder_id, lead_id, sender, body, sent_at, client_id, reply_to, cards)
    SELECT id, 1, lead_id, sender, body, sent_at, client_id, reply_to, cards
    FROM old_messages ORDER BY id;

CREATE TABLE lead_answers (
    builder_id INTEGER NOT NULL,
    lead_id INTEGER NOT NULL,
    question TEXT NOT NULL,
    answer TEXT NOT NULL,
    PRIMARY KEY (lead_id, question),
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id)
);
INSERT INTO lead_answers (builder_id, lead_id, question, answer)
    SELECT 1, lead_id, question, answer FROM old_lead_answers ORDER BY position;

CREATE TABLE web_sessions (
    token_hash TEXT PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    lead_id INTEGER NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id)
);
INSERT INTO web_sessions (token_hash, builder_id, lead_id, created_at)
    SELECT token_hash, 1, lead_id, created_at FROM old_web_sessions;

CREATE TABLE projects (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL REFERENCES builders (id),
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
    UNIQUE (id, builder_id),
    -- Two builders may use the same CRM service.
    UNIQUE (builder_id, source, crm_id)
);
CREATE UNIQUE INDEX projects_own_name ON projects (builder_id, name) WHERE source = '';
INSERT INTO projects (id, builder_id, source, crm_id, name, status, area, kind, bhk,
        price_rupees, size_sqft, possession_date)
    SELECT id, 1, source, crm_id, name, status, area, kind, bhk,
        price_rupees, size_sqft, possession_date
    FROM old_projects;

CREATE TABLE custom_fields (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL REFERENCES builders (id),
    name TEXT NOT NULL COLLATE NOCASE,
    kind TEXT NOT NULL CHECK (kind IN ('text', 'number', 'yes_no', 'list')),
    searchable INTEGER NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    UNIQUE (id, builder_id),
    UNIQUE (builder_id, name)
);
INSERT INTO custom_fields (id, builder_id, name, kind, searchable, active)
    SELECT id, 1, name, kind, searchable, active FROM old_custom_fields;

CREATE TABLE project_fields (
    builder_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    field_id INTEGER NOT NULL,
    -- JSON: "East", 2, true or ["Gym", "Pool"].
    value TEXT NOT NULL,
    PRIMARY KEY (project_id, field_id),
    FOREIGN KEY (project_id, builder_id) REFERENCES projects (id, builder_id),
    FOREIGN KEY (field_id, builder_id) REFERENCES custom_fields (id, builder_id)
);
CREATE INDEX project_fields_builder_id ON project_fields (builder_id);
INSERT INTO project_fields (builder_id, project_id, field_id, value)
    SELECT 1, project_id, field_id, value FROM old_project_fields;

CREATE TABLE site_visits (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    lead_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    visit_date TEXT NOT NULL,
    visit_time TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'booked' CHECK (state IN ('booked', 'requested', 'refused')),
    UNIQUE (id, builder_id),
    -- One visit per lead, project and day.
    UNIQUE (lead_id, project_id, visit_date),
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (project_id, builder_id) REFERENCES projects (id, builder_id)
);
CREATE INDEX site_visits_builder_id ON site_visits (builder_id);
INSERT INTO site_visits (id, builder_id, lead_id, project_id, visit_date, visit_time, state)
    SELECT id, 1, lead_id, project_id, visit_date, visit_time, state FROM old_site_visits;

CREATE TABLE pending_visits (
    lead_id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    visit_date TEXT NOT NULL,
    visit_time TEXT NOT NULL,
    proposed_at TEXT NOT NULL,
    -- The newest message at that moment. Only later messages can confirm.
    last_message_id INTEGER NOT NULL,
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (project_id, builder_id) REFERENCES projects (id, builder_id)
);
INSERT INTO pending_visits (lead_id, builder_id, project_id, visit_date, visit_time,
        proposed_at, last_message_id)
    SELECT lead_id, 1, project_id, visit_date, visit_time, proposed_at, last_message_id
    FROM old_pending_visits;

CREATE TABLE alerts (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    lead_id INTEGER NOT NULL,
    -- Only set for alerts about a visit.
    visit_id INTEGER UNIQUE,
    reason TEXT NOT NULL,
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL,
    done_at TEXT,
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (visit_id, builder_id) REFERENCES site_visits (id, builder_id)
);
CREATE INDEX alerts_lead_id ON alerts (lead_id);
CREATE INDEX alerts_builder_id ON alerts (builder_id);
INSERT INTO alerts (id, builder_id, lead_id, visit_id, reason, summary, created_at, done_at)
    SELECT id, 1, lead_id, visit_id, reason, summary, created_at, done_at FROM old_alerts;

-- FAQs, buyer questions and alert contacts are in here too, as JSON.
CREATE TABLE settings (
    builder_id INTEGER PRIMARY KEY REFERENCES builders (id),
    data TEXT NOT NULL
);
INSERT INTO settings (builder_id, data) SELECT 1, data FROM old_settings;

CREATE TABLE seeds (
    builder_id INTEGER NOT NULL REFERENCES builders (id),
    name TEXT NOT NULL,
    PRIMARY KEY (builder_id, name)
);
INSERT INTO seeds (builder_id, name) SELECT 1, name FROM old_seeds;

CREATE TABLE crm_connection (
    builder_id INTEGER PRIMARY KEY REFERENCES builders (id),
    source TEXT NOT NULL DEFAULT '',
    url TEXT NOT NULL DEFAULT '',
    mapping TEXT NOT NULL DEFAULT '{}',
    last_sync_at TEXT,
    sync_ok INTEGER NOT NULL DEFAULT 1,
    sync_note TEXT NOT NULL DEFAULT '',
    -- The builder's CRM key, encrypted with MASTER_KEY.
    locked_key BLOB
);
INSERT INTO crm_connection (builder_id, source, url, mapping, last_sync_at, sync_ok, sync_note)
    SELECT 1, source, url, mapping, last_sync_at, sync_ok, sync_note FROM old_crm_connection;

CREATE TABLE crm_leads (
    builder_id INTEGER NOT NULL,
    source TEXT NOT NULL,
    lead_id INTEGER NOT NULL,
    crm_id TEXT NOT NULL,
    PRIMARY KEY (source, lead_id),
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id)
);
INSERT INTO crm_leads (builder_id, source, lead_id, crm_id)
    SELECT 1, source, lead_id, crm_id FROM old_crm_leads;

CREATE TABLE crm_queue (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    source TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('lead', 'visit', 'alert')),
    lead_id INTEGER NOT NULL,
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
    last_error TEXT,
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id)
);
CREATE INDEX crm_queue_state ON crm_queue (builder_id, state, lead_id);
INSERT INTO crm_queue (id, builder_id, source, kind, lead_id, item_id, request_id, state,
        taken, request, attempts, next_try_at, last_error)
    SELECT id, 1, source, kind, lead_id, item_id, request_id, state,
        taken, request, attempts, next_try_at, last_error
    FROM old_crm_queue;

DROP TABLE old_leads;
DROP TABLE old_messages;
DROP TABLE old_lead_answers;
DROP TABLE old_web_sessions;
DROP TABLE old_projects;
DROP TABLE old_custom_fields;
DROP TABLE old_project_fields;
DROP TABLE old_site_visits;
DROP TABLE old_pending_visits;
DROP TABLE old_alerts;
DROP TABLE old_settings;
DROP TABLE old_seeds;
DROP TABLE old_crm_connection;
DROP TABLE old_crm_leads;
DROP TABLE old_crm_queue;
