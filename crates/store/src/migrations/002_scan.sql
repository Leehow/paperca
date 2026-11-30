-- Migration 2: scan support. `dataless` marks iCloud placeholders (SF_DATALESS);
-- those rows are recorded but must never be opened or hashed.
ALTER TABLE files ADD COLUMN dataless INTEGER NOT NULL DEFAULT 0 CHECK (dataless IN (0,1));
CREATE INDEX idx_files_state ON files(state);
