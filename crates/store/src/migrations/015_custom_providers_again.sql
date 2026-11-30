-- Migration 15: the same table as 014, for databases whose version 14 is another branch's
-- migration (works.corresponding_authors_json, from an uncommitted branch run on this machine):
-- those skipped 014 and had no custom_providers. Harmless where 014 already made it.
CREATE TABLE IF NOT EXISTS custom_providers (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    base_url     TEXT NOT NULL,
    requires_key INTEGER NOT NULL DEFAULT 1,
    image_input  TEXT NOT NULL DEFAULT 'unknown' CHECK (image_input IN ('yes', 'no', 'unknown')),
    models       TEXT NOT NULL DEFAULT '[]',
    created_at   INTEGER NOT NULL
) STRICT;
