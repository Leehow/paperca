-- Migration 6: LLM metadata extraction (DESIGN §6.5 rows 4 and 5, pipeline stage `extract`).
--
-- blobs.extract_*: the outcome for an unresolved blob the bulk LLM read.
--   extract_outcome  accepted  = a work was created (or matched by title in OpenAlex / Crossref)
--                    rejected  = the answer failed the grounding checks (reason in extract_reason)
--                    not_paper = the LLM said it is not a scholarly work (or supplementary material);
--                                the unresolved list then shows it as not a paper, decided_by "llm"
--   extract_version  prompt version + provider/model; a different version means "extract again"
--                    (only blobs still without a work are ever looked at again)
--   extract_p        p_paper shown in the unresolved list for an LLM verdict
--   extract_json     the validated LLM answer, for diagnostics
ALTER TABLE blobs ADD COLUMN extract_version TEXT;
ALTER TABLE blobs ADD COLUMN extract_outcome TEXT CHECK (extract_outcome IN ('accepted','rejected','not_paper'));
ALTER TABLE blobs ADD COLUMN extract_reason TEXT;
ALTER TABLE blobs ADD COLUMN extract_p REAL;
ALTER TABLE blobs ADD COLUMN extract_json TEXT;
ALTER TABLE blobs ADD COLUMN extract_at INTEGER;
CREATE INDEX idx_blobs_extract ON blobs(extract_outcome);

-- Keywords printed in the paper (JSON array of strings), written by the extract stage.
ALTER TABLE works ADD COLUMN keywords_json TEXT;

-- field_provenance.source gains the title-search sources (DESIGN §6.5 row 4). SQLite cannot
-- change a CHECK in place: rebuild the table (nothing references it).
CREATE TABLE field_provenance_new (
    work_id    INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    field      TEXT NOT NULL,
    value_json TEXT NOT NULL,
    source     TEXT NOT NULL CHECK (source IN
        ('crossref','openalex','arxiv','biorxiv','pdf_xmp','llm','zotero','user',
         'openalex_title','crossref_title')),
    confidence REAL,
    locked     INTEGER NOT NULL DEFAULT 0 CHECK (locked IN (0,1)),
    at         INTEGER NOT NULL,
    PRIMARY KEY (work_id, field, source)
) STRICT;
INSERT INTO field_provenance_new (work_id, field, value_json, source, confidence, locked, at)
    SELECT work_id, field, value_json, source, confidence, locked, at FROM field_provenance;
DROP TABLE field_provenance;
ALTER TABLE field_provenance_new RENAME TO field_provenance;
