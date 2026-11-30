//! Pure maths and parsing: llama-server `/completion` response -> label
//! distribution. No I/O, so it is unit-tested against recorded fixtures.

use serde::Deserialize;

use crate::error::ChooserError;

/// The slice of a llama-server `/completion` response we read.
#[derive(Debug, Clone, Deserialize)]
pub struct CompletionResponse {
    #[serde(default)]
    pub completion_probabilities: Vec<TokenProbs>,
    #[serde(default)]
    pub tokens_evaluated: u32,
    #[serde(default)]
    pub tokens_cached: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TokenProbs {
    #[serde(default)]
    pub top_logprobs: Vec<TopLogprob>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TopLogprob {
    pub token: String,
    pub logprob: f32,
}

/// A legal answer: the strings that, once whitespace-trimmed, count as this
/// label's first token (e.g. "A" and " A").
#[derive(Debug, Clone)]
pub struct LabelSpec {
    pub variants: Vec<String>,
}

impl LabelSpec {
    pub fn single(s: &str) -> Self {
        Self { variants: vec![s.to_string()] }
    }
    pub fn of(vs: &[&str]) -> Self {
        Self { variants: vs.iter().map(|s| s.to_string()).collect() }
    }
}

/// Letter labels A, B, C, ... (up to 26).
pub fn letter_labels(n: usize) -> Vec<LabelSpec> {
    (0..n.min(26))
        .map(|i| LabelSpec::single(&((b'A' + i as u8) as char).to_string()))
        .collect()
}

pub fn letter(i: usize) -> char {
    (b'A' + i as u8) as char
}

/// Result of reading label logprobs from one response.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelLogprobs {
    /// One raw logprob per label (log-sum-exp over its variants). Labels that
    /// did not appear in the returned top-N get a floor value just below the
    /// smallest returned logprob.
    pub logprobs: Vec<f32>,
    /// Total probability mass the model put on the legal labels (0..1).
    /// Low values mean the model wanted to say something else entirely.
    pub label_mass: f32,
    /// How many labels were actually found in the top-N list.
    pub found: usize,
}

pub fn logsumexp(xs: &[f32]) -> f32 {
    let m = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    if !m.is_finite() {
        return m;
    }
    m + xs.iter().map(|x| (x - m).exp()).sum::<f32>().ln()
}

/// Extract per-label logprobs from the first generated position.
pub fn label_logprobs(
    resp: &CompletionResponse,
    labels: &[LabelSpec],
) -> Result<LabelLogprobs, ChooserError> {
    let first = resp
        .completion_probabilities
        .first()
        .ok_or_else(|| ChooserError::BadResponse("no completion_probabilities".into()))?;
    let tops = &first.top_logprobs;
    let floor = tops.iter().map(|t| t.logprob).fold(f32::INFINITY, f32::min) - 1.0;
    let mut found = 0;
    let mut lps = Vec::with_capacity(labels.len());
    let mut present = Vec::new();
    for l in labels {
        let hits: Vec<f32> = tops
            .iter()
            .filter(|t| l.variants.iter().any(|v| v == t.token.trim()))
            .map(|t| t.logprob)
            .collect();
        if hits.is_empty() {
            lps.push(floor);
        } else {
            found += 1;
            let s = logsumexp(&hits);
            present.push(s);
            lps.push(s);
        }
    }
    if found == 0 {
        return Err(ChooserError::NoLabelMass);
    }
    let label_mass = logsumexp(&present).exp().min(1.0);
    Ok(LabelLogprobs { logprobs: lps, label_mass, found })
}

/// Softmax over the legal labels only, with a temperature applied to the
/// logprobs (T=1 leaves the model's own relative odds untouched).
pub fn softmax_temp(logprobs: &[f32], temperature: f32) -> Vec<f32> {
    let t = if temperature > 0.0 { temperature } else { 1.0 };
    let scaled: Vec<f32> = logprobs.iter().map(|x| x / t).collect();
    let z = logsumexp(&scaled);
    scaled.iter().map(|x| (x - z).exp()).collect()
}

/// Jev confidence: `(n * pmax - 1) / (n - 1)`; 0 = uniform, 1 = certain.
pub fn confidence(probs: &[f32]) -> f32 {
    let n = probs.len() as f32;
    if probs.len() < 2 {
        return 1.0;
    }
    let pmax = probs.iter().cloned().fold(0.0, f32::max);
    ((n * pmax - 1.0) / (n - 1.0)).clamp(0.0, 1.0)
}

pub fn argmax(probs: &[f32]) -> usize {
    probs
        .iter()
        .enumerate()
        .fold((0, f32::NEG_INFINITY), |(bi, bv), (i, &v)| if v > bv { (i, v) } else { (bi, bv) })
        .0
}

/// Average distributions given in different option orders. `orders[k][j]` is
/// the original option index shown at position `j` in run `k`; `probs[k][j]`
/// is that run's probability for position `j`.
pub fn average_orders(orders: &[Vec<usize>], probs: &[Vec<f32>]) -> Vec<f32> {
    let n = orders[0].len();
    let mut acc = vec![0.0; n];
    for (ord, p) in orders.iter().zip(probs) {
        for (j, &orig) in ord.iter().enumerate() {
            acc[orig] += p[j];
        }
    }
    let k = orders.len() as f32;
    acc.iter().map(|x| x / k).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> CompletionResponse {
        let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn extracts_letter_logprobs_with_space_variants() {
        // Fixture: " A" -0.5, "A" -1.5 (variants sum), "B" -2.0, "C" -4.0; "The" -3.0
        let r = fixture("choice_abc.json");
        let l = label_logprobs(&r, &letter_labels(3)).unwrap();
        assert_eq!(l.found, 3);
        let expect_a = logsumexp(&[-0.5, -1.5]);
        assert!((l.logprobs[0] - expect_a).abs() < 1e-5);
        assert!((l.logprobs[1] + 2.0).abs() < 1e-5);
        assert!((l.logprobs[2] + 4.0).abs() < 1e-5);
        let mass = l.label_mass;
        let want = (expect_a.exp() + (-2.0f32).exp() + (-4.0f32).exp()).min(1.0);
        assert!((mass - want).abs() < 1e-4);
    }

    #[test]
    fn missing_label_gets_floor_and_none_found_errors() {
        let r = fixture("choice_abc.json");
        let l = label_logprobs(&r, &letter_labels(4)).unwrap(); // D is absent
        assert_eq!(l.found, 3);
        assert!(l.logprobs[3] < l.logprobs[2]);
        let err = label_logprobs(&r, &[LabelSpec::single("Z")]).unwrap_err();
        assert!(matches!(err, ChooserError::NoLabelMass));
    }

    #[test]
    fn softmax_over_legal_labels_only() {
        let r = fixture("choice_abc.json");
        let l = label_logprobs(&r, &letter_labels(3)).unwrap();
        let p = softmax_temp(&l.logprobs, 1.0);
        assert!((p.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        // "The" (-3.0) is not a legal label and must not take mass.
        let a = logsumexp(&[-0.5, -1.5]).exp();
        let z = a + (-2.0f32).exp() + (-4.0f32).exp();
        assert!((p[0] - a / z).abs() < 1e-4);
        assert_eq!(argmax(&p), 0);
    }

    #[test]
    fn temperature_flattens_and_sharpens() {
        let lp = [-0.1, -2.0, -3.0];
        let p1 = softmax_temp(&lp, 1.0);
        let hot = softmax_temp(&lp, 3.0);
        let cold = softmax_temp(&lp, 0.5);
        assert!(hot[0] < p1[0] && p1[0] < cold[0]);
        assert!((hot.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn confidence_formula() {
        assert!((confidence(&[0.25; 4])).abs() < 1e-6);
        assert!((confidence(&[1.0, 0.0, 0.0, 0.0]) - 1.0).abs() < 1e-6);
        // n=4, pmax=0.7 -> (2.8-1)/3 = 0.6
        assert!((confidence(&[0.7, 0.1, 0.1, 0.1]) - 0.6).abs() < 1e-6);
        // n=2, pmax=0.9 -> (1.8-1)/1 = 0.8
        assert!((confidence(&[0.9, 0.1]) - 0.8).abs() < 1e-6);
    }

    #[test]
    fn order_debias_averaging_maps_back_to_original_indices() {
        // forward order [0,1,2]; reversed order [2,1,0]
        let orders = vec![vec![0, 1, 2], vec![2, 1, 0]];
        // forward run favours position 0 (orig 0) strongly: pure positional bias
        // reversed run favours position 0 too (which is orig 2).
        let probs = vec![vec![0.8, 0.1, 0.1], vec![0.8, 0.1, 0.1]];
        let avg = average_orders(&orders, &probs);
        assert!((avg[0] - 0.45).abs() < 1e-6);
        assert!((avg[1] - 0.10).abs() < 1e-6);
        assert!((avg[2] - 0.45).abs() < 1e-6);
        assert!((avg.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        // consistent content preference survives: orig 1 wins in both orders
        let probs = vec![vec![0.1, 0.8, 0.1], vec![0.1, 0.8, 0.1]];
        let avg = average_orders(&orders, &probs);
        assert_eq!(argmax(&avg), 1);
    }

    #[test]
    fn real_recorded_response_parses() {
        let r = fixture("real_completion.json");
        assert!(!r.completion_probabilities.is_empty());
        let l = label_logprobs(&r, &letter_labels(3)).unwrap();
        assert!(l.found >= 1);
    }
}
