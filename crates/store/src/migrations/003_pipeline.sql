-- Migration 3: per-blob / per-work pipeline state (DESIGN 6, 12). Every stage records its
-- outcome so reruns skip finished work and only retry network failures.

-- inspect_state: pending -> done | failed (corrupt/unreadable PDF; not retried, content is fixed).
ALTER TABLE blobs ADD COLUMN inspect_state TEXT NOT NULL DEFAULT 'pending'
    CHECK (inspect_state IN ('pending','done','failed'));
ALTER TABLE blobs ADD COLUMN inspect_error TEXT;
ALTER TABLE blobs ADD COLUMN pdf_kind TEXT;
ALTER TABLE blobs ADD COLUMN text_quality TEXT CHECK (text_quality IN ('good','poor','empty'));
ALTER TABLE blobs ADD COLUMN pdf_title TEXT;
ALTER TABLE blobs ADD COLUMN identifiers_json TEXT;

-- meta_state: pending (has identifiers, not looked up) | resolved | unresolved (definitive:
-- no record / title mismatch) | failed (network error, retried every run) | skipped (nothing to
-- look up: no identifier, or unreadable). meta_reason uses the IPC vocabulary.
ALTER TABLE blobs ADD COLUMN meta_state TEXT NOT NULL DEFAULT 'pending'
    CHECK (meta_state IN ('pending','resolved','unresolved','failed','skipped'));
ALTER TABLE blobs ADD COLUMN meta_reason TEXT;
ALTER TABLE blobs ADD COLUMN meta_detail TEXT;
ALTER TABLE blobs ADD COLUMN meta_verified INTEGER NOT NULL DEFAULT 0 CHECK (meta_verified IN (0,1));
ALTER TABLE blobs ADD COLUMN meta_attempts INTEGER NOT NULL DEFAULT 0;

-- text_state: full text extraction of a work's primary blob.
ALTER TABLE blobs ADD COLUMN text_state TEXT NOT NULL DEFAULT 'pending'
    CHECK (text_state IN ('pending','done','failed'));

-- index_dirty: the work changed since it was last written to the search index.
ALTER TABLE works ADD COLUMN index_dirty INTEGER NOT NULL DEFAULT 1 CHECK (index_dirty IN (0,1));
ALTER TABLE works ADD COLUMN published_version_doi TEXT;

CREATE INDEX idx_blobs_inspect ON blobs(inspect_state);
CREATE INDEX idx_blobs_meta ON blobs(meta_state);
CREATE INDEX idx_works_dirty ON works(index_dirty) WHERE index_dirty = 1;
