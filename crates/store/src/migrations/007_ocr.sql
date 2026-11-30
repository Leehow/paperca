-- Migration 7: T1 OCR of pages without a usable text layer (DESIGN §7.3, pipeline stage `ocr`).
--
-- blobs.ocr_pages_json  inspect: the 1-indexed pages pdf-inspector says need OCR (JSON array);
--                       NULL for blobs inspected before this migration.
-- blobs.ocr_*           the stage's last run on the first pages (head):
--   ocr_outcome  text   = OCR text replaced at least one head page; head.txt, text_quality and
--                         identifiers were rewritten and classify / metadata / extract reset
--                no_text = OCR read nothing usable (e.g. a photo, an app icon)
--                failed  = the file could not be rendered (detail in ocr_detail)
--   ocr_version  engine + settings; a different version means "OCR again"
--   ocr_ms       wall-clock time of the head OCR
ALTER TABLE blobs ADD COLUMN ocr_pages_json TEXT;
ALTER TABLE blobs ADD COLUMN ocr_version TEXT;
ALTER TABLE blobs ADD COLUMN ocr_outcome TEXT CHECK (ocr_outcome IN ('text','no_text','failed'));
ALTER TABLE blobs ADD COLUMN ocr_detail TEXT;
ALTER TABLE blobs ADD COLUMN ocr_ms INTEGER;
ALTER TABLE blobs ADD COLUMN ocr_at INTEGER;

-- Works holding image pages were indexed without their text: index them again, so the full
-- text (parsed/<sha>/pages.jsonl) is re-extracted with OCR for those pages.
UPDATE works SET index_dirty = 1 WHERE id IN
    (SELECT work_id FROM blobs WHERE work_id IS NOT NULL AND pdf_kind IN ('Scanned','ImageBased','Mixed'));
