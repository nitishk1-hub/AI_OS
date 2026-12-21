use std::collections::HashMap;
use std::sync::Arc;
use serde_json::{json, Value};

use crate::audit::Audit;
use crate::clip;
use crate::error::ToolError;
use crate::manifest::{Capability, ToolManifest};
use crate::policy::Policy;

/// A tool is a syscall handler. `required_for` derives, from the actual
/// arguments, which capabilities THIS call needs — the bus enforces them
/// against the calling actor before `invoke` ever runs. That per-call
/// derivation is what makes the model capability-secure rather than
/// tool-name-secure.
pub trait Tool: Send + Sync {
    fn manifest(&self) -> ToolManifest;
    fn required_for(&self, args: &Value) -> Result<Vec<Capability>, ToolError>;
    fn invoke(&self, args: Value) -> Result<Value, ToolError>;
}

pub struct Invocation {
    pub actor: String,
    pub tool: String,
    pub args: Value,
}

#[derive(Debug)]
pub struct Receipt {
    pub ok: bool,
    pub result: Value,
    pub ms: u64,
}

pub struct ToolBus {
    tools: std::sync::RwLock<HashMap<String, Arc<dyn Tool>>>,
    policy: std::sync::RwLock<Policy>,
    audit: Arc<Audit>,
}

impl ToolBus {
    pub fn new(policy: Policy, audit: Arc<Audit>) -> ToolBus {
        ToolBus { tools: std::sync::RwLock::new(HashMap::new()), policy: std::sync::RwLock::new(policy), audit }
    }

    /// Hot-registration: the bus is mutable at runtime — that is how
    /// grown add-ons and recovered ones enter/leave the syscall table.
    pub fn register(&self, tool: Arc<dyn Tool>) {
        let name = tool.manifest().name;
        self.tools.write().expect("tools lock poisoned").insert(name, tool);
    }

    pub fn unregister(&self, name: &str) -> bool {
        self.tools.write().expect("tools lock poisoned").remove(name).is_some()
    }

    /// Grant a capability to an actor (used when a service is approved
    /// mid-session). Every grant lands in the audit log too.
    pub fn grant(&self, actor: &str, cap: Capability) {
        let desc = format!("{cap:?}");
        self.policy.write().expect("policy lock poisoned").allow(actor, cap);
        self.audit.record(actor, "policy.grant", "{}", true, &desc, 0);
    }

    pub fn manifests(&self) -> Vec<ToolManifest> {
        let guard = self.tools.read().expect("tools lock poisoned");
        let mut v: Vec<ToolManifest> = guard.values().map(|t| t.manifest()).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// The single choke point: policy check -> dispatch -> audit. No tool
    /// runs, and no result is returned, without passing through here.
    pub fn call(&self, inv: Invocation) -> Receipt {
        let start = std::time::Instant::now();
        let outcome = self.dispatch(&inv);
        let ms = start.elapsed().as_millis() as u64;
        let (ok, detail) = match &outcome {
            Ok(v) => (true, v.to_string()),
            Err(e) => (false, e.to_string()),
        };
        self.audit.record(
            &inv.actor,
            &inv.tool,
            &clip(inv.args.to_string(), 240),
            ok,
            &clip(detail.clone(), 240),
            ms,
        );
        Receipt {
            ok,
            result: outcome.unwrap_or_else(|e| json!({ "error": e.to_string() })),
            ms,
        }
    }

    fn dispatch(&self, inv: &Invocation) -> Result<Value, ToolError> {
        let tool = {
            let tools = self.tools.read().map_err(|_| ToolError::Denied("tools lock poisoned".into()))?;
            tools.get(&inv.tool).cloned()
        }
        .ok_or_else(|| ToolError::Unknown(inv.tool.clone()))?;
        let policy = self.policy.read().map_err(|_| ToolError::Denied("policy lock poisoned".into()))?;
        for cap in tool.required_for(&inv.args)? {
            policy.check(&inv.actor, &cap)?;
        }
        drop(policy);
        tool.invoke(inv.args.clone())
    }
}
