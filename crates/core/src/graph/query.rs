//! Reading the knowledge graph for the UI and the agent: topics, a paper's neighbourhood, its
//! citations within the library, its concepts and card.

use crate::library::{Library, WorkSummary};
use crate::Result;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, VecDeque};

/// Largest neighbourhood returned (the closest nodes are kept).
pub const MAX_NODES: usize = 60;

#[derive(Debug, Clone, Serialize)]
pub struct Topic {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Concept {
    pub id: i64,
    pub name: String,
    pub kind: Option<String>,
    pub works: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphNode {
    pub work: WorkSummary,
    pub topic_id: Option<i64>,
    /// Hops from the centre (0 = the centre; topic views: 0 for all).
    pub depth: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphEdge {
    pub src: i64,
    pub dst: i64,
    /// `cites` (src cites dst) | `similar`
    pub kind: String,
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Subgraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// What the graph knows about one work.
#[derive(Debug, Clone, Serialize)]
pub struct WorkGraph {
    /// Works in the library this one cites.
    pub cites: Vec<WorkSummary>,
    /// Works in the library citing this one.
    pub cited_by: Vec<WorkSummary>,
    pub concepts: Vec<Concept>,
    pub topic: Option<Topic>,
    /// The paper card (question, approach, materials, findings, concepts), if written.
    pub card: Option<Value>,
}

impl Library {
    fn summaries_of(&self, ids: &[i64]) -> Result<Vec<WorkSummary>> {
        let mut by: HashMap<i64, WorkSummary> = self.store.works().summaries(ids)?.into_iter().map(|w| (w.id, w.into())).collect();
        Ok(ids.iter().filter_map(|i| by.remove(i)).collect())
    }

    pub fn graph_topics(&self) -> Result<Vec<Topic>> {
        Ok(self
            .store
            .graph()
            .topics()?
            .into_iter()
            .map(|t| Topic { id: t.id, name: t.name, description: t.description, size: t.size })
            .collect())
    }

    pub fn graph_concepts(&self, limit: i64) -> Result<Vec<Concept>> {
        Ok(self
            .store
            .graph()
            .concepts(limit)?
            .into_iter()
            .map(|c| Concept { id: c.id, name: c.name, kind: c.kind, works: c.works })
            .collect())
    }

    pub fn concept_works(&self, concept_id: i64) -> Result<Vec<WorkSummary>> {
        let ids = self.store.graph().works_with_concept(concept_id)?;
        self.summaries_of(&ids)
    }

    pub fn work_graph(&self, work_id: i64) -> Result<WorkGraph> {
        let g = self.store.graph();
        let edges = g.edges_of(work_id)?;
        let cites: Vec<i64> = edges.iter().filter(|e| e.kind == "cites" && e.src == work_id).map(|e| e.dst).collect();
        let cited_by: Vec<i64> = edges.iter().filter(|e| e.kind == "cites" && e.dst == work_id).map(|e| e.src).collect();
        Ok(WorkGraph {
            cites: self.summaries_of(&cites)?,
            cited_by: self.summaries_of(&cited_by)?,
            concepts: g.concepts_of(work_id)?.into_iter().map(|c| Concept { id: c.id, name: c.name, kind: c.kind, works: c.works }).collect(),
            topic: g.topic_of(work_id)?.map(|t| Topic { id: t.id, name: t.name, description: t.description, size: t.size }),
            card: g.card(work_id)?.and_then(|j| serde_json::from_str(&j).ok()),
        })
    }

    fn subgraph(&self, nodes: Vec<(i64, usize)>) -> Result<Subgraph> {
        let g = self.store.graph();
        let keep: BTreeSet<i64> = nodes.iter().map(|n| n.0).collect();
        let mut edges: Vec<GraphEdge> = Vec::new();
        let mut seen: BTreeSet<(i64, i64, String)> = BTreeSet::new();
        for id in &keep {
            for e in g.edges_of(*id)? {
                if keep.contains(&e.src) && keep.contains(&e.dst) && seen.insert((e.src, e.dst, e.kind.clone())) {
                    edges.push(GraphEdge { src: e.src, dst: e.dst, kind: e.kind, weight: e.weight });
                }
            }
        }
        let ids: Vec<i64> = nodes.iter().map(|n| n.0).collect();
        let depth: HashMap<i64, usize> = nodes.into_iter().collect();
        let works = self.summaries_of(&ids)?;
        let mut out = Vec::with_capacity(works.len());
        for w in works {
            let topic_id = g.topic_of(w.id)?.map(|t| t.id);
            out.push(GraphNode { depth: depth[&w.id], topic_id, work: w });
        }
        Ok(Subgraph { nodes: out, edges })
    }

    /// The works within `hops` (1–2) of `work_id` over cites and similar edges, the nearest
    /// first, at most [`MAX_NODES`], with the edges among them.
    pub fn graph_neighborhood(&self, work_id: i64, hops: usize) -> Result<Subgraph> {
        let g = self.store.graph();
        let mut depth: HashMap<i64, usize> = HashMap::from([(work_id, 0)]);
        let mut order = vec![(work_id, 0)];
        let mut queue = VecDeque::from([work_id]);
        while let Some(id) = queue.pop_front() {
            let d = depth[&id];
            if d >= hops.clamp(1, 2) {
                continue;
            }
            // Citations first, then the strongest similar edges.
            let mut es = g.edges_of(id)?;
            es.sort_by(|a, b| (a.kind != "cites").cmp(&(b.kind != "cites")).then(b.weight.total_cmp(&a.weight)));
            for e in es {
                let other = if e.src == id { e.dst } else { e.src };
                if depth.contains_key(&other) || order.len() >= MAX_NODES {
                    continue;
                }
                depth.insert(other, d + 1);
                order.push((other, d + 1));
                queue.push_back(other);
            }
        }
        self.subgraph(order)
    }

    /// A topic's works and the edges among them.
    pub fn graph_topic(&self, topic_id: i64) -> Result<Subgraph> {
        let members = self.store.graph().topic_members(topic_id)?;
        self.subgraph(members.into_iter().take(MAX_NODES * 2).map(|m| (m, 0)).collect())
    }
}
