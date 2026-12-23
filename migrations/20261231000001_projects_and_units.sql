-- One builder has many projects, and each project has many unit types, such as "2 BHK Flat"
-- or "Shop". Until now one row in projects was one property. Each of them becomes a
-- project with one unit type that has the same id, so nothing loses its place.
--
-- One row in units is a type and not one single flat. A list of every flat can be added
-- later as a table that points to units.

CREATE TABLE units (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    -- The CRM's own id, as JSON. Empty for our own ones.
    crm_id TEXT,
    kind TEXT NOT NULL,
    bhk INTEGER,
    size_sqft INTEGER,
    price_from INTEGER NOT NULL,
    price_to INTEGER,
    units_left INTEGER,
    status TEXT NOT NULL DEFAULT 'Available'
        CHECK (status IN ('Available', 'Sold out', 'Hidden')),
    UNIQUE (id, builder_id),
    -- Lets a visit or sale point to a unit type together with its project.
    UNIQUE (id, project_id, builder_id),
    FOREIGN KEY (project_id, builder_id) REFERENCES projects (id, builder_id)
);
CREATE INDEX units_project_id ON units (project_id);
INSERT INTO units (id, builder_id, project_id, crm_id, kind, bhk, size_sqft, price_from, status)
    SELECT id, builder_id, id, crm_id, kind, bhk, size_sqft, price_rupees,
        CASE status WHEN 'Sold' THEN 'Sold out' ELSE status END
    FROM projects;

ALTER TABLE projects ADD COLUMN type TEXT NOT NULL DEFAULT 'Other';
-- Empty means that nobody told us. We never guess these.
ALTER TABLE projects ADD COLUMN stage TEXT
    CHECK (stage IN ('Upcoming', 'Under construction', 'Ready'));
ALTER TABLE projects ADD COLUMN city TEXT;
ALTER TABLE projects ADD COLUMN address TEXT;
ALTER TABLE projects ADD COLUMN rera TEXT;
ALTER TABLE projects ADD COLUMN description TEXT;
-- JSON, such as ["Gym", "Lift"].
ALTER TABLE projects ADD COLUMN amenities TEXT NOT NULL DEFAULT '[]';
-- 0 is Hidden: buyers never hear about any of it.
ALTER TABLE projects ADD COLUMN active INTEGER NOT NULL DEFAULT 1;
ALTER TABLE projects ADD COLUMN demo INTEGER NOT NULL DEFAULT 0;
UPDATE projects SET active = status <> 'Hidden', type = CASE kind
    WHEN 'Flat' THEN 'Apartment' WHEN 'Villa' THEN 'Villas' WHEN 'Plot' THEN 'Plots'
    WHEN 'Shop' THEN 'Commercial' WHEN 'Office' THEN 'Commercial' ELSE 'Other' END;
ALTER TABLE projects DROP COLUMN status;
ALTER TABLE projects DROP COLUMN kind;
ALTER TABLE projects DROP COLUMN bhk;
ALTER TABLE projects DROP COLUMN price_rupees;
ALTER TABLE projects DROP COLUMN size_sqft;

-- The builder's custom features belong to a unit type.
CREATE TABLE unit_fields (
    builder_id INTEGER NOT NULL,
    unit_id INTEGER NOT NULL,
    field_id INTEGER NOT NULL,
    -- JSON: "East", 2, true or ["Gym", "Pool"].
    value TEXT NOT NULL,
    PRIMARY KEY (unit_id, field_id),
    FOREIGN KEY (unit_id, builder_id) REFERENCES units (id, builder_id),
    FOREIGN KEY (field_id, builder_id) REFERENCES custom_fields (id, builder_id)
);
CREATE INDEX unit_fields_builder_id ON unit_fields (builder_id);
INSERT INTO unit_fields (builder_id, unit_id, field_id, value)
    SELECT builder_id, project_id, field_id, value FROM project_fields;
DROP TABLE project_fields;

-- Visits and sales are for a project and one of its unit types. SQLite can't add that rule
-- to an existing table, so these are made again with the same ids. ON UPDATE CASCADE: if a
-- CRM moves a unit type to another project, its visits and sales go along.
CREATE TABLE old_site_visits AS SELECT * FROM site_visits;
CREATE TABLE old_pending_visits AS SELECT * FROM pending_visits;
CREATE TABLE old_alerts AS SELECT * FROM alerts;
CREATE TABLE old_sales AS SELECT * FROM sales;
DROP TABLE alerts;
DROP TABLE pending_visits;
DROP TABLE site_visits;
DROP TABLE sales;

CREATE TABLE site_visits (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    lead_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    unit_id INTEGER NOT NULL,
    visit_date TEXT NOT NULL,
    visit_time TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'booked' CHECK (state IN ('booked', 'requested', 'refused')),
    UNIQUE (id, builder_id),
    -- save_visit also refuses a second one for the same project and day.
    UNIQUE (lead_id, unit_id, visit_date),
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (unit_id, project_id, builder_id)
        REFERENCES units (id, project_id, builder_id) ON UPDATE CASCADE
);
CREATE INDEX site_visits_builder_id ON site_visits (builder_id);
INSERT INTO site_visits
        (id, builder_id, lead_id, project_id, unit_id, visit_date, visit_time, state)
    SELECT id, builder_id, lead_id, project_id, project_id, visit_date, visit_time, state
    FROM old_site_visits;

CREATE TABLE pending_visits (
    lead_id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    unit_id INTEGER NOT NULL,
    visit_date TEXT NOT NULL,
    visit_time TEXT NOT NULL,
    proposed_at TEXT NOT NULL,
    -- The newest message at that moment. Only later messages can confirm.
    last_message_id INTEGER NOT NULL,
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (unit_id, project_id, builder_id)
        REFERENCES units (id, project_id, builder_id) ON UPDATE CASCADE
);
INSERT INTO pending_visits (lead_id, builder_id, project_id, unit_id, visit_date, visit_time,
        proposed_at, last_message_id)
    SELECT lead_id, builder_id, project_id, project_id, visit_date, visit_time, proposed_at,
        last_message_id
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
    SELECT id, builder_id, lead_id, visit_id, reason, summary, created_at, done_at
    FROM old_alerts;

CREATE TABLE sales (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    lead_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    unit_id INTEGER NOT NULL,
    sold_on TEXT NOT NULL,
    price_rupees INTEGER,
    -- 1 if the person agreed to take one from units_left. Undoing the sale gives it back.
    reduced INTEGER NOT NULL DEFAULT 0,
    -- Empty only for demo data.
    created_by INTEGER,
    created_at TEXT NOT NULL,
    undone_by INTEGER,
    undone_at TEXT,
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (unit_id, project_id, builder_id)
        REFERENCES units (id, project_id, builder_id) ON UPDATE CASCADE,
    FOREIGN KEY (created_by, builder_id) REFERENCES users (id, builder_id),
    FOREIGN KEY (undone_by, builder_id) REFERENCES users (id, builder_id)
);
CREATE UNIQUE INDEX sales_one_per_lead ON sales (lead_id) WHERE undone_at IS NULL;
CREATE INDEX sales_builder_id ON sales (builder_id);
INSERT INTO sales (id, builder_id, lead_id, project_id, unit_id, sold_on, price_rupees,
        created_by, created_at, undone_by, undone_at)
    SELECT id, builder_id, lead_id, project_id, project_id, sold_on, price_rupees,
        created_by, created_at, undone_by, undone_at
    FROM old_sales;

DROP TABLE old_site_visits;
DROP TABLE old_pending_visits;
DROP TABLE old_alerts;
DROP TABLE old_sales;

-- The projects that a buyer asked about in the chat.
CREATE TABLE lead_projects (
    lead_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    builder_id INTEGER NOT NULL,
    PRIMARY KEY (lead_id, project_id),
    FOREIGN KEY (lead_id, builder_id) REFERENCES leads (id, builder_id),
    FOREIGN KEY (project_id, builder_id) REFERENCES projects (id, builder_id)
);

-- Every reason why a lead belongs to a project. The filters and the access of sales staff
-- use this.
CREATE VIEW lead_links AS
    SELECT builder_id, lead_id, project_id FROM lead_projects
    UNION SELECT builder_id, lead_id, project_id FROM site_visits
    UNION SELECT builder_id, lead_id, project_id FROM pending_visits
    UNION SELECT builder_id, lead_id, project_id FROM sales
    UNION SELECT a.builder_id, a.lead_id, c.project_id FROM lead_campaigns a
        JOIN campaigns c ON c.id IN (a.first_id, a.latest_id)
        WHERE c.project_id IS NOT NULL;

-- Sales staff see all projects, or only those in user_projects.
ALTER TABLE users ADD COLUMN all_projects INTEGER NOT NULL DEFAULT 1;
CREATE TABLE user_projects (
    user_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    builder_id INTEGER NOT NULL,
    PRIMARY KEY (user_id, project_id),
    FOREIGN KEY (user_id, builder_id) REFERENCES users (id, builder_id),
    FOREIGN KEY (project_id, builder_id) REFERENCES projects (id, builder_id)
);

-- Projects that something else points to, so they can't be deleted with the demo data.
CREATE VIEW used_projects AS
    SELECT builder_id, project_id FROM lead_links
    UNION SELECT builder_id, project_id FROM user_projects
    UNION SELECT builder_id, project_id FROM campaigns WHERE project_id IS NOT NULL;
CREATE VIEW unused_demo AS
    SELECT id, builder_id FROM projects
    WHERE demo AND id NOT IN (SELECT project_id FROM used_projects);
