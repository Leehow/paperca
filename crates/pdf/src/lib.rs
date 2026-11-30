//! PDF text layer, document metadata and identifier extraction (DESIGN §7 T0, §6.3 step 1).
//!
//! Pure library: no database, no network. Text comes from `pdf-inspector`
//! (no OCR feature); pages without a usable text layer can be read by the T1 OCR tier
//! ([`ocr`], Apple Vision on macOS). Everything here is format measurement or format
//! parsing; semantic judgements (is this a paper?) belong to other crates.

mod error;
pub mod figures;
mod fuse;
mod ids;
mod jpeg;
mod inspect;
pub mod ocr;
mod quality;
mod render;
#[cfg(windows)]
mod winrt;
mod xmp;

pub use error::{Error, Result};
pub use fuse::{fuse_head, ocr_candidates, page_quality, prefer_ocr};
pub use ids::{IdSource, Identifiers, find_identifiers, find_identifiers_in, isbn13};
pub use inspect::{
    DocInfo, InspectOptions, PageText, PdfInfo, PdfKind, extract_pages, extract_pages_with, extract_some_pages, inspect,
};
pub use ocr::{OcrEngine, OcrPage, ocr_available, ocr_pages, ocr_region};
pub use quality::{QualitySignals, TextQuality};
pub use render::{page_png, page_png_within};
