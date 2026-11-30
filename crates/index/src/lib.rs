//! Full-text index over works (DESIGN §8.1, §8.3, §8.4).
//!
//! A pure library over a directory: tantivy underneath, a mixed jieba/English
//! analyzer (see [`analyzer`]), lenient query parsing and per-field boosts.
//! The index is derived data; on a schema mismatch [`Index::open_or_create`]
//! returns [`IndexError::NeedsRebuild`] and the app rebuilds it from the DB
//! (after calling [`Index::reset`]).

pub mod analyzer;

use std::fs;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use tantivy::collector::{Count, TopDocs};
use tantivy::query::{BooleanQuery, BoostQuery, Occur, Query, QueryParser, RangeQuery, RegexQuery, TermQuery};
use tantivy::schema::{
    Field, IndexRecordOption, NumericOptions, Schema, TextFieldIndexing, TextOptions, Value,
};
use tantivy::snippet::SnippetGenerator;
use tantivy::{DocAddress, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, Term};

/// Bump whenever the schema, analyzer or boosts' stored form change.
pub const SCHEMA_VERSION: u32 = 1;
const VERSION_FILE: &str = "paperca_index_version";
const WRITER_HEAP: usize = 128 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    /// The on-disk index was built with a different schema/analyzer version
    /// (or is unreadable). Call [`Index::reset`] and re-add every work.
    #[error("index needs rebuild (found version {found:?}, expected {expected})")]
    NeedsRebuild { found: Option<u32>, expected: u32 },
    #[error("tantivy: {0}")]
    Tantivy(#[from] tantivy::TantivyError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("index writer is busy")]
    WriterPoisoned,
}

pub type Result<T> = std::result::Result<T, IndexError>;

#[derive(Debug, Clone, Default)]
pub struct WorkDoc {
    pub work_id: i64,
    pub title: String,
    pub authors: Vec<String>,
    pub abstract_text: String,
    pub venue: String,
    pub year: Option<i32>,
    pub keywords: Vec<String>,
    pub doi: Option<String>,
    pub file_names: Vec<String>,
    /// May be large; indexed but not stored.
    pub fulltext: String,
}

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub text: String,
    pub year_from: Option<i32>,
    pub year_to: Option<i32>,
    pub limit: usize,
    pub offset: usize,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), year_from: None, year_to: None, limit: 20, offset: 0 }
    }
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub work_id: i64,
    pub score: f32,
    /// HTML-escaped, matches wrapped in `<mark>`.
    pub title_snippet: Option<String>,
    /// From the abstract (fulltext is not stored). Same format as above.
    pub body_snippet: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SearchResults {
    pub total: usize,
    pub hits: Vec<Hit>,
}

#[derive(Clone, Copy)]
struct Fields {
    work_id: Field,
    title: Field,
    author: Field,
    abstract_: Field,
    venue: Field,
    keywords: Field,
    doi: Field,
    file_names: Field,
    fulltext: Field,
    year: Field,
}

/// (name, boost) for the fields searched by default.
const BOOSTS: &[(&str, f32)] = &[
    ("title", 3.0),
    ("author", 2.0),
    ("abstract", 1.5),
    ("keywords", 1.5),
    ("venue", 1.0),
    ("fulltext", 0.7),
    ("file_names", 0.5),
];

fn build_schema() -> (Schema, Fields) {
    let mut b = Schema::builder();
    let text = |stored: bool| {
        let o = TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(analyzer::ANALYZER_NAME)
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        );
        if stored { o.set_stored() } else { o }
    };
    let doi_opts = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer(analyzer::DOI_ANALYZER_NAME)
            .set_index_option(IndexRecordOption::Basic),
    );
    let f = Fields {
        work_id: b.add_i64_field("work_id", NumericOptions::default().set_indexed().set_stored().set_fast()),
        title: b.add_text_field("title", text(true)),
        author: b.add_text_field("author", text(false)),
        abstract_: b.add_text_field("abstract", text(true)),
        venue: b.add_text_field("venue", text(false)),
        keywords: b.add_text_field("keywords", text(false)),
        doi: b.add_text_field("doi", doi_opts),
        file_names: b.add_text_field("file_names", text(false)),
        fulltext: b.add_text_field("fulltext", text(false)),
        year: b.add_i64_field("year", NumericOptions::default().set_indexed().set_fast()),
    };
    (b.build(), f)
}

fn normalize_doi(s: &str) -> String {
    let t = s.trim().to_lowercase();
    for p in ["https://doi.org/", "http://doi.org/", "https://dx.doi.org/", "doi:"] {
        if let Some(rest) = t.strip_prefix(p) {
            return rest.trim().to_string();
        }
    }
    t
}

pub struct Index {
    index: tantivy::Index,
    reader: IndexReader,
    fields: Fields,
    writer: Mutex<Option<IndexWriter>>,
    jieba: jieba_rs::Jieba,
    dir: PathBuf,
}

impl Index {
    /// Open the index in `dir`, creating it if the directory has none.
    /// Returns [`IndexError::NeedsRebuild`] on a version mismatch.
    pub fn open_or_create(dir: impl AsRef<Path>) -> Result<Index> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let has_index = dir.join("meta.json").exists();
        let version_path = dir.join(VERSION_FILE);
        let found: Option<u32> =
            fs::read_to_string(&version_path).ok().and_then(|s| s.trim().parse().ok());
        if has_index && found != Some(SCHEMA_VERSION) {
            return Err(IndexError::NeedsRebuild { found, expected: SCHEMA_VERSION });
        }
        let (schema, fields) = build_schema();
        let mmap = tantivy::directory::MmapDirectory::open(&dir).map_err(tantivy::TantivyError::from)?;
        let index = if has_index {
            tantivy::Index::open(mmap)
                .map_err(|_| IndexError::NeedsRebuild { found, expected: SCHEMA_VERSION })?
        } else {
            tantivy::Index::create(mmap, schema, tantivy::IndexSettings::default())?
        };
        if !has_index {
            fs::write(&version_path, SCHEMA_VERSION.to_string())?;
        }
        index.tokenizers().register(analyzer::ANALYZER_NAME, analyzer::build_analyzer());
        index.tokenizers().register(analyzer::DOI_ANALYZER_NAME, analyzer::build_doi_analyzer());
        let reader = index.reader_builder().reload_policy(ReloadPolicy::Manual).try_into()?;
        Ok(Index { index, reader, fields, writer: Mutex::new(None), jieba: jieba_rs::Jieba::new(), dir })
    }

    /// Delete everything in `dir` that belongs to the index and create a fresh one.
    pub fn reset(dir: impl AsRef<Path>) -> Result<Index> {
        let dir = dir.as_ref();
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        Self::open_or_create(dir)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Batching writer: `upsert`/`delete` are buffered until `commit`.
    /// Only one writer exists at a time; a second call blocks until the first is dropped.
    pub fn writer(&self) -> Result<Writer<'_>> {
        let mut guard = self.writer.lock().map_err(|_| IndexError::WriterPoisoned)?;
        if guard.is_none() {
            *guard = Some(self.index.writer(WRITER_HEAP)?);
        }
        Ok(Writer { index: self, guard })
    }

    pub fn num_docs(&self) -> u64 {
        self.reader.searcher().num_docs()
    }

    /// Search-as-you-type: while the last word is still being typed (no trailing
    /// space), also match it as a prefix of title/author/abstract/keyword terms,
    /// so `desmo` already finds `desmosome`. Latin words of 3+ letters only.
    fn prefix_query(&self, text: &str) -> Result<Option<Box<dyn Query>>> {
        if text.ends_with(char::is_whitespace) {
            return Ok(None);
        }
        let Some(last) = text.split_whitespace().last() else { return Ok(None) };
        if last.len() < 3 || !last.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Ok(None);
        }
        let pattern = format!("{}.*", last.to_ascii_lowercase());
        let f = &self.fields;
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        for (field, boost) in [(f.title, 1.8), (f.author, 1.2), (f.abstract_, 0.6), (f.keywords, 0.6)] {
            let q = RegexQuery::from_pattern(&pattern, field)?;
            clauses.push((Occur::Should, Box::new(BoostQuery::new(Box::new(q), boost))));
        }
        Ok(Some(Box::new(BooleanQuery::new(clauses))))
    }

    pub fn search(&self, q: &SearchQuery) -> Result<SearchResults> {
        let text = q.text.trim();
        let empty = SearchResults { total: 0, hits: vec![] };
        if text.is_empty() || q.limit == 0 {
            return Ok(empty);
        }
        let f = &self.fields;
        let default_fields: Vec<Field> =
            [f.title, f.author, f.abstract_, f.keywords, f.venue, f.fulltext, f.file_names].to_vec();
        let mut parser = QueryParser::for_index(&self.index, default_fields);
        for (name, boost) in BOOSTS {
            let field = self.index.schema().get_field(name)?;
            parser.set_field_boost(field, *boost);
        }
        // Lenient: never fails on typos / unbalanced quotes / stray syntax.
        let (exact, _errors) = parser.parse_query_lenient(text);
        // Second interpretation: CJK runs split into jieba words, weighted lower.
        let split = analyzer::split_cjk_words(&self.jieba, text);
        let parsed: Box<dyn Query> = if text.chars().any(analyzer::is_cjk) {
            let (words, _) = parser.parse_query_lenient(&split);
            Box::new(BooleanQuery::new(vec![
                (Occur::Should, exact),
                (Occur::Should, Box::new(BoostQuery::new(words, 0.5))),
            ]))
        } else {
            exact
        };
        let parsed = match self.prefix_query(q.text.trim_start())? {
            Some(prefix) => Box::new(BooleanQuery::new(vec![(Occur::Should, parsed), (Occur::Should, prefix)])) as Box<dyn Query>,
            None => parsed,
        };

        // DOI exact match (whole input) competes with the text query, boosted to rank first.
        let doi_term = Term::from_field_text(f.doi, &normalize_doi(text));
        let doi_q: Box<dyn Query> = Box::new(BoostQuery::new(
            Box::new(TermQuery::new(doi_term, IndexRecordOption::Basic)),
            1000.0,
        ));
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![(
            Occur::Must,
            Box::new(BooleanQuery::new(vec![(Occur::Should, parsed.box_clone()), (Occur::Should, doi_q)])),
        )];
        if q.year_from.is_some() || q.year_to.is_some() {
            let bound = |y: Option<i32>| match y {
                Some(y) => Bound::Included(Term::from_field_i64(f.year, y as i64)),
                None => Bound::Unbounded,
            };
            clauses.push((Occur::Must, Box::new(RangeQuery::new(bound(q.year_from), bound(q.year_to)))));
        }
        let query = BooleanQuery::new(clauses);

        let searcher = self.reader.searcher();
        let (total, top) = searcher.search(
            &query,
            &(Count, TopDocs::with_limit(q.limit).and_offset(q.offset).order_by_score()),
        )?;

        let title_gen = SnippetGenerator::create(&searcher, &*parsed, f.title)?;
        let mut body_gen = SnippetGenerator::create(&searcher, &*parsed, f.abstract_)?;
        body_gen.set_max_num_chars(240);

        let mut hits = Vec::with_capacity(top.len());
        for (score, addr) in top {
            let addr: DocAddress = addr;
            let doc: TantivyDocument = searcher.doc(addr)?;
            let work_id = doc.get_first(f.work_id).and_then(|v| v.as_i64()).unwrap_or(-1);
            let non_empty = |h: String| if h.trim().is_empty() { None } else { Some(h) };
            let mut tsn = title_gen.snippet_from_doc(&doc);
            let mut bsn = body_gen.snippet_from_doc(&doc);
            tsn.set_snippet_prefix_postfix("<mark>", "</mark>");
            bsn.set_snippet_prefix_postfix("<mark>", "</mark>");
            // Show the title even when only other fields matched (escaped, no marks).
            let title_snippet = non_empty(tsn.to_html()).or_else(|| {
                doc.get_first(f.title).and_then(|v| v.as_str()).map(escape_html).and_then(non_empty)
            });
            let body_snippet = if bsn.is_empty() { None } else { non_empty(bsn.to_html()) };
            hits.push(Hit { work_id, score, title_snippet, body_snippet });
        }
        Ok(SearchResults { total, hits })
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub struct Writer<'a> {
    index: &'a Index,
    guard: MutexGuard<'a, Option<IndexWriter>>,
}

impl Writer<'_> {
    fn w(&self) -> &IndexWriter {
        self.guard.as_ref().expect("writer initialised")
    }

    /// Replace the document for `d.work_id` (delete by term, then add).
    pub fn upsert(&mut self, d: &WorkDoc) -> Result<()> {
        let f = &self.index.fields;
        self.w().delete_term(Term::from_field_i64(f.work_id, d.work_id));
        let mut doc = TantivyDocument::default();
        doc.add_i64(f.work_id, d.work_id);
        doc.add_text(f.title, &d.title);
        for a in &d.authors {
            doc.add_text(f.author, a);
        }
        doc.add_text(f.abstract_, &d.abstract_text);
        doc.add_text(f.venue, &d.venue);
        for k in &d.keywords {
            doc.add_text(f.keywords, k);
        }
        if let Some(doi) = &d.doi {
            doc.add_text(f.doi, normalize_doi(doi));
        }
        for n in &d.file_names {
            doc.add_text(f.file_names, n);
        }
        if !d.fulltext.is_empty() {
            doc.add_text(f.fulltext, &d.fulltext);
        }
        if let Some(y) = d.year {
            doc.add_i64(f.year, y as i64);
        }
        self.w().add_document(doc)?;
        Ok(())
    }

    pub fn delete(&mut self, work_id: i64) -> Result<()> {
        self.w().delete_term(Term::from_field_i64(self.index.fields.work_id, work_id));
        Ok(())
    }

    /// Make buffered changes durable and visible to `search`.
    pub fn commit(&mut self) -> Result<()> {
        self.guard.as_mut().expect("writer initialised").commit()?;
        self.index.reader.reload()?;
        Ok(())
    }

    /// Discard uncommitted changes.
    pub fn rollback(&mut self) -> Result<()> {
        self.guard.as_mut().expect("writer initialised").rollback()?;
        Ok(())
    }
}
