//! aivon-agent: the supervisor loop. In AivonOS the agent is not an app
//! running on the OS — it IS the init process: intent in, syscalls out.

pub mod client;
pub mod error;
pub mod native_runner;
pub mod planner;
pub mod runner;
pub mod scheduler;

pub use client::{ChatMessage, FunctionCall, LlmConfig, ToolCall};
pub use error::AgentError;
pub use native_runner::{run_turn_native, NativeBrain, NativeCall, NativeItem};
pub use planner::offline;
pub use runner::{openai_tools, run_turn, TurnReport};
pub use scheduler::{EndpointSpec, Scheduler};
