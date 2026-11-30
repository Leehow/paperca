use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum ChooserError {
    #[error("llama-server not found: unpack a llama.cpp release into {0} (on Windows the Vulkan or CUDA build, for the GPU), set PAPERCA_LLAMA_SERVER, or put llama-server on PATH")]
    BinaryNotFound(PathBuf),
    #[error("model source GGUF not found at {0}")]
    ModelSourceMissing(PathBuf),
    #[error("model checksum mismatch: expected {expected}, got {got}")]
    ModelChecksum { expected: String, got: String },
    #[error("llama-server failed to start: {0}")]
    Start(String),
    #[error("llama-server did not become healthy within {0} s (see {1})")]
    HealthTimeout(u64, PathBuf),
    #[error("bad response from llama-server: {0}")]
    BadResponse(String),
    #[error("none of the legal labels appeared in the top-N tokens")]
    NoLabelMass,
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, ChooserError>;
