# M1 IPC contract (Tauri commands and events)

Shared contract between `src-tauri` (Rust) and `ui/` (React). Field names are snake_case on the wire. All commands return `Result<T, String>`.

## Types

```ts
type WorkSummary = {
  id: number; title: string; first_author: string | null; author_count: number;
  year: number | null; venue: string | null; doi: string | null; has_abstract: boolean;
  added_at: number;            // unix ms
  file_count: number;          // present files linked to this work
};

type WorkDetail = WorkSummary & {
  authors: { display: string; orcid: string | null }[];
  abstract_text: string | null;
  volume: string | null; issue: string | null; pages: string | null;
  arxiv_id: string | null; pmid: string | null; pmcid: string | null;
  oa_url: string | null; cited_by_count: number | null;
  published_version_doi: string | null;
  verified: boolean;           // title matched the PDF's first page
  files: { path: string; present: boolean; size: number; sha256: string }[];
  provenance: { field: string; source: string; confidence: number | null }[];
};

type Page<T> = { total: number; items: T[] };

type SearchHit = { work: WorkSummary; score: number; title_snippet: string | null; body_snippet: string | null };
// snippets are HTML-escaped with <mark>…</mark>; render with dangerouslySetInnerHTML only after this guarantee.

type UnresolvedPdf = { sha256: string; path: string; page_count: number | null; text_quality: "good" | "poor" | "empty" | null;
                       pdf_title: string | null;
                       reason: string;                               // "no identifier" | "lookup failed" | "title mismatch" | "unreadable"
                       // local "is this a paper?" judgment (stage `classify`); all null until judged
                       doc_type: string | null;                      // journal_article | preprint | conference_paper | thesis | book_or_chapter
                                                                     // | report_or_slides | supplementary_material | not_scholarly
                       label: "paper" | "not_paper" | "unsure" | null;
                       p_paper: number | null;                       // 0..1, shown as a percentage
                       confidence: number | null;                    // 0..1
                       decided_by: "identifier" | "head" | "name" | "llm" | null };   // 看编号 | 看首页 | 看文件名 | 大模型判断
                       // "llm": stage `extract` read the first pages and said it is not a scholarly work (label
                       // not_paper, p_paper 0.05, confidence null) or supplementary material (doc_type
                       // supplementary_material); this overrides the local classify verdict

type UnresolvedGroup = "likely" | "unsure" | "not_paper" | "supplement";
// likely     = label paper (by identifier or first page); unsure = label unsure OR not judged yet;
// not_paper  = label not_paper (local judge or decided_by llm); supplement = decided and doc_type == supplementary_material.
// A group is exclusive: supplement wins over the label (it is "not a paper" for copying, shown as 补充材料).

type DupGroup = { sha256: string; size: number; paths: string[] };

type LibraryStats = {
  papers: number; unresolved: number; pdfs_seen: number; dataless_skipped: number;
  duplicate_groups: number; wasted_bytes: number;
  last_scan_at: number | null; running: boolean;
};

type Progress = { stage: "discover" | "hash" | "inspect" | "ocr" | "front" | "metadata" | "classify" | "extract" | "index" | "embed" | "graph" | "done" | "error";
                  done: number; total: number; message: string | null };
```

## Commands

| command | args | returns |
|---|---|---|
| `list_custom_providers` | — | `CustomProvider[]` — the user-added OpenAI-compatible providers `{ id, name, base_url, requires_key, image_input: "yes"\|"no"\|"unknown", models: string[], has_key }`, never the key. Settings only (not in the remote allow-list; neither are the next four) |
| `save_custom_provider` | `{ provider: { id: string\|null, name, base_url, requires_key, image_input, models, api_key: string\|null } }` | `CustomProvider` — no `id` adds (the app makes `custom-<8 hex>`), an existing `id` edits; a non-blank `api_key` goes to `.env` as `CUSTOM_<HEX>_API_KEY`, blank keeps the saved one. Errs on empty name, non-http(s) base URL, bad `image_input` |
| `delete_custom_provider` | `{ id }` | `void` — removes the row and its key; errs while a model role uses it |
| `fetch_custom_models` | `{ id: string\|null, baseUrl, requiresKey, apiKey: string\|null }` | `ModelEntry[]` — `GET {baseUrl}/models` with the typed key (else `id`'s saved one); nothing is stored |
| `probe_custom_provider` | `{ id, baseUrl, requiresKey, apiKey, model }` | `TestResult` — the `test_connection` round trip against the form's values; nothing is stored or recorded |
| `list_providers` | — | `{ id, name, key_hint, requires_key, custom }[]` — built-in and user-added providers together |
| `extract_figures` | `{ sha256 }` | `void` — a paper was opened: store pictures cut from it, on a background thread (DESIGN §7.5); returns at once, does nothing when already stored or being done. Emits `figures-changed` (payload: the hash) when pictures are newly stored. Writes, so not in the remote allow-list |
| `figure_overview` | — | `WorkFigures[]` = `{ work_id, sha256, figures: { n, page, w, h, sw, sh }[] }` — every work with stored pictures (its primary file first). Read-only, in the remote allow-list |
| `figure_image` | `{ sha256, n, small }` | `string` — one stored picture as a `data:image/jpeg;base64,…` URL (`small` = the 320 px one). The app itself loads `paper://localhost/fig/<sha256>/<n>.jpg` / `<n>.s.jpg` (404 for anything else). Read-only, in the remote allow-list |
| `storage_usage` | — | `{ id, bytes }[]`, ids `models`, `web-cache`, `parsed`, `figures`, `index`, `db`, `backups`. Not in the remote allow-list |
| `library_stats` | — | `LibraryStats` |
| `start_scan` | — | `void` (starts the pipeline in the background; no-op if already running) |
| `cancel_scan` | — | `void` |
| `list_works` | `{ offset, limit, sort: "added_desc" \| "year_desc" \| "title_asc" }` | `Page<WorkSummary>` |
| `search_works` | `{ text, year_from?, year_to?, offset, limit }` | `Page<SearchHit>` |
| `similar_works` | `{ id, limit }` | `FoundPaper[]` — papers most like this one by meaning (no API call); same-title works first with `why` 「标题几乎相同，可能是同一篇的另一个版本」; empty without vectors |
| `find_by_image` | `{ data, limit }` | `FoundPaper[]` with `page` — `data` base64 PNG/JPEG (pasted); errs on other formats or > 10 MB |
| `find_by_image_file` | `{ path, limit }` | the same for a file (dropped on the window — the UI listens to `tauri://drag-drop` — or picked with `pick_image`) |
| `pick_image` | — | `string \| null` — native picker for one PNG/JPEG |
| `find_quick` | `{ text, limit }` | `FoundPaper[]` (`why` empty) — nearest works by meaning alone (semantic vectors, about 2 s), shown while `find_papers` runs; empty without vectors |
| `find_papers` | `{ text, limit }` | `FindResult = { items: { work: WorkSummary, why: string, page: number \| null }[], queries: string[], candidates: number }` — find by meaning (Enter in the search box): the bulk model turns the sentence into keyword queries, the hits are fused (RRF) and the model picks the ones that fit, best first, `why` one Chinese line each. Two model calls (`llm_calls.purpose` `find_plan` / `find_pick`), seconds; errs when no bulk model is usable. `limit` 1–30 |
| `get_work` | `{ id }` | `WorkDetail` |
| `list_unresolved` | `{ offset, limit, group? }` | `Page<UnresolvedPdf>`; `group` limits to one `UnresolvedGroup` (omitted/null = all). Within a group sorted by `p_paper` descending, then path (not judged last) |
| `list_duplicates` | — | `DupGroup[]` (sorted by wasted bytes desc) |
| `open_path` | `{ path }` | `void` — opens with the default app (`open`) |
| `reveal_path` | `{ path }` | `void` — `open -R` |
| `open_url` | `{ url }` | `void` — opens a link from a PDF in the default browser; only `http(s):` and `mailto:` |

`open_path` / `reveal_path` must only accept paths that are known files in the database.

The reader loads PDF bytes from `paper://localhost/<sha256>` (`src-tauri/src/paper_protocol.rs`): GET/HEAD with Range, 404 for unknown hashes or missing files, 403 when macOS privacy settings refuse the read. The page fetches them for pdf.js, so responses carry `Access-Control-Allow-Origin: *`. The same scheme serves stored paper pictures at `paper://localhost/fig/<sha256>/<n>.jpg` and `<n>.s.jpg` (`image/jpeg`, `max-age=600`; only those two name shapes, anything else is 404).

## Events

- `pipeline-progress` → `Progress`, at most ~10 per second.
- `figures-changed` → the blob hash whose pictures were just stored (DESIGN §7.5); the window re-reads `figure_overview`. Forwarded to remote browsers.

### Knowledge graph (DESIGN §9.0)

| command | args | returns |
|---|---|---|
| `graph_topics` | — | `Topic[] = { id, name, description, size }[]`, largest first |
| `graph_topic` | `{ id }` | `Subgraph = { nodes: { work: WorkSummary, topic_id, depth }[], edges: { src, dst, kind: "cites" \| "similar", weight }[] }` — a topic's works and the edges among them |
| `graph_neighborhood` | `{ id, hops }` | `Subgraph` — works within `hops` (1–2) of a work, at most 60, citations first; `depth` 0 = the centre |
| `work_graph` | `{ id }` | `{ cites: WorkSummary[], cited_by: WorkSummary[], concepts: Concept[], topic: Topic \| null, card: { question, approach, materials, findings } \| null }` |
| `graph_concepts` | `{ limit }` | `Concept[] = { id, name, kind, works }[]`, most used first (merged concepts count for their canonical one) |
| `concept_works` | `{ id }` | `WorkSummary[]` |

Pipeline stage `graph` follows `embed` (`Progress.stage` `"graph"`, message `论文卡` while cards are written).

### Downloads organizer (DESIGN §6.7.1)

| command | args | returns |
|---|---|---|
| `organize_plan` | — | `OrganizePlan = { folder, library_root: string \| null, items: OrganizeItem[], unrecognized, settling }`; `OrganizeItem = { path, file_name, size, work: WorkSummary, action: "move" \| "trash", to_path: string \| null, library_copy: string \| null, verified }`. Reads only; moves nothing |
| `organize_apply` | `{ paths: string[] }` | `{ done: OrganizedMove[], failed: { path, error }[] }` — each path as the current plan says; a path no longer in the plan fails untouched |
| `organize_undo` | `{ move_id }` | `string` — the path the file is back at; errs when it was changed or its old place is taken |
| `organize_recent` | — | `OrganizedMove[] = { move_id, kind: "move" \| "trash", from_path, to_path, at }`, last 30 days, not undone, newest first |

`OrganizePlan.folders: { path, name, choice: "each" | "ignore" | null, papers, pdfs }[]` — subfolders of ~/Downloads with papers (undecided first); `organize_set_folder { path, choice }` (null = ask again). `set_organize_settings { mode: "confirm" | "auto" | "off", interval_minutes }` (5–1440). The app checks ~/Downloads 1 minute after launch and then every `interval_minutes`, emitting `library-changed` when something changed. `LibraryStats.organize_pending`: number of plan items. In auto mode the pipeline applies the verified moves itself (never the Trash).

### Books (DESIGN §6.5.2)

- Stage `front` (after `ocr`): front matter of documents with ≥ 30 pages. `WorkSummary` gains `work_type` (`journal-article`, `book`, `book-chapter`, `thesis`, …, or null) and `publisher`; `WorkDetail` gains `isbns: string[]` and `series`; `LibraryStats` gains `books` (books and chapters among `papers`). `list_works` takes an optional `books_only: bool` (args are snake_case). `provenance[].field` may be `isbns`, `publisher`, `series`.

### Stage `ocr` (T1 OCR of first pages without a text layer, DESIGN §7.3)

Runs after `inspect`, before `metadata`; macOS only (Apple Vision), skipped elsewhere. No event when nothing is queued (like `classify` / `extract`). Candidates: inspected blobs whose head text quality is `empty` or `poor`, or whose page 1 or 2 pdf-inspector flagged for OCR (blobs inspected before migration 7 have no flags: any `Scanned` / `ImageBased` / `Mixed` blob), not yet OCR'd with the current engine version. The first two pages that need it are OCR'd (2 blobs at a time, at most 2 pages in flight process-wide); a page's OCR text replaces its text layer when the layer is flagged or empty, or OCR found half as much text again. With new head text, `head.txt`, `text_quality` and the identifiers are rewritten, and a blob without a work starts over: metadata lookup (or `no identifier`), classify and extract verdicts cleared; a blob with a work keeps it and is re-indexed. Outcome per blob in `blobs.ocr_*` (`text` / `no_text` / `failed`); a page timeout stores nothing and is retried at the next run. So `UnresolvedPdf.text_quality` of a scan becomes `good` once OCR read it.

Full text: `parsed/<sha>/pages.jsonl` now contains OCR text for flagged or empty pages, at most 80 pages per blob (later pages stay empty; `pages.ocr.json` notes which pages were OCR'd, skipped or failed). Caches written before OCR are rebuilt when read; migration 7 marks works with image pages for re-indexing. Per-page OCR results are cached in `parsed/<sha>/ocr.jsonl`. CLI `paperca index` prints an `ocr:` line.

### Stage `classify` (local judgment of what stays unresolved)

Runs after `metadata`, on blobs that are still unresolved. It is skipped entirely when no local model is installed (`PaperJudge::version() == None`). Evidence, strongest first:

1. an identifier (DOI, arXiv, bioRxiv, PMID, Nature article slug, ...) in the **file name or download origin** (`where_from`): `decided_by = "identifier"`, `label = paper`, `p_paper = 0.95`. A model never overrules this;
2. the first 600 characters of the first page (plus the file name) judged once by the local model: `decided_by = "head"`;
3. no readable text (scans, unreadable files): the file name alone: `decided_by = "name"`, and `not_paper` only with confidence >= 0.9, otherwise `unsure`.

Results live in the `blobs` row (`classify_*`, `doc_type`, `doc_type_conf`) with a version string `<model>/<prompt version>`; a blob is judged again only when that string changes. A judge that cannot answer (llama-server unavailable) stores nothing, so the blob is retried at the next run. Every chooser call (question id, raw label logprobs per run, calibrated probabilities, answer, version) is appended to `chooser_calls` for later calibration of the thresholds (`PAPER_MIN` 0.6, `NOT_PAPER_MAX` 0.25 on `p_paper`).

The llama-server sidecar is started on first use, stops after 5 idle minutes and at app exit (`RunEvent::Exit`), and its PID is kept in `<app data>/llama-server.pid`: at the next start a leftover server is stopped, only that PID and only if its command line is still `llama-server`.

### Stage `extract` (LLM metadata for unresolved papers, DESIGN §6.5 rows 4-5)

Runs after `classify`, before `index`, with the `bulk` role model (each call in `llm_calls`, purpose `extract_meta`). Skipped (not an error) while no bulk model is chosen or its key is missing. Candidates: still unresolved, a text layer (`text_quality` good/poor), and classify label `paper`, or `unsure` decided by `head` with `p_paper >= 0.4`. The model gets the file name and the first two pages (at most 6000 characters) and answers strict JSON; the answer is checked against that text before anything is stored:

- title not printed (`title_score < 0.9`) → rejected, no work (the blob stays in the unresolved list with its classify verdict);
- `is_scholarly: false` / `doc_type` not_scholarly or supplementary_material → `decided_by = "llm"`, not a paper (or supplement);
- otherwise a work is created and the blob linked: a Latin-script title (or printed English title) is first looked up in OpenAlex, then Crossref, and a record with similar title (>= 0.92), year within 1 and the same first-author family name becomes the work (provenance `openalex_title` / `crossref_title`, `verified` if that record's title is printed in the PDF); else the grounded LLM fields (provenance `llm`, `verified: true`). Abstracts are kept only as verbatim excerpts; authors, venue, keywords, DOI and year only if printed.

Outcomes are stored per blob with `extract-v4/<provider>/<model>` and redone only when that changes (only blobs still without a work). Model unavailable, a reply unusable twice, or a failed title search store nothing; the blob is retried at the next run. `WorkDetail.provenance[].source` can now also be `llm`, `openalex_title`, `crossref_title`. The iCloud post-download job runs the stage too (after `classify`, before `copy`). CLI: `paperca extract [--limit N] [--dry-run]`.

- `library-changed` → `null`, emitted after each committed batch of new/updated works so the list can refresh.

## iCloud placeholders (download, then copy papers into the library)

Files the scan recorded as iCloud placeholders (`SF_DATALESS`, `LibraryStats.dataless_skipped` of them). Listing never opens a file; a download only starts from `download_icloud`, after the UI's confirmation (size + metered-network reminder). Papers are **copied** into the library (`<library_root>/{year|_no-year}/{FirstAuthorFamily}{year}-{short-title}.pdf`, `-2` on collisions, xattrs preserved, SHA-256 verified, journaled in `moves` with `kind = copy`); the iCloud original is never moved, changed or deleted.

```ts
type IcloudItem = {
  path: string; folder: string;            // folder: parent dir, home shown as ~
  size: number;                            // bytes
  verdict: {
    label: "paper" | "not_paper" | "unsure"; p_paper: number;
    confidence: number | null;
    decided_by: "identifier" | "name" | null;   // 看编号 | 看文件名 (nothing has been opened)
    supplementary: boolean;                // looks like supplementary material (label is then "not_paper"), shown as 补充材料
  } | null;                                // null: the model could not answer (not cached; retried at the next listing)
  resolved: {                              // record found for the identifier BEFORE any download; null if none
    title: string; doi: string | null; year: number | null; first_author: string | null;
    verified: false;                       // always false: there was no PDF text to check it against
  } | null;
  selected_default: boolean;               // true for label == "paper"
};
type IcloudListing = { items: IcloudItem[]; total_bytes: number };   // sorted by folder, then path

type IcloudProgress = {
  done: number; total: number; bytes_done: number; bytes_total: number;
  current: string | null;                  // file name; the error message when stage == "error"
  stage: "download" | "hash" | "inspect" | "ocr" | "front" | "metadata" | "classify" | "extract" | "copy" | "index" | "done" | "error";
};   // done/total count files in the current stage; bytes_* are downloaded bytes

type IcloudSummary = {
  requested: number;
  downloaded: number;                      // now local (including ones that already were)
  papers: number;                          // resolved to a work, or a confident scholarly doc type
  copied: number;                          // new copies made in the library
  already_in_library: number;
  cancelled: boolean;
  library_root: string;                    // for display, e.g. "~/Papers"
  failures: { path: string; error: string }[];
};
```

| command | args | returns |
|---|---|---|
| `list_icloud_pdfs` | — | `IcloudListing`. Per uncached placeholder: an identifier in the file name / download origin makes it a paper candidate (`decided_by = "identifier"`, `p_paper` 0.95, no model call) and its record is looked up via `paperca_meta::Resolver` before any download (`resolved`); otherwise the local model judges name, folder, size, Spotlight title/authors and origin (`decided_by = "name"`; "not a paper" only at confidence >= 0.9, else unsure). Verdicts and resolved records are cached per path + size + judge version (a failed lookup is retried at the next listing) |
| `download_icloud` | `{ paths: string[] }` | `void`; runs in the background (3 files at a time, 15 min per-file timeout). Only paths that are known placeholders are accepted; the rest end up in `failures`. Errors immediately if a scan or another download is running |
| `cancel_icloud` | — | `void`; stops waiting downloads at the next poll, keeps what already arrived |

Events: `icloud-progress` → `IcloudProgress`; `icloud-finished` → `IcloudSummary` (once per job, also when cancelled); `library-changed` after the job. A job that fails as a whole emits `icloud-progress` with `stage: "error"` and no `icloud-finished`.

After the files arrive, `classify` also runs on them, and a file with no resolved work is copied when it was decided by identifier, or by the first page as a scholarly document type with confidence >= 0.85 (supplementary material is not copied).

A download job and a scan are mutually exclusive (one `running` flag). After the files arrive the job runs the normal stages on everything still pending (hash, inspect, metadata, classify, extract, index), with the copy step between extract and index.

Startup: `Core::open` finishes or rolls back `moves` rows still `planned` (`Library::recover_journal`): a copy that landed is registered, a half-written scratch file (`.<name>.part`, the app's own) is removed, nothing else is deleted.
