use thiserror::Error;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("llm transport error: {0}")]
    Transport(String),
    #[error("llm api error {code}: {body}")]
    Api { code: u16, body: String },
    #[error("malformed llm response: {0}")]
    BadResponse(String),
    #[error("native brain error: {0}")]
    Brain(String),
    #[error("step budget exhausted ({0} tool rounds)")]
    StepLimit(u32),
}
