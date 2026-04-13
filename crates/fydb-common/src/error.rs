use thiserror::Error;

pub type Result<T> = std::result::Result<T, FydbError>;

#[derive(Debug, Error)]
pub enum FydbError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config error: {0}")]
    Config(String),
    #[error("protocol error: {0}")]
    Protocol(String),
}
