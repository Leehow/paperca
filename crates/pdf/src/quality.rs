use serde::Serialize;

/// Verdict on the extracted text layer. A format measurement only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TextQuality {
    Good,
    Poor,
    Empty,
}

/// The raw numbers behind [`TextQuality`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct QualitySignals {
    /// Non-whitespace characters per measured page.
    pub chars_per_page: f32,
    /// Fraction of non-whitespace chars that are U+FFFD.
    pub replacement_frac: f32,
    /// Fraction that are in Private Use Areas.
    pub private_use_frac: f32,
    /// Fraction that are control characters (other than whitespace).
    pub control_frac: f32,
    /// Fraction that are alphabetic (any script).
    pub letter_frac: f32,
}

// Thresholds are plain constants; tune against real corpora.
const EMPTY_BELOW_CHARS: usize = 20;
const POOR_CHARS_PER_PAGE: f32 = 200.0;
const POOR_BAD_FRAC: f32 = 0.05;
const POOR_LETTER_FRAC: f32 = 0.35;

pub(crate) fn measure(text: &str, pages: u32) -> (TextQuality, QualitySignals) {
    let (mut n, mut repl, mut pua, mut ctl, mut letters) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        n += 1;
        match c {
            '\u{FFFD}' => repl += 1,
            '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{10FFFD}' => pua += 1,
            c if c.is_control() => ctl += 1,
            c if c.is_alphabetic() => letters += 1,
            _ => {}
        }
    }
    let frac = |x: usize| if n == 0 { 0.0 } else { x as f32 / n as f32 };
    let signals = QualitySignals {
        chars_per_page: n as f32 / pages.max(1) as f32,
        replacement_frac: frac(repl),
        private_use_frac: frac(pua),
        control_frac: frac(ctl),
        letter_frac: frac(letters),
    };
    let bad = signals.replacement_frac + signals.private_use_frac + signals.control_frac;
    let verdict = if n < EMPTY_BELOW_CHARS {
        TextQuality::Empty
    } else if signals.chars_per_page < POOR_CHARS_PER_PAGE
        || bad > POOR_BAD_FRAC
        || signals.letter_frac < POOR_LETTER_FRAC
    {
        TextQuality::Poor
    } else {
        TextQuality::Good
    };
    (verdict, signals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_good_poor() {
        assert_eq!(measure("  \n ", 2).0, TextQuality::Empty);
        let good = "The quick brown fox jumps over the lazy dog. ".repeat(20);
        assert_eq!(measure(&good, 1).0, TextQuality::Good);
        let garbled = format!("{}{}", good, "\u{FFFD}".repeat(200));
        assert_eq!(measure(&garbled, 1).0, TextQuality::Poor);
        let pua = "\u{E001}abc ".repeat(200);
        assert_eq!(measure(&pua, 1).0, TextQuality::Poor);
        assert_eq!(measure("short text but real words here", 2).0, TextQuality::Poor);
        let cjk = "中文论文摘要测试文本".repeat(40);
        assert_eq!(measure(&cjk, 1).0, TextQuality::Good);
    }
}
