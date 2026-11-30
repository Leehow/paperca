-- Migration 5: local "is this a paper?" judgments (crates/chooser) and their calibration log.
--
-- blobs.classify_*: the verdict for a blob that metadata resolution did not turn into a work.
--   classify_by      identifier = an id in the file name / download origin, head = the first page
--                    text was judged, name = only the file name was available.
--   classify_version model + prompt version string; a different version means "judge again".
-- doc_type / doc_type_conf / doc_type_source (migration 1) keep the model's document type.
ALTER TABLE blobs ADD COLUMN classify_label TEXT CHECK (classify_label IN ('paper','not_paper','unsure'));
ALTER TABLE blobs ADD COLUMN classify_p REAL;
ALTER TABLE blobs ADD COLUMN classify_conf REAL;
ALTER TABLE blobs ADD COLUMN classify_by TEXT CHECK (classify_by IN ('identifier','head','name'));
ALTER TABLE blobs ADD COLUMN classify_version TEXT;
ALTER TABLE blobs ADD COLUMN classify_at INTEGER;
CREATE INDEX idx_blobs_classify ON blobs(classify_label);

-- iCloud listing verdicts: how it was decided, whether it is supplementary material, which
-- model version said so, and the record found for its identifier before any download.
-- lookup_done = 1 once the pre-download metadata lookup got a definitive answer (a hit or none).
ALTER TABLE icloud_verdicts ADD COLUMN decided_by TEXT CHECK (decided_by IN ('identifier','name'));
ALTER TABLE icloud_verdicts ADD COLUMN confidence REAL;
ALTER TABLE icloud_verdicts ADD COLUMN supplementary INTEGER NOT NULL DEFAULT 0 CHECK (supplementary IN (0,1));
ALTER TABLE icloud_verdicts ADD COLUMN version TEXT NOT NULL DEFAULT '';
ALTER TABLE icloud_verdicts ADD COLUMN title TEXT;
ALTER TABLE icloud_verdicts ADD COLUMN doi TEXT;
ALTER TABLE icloud_verdicts ADD COLUMN year INTEGER;
ALTER TABLE icloud_verdicts ADD COLUMN first_author TEXT;
ALTER TABLE icloud_verdicts ADD COLUMN lookup_done INTEGER NOT NULL DEFAULT 0 CHECK (lookup_done IN (0,1));

-- Every chooser call: raw label logprobs per run (before temperature), the calibrated answer
-- and the version, so the thresholds can be calibrated later against real labels.
CREATE TABLE chooser_calls (
    id               INTEGER PRIMARY KEY,
    at               INTEGER NOT NULL,
    question_id      TEXT NOT NULL,
    kind             TEXT NOT NULL,
    version          TEXT NOT NULL,
    state            TEXT NOT NULL,
    options_json     TEXT NOT NULL,
    runs_json        TEXT NOT NULL,    -- [{order, label_logprobs, label_mass, ms, ...}]
    probabilities_json TEXT NOT NULL,
    choice           INTEGER NOT NULL,
    answer           TEXT NOT NULL,
    confidence       REAL NOT NULL,
    label_mass       REAL NOT NULL,
    temperature      REAL NOT NULL,
    ms               INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_chooser_calls_q ON chooser_calls(question_id, at);
