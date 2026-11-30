-- Migration 8: books (DESIGN §6.5.2). A book is identified from its front matter (title page,
-- copyright page: usually pages 3–10), not from its first two pages, and by ISBN.
--
-- works.isbns_json  ISBN-13s of the book (print, electronic), JSON array
-- works.publisher   publisher of a book (articles keep the journal in `venue`)
-- works.series      book series ("Focus on Structural Biology", "Methods in Molecular Biology")
ALTER TABLE works ADD COLUMN isbns_json TEXT;
ALTER TABLE works ADD COLUMN publisher TEXT;
ALTER TABLE works ADD COLUMN series TEXT;

-- blobs.front_*  pipeline stage `front`: text of the first pages of a long document
--                (parsed/<sha>/front.txt), scanned for ISBNs and DOIs.
--   front_outcome  text = front.txt written; no_text = nothing readable; failed = unreadable
--   front_version  reader version; a different version means "read again"
ALTER TABLE blobs ADD COLUMN front_version TEXT;
ALTER TABLE blobs ADD COLUMN front_outcome TEXT CHECK (front_outcome IN ('text','no_text','failed'));
ALTER TABLE blobs ADD COLUMN front_at INTEGER;

-- blobs.book_*  stage `classify`, for documents the first-page judge calls a book or chapter:
--               the local judge's answer to "a scholarly book, or another kind of book?"
--   book_label  scholarly | other
--   book_p      probability of "scholarly"
--   book_version judge + prompt version
ALTER TABLE blobs ADD COLUMN book_label TEXT CHECK (book_label IN ('scholarly','other'));
ALTER TABLE blobs ADD COLUMN book_p REAL;
ALTER TABLE blobs ADD COLUMN book_version TEXT;
