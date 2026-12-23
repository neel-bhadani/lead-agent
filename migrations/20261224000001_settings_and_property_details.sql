-- Plots, shops and offices have no BHK, so the column must accept "nothing".
-- SQLite can't change that on a column, so this copies it to a new one.
ALTER TABLE projects ADD COLUMN bedrooms INTEGER;
UPDATE projects SET bedrooms = bhk;
ALTER TABLE projects DROP COLUMN bhk;
ALTER TABLE projects RENAME COLUMN bedrooms TO bhk;

ALTER TABLE projects ADD COLUMN size_sqft INTEGER;
ALTER TABLE projects ADD COLUMN possession_date TEXT;

-- The kind of property a buyer wants: Flat, Villa and so on.
ALTER TABLE leads ADD COLUMN property_type TEXT;

-- Extra details that the builder adds, such as Parking or Garden.
CREATE TABLE custom_fields (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    kind TEXT NOT NULL CHECK (kind IN ('text', 'number', 'yes_no', 'list')),
    searchable INTEGER NOT NULL
);

CREATE TABLE project_fields (
    project_id INTEGER NOT NULL REFERENCES projects (id),
    field_id INTEGER NOT NULL REFERENCES custom_fields (id),
    -- JSON: "East", 2, true or ["Gym", "Pool"].
    value TEXT NOT NULL,
    PRIMARY KEY (project_id, field_id)
);

-- One row with all settings as JSON. No row means the defaults.
CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    data TEXT NOT NULL
);

-- Which fake data was already added. Without this, a property that the builder
-- renamed would come back under its old name on the next start.
CREATE TABLE seeds (
    name TEXT PRIMARY KEY
);
