-- Migration 4: iCloud placeholder download + copy into the library.
-- icloud_verdicts caches the "does this listing look like a paper" verdict per path + size,
-- so the (possibly model-backed) judge runs once per placeholder. A changed size is a new key.
CREATE TABLE icloud_verdicts (
    path    TEXT NOT NULL,
    size    INTEGER NOT NULL,
    label   TEXT NOT NULL CHECK (label IN ('paper','not_paper','unsure')),
    p_paper REAL NOT NULL,
    at      INTEGER NOT NULL,
    PRIMARY KEY (path, size)
) STRICT;

-- The move journal now also records copies (the original stays where it is).
-- phase: planned -> committed | failed. 'copied' is reserved and unused.
ALTER TABLE moves ADD COLUMN kind TEXT NOT NULL DEFAULT 'move' CHECK (kind IN ('move','copy'));
CREATE INDEX idx_moves_phase ON moves(phase);
