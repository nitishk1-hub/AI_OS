//! aivon-brain: native, in-process inference for AivonOS.
//!
//! The model runs INSIDE the supervisor binary via llama.cpp bindings —
//! no server process, no HTTP, no python, no Ollama. This is what makes
//! the intelligence native to the OS rather than a network service.

pub mod native;
pub mod parse;

pub use native::{Brain, BrainError, GenParams};
pub use parse::{parse_output, ParsedCall};

/// One conversation item handed to the brain (template-rendered per role).
#[derive(Debug, Clone)]
pub struct ChatItem {
    pub role: String,
    pub content: String,
}

impl ChatItem {
    pub fn new(role: &str, content: impl Into<String>) -> ChatItem {
        ChatItem { role: role.to_string(), content: content.into() }
    }
}
