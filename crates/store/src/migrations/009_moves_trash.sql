-- Migration 9: the Downloads organizer (DESIGN §6.7) moves files into the library and moves
-- redundant copies to the Trash. `moves.kind` gains 'trash' (to_path = where the Trash put
-- it). SQLite cannot change a CHECK, so the table is rebuilt.
CREATE TABLE moves_new (
    id        INTEGER PRIMARY KEY,
    sha256    TEXT NOT NULL,
    from_path TEXT NOT NULL,
    to_path   TEXT NOT NULL,
    phase     TEXT NOT NULL CHECK (phase IN ('planned','copied','committed','failed')),
    at        INTEGER NOT NULL,
    undone_at INTEGER,
    kind      TEXT NOT NULL DEFAULT 'move' CHECK (kind IN ('move','copy','trash'))
) STRICT;
INSERT INTO moves_new (id, sha256, from_path, to_path, phase, at, undone_at, kind)
    SELECT id, sha256, from_path, to_path, phase, at, undone_at, kind FROM moves;
DROP TABLE moves;
ALTER TABLE moves_new RENAME TO moves;
CREATE INDEX idx_moves_sha ON moves(sha256);
CREATE INDEX idx_moves_phase ON moves(phase);
