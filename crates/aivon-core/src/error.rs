use thiserror::Error;

/// Every failure a tool call can produce, in terms an agent can reason about.
#[derive(Debug, Error)]
pub enum ToolError {
    #[error("bad arguments: {0}")]
    BadArgs(String),
    #[error("denied by capability policy: {0}")]
    Denied(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("timed out after {0} ms")]
    Timeout(u64),
    #[error("execution failed: {0}")]
    Exec(String),
    #[error("unknown tool: {0}")]
    Unknown(String),
}

impl From<std::io::Error> for ToolError {
    fn from(e: std::io::Error) -> Self {
        ToolError::Io(e.to_string())
    }
}
