//! `find_in_paper` retrieval: lexical term matching over page texts (search, not
//! classification). Case-insensitive; the whole query counts as a phrase, each
//! whitespace-separated word as a term; a passage scores by the terms it contains.

/// A passage around a match: `text` is about `radius` characters either side.
#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    pub page: u32,
    pub text: String,
    pub score: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// Selected passages, in page order.
    pub passages: Vec<Passage>,
    /// All match positions (of any term) in the paper.
    pub matches: usize,
}

struct Hit {
    pos: usize,
    len: usize,
    term: usize,
}

fn lower(s: &str) -> Vec<char> {
    // One char per char so positions line up with the original text.
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

fn occurrences(hay: &[char], needle: &[char]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }
    (0..=hay.len() - needle.len())
        .filter(|&i| hay[i..i + needle.len()] == *needle)
        .collect()
}

pub fn find_passages(pages: &[(u32, String)], query: &str, limit: usize, radius: usize) -> Found {
    let words: Vec<Vec<char>> = {
        let mut w: Vec<Vec<char>> = Vec::new();
        for t in query.split_whitespace().map(lower) {
            if !w.contains(&t) {
                w.push(t);
            }
        }
        w
    };
    if words.is_empty() || limit == 0 {
        return Found { passages: Vec::new(), matches: 0 };
    }
    // Terms with weights: each word 1; the whole phrase (several words) as many as it has words.
    let mut terms: Vec<(Vec<char>, usize)> = words.iter().map(|w| (w.clone(), 1)).collect();
    if words.len() > 1 {
        terms.push((lower(query.trim()), words.len()));
    }

    let mut candidates: Vec<(usize, u32, usize, usize, usize)> = Vec::new(); // (score, page, pos, len, page idx)
    let mut matches = 0;
    for (pi, (page, text)) in pages.iter().enumerate() {
        let low = lower(text);
        let mut hits: Vec<Hit> = Vec::new();
        for (ti, (t, _)) in terms.iter().enumerate() {
            for pos in occurrences(&low, t) {
                hits.push(Hit { pos, len: t.len(), term: ti });
            }
        }
        matches += hits.iter().filter(|h| terms[h.term].1 == 1).count();
        for h in &hits {
            let lo = h.pos.saturating_sub(radius);
            let hi = h.pos + h.len + radius;
            let mut seen = vec![false; terms.len()];
            for o in &hits {
                if o.pos >= lo && o.pos + o.len <= hi {
                    seen[o.term] = true;
                }
            }
            let score = seen.iter().zip(&terms).filter(|(s, _)| **s).map(|(_, t)| t.1).sum();
            candidates.push((score, *page, h.pos, h.len, pi));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));

    let mut chosen: Vec<(usize, u32, usize, usize, usize)> = Vec::new();
    for c in candidates {
        if chosen.len() >= limit {
            break;
        }
        let overlaps = chosen.iter().any(|o| o.4 == c.4 && o.2.abs_diff(c.2) < radius);
        if !overlaps {
            chosen.push(c);
        }
    }
    chosen.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.cmp(&b.2)));

    let passages = chosen
        .into_iter()
        .map(|(score, page, pos, len, pi)| {
            let chars: Vec<char> = pages[pi].1.chars().collect();
            let start = pos.saturating_sub(radius);
            let end = (pos + len + radius).min(chars.len());
            let mut text = String::new();
            if start > 0 {
                text.push('…');
            }
            let body: String = chars[start..end].iter().collect();
            text.push_str(&body.split_whitespace().collect::<Vec<_>>().join(" "));
            if end < chars.len() {
                text.push('…');
            }
            Passage { page, text, score }
        })
        .collect();
    Found { passages, matches }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Vec<(u32, String)> {
        vec![
            (1, "Introduction. Cryo-EM has changed structural biology.".into()),
            (2, format!("{} Subtomogram averaging aligns many copies. {}", "x ".repeat(400), "y ".repeat(400))),
            (3, "Methods: we use SUBTOMOGRAM averaging with missing-wedge correction. 冷冻电镜断层成像".into()),
        ]
    }

    #[test]
    fn case_insensitive_phrase_ranks_and_returns_in_page_order() {
        let f = find_passages(&pages(), "subtomogram averaging", 8, 300);
        assert_eq!(f.passages.iter().map(|p| p.page).collect::<Vec<_>>(), [2, 3]);
        assert!(f.passages[0].text.starts_with('…') && f.passages[0].text.ends_with('…'));
        assert!(f.passages[1].text.contains("SUBTOMOGRAM averaging"));
        assert_eq!(f.matches, 4);
    }

    #[test]
    fn limit_keeps_best_and_cjk_matches() {
        let f = find_passages(&pages(), "averaging cryo-em", 1, 300);
        assert_eq!(f.passages.len(), 1);
        let f = find_passages(&pages(), "断层", 5, 10);
        assert_eq!(f.passages.len(), 1);
        assert_eq!(f.passages[0].page, 3);
        assert!(find_passages(&pages(), "ribosome", 5, 300).passages.is_empty());
        assert!(find_passages(&pages(), "   ", 5, 300).passages.is_empty());
    }

    #[test]
    fn nearby_hits_merge_into_one_passage() {
        let p = vec![(1, "alpha beta alpha beta alpha".to_string())];
        let f = find_passages(&p, "alpha", 8, 300);
        assert_eq!(f.passages.len(), 1);
        assert_eq!(f.matches, 3);
    }
}
