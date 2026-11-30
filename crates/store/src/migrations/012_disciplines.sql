-- Migration 12: a discipline and a sub-field for each work (DESIGN §9.5).
-- The bulk model writes one row per work. A new model or prompt version classifies it again.
CREATE TABLE work_fields (
    work_id        INTEGER PRIMARY KEY REFERENCES works(id) ON DELETE CASCADE,
    discipline     TEXT NOT NULL,
    subfield       TEXT NOT NULL,
    model          TEXT NOT NULL,
    prompt_version TEXT NOT NULL,
    at             INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_work_fields_disc ON work_fields(discipline, subfield);
