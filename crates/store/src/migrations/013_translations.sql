-- Migration 13: the reader's 框选翻译, kept with the file so they can be read again.
-- A box is fractions of the page as shown: l, t (top-left) to r, b.
CREATE TABLE translations (
    id         INTEGER PRIMARY KEY,
    blob_sha   TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE CASCADE,
    page       INTEGER NOT NULL,
    l          REAL NOT NULL,
    t          REAL NOT NULL,
    r          REAL NOT NULL,
    b          REAL NOT NULL,
    source     TEXT NOT NULL,
    text       TEXT NOT NULL,
    model      TEXT,
    at         INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_translations_blob ON translations(blob_sha, page);
