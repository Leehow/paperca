-- Migration 10: embeddings (DESIGN §8.2). One vector per work (title + abstract, page NULL)
-- and one per page of its primary PDF (page text + page picture, one multimodal vector).
-- version = provider/model/dimensions; a different version is embedded again.
CREATE TABLE embeddings (
    id        INTEGER PRIMARY KEY,
    work_id   INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    blob_sha  TEXT,
    page      INTEGER,
    version   TEXT NOT NULL,
    dim       INTEGER NOT NULL,
    vec       BLOB NOT NULL,          -- dim little-endian f32, unit length
    has_image INTEGER NOT NULL DEFAULT 0 CHECK (has_image IN (0,1)),
    at        INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX idx_embeddings_unit ON embeddings(work_id, COALESCE(page, 0), version);
CREATE INDEX idx_embeddings_version ON embeddings(version);
