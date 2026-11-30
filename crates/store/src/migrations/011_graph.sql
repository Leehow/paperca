-- Migration 11: the knowledge graph (DESIGN §9). `edges`, `concepts`, `work_concepts` and
-- `paper_cards` exist since migration 1; this adds research topics (communities of the
-- cites + similar graph, named by the model) and a key to tell when a topic must be renamed.
CREATE TABLE topics (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    description TEXT,
    size        INTEGER NOT NULL,
    members_key TEXT NOT NULL,       -- sorted member ids, hashed: same members = same name
    at          INTEGER NOT NULL
) STRICT;
CREATE TABLE work_topics (
    work_id  INTEGER NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    topic_id INTEGER NOT NULL REFERENCES topics(id) ON DELETE CASCADE,
    PRIMARY KEY (work_id)
) STRICT;
CREATE INDEX idx_work_topics_topic ON work_topics(topic_id);
CREATE UNIQUE INDEX idx_concepts_name_kind ON concepts(name, COALESCE(kind, ''));
