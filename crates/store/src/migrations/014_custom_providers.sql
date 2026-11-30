-- Migration 14: user-added OpenAI-compatible providers (settings, 供应商). The API key is
-- not here: it lives in the `.env` file as `<ID>_API_KEY`, never in the database.
CREATE TABLE IF NOT EXISTS custom_providers (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    base_url     TEXT NOT NULL,
    requires_key INTEGER NOT NULL DEFAULT 1,
    image_input  TEXT NOT NULL DEFAULT 'unknown' CHECK (image_input IN ('yes', 'no', 'unknown')),
    models       TEXT NOT NULL DEFAULT '[]',
    created_at   INTEGER NOT NULL
) STRICT;
