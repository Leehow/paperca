//! Mixed Chinese/English analyzer.
//!
//! Indexing and query parsing share one tokenizer: text is split into runs by
//! Unicode script. Latin/digit runs become words (then lowercase + English
//! stemmer). CJK runs become overlapping character bigrams (a lone character
//! becomes a unigram), with consecutive positions, so a quoted/phrase query is
//! an exact substring match no matter how a dictionary would have segmented
//! the surrounding text. This matters for domain terms: jieba splits
//! `冷冻电镜` into `冷冻/电/镜`, which would make dictionary-token indexes
//! miss it in another context.
//!
//! jieba is used on the query side ([`split_cjk_words`]): the user's CJK runs
//! are also split into words and searched as a second, lower-weight clause, so
//! both "exact run" and "word-wise" interpretations feed the query (DESIGN 8.4).

use jieba_rs::Jieba;
use tantivy::tokenizer::{
    Language, LowerCaser, RemoveLongFilter, Stemmer, TextAnalyzer, Token, TokenStream, Tokenizer,
};

pub const ANALYZER_NAME: &str = "paperca_mixed";
pub const DOI_ANALYZER_NAME: &str = "paperca_doi";

/// True for Han, kana and hangul characters (script check, not a word list).
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
        | 0x3040..=0x30FF | 0xAC00..=0xD7AF)
}

/// Insert spaces between jieba words inside CJK runs; other text is untouched.
pub fn split_cjk_words(jieba: &Jieba, text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        for w in jieba.cut(run, true) {
            out.push(' ');
            out.push_str(w.word);
            out.push(' ');
        }
        run.clear();
    };
    for c in text.chars() {
        if is_cjk(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

#[derive(Clone, Default)]
pub struct MixedTokenizer;

pub struct MixedTokenStream {
    tokens: Vec<Token>,
    idx: usize,
}

impl TokenStream for MixedTokenStream {
    fn advance(&mut self) -> bool {
        if self.idx < self.tokens.len() {
            self.idx += 1;
            true
        } else {
            false
        }
    }
    fn token(&self) -> &Token {
        &self.tokens[self.idx - 1]
    }
    fn token_mut(&mut self) -> &mut Token {
        &mut self.tokens[self.idx - 1]
    }
}

fn push_token(tokens: &mut Vec<Token>, from: usize, to: usize, s: &str) {
    let position = tokens.len();
    tokens.push(Token {
        offset_from: from,
        offset_to: to,
        position,
        text: s.to_string(),
        position_length: 1,
    });
}

fn flush_run(text: &str, run: Option<(bool, usize)>, end: usize, tokens: &mut Vec<Token>) {
    let Some((cjk, start)) = run else { return };
    let run_text = &text[start..end];
    if !cjk {
        push_token(tokens, start, end, run_text);
        return;
    }
    let idx: Vec<usize> = run_text
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(run_text.len()))
        .collect();
    let n = idx.len() - 1;
    if n == 1 {
        push_token(tokens, start, end, run_text);
    }
    for i in 0..n.saturating_sub(1) {
        push_token(tokens, start + idx[i], start + idx[i + 2], &run_text[idx[i]..idx[i + 2]]);
    }
}

impl Tokenizer for MixedTokenizer {
    type TokenStream<'a> = MixedTokenStream;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> MixedTokenStream {
        let mut tokens: Vec<Token> = Vec::new();
        // Current run: (is_cjk, byte_start). Non-word chars separate runs.
        let mut run: Option<(bool, usize)> = None;
        for (i, c) in text.char_indices() {
            let class = if is_cjk(c) {
                Some(true)
            } else if c.is_alphanumeric() {
                Some(false)
            } else {
                None
            };
            match (class, run) {
                (Some(k), Some((rk, _))) if k == rk => {}
                (Some(k), prev) => {
                    flush_run(text, prev, i, &mut tokens);
                    run = Some((k, i));
                }
                (None, prev) => {
                    flush_run(text, prev, i, &mut tokens);
                    run = None;
                }
            }
        }
        flush_run(text, run, text.len(), &mut tokens);
        MixedTokenStream { tokens, idx: 0 }
    }
}

pub fn build_analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(MixedTokenizer)
        .filter(RemoveLongFilter::limit(64))
        .filter(LowerCaser)
        .filter(Stemmer::new(Language::English))
        .build()
}

/// Raw analyzer for DOIs: whole value, lowercased.
pub fn build_doi_analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(tantivy::tokenizer::RawTokenizer::default())
        .filter(LowerCaser)
        .build()
}
