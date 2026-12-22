-- All dates and times are India time.

CREATE TABLE leads (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    area TEXT,
    bhk INTEGER,
    max_price_lakh INTEGER
);

CREATE TABLE projects (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    area TEXT NOT NULL,
    bhk INTEGER NOT NULL,
    price_lakh INTEGER NOT NULL
);

CREATE TABLE site_visits (
    id INTEGER PRIMARY KEY,
    lead_id INTEGER NOT NULL REFERENCES leads (id),
    project_id INTEGER NOT NULL REFERENCES projects (id),
    visit_date TEXT NOT NULL,
    visit_time TEXT NOT NULL,
    -- One visit per lead, project and day.
    UNIQUE (lead_id, project_id, visit_date)
);

CREATE TABLE alerts (
    id INTEGER PRIMARY KEY,
    lead_id INTEGER NOT NULL REFERENCES leads (id),
    -- Only set for visit_booked alerts.
    visit_id INTEGER UNIQUE REFERENCES site_visits (id),
    reason TEXT NOT NULL,
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX alerts_lead_id ON alerts (lead_id);

CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    lead_id INTEGER NOT NULL REFERENCES leads (id),
    sender TEXT NOT NULL CHECK (sender IN ('buyer', 'ai')),
    body TEXT NOT NULL,
    sent_at TEXT NOT NULL
);

CREATE INDEX messages_lead_id ON messages (lead_id, id);
