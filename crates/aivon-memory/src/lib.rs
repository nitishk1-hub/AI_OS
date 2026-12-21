//! aivon-memory: memory as an OS subsystem rather than app logic.
//!
//! Episodes live in a JSONL store under var/memory/. Recall is hybrid:
//! cosine over embeddings when an OpenAI-compatible embedder answers,
//! deterministic keyword scoring as the floor (works with zero models).

pub mod embed;
pub mod store;
pub mod tool;

pub use embed::Embedder;
pub use store::{Episode, Store};
pub use tool::MemoryTool;
