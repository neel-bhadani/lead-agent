-- What the buyer told us. leads.name stays as a label, such as "Web visitor 5".
-- The phone is not unique on purpose: two leads may give the same number, and
-- they must stay separate.
ALTER TABLE leads ADD COLUMN contact_name TEXT;
ALTER TABLE leads ADD COLUMN phone TEXT;
ALTER TABLE leads ADD COLUMN created_at TEXT;
UPDATE leads SET created_at =
    (SELECT s.created_at FROM web_sessions s WHERE s.lead_id = leads.id);

ALTER TABLE projects ADD COLUMN kind TEXT NOT NULL DEFAULT 'Flat';

-- Empty while the alert is open.
ALTER TABLE alerts ADD COLUMN done_at TEXT;

-- A visit the buyer still has to confirm. At most one per lead.
CREATE TABLE pending_visits (
    lead_id INTEGER PRIMARY KEY REFERENCES leads (id),
    project_id INTEGER NOT NULL REFERENCES projects (id),
    visit_date TEXT NOT NULL,
    visit_time TEXT NOT NULL,
    proposed_at TEXT NOT NULL,
    -- The newest message at that moment. Only later messages can confirm.
    last_message_id INTEGER NOT NULL
);

-- The channel's own id for a buyer message, so a retry is not saved twice.
ALTER TABLE messages ADD COLUMN client_id TEXT;
CREATE UNIQUE INDEX messages_client_id ON messages (lead_id, client_id);
-- For AI messages: the buyer message it answers.
ALTER TABLE messages ADD COLUMN reply_to INTEGER REFERENCES messages (id);
CREATE INDEX messages_reply_to ON messages (reply_to);
-- For AI messages: the cards shown with it, as JSON.
ALTER TABLE messages ADD COLUMN cards TEXT;

-- Until now an AI message always answered the buyer message just before it.
UPDATE messages SET reply_to = (
    SELECT CASE WHEN earlier.sender = 'buyer' THEN earlier.id END
    FROM messages earlier
    WHERE earlier.lead_id = messages.lead_id AND earlier.id < messages.id
    ORDER BY earlier.id DESC LIMIT 1
) WHERE sender = 'ai';
