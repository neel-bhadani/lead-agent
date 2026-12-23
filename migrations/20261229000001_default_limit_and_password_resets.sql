-- The default is now 200 new chats a month. New builders get it from Rust
-- (DEFAULT_MONTHLY_LEADS), so the old default of this column is not used any more.
UPDATE builders SET monthly_leads = 200 WHERE monthly_leads = 500;

-- So the table below can point to a user together with the builder.
CREATE UNIQUE INDEX users_id_builder_id ON users (id, builder_id);

-- Every new password that somebody made for another person. Owners can read it, and
-- nothing in the app changes or removes a row.
CREATE TABLE password_resets (
    id INTEGER PRIMARY KEY,
    builder_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    -- A platform admin, or an owner of the same builder.
    reset_by INTEGER NOT NULL REFERENCES users (id),
    reset_at TEXT NOT NULL,
    FOREIGN KEY (user_id, builder_id) REFERENCES users (id, builder_id)
);
CREATE INDEX password_resets_builder_id ON password_resets (builder_id);
