-- Ad campaigns, which lead came from which one, and sales.

CREATE TABLE campaigns (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL REFERENCES builders (id),
    -- Random. The link is /c/builder?ad=code, and it never changes.
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    source TEXT NOT NULL,
    starts_on TEXT NOT NULL,
    -- Empty if it goes on until somebody stops it.
    ends_on TEXT,
    project_id INTEGER,
    active INTEGER NOT NULL DEFAULT 1,
    -- What the ads cost in total. Only owners see it.
    spend_rupees INTEGER,
    -- Made by the demo-data command.
    demo INTEGER NOT NULL DEFAULT 0,
    UNIQUE (id, builder_id),
    FOREIGN KEY (project_id, builder_id) REFERENCES projects (id, builder_id)
);
CREATE INDEX campaigns_builder_id ON campaigns (builder_id);

-- One row for each lead that ever came through a campaign.
CREATE TABLE lead_campaigns (
    lead_id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    -- The campaign that brought the lead. Empty if the buyer was here before that.
    first_id INTEGER,
    -- Empty only after its demo data was removed.
    latest_id INTEGER,
    latest_at TEXT NOT NULL,
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (first_id, builder_id) REFERENCES campaigns (id, builder_id),
    FOREIGN KEY (latest_id, builder_id) REFERENCES campaigns (id, builder_id)
);
CREATE INDEX lead_campaigns_first_id ON lead_campaigns (first_id);

-- A sale is only ever made by a person. An undone one stays as a record.
CREATE TABLE sales (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    lead_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    sold_on TEXT NOT NULL,
    price_rupees INTEGER,
    -- Empty only for demo data.
    created_by INTEGER,
    created_at TEXT NOT NULL,
    undone_by INTEGER,
    undone_at TEXT,
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (project_id, builder_id) REFERENCES projects (id, builder_id),
    FOREIGN KEY (created_by, builder_id) REFERENCES users (id, builder_id),
    FOREIGN KEY (undone_by, builder_id) REFERENCES users (id, builder_id)
);
CREATE UNIQUE INDEX sales_one_per_lead ON sales (lead_id) WHERE undone_at IS NULL;
CREATE INDEX sales_builder_id ON sales (builder_id);

ALTER TABLE leads ADD COLUMN demo INTEGER NOT NULL DEFAULT 0;
