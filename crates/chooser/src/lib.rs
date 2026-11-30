//! Local "Jev-like" closed-set chooser (DESIGN §6.3.1): a llama.cpp
//! `llama-server` (Metal) sidecar reads next-token logits on legal labels.

mod chooser;
mod error;
pub mod logits;
mod sidecar;
mod tasks;

pub use chooser::{
    build_prompt, CallRecord, ChoiceAnswer, ChoiceRequest, Chooser, ChooserConfig, RunRecord,
};
pub use error::{ChooserError, Result};
pub use sidecar::{discover_binary, ensure_model, sweep_orphan, Sidecar, SidecarConfig, QWEN3_1_7B_SHA256};
pub use tasks::{
    clip_chars, label_from_p, BookKindAnswer, CascadeOptions, BOOK_KIND_OPTIONS, BOOK_KIND_VERSION, CascadeVerdict, DecidedBy, DocType, DocTypeAnswer,
    ListingInfo, PaperLabel, Verdict, CHOOSER_VERSION, LISTING_OPTIONS, LISTING_SUPPLEMENT, NOT_PAPER_MAX,
    PAPER_MIN,
};
