-- Only Available properties are searched, suggested and booked.
ALTER TABLE projects ADD COLUMN status TEXT NOT NULL DEFAULT 'Available'
    CHECK (status IN ('Available', 'Sold', 'Hidden'));

-- A feature that is switched off is not used, but its values stay in project_fields.
ALTER TABLE custom_fields ADD COLUMN active INTEGER NOT NULL DEFAULT 1;

-- What a buyer answered to the builder's own questions. The question's text is saved
-- with it, so the answer still makes sense after the builder changes the questions.
CREATE TABLE lead_answers (
    lead_id INTEGER NOT NULL REFERENCES leads (id),
    question TEXT NOT NULL,
    answer TEXT NOT NULL,
    PRIMARY KEY (lead_id, question)
);
