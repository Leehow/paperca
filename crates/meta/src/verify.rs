//! "Does this API record belong to this PDF?" -- string matching of the record's title
//! against the first pages' text. This is surface-form comparison (normalise, slide a
//! title-sized window over the text, edit distance), not semantic classification.

use std::collections::HashMap;
use strsim::normalized_levenshtein;
use unicode_normalization::UnicodeNormalization;

/// Bump when `title_score` accepts more titles, so records rejected as `title mismatch` by an
/// older matcher are checked again (their responses are cached, so this is cheap).
pub const TITLE_MATCH_VERSION: &str = "split-pieces-1";
/// Minimum `title_score` to call a record verified.
pub const TITLE_ACCEPT: f64 = 0.85;
/// `title_score` of a title printed verbatim but cut into pieces by the layout (see
/// [`split_title_found`]): above both acceptance thresholds, below a contiguous match.
pub const SPLIT_TITLE_SCORE: f64 = 0.95;
/// At most this many pieces.
const MAX_PIECES: usize = 3;

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF)
}

/// Lowercased tokens: alphanumeric runs for alphabetic scripts, one token per CJK character.
pub(crate) fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.nfkc().flat_map(char::to_lowercase) {
        if is_cjk(c) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(c.to_string());
        } else if c.is_alphanumeric() {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Join words split by end-of-line hyphenation ("trans-\nformer").
fn dehyphenate(s: &str) -> String {
    s.replace("-\r\n", "")
        .replace("-\n", "")
        .replace("\u{ad}", "")
}

/// Similarity of two short strings (titles) after normalisation, 0..=1.
pub fn title_similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (tokens(a).concat(), tokens(b).concat());
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    normalized_levenshtein(&a, &b)
}

/// How well `title` appears in `text`, 0..=1: 1 = a verbatim passage (ignoring case,
/// punctuation, spacing and hyphenation); [`SPLIT_TITLE_SCORE`] = verbatim in a few pieces cut
/// apart by the layout; otherwise the edit similarity of the best title-sized window.
pub fn title_score(title: &str, text: &str) -> f64 {
    let tt = tokens(title);
    let ht = tokens(&dehyphenate(text));
    if tt.is_empty() || ht.is_empty() {
        return 0.0;
    }
    let n = tt.len().min(ht.len());
    if ht.windows(n).any(|w| w == &tt[..n]) && n == tt.len() {
        return 1.0;
    }
    let window = window_score(&tt, &ht);
    if window < SPLIT_TITLE_SCORE && split_title_found(&tt, &ht) {
        return SPLIT_TITLE_SCORE;
    }
    window
}

/// A piece must carry at least five letters (a lone "of", or two CJK characters, prove nothing).
fn piece_ok(p: &[String]) -> bool {
    p.iter().map(|t| t.chars().count()).sum::<usize>() >= 5
}

/// Start positions of `piece` in `ht`.
fn occurrences(piece: &[String], ht: &[String]) -> Vec<usize> {
    if piece.is_empty() || piece.len() > ht.len() {
        return Vec::new();
    }
    (0..=ht.len() - piece.len()).filter(|&i| ht[i..i + piece.len()] == *piece).collect()
}

/// Multi-column layouts and table-like covers cut a title apart, putting other text between
/// (or before) its pieces: "cryo-electron tomography Achilleas S. Frangakis ABSTRACT |It's noisy
/// out there! A review of denoising techniques in". True when the title's tokens split into at
/// most [`MAX_PIECES`] runs, each printed verbatim, not overlapping, all inside a stretch of
/// `n + max(12, n)` tokens. Titles under four tokens must be contiguous.
fn split_title_found(tt: &[String], ht: &[String]) -> bool {
    let n = tt.len();
    if n < 4 {
        return false;
    }
    let span = n + n.max(12);
    // Every way to cut tt into 2..=MAX_PIECES valid pieces, as cut points.
    let mut cuts: Vec<Vec<usize>> = Vec::new();
    for i in 1..n {
        cuts.push(vec![i]);
        if MAX_PIECES >= 3 {
            for j in i + 1..n {
                cuts.push(vec![i, j]);
            }
        }
    }
    let mut occ_cache: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    'cut: for c in cuts {
        let bounds: Vec<(usize, usize)> = std::iter::once(0)
            .chain(c.iter().copied())
            .zip(c.iter().copied().chain(std::iter::once(n)))
            .collect();
        let mut occs = Vec::new();
        for &(a, b) in &bounds {
            if !piece_ok(&tt[a..b]) {
                continue 'cut;
            }
            let o = occ_cache.entry((a, b)).or_insert_with(|| occurrences(&tt[a..b], ht)).clone();
            if o.is_empty() {
                continue 'cut;
            }
            occs.push((o, b - a));
        }
        if placements_fit(&occs, &mut Vec::new(), span) {
            return true;
        }
    }
    false
}

/// Choose one occurrence per piece (depth first) so that pieces do not overlap and all lie
/// within `span` tokens.
fn placements_fit(occs: &[(Vec<usize>, usize)], chosen: &mut Vec<(usize, usize)>, span: usize) -> bool {
    let Some(((positions, len), rest)) = occs.split_first() else {
        return true;
    };
    for &p in positions {
        let seg = (p, p + len);
        if chosen.iter().any(|&(s, e)| seg.0 < e && s < seg.1) {
            continue;
        }
        let lo = chosen.iter().map(|c| c.0).chain([seg.0]).min().unwrap_or(seg.0);
        let hi = chosen.iter().map(|c| c.1).chain([seg.1]).max().unwrap_or(seg.1);
        if hi - lo > span {
            continue;
        }
        chosen.push(seg);
        if placements_fit(rest, chosen, span) {
            return true;
        }
        chosen.pop();
    }
    false
}

/// Edit similarity of `tt` against the title-sized window of `ht` with the largest
/// bag-of-token overlap.
fn window_score(tt: &[String], ht: &[String]) -> f64 {
    let n = tt.len().min(ht.len());
    // Window of title length with the largest bag-of-token overlap, then edit distance on it.
    let mut want: HashMap<&str, i32> = HashMap::new();
    for t in tt {
        *want.entry(t.as_str()).or_default() += 1;
    }
    let mut have: HashMap<&str, i32> = HashMap::new();
    let mut matched = 0i32;
    // Every window start that ties the largest overlap: the first is often a neighbour that
    // shares only part of the title ("in situ Catherine M" before "Catherine M Oikonomou").
    let (mut best, mut starts) = (-1i32, Vec::new());
    let gain = |have: &HashMap<&str, i32>, w: &str| -> bool {
        want.get(w)
            .is_some_and(|&c| have.get(w).copied().unwrap_or(0) < c)
    };
    for i in 0..ht.len() {
        let add = ht[i].as_str();
        if gain(&have, add) {
            matched += 1;
        }
        *have.entry(add).or_default() += 1;
        if i >= n {
            let rem = ht[i - n].as_str();
            let h = have.get_mut(rem).expect("token was added");
            *h -= 1;
            if want.get(rem).is_some_and(|&c| *h < c) {
                matched -= 1;
            }
        }
        if i + 1 >= n {
            if matched > best {
                (best, starts) = (matched, vec![i + 1 - n]);
            } else if matched == best {
                starts.push(i + 1 - n);
            }
        }
    }
    let title = tt.concat();
    starts
        .into_iter()
        .map(|s| normalized_levenshtein(&title, &ht[s..s + n].concat()))
        .fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "Provided proper attribution is provided, Google hereby grants permission\n\
        Attention Is All You Need\nAshish Vaswani∗ Google Brain\nAbstract\nThe dominant sequence \
        transduction models are based on complex recurrent or convolutional neural networks";

    #[test]
    fn matching_title() {
        assert!(title_score("Attention Is All You Need", PAGE) >= 0.99);
        assert!(title_score("ATTENTION IS ALL YOU NEED.", PAGE) >= 0.99);
    }

    #[test]
    fn reference_doi_title_mismatch() {
        let cited = "Neural Machine Translation by Jointly Learning to Align and Translate";
        assert!(
            title_score(cited, PAGE) < 0.6,
            "{}",
            title_score(cited, PAGE)
        );
    }

    #[test]
    fn hyphenation_and_small_ocr_errors() {
        let page = "Sequence Transduc-\ntion with Recurrent Neural Net-\nworks\nAlex Graves";
        assert!(
            title_score("Sequence Transduction with Recurrent Neural Networks", page)
                >= TITLE_ACCEPT
        );
        let ocr = "Atention Is Al You Need by someone";
        assert!(title_score("Attention Is All You Need", ocr) >= TITLE_ACCEPT);
    }

    #[test]
    fn chinese_title() {
        let page = "中国科学 化学\n基于深度学习的蛋白质结构预测方法研究进展\n李明 王芳\n摘要 蛋白质结构预测是";
        assert!(title_score("基于深度学习的蛋白质结构预测方法研究进展", page) >= 0.99);
        assert!(title_score("基于图神经网络的分子性质预测综述与展望", page) < TITLE_ACCEPT);
    }

    #[test]
    fn title_longer_than_text_and_empty() {
        assert_eq!(title_score("", PAGE), 0.0);
        assert_eq!(title_score("x y z", ""), 0.0);
        assert!(title_score("A very long title that is not on the page at all", "tiny") < 0.5);
    }

    #[test]
    fn names_with_affiliation_marks() {
        let page = "## Catherine M. Oikonomou¹ and Grant J. Jensen<sup>1,2</sup>\n¹Division of Biology, \
            Pasadena, California 91125; email: coiko@caltech.edu ²Howard Hughes Medical Institute";
        assert!(title_score("Catherine M. Oikonomou", page) >= 0.8, "{}", title_score("Catherine M. Oikonomou", page));
        assert!(title_score("Grant J. Jensen", page) >= 0.8, "{}", title_score("Grant J. Jensen", page));
    }

    #[test]
    fn title_cut_apart_by_the_layout() {
        // Two-column header: the title's end lands before its start.
        let jsb = "|||Journal of Structural Biology 213 (2021) 107804|\n|cryo-electron tomography \
            Achilleas S. Frangakis ABSTRACT 1. Introduction|It’s noisy out there! A review of \
            denoising techniques in dataset and to achieve better";
        let t = "It's noisy out there! A review of denoising techniques in cryo-electron tomography";
        assert_eq!(title_score(t, jsb), SPLIT_TITLE_SCORE);
        // Line-numbered preprint: the second title line becomes a table row.
        let biorxiv = "# Autolamellasomes: An Autophagy-Dependent Parallel Pathway for Bulk ER\n\n\
            |2||Degradation and Lysosome Biogenesis|\n|3|Di Lu||";
        let t = "Autolamellasomes: An Autophagy-Dependent Parallel Pathway for Bulk ER Degradation and Lysosome Biogenesis";
        assert!(title_score(t, biorxiv) >= SPLIT_TITLE_SCORE);
        // Sidebar text between the title lines.
        let annurev = "# Cellular Electron\n\n- Download citations\n- Explore related articles\n\
            - Search keywords\n# Cryotomography: Toward Structural Biology In Situ\n## Catherine";
        assert_eq!(
            title_score("Cellular Electron Cryotomography: Toward Structural Biology In Situ", annurev),
            SPLIT_TITLE_SCORE
        );
    }

    #[test]
    fn split_matching_does_not_assemble_titles_from_prose() {
        // Every word of the cited title is on the page, but not as a few verbatim pieces.
        let page = "We train a neural network to translate images. Machine learning methods jointly \
            align features and learn to translate between domains by neural means.";
        let cited = "Neural Machine Translation by Jointly Learning to Align and Translate";
        assert!(title_score(cited, page) < TITLE_ACCEPT, "{}", title_score(cited, page));
        // Pieces too far apart.
        let far = format!("Attention Is All {} You Need", "filler ".repeat(40));
        assert!(title_score("Attention Is All You Need", &far) < TITLE_ACCEPT);
        // Short titles must be contiguous.
        assert!(title_score("Deep Residual Learning", "Deep models. Residual Learning") < 1.0);
    }

    #[test]
    fn similarity_for_info_titles() {
        assert!(title_similarity("Attention is all you need", "Attention Is All You Need.") > 0.95);
        assert!(
            title_similarity(
                "Microsoft Word - final_v3.docx",
                "Attention Is All You Need"
            ) < 0.5
        );
    }
}
