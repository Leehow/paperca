use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("unknown provider: {0}")]
    UnknownProvider(String),
    #[error("provider {0} has no endpoint speaking a supported protocol")]
    NoEndpoint(String),
    #[error("protocol not implemented yet: {0}")]
    Unsupported(&'static str),
    #[error("provider {0} requires an API key")]
    MissingKey(String),
    #[error("http transport error: {0}")]
    Transport(String),
    #[error("http {status}: {body}")]
    Http { status: u16, body: String },
    #[error("stream error: {0}")]
    Stream(String),
    #[error("provider error: {0}")]
    Provider(String),
    #[error("invalid json: {0}")]
    Json(String),
    #[error("registry: {0}")]
    Registry(String),
    #[error("secrets file: {0}")]
    Secrets(String),
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Error::Transport(e.without_url().to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e.to_string())
    }
}
