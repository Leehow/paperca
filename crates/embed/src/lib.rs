//! Embeddings (DESIGN §8.2): the Gemini embedding API (`gemini-embedding-2`, multimodal).
//!
//! A pure client: inputs in, unit vectors out, no database. One [`EmbedInput`] is text, an
//! image, or both — text and image in one input give one combined vector (a page: its text and
//! its picture). Requests go in batches (`batchEmbedContents`); 429 / 5xx are retried with
//! backoff. The key is sent in a header, never in a URL or a log.
//!
//! `gemini-embedding-2` takes no task type: documents and queries are told apart by a text
//! prefix ([`doc_text`], [`query_text`]).

use base64::Engine;
use serde_json::{Value, json};
use std::time::Duration;

pub const DEFAULT_MODEL: &str = "gemini-embedding-2";
/// Dimensions kept (Google recommends 768, 1536 or 3072; vectors come back normalised).
pub const DEFAULT_DIM: usize = 768;
/// Inputs per `batchEmbedContents` request.
pub const BATCH: usize = 16;
const BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
const RETRIES: u32 = 6;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("embedding request failed: {0}")]
    Http(String),
    #[error("embedding API: {status}: {message}")]
    Api { status: u16, message: String },
    #[error("embedding response: {0}")]
    Format(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EmbedInput {
    pub text: Option<String>,
    pub image: Option<Image>,
}

/// An image the model accepts: PNG or JPEG bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    /// `image/png` | `image/jpeg`
    pub mime: &'static str,
    pub data: Vec<u8>,
}

impl Image {
    pub fn png(data: Vec<u8>) -> Self {
        Image { mime: "image/png", data }
    }

    /// From the file signature (magic bytes); `None` for anything but PNG or JPEG.
    pub fn sniff(data: Vec<u8>) -> Option<Self> {
        let mime = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
            "image/jpeg"
        } else {
            return None;
        };
        Some(Image { mime, data })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Embedded {
    pub vectors: Vec<Vec<f32>>,
    /// Tokens billed for the batch (`usageMetadata.promptTokenCount`), when reported.
    pub tokens: u64,
}

/// A document's text in the form the model expects (`title: … | text: …`).
pub fn doc_text(title: &str, text: &str) -> String {
    format!("title: {} | text: {}", if title.trim().is_empty() { "none" } else { title.trim() }, text.trim())
}

/// A search query in the form the model expects.
pub fn query_text(q: &str) -> String {
    format!("task: search result | query: {}", q.trim())
}

pub struct Embedder {
    http: reqwest::Client,
    key: String,
    pub model: String,
    pub dim: usize,
}

fn parts(i: &EmbedInput) -> Vec<Value> {
    let mut p = Vec::new();
    if let Some(t) = &i.text {
        p.push(json!({ "text": t }));
    }
    if let Some(img) = &i.image {
        p.push(json!({ "inline_data": { "mime_type": img.mime, "data": base64::engine::general_purpose::STANDARD.encode(&img.data) } }));
    }
    p
}

/// The request body for `inputs` (public for tests: it carries no sampling parameters, no key).
pub fn batch_body(model: &str, dim: usize, inputs: &[EmbedInput]) -> Value {
    let requests: Vec<Value> = inputs
        .iter()
        .map(|i| json!({ "model": format!("models/{model}"), "content": { "parts": parts(i) }, "outputDimensionality": dim }))
        .collect();
    json!({ "requests": requests })
}

/// `(vectors, tokens)` from a `batchEmbedContents` response.
pub fn parse_batch(body: &Value, want: usize, dim: usize) -> Result<Embedded> {
    let arr = body["embeddings"].as_array().ok_or_else(|| Error::Format("no embeddings".into()))?;
    if arr.len() != want {
        return Err(Error::Format(format!("{} embeddings for {want} inputs", arr.len())));
    }
    let mut vectors = Vec::with_capacity(want);
    for e in arr {
        let v: Vec<f32> = e["values"]
            .as_array()
            .ok_or_else(|| Error::Format("an embedding without values".into()))?
            .iter()
            .map(|x| x.as_f64().unwrap_or(0.0) as f32)
            .collect();
        if v.len() != dim {
            return Err(Error::Format(format!("{} dimensions, expected {dim}", v.len())));
        }
        vectors.push(normalized(v));
    }
    Ok(Embedded { vectors, tokens: body["usageMetadata"]["promptTokenCount"].as_u64().unwrap_or(0) })
}

fn normalized(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

impl Embedder {
    pub fn new(key: impl Into<String>) -> Self {
        Embedder {
            http: reqwest::Client::builder().timeout(Duration::from_secs(120)).build().unwrap_or_default(),
            key: key.into(),
            model: DEFAULT_MODEL.into(),
            dim: DEFAULT_DIM,
        }
    }

    /// `provider/model/dim`: stored with every vector; a different one means "embed again".
    pub fn version(&self) -> String {
        format!("google/{}/{}", self.model, self.dim)
    }

    /// Embed up to [`BATCH`] inputs in one request (retrying 429 / 5xx with backoff).
    pub async fn embed(&self, inputs: &[EmbedInput]) -> Result<Embedded> {
        if inputs.is_empty() {
            return Ok(Embedded::default());
        }
        let url = format!("{BASE}/models/{}:batchEmbedContents", self.model);
        let body = batch_body(&self.model, self.dim, inputs);
        let mut wait = Duration::from_secs(2);
        for attempt in 0..=RETRIES {
            let res = self
                .http
                .post(&url)
                .header("x-goog-api-key", &self.key)
                .json(&body)
                .send()
                .await
                .map_err(|e| Error::Http(e.without_url().to_string()))?;
            let status = res.status().as_u16();
            let v: Value = res.json().await.map_err(|e| Error::Http(e.without_url().to_string()))?;
            if status == 200 {
                return parse_batch(&v, inputs.len(), self.dim);
            }
            let message = v["error"]["message"].as_str().unwrap_or("").chars().take(300).collect::<String>();
            if (status == 429 || status >= 500) && attempt < RETRIES {
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(60));
                continue;
            }
            return Err(Error::Api { status, message });
        }
        unreachable!("the loop returns")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_has_parts_dimensions_and_nothing_else() {
        let b = batch_body("gemini-embedding-2", 768, &[
            EmbedInput { text: Some("t".into()), image: Some(Image::png(vec![1, 2, 3])) },
            EmbedInput { text: Some("q".into()), image: None },
        ]);
        let r = &b["requests"];
        assert_eq!(r.as_array().unwrap().len(), 2);
        assert_eq!(r[0]["content"]["parts"].as_array().unwrap().len(), 2);
        assert_eq!(r[0]["content"]["parts"][1]["inline_data"]["data"], "AQID");
        assert_eq!(r[0]["outputDimensionality"], 768);
        let s = b.to_string();
        assert!(!s.contains("temperature") && !s.contains("taskType") && !s.contains("key"), "{s}");
    }

    #[test]
    fn parses_and_normalizes() {
        let body = json!({ "embeddings": [{ "values": [3.0, 4.0] }], "usageMetadata": { "promptTokenCount": 7 } });
        let e = parse_batch(&body, 1, 2).unwrap();
        assert!((e.vectors[0][0] - 0.6).abs() < 1e-6 && (e.vectors[0][1] - 0.8).abs() < 1e-6);
        assert_eq!(e.tokens, 7);
        assert!(parse_batch(&body, 2, 2).is_err());
        assert!(parse_batch(&body, 1, 3).is_err());
    }

    #[test]
    fn images_are_recognised_by_their_signature() {
        assert_eq!(Image::sniff(b"\x89PNG\r\n\x1a\nrest".to_vec()).unwrap().mime, "image/png");
        assert_eq!(Image::sniff(vec![0xFF, 0xD8, 0xFF, 0xE0]).unwrap().mime, "image/jpeg");
        assert!(Image::sniff(b"GIF89a".to_vec()).is_none());
        assert!(Image::sniff(b"%PDF-1.7".to_vec()).is_none());
    }

    #[test]
    fn prefixes() {
        assert_eq!(doc_text(" T ", "x"), "title: T | text: x");
        assert_eq!(doc_text("", "x"), "title: none | text: x");
        assert_eq!(query_text("李雪明 二次电子"), "task: search result | query: 李雪明 二次电子");
    }
}
