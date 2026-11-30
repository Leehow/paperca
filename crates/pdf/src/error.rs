use std::time::Duration;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a PDF: {0}")]
    NotAPdf(String),
    /// Needs a password we do not have.
    #[error("PDF is encrypted")]
    Encrypted,
    #[error("malformed PDF: {0}")]
    Malformed(String),
    #[error("PDF parsing exceeded {0:?}")]
    Timeout(Duration),
    /// The parser panicked; the panic was contained.
    #[error("PDF parser panicked: {0}")]
    Panicked(String),
    /// This platform has no OCR engine (Vision is macOS only).
    #[error("OCR is not available on this platform")]
    OcrUnavailable,
    #[error("OCR failed: {0}")]
    Ocr(String),
}

impl From<pdf_inspector::PdfError> for Error {
    fn from(e: pdf_inspector::PdfError) -> Self {
        use pdf_inspector::PdfError as P;
        match e {
            P::Io(e) => Error::Io(e),
            P::Encrypted => Error::Encrypted,
            P::NotAPdf(s) => Error::NotAPdf(s),
            P::Parse(s) => Error::Malformed(s),
            P::InvalidStructure => Error::Malformed("invalid PDF structure".into()),
        }
    }
}
