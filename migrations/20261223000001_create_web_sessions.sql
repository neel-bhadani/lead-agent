-- Links a browser's cookie to its lead. Only a hash of the cookie is kept, so
-- somebody who reads the database cannot use it to open a buyer's chat.
CREATE TABLE web_sessions (
    token_hash TEXT PRIMARY KEY,
    lead_id INTEGER NOT NULL UNIQUE REFERENCES leads (id),
    created_at TEXT NOT NULL
);
