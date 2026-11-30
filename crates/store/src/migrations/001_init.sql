-- Migration 1: full schema from DESIGN 5.2 plus `settings`.
-- Timestamps are INTEGER unix milliseconds unless noted.
-- Vector tables (chunk_vec, work_vec) are intentionally NOT created here:
-- they depend on sqlite-vec, which arrives in a later migration.

CREATE TABLE settings (
    key        TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

-- Works first (blobs reference them).
CREATE TABLE works (
    id               INTEGER PRIMARY KEY,
    title            TEXT,
    abstract         TEXT,
    year             INTEGER,
    date             TEXT,
    venue            TEXT,
    volume           TEXT,
    issue            TEXT,
    pages            TEXT,
    language         TEXT,
    type             TEXT,
    doi              TEXT,
    arxiv_id         TEXT,
    pmid             TEXT,
    pmcid            TEXT,
    openalex_id      TEXT,
    s2_id            TEXT,
    oa_url           TEXT,
    primary_blob_sha TEXT,
    cited_by_count   INTEGER,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX idx_works_doi ON works(doi) WHERE doi IS NOT NULL;
CREATE UNIQUE INDEX idx_works_arxiv ON works(arxiv_id) WHERE arxiv_id IS NOT NULL;
CREATE INDEX idx_works_year ON works(year);

CREATE TABLE blobs (
    sha256             TEXT PRIMARY KEY,
    size               INTEGER NOT NULL,
    page_count         INTEGER,
    text_layer_quality REAL,
    pdf_info_json      TEXT,
    doc_type           TEXT,
    doc_type_conf      REAL,
    doc_type_source    TEXT CHECK (doc_type_source IN ('llm','identifier','user')),
    work_id            INTEGER REFERENCES works(id) ON DELETE SET NULL,
    version_label      TEXT
) STRICT;
CREATE INDEX idx_blobs_work ON blobs(work_id);

CREATE TABLE files (
    id         INTEGER PRIMARY KEY,
    path       TEXT NOT NULL UNIQUE,
    blob_sha   TEXT REFERENCES blobs(sha256) ON DELETE SET NULL,
    size       INTEGER,
    mtime      INTEGER,
    dev        INTEGER,
    inode      INTEGER,
    role       TEXT NOT NULL CHECK (role IN ('managed','linked','inbox')),
    state      TEXT NOT NULL DEFAULT 'present' CHECK (state IN ('present','missing','moved_away')),
    where_from TEXT,
    first_seen INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_files_blob ON files(blob_sha);
CREATE INDEX idx_files_inode ON files(dev, inode);

CREATE TABLE authors (
    id           INTEGER PRIMARY KEY,
    display_name TEXT NOT NULL,
    family       TEXT,
    given        TEXT,
    orcid        TEXT,
    openalex_id  TEXT
) STRICT;
CREATE INDEX idx_authors_orcid ON authors(orcid) WHERE orcid IS NOT NULL;

CREATE TABLE work_authors (
    work_id     INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    author_id   INTEGER NOT NULL REFERENCES authors(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    affiliation TEXT,
    PRIMARY KEY (work_id, position)
) STRICT;
CREATE INDEX idx_work_authors_author ON work_authors(author_id);

CREATE TABLE field_provenance (
    work_id    INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    field      TEXT NOT NULL,
    value_json TEXT NOT NULL,
    source     TEXT NOT NULL CHECK (source IN
        ('crossref','openalex','arxiv','biorxiv','pdf_xmp','llm','zotero','user')),
    confidence REAL,
    locked     INTEGER NOT NULL DEFAULT 0 CHECK (locked IN (0,1)),
    at         INTEGER NOT NULL,
    PRIMARY KEY (work_id, field, source)
) STRICT;

CREATE TABLE collections (
    id        INTEGER PRIMARY KEY,
    name      TEXT NOT NULL,
    parent_id INTEGER REFERENCES collections(id) ON DELETE CASCADE,
    kind      TEXT NOT NULL DEFAULT 'manual' CHECK (kind IN ('manual','smart','topic'))
) STRICT;
CREATE INDEX idx_collections_parent ON collections(parent_id);

CREATE TABLE collection_items (
    collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    work_id       INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    PRIMARY KEY (collection_id, work_id)
) STRICT;
CREATE INDEX idx_collection_items_work ON collection_items(work_id);

CREATE TABLE tags (
    id    INTEGER PRIMARY KEY,
    name  TEXT NOT NULL UNIQUE,
    color TEXT
) STRICT;

CREATE TABLE work_tags (
    work_id INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    tag_id  INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    source  TEXT NOT NULL DEFAULT 'user' CHECK (source IN ('user','llm','import')),
    PRIMARY KEY (work_id, tag_id)
) STRICT;
CREATE INDEX idx_work_tags_tag ON work_tags(tag_id);

CREATE TABLE notes (
    id         INTEGER PRIMARY KEY,
    work_id    INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    page       INTEGER,
    body_md    TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_notes_work ON notes(work_id);

CREATE TABLE parses (
    blob_sha   TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE CASCADE,
    tier       TEXT NOT NULL,
    backend    TEXT NOT NULL,
    model      TEXT,
    status     TEXT NOT NULL CHECK (status IN ('pending','running','done','failed')),
    out_path   TEXT,
    pages_done INTEGER NOT NULL DEFAULT 0,
    error      TEXT,
    at         INTEGER NOT NULL,
    PRIMARY KEY (blob_sha, tier, backend)
) STRICT;

CREATE TABLE chunks (
    id          INTEGER PRIMARY KEY,
    blob_sha    TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE CASCADE,
    page_from   INTEGER,
    page_to     INTEGER,
    section     TEXT,
    text        TEXT NOT NULL,
    token_count INTEGER
) STRICT;
CREATE INDEX idx_chunks_blob ON chunks(blob_sha);

CREATE TABLE paper_cards (
    work_id        INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    model          TEXT NOT NULL,
    prompt_version TEXT NOT NULL,
    card_json      TEXT NOT NULL,
    at             INTEGER NOT NULL,
    PRIMARY KEY (work_id, model, prompt_version)
) STRICT;

CREATE TABLE concepts (
    id           INTEGER PRIMARY KEY,
    name         TEXT NOT NULL,
    kind         TEXT,
    canonical_id INTEGER REFERENCES concepts(id) ON DELETE SET NULL,
    embedding    BLOB
) STRICT;
CREATE INDEX idx_concepts_name ON concepts(name);
CREATE INDEX idx_concepts_canonical ON concepts(canonical_id);

CREATE TABLE work_concepts (
    work_id    INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    concept_id INTEGER NOT NULL REFERENCES concepts(id) ON DELETE CASCADE,
    weight     REAL,
    evidence   TEXT,
    PRIMARY KEY (work_id, concept_id)
) STRICT;
CREATE INDEX idx_work_concepts_concept ON work_concepts(concept_id);

CREATE TABLE refs (
    work_id         INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    idx             INTEGER NOT NULL,
    raw             TEXT NOT NULL,
    doi             TEXT,
    matched_work_id INTEGER REFERENCES works(id) ON DELETE SET NULL,
    match_source    TEXT,
    PRIMARY KEY (work_id, idx)
) STRICT;
CREATE INDEX idx_refs_matched ON refs(matched_work_id);

CREATE TABLE edges (
    src_work      INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    dst_work      INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    type          TEXT NOT NULL CHECK (type IN
        ('cites','similar','same_question','extends','uses_method_of','compares','contradicts')),
    weight        REAL,
    evidence_json TEXT,
    source        TEXT NOT NULL CHECK (source IN
        ('openalex','parsed_refs','embedding','llm','user')),
    at            INTEGER NOT NULL,
    PRIMARY KEY (src_work, dst_work, type, source)
) STRICT;
CREATE INDEX idx_edges_dst ON edges(dst_work);

CREATE TABLE jobs (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL,
    key        TEXT NOT NULL UNIQUE,
    state      TEXT NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued','running','done','failed','paused','cancelled')),
    priority   INTEGER NOT NULL DEFAULT 0,
    resource   TEXT,
    attempts   INTEGER NOT NULL DEFAULT 0,
    not_before INTEGER,
    payload    TEXT,
    error      TEXT,
    at         INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_jobs_ready ON jobs(state, priority DESC, not_before);

CREATE TABLE moves (
    id        INTEGER PRIMARY KEY,
    sha256    TEXT NOT NULL,
    from_path TEXT NOT NULL,
    to_path   TEXT NOT NULL,
    phase     TEXT NOT NULL CHECK (phase IN ('planned','copied','committed','failed')),
    at        INTEGER NOT NULL,
    undone_at INTEGER
) STRICT;
CREATE INDEX idx_moves_sha ON moves(sha256);

CREATE TABLE decisions (
    sha256 TEXT NOT NULL,
    kind   TEXT NOT NULL,
    value  TEXT NOT NULL,
    at     INTEGER NOT NULL,
    PRIMARY KEY (sha256, kind)
) STRICT;

CREATE TABLE llm_calls (
    id               INTEGER PRIMARY KEY,
    provider         TEXT NOT NULL,
    model            TEXT NOT NULL,
    role             TEXT CHECK (role IN ('agent','bulk','local')),
    purpose          TEXT NOT NULL,
    tokens_in        INTEGER NOT NULL DEFAULT 0,
    tokens_out       INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    latency_ms       INTEGER NOT NULL DEFAULT 0,
    ok               INTEGER NOT NULL CHECK (ok IN (0,1)),
    error            TEXT,
    at               INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_llm_calls_provider_at ON llm_calls(provider, at);

CREATE TABLE agent_sessions (
    id         INTEGER PRIMARY KEY,
    title      TEXT,
    scope_json TEXT,
    at         INTEGER NOT NULL
) STRICT;

CREATE TABLE agent_messages (
    id           INTEGER PRIMARY KEY,
    session_id   INTEGER NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
    role         TEXT NOT NULL CHECK (role IN ('system','user','assistant','tool')),
    content_json TEXT NOT NULL,
    at           INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_agent_messages_session ON agent_messages(session_id, id);
