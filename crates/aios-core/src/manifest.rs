use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A capability is a coarse, auditable unit of authority. Grants are
/// upper bounds: a call is only allowed if its requested capability
/// fits inside some grant the actor holds (see `policy::covers`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Capability {
    /// File access confined to a canonical jail root.
    Fs {
        root: String,
        read: bool,
        write: bool,
    },
    /// Program execution: only these argv[0] values, within these bounds.
    Exec {
        allow: Vec<String>,
        timeout_ms: u64,
        max_output_bytes: u64,
    },
    /// Read-only kernel/system telemetry.
    SysInfo,
    /// Access to the OS memory subsystem (episodes + index).
    Memory { read: bool, write: bool },
    /// Access to the services registry (self-modification surface).
    /// `approve` is the admin gate: only holders can accept pending
    /// service changes. Agents get read/write by default, not approve.
    Services {
        read: bool,
        write: bool,
        approve: bool,
    },
    /// Use of a runtime-grown add-on (grown capability). Grant when the
    /// addon is approved; `name: "*"` is the admin wildcard.
    Addon { name: String },
}

/// Self-describing registration a tool provides to the bus.
/// This is what the LLM sees as its "syscall table".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolManifest {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments object.
    pub input_schema: Value,
    /// Maximum capability envelope this tool could ever request.
    /// Per-call enforcement uses `Tool::required_for`.
    pub max_use: Vec<Capability>,
}
