//! aivon-services: controlled self-modification.
//!
//! A service is a named, declarative plan of tool calls that runs under
//! its OWN actor and its OWN (narrower) capability grants — never the
//! agent's. The modification pipeline is:
//!
//!   install (agent proposes)  ->  pending/<name>.json + HMAC digest
//!   approve (admin)           ->  live/<name>.json, previous -> history/
//!   run (boot or manual)      ->  steps execute through the TOOL BUS
//!   rollback (admin)          ->  restore newest history entry
//!
//! The agent can always propose and rollback-inspect, but approving its
//! own changes is a SEPARATE capability (deny-by-default, `allow_self_approve`).

pub mod model;
pub mod store;
pub mod tool;

pub use model::{Service, Step};
pub use store::{ServiceStore, ServiceSummary};
pub use tool::SvcTool;

use aivon_core::ToolBus;
use serde_json::Value;

/// Run a service's steps through the bus under actor "service:<name>".
/// Every step lands in the audit log like any other syscall.
pub fn run_service(bus: &ToolBus, svc: &Service) -> Vec<(String, bool, Value)> {
    svc.steps
        .iter()
        .map(|step| {
            let r = bus.call(aivon_core::Invocation {
                actor: format!("service:{}", svc.name),
                tool: step.tool.clone(),
                args: step.args.clone(),
            });
            (step.tool.clone(), r.ok, r.result)
        })
        .collect()
}

/// Capabilities a service needs, derived from its declared tool list.
pub fn grant_for(
    svc: &Service,
    jail_root: &str,
    exec_allow: &[String],
    exec_timeout_ms: u64,
    exec_max_output: u64,
) -> Vec<aivon_core::Capability> {
    use aivon_core::Capability;
    let mut caps = Vec::new();
    for t in &svc.allowed_tools {
        match t.as_str() {
            "fs" => caps.push(Capability::Fs { root: jail_root.into(), read: true, write: true }),
            "exec" => caps.push(Capability::Exec {
                allow: exec_allow.to_vec(),
                timeout_ms: exec_timeout_ms,
                max_output_bytes: exec_max_output,
            }),
            "sys.info" => caps.push(Capability::SysInfo),
            "memory" => caps.push(Capability::Memory { read: true, write: true }),
            _ => {}
        }
    }
    caps
}
