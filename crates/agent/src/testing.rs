//! Test doubles: an in-memory library and a scripted model.

use crate::model::{EventSink, Model};
use crate::source::PaperSource;
use futures::future::BoxFuture;
use paperca_core::{AuthorDto, Page, SearchHit, WorkDetail, WorkSort, WorkSummary};
use paperca_llm::{ChatEvent, ChatRequest, FinishReason, Usage};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;

/// What `page_images` of the fake library returns for every page: just a PNG signature.
pub const FAKE_PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 1];

pub struct FakePaper {
    pub detail: WorkDetail,
    pub pages: Result<Vec<(u32, String)>, String>,
}

pub struct FakeLibrary {
    pub papers: Vec<FakePaper>,
}

fn detail(id: i64, title: &str, authors: &[&str], year: i32, venue: &str, doi: Option<&str>, abs: Option<&str>) -> WorkDetail {
    WorkDetail {
        summary: WorkSummary {
            id,
            title: title.into(),
            first_author: authors.first().map(|a| a.to_string()),
            author_count: authors.len() as i64,
            year: Some(year),
            venue: Some(venue.into()),
            doi: doi.map(Into::into),
            has_abstract: abs.is_some(),
            added_at: id,
            file_count: 1,
            work_type: Some("journal-article".into()),
            publisher: None,
        },
        authors: authors.iter().map(|a| AuthorDto { display: a.to_string(), orcid: None }).collect(),
        abstract_text: abs.map(Into::into),
        volume: None,
        issue: None,
        pages: None,
        arxiv_id: None,
        isbns: vec![],
        series: None,
        pmid: None,
        pmcid: None,
        oa_url: None,
        cited_by_count: None,
        published_version_doi: None,
        verified: true,
        files: vec![],
        provenance: vec![],
    }
}

impl FakeLibrary {
    /// 1: 8 pages with text; 2: no readable file; 3: a scan (blank pages).
    pub fn sample() -> Self {
        let words = ["one", "two", "three", "four", "five", "six", "seven", "eight"];
        let mut pages: Vec<(u32, String)> = words
            .iter()
            .enumerate()
            .map(|(i, w)| (i as u32 + 1, format!("Page {w} text about ribosomes.")))
            .collect();
        pages[3].1 = "Page four: missing wedge correction.".into();
        FakeLibrary {
            papers: vec![
                FakePaper {
                    detail: detail(1, "Cryo-EM of ribosomes", &["Ada Lovelace", "Alan Turing"], 2021, "Nature", Some("10.1/cryo"), Some("We image ribosomes.")),
                    pages: Ok(pages),
                },
                FakePaper {
                    detail: detail(2, "Cryo tomography methods", &["Grace Hopper"], 2019, "Cell", None, None),
                    pages: Err("work 2 has no readable local file".into()),
                },
                FakePaper {
                    detail: detail(3, "Scanned paper", &[], 1990, "Old Journal", None, None),
                    pages: Ok(vec![(1, "  ".into()), (2, String::new())]),
                },
            ],
        }
    }

    fn find(&self, id: i64) -> Option<&FakePaper> {
        self.papers.iter().find(|p| p.detail.summary.id == id)
    }
}

impl PaperSource for FakeLibrary {
    fn search(&self, query: &str, _from: Option<i32>, _to: Option<i32>, limit: i64) -> Result<Page<SearchHit>, String> {
        let q = query.to_lowercase();
        let hits: Vec<SearchHit> = self
            .papers
            .iter()
            .filter(|p| p.detail.summary.title.to_lowercase().contains(&q))
            .map(|p| SearchHit {
                work: p.detail.summary.clone(),
                score: 1.0,
                title_snippet: None,
                body_snippet: Some("<mark>cryo</mark> &amp; EM".into()),
            })
            .collect();
        Ok(Page { total: hits.len() as i64, items: hits.into_iter().take(limit as usize).collect() })
    }
    fn list(&self, _sort: WorkSort, offset: i64, limit: i64) -> Result<Page<WorkSummary>, String> {
        Ok(Page {
            total: self.papers.len() as i64,
            items: self
                .papers
                .iter()
                .skip(offset as usize)
                .take(limit as usize)
                .map(|p| p.detail.summary.clone())
                .collect(),
        })
    }
    fn get(&self, id: i64) -> Result<WorkDetail, String> {
        self.find(id).map(|p| p.detail.clone()).ok_or_else(|| format!("work {id} not found"))
    }
    fn pages(&self, id: i64) -> Result<Vec<(u32, String)>, String> {
        self.find(id).ok_or_else(|| format!("work {id} not found"))?.pages.clone()
    }
    fn page_images(&self, id: i64, _sha: Option<&str>, pages: &[u32]) -> Result<Vec<(u32, Vec<u8>)>, String> {
        self.find(id).ok_or_else(|| format!("work {id} not found"))?;
        Ok(pages.iter().map(|&n| (n, FAKE_PNG.to_vec())).collect())
    }
}

pub enum Script {
    Events(Vec<ChatEvent>),
    Fail(String),
}

/// Plays back one script per call and records every request it receives.
pub struct ScriptedModel {
    pub scripts: Mutex<VecDeque<Script>>,
    pub requests: Mutex<Vec<ChatRequest>>,
}

impl ScriptedModel {
    pub fn new(scripts: Vec<Script>) -> Self {
        ScriptedModel { scripts: Mutex::new(scripts.into()), requests: Mutex::new(Vec::new()) }
    }
    pub fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Model for ScriptedModel {
    fn chat<'a>(&'a self, req: &'a ChatRequest, on_event: EventSink<'a>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(req.clone());
            let script = self.scripts.lock().unwrap().pop_front();
            match script {
                None => Err("script exhausted".into()),
                Some(Script::Fail(e)) => Err(e),
                Some(Script::Events(evs)) => {
                    for ev in evs {
                        tokio::task::yield_now().await;
                        if on_event(&ev).is_break() {
                            break;
                        }
                    }
                    Ok(())
                }
            }
        })
    }
}

fn done(reasoning: Option<&str>, finish: FinishReason) -> ChatEvent {
    ChatEvent::Done {
        usage: Usage { prompt_tokens: 10, completion_tokens: 3, total_tokens: 13, ..Default::default() },
        raw_reasoning: reasoning.map(|r| Value::String(r.into())),
        finish,
    }
}

/// A final answer.
pub fn answer(text: &str) -> Script {
    Script::Events(vec![ChatEvent::TextDelta(text.into()), done(None, FinishReason::Stop)])
}

/// A step with reasoning, a little text and tool calls `(id, name, args)`.
pub fn tools(reasoning: &str, calls: &[(&str, &str, Value)]) -> Script {
    let mut evs = vec![ChatEvent::ReasoningDelta(reasoning.into()), ChatEvent::TextDelta("我查一下。".into())];
    for (id, name, args) in calls {
        evs.push(ChatEvent::ToolCall { id: id.to_string(), name: name.to_string(), args: args.clone() });
    }
    evs.push(done(Some(reasoning), FinishReason::ToolCalls));
    Script::Events(evs)
}
