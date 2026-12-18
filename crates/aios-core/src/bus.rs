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
    tools: HashMap<String, Arc<dyn Tool>>,
    policy: Policy,
    audit: Arc<Audit>,
}

impl ToolBus {
    pub fn new(policy: Policy, audit: Arc<Audit>) -> ToolBus {
        ToolBus { tools: HashMap::new(), policy, audit }
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        let name = tool.manifest().name;
        self.tools.insert(name, tool);
    }

    pub fn manifests(&self) -> Vec<ToolManifest> {
        let mut v: Vec<ToolManifest> = self.tools.values().map(|t| t.manifest()).collect();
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
        let tool = self
            .tools
            .get(&inv.tool)
            .ok_or_else(|| ToolError::Unknown(inv.tool.clone()))?;
        for cap in tool.required_for(&inv.args)? {
            self.policy.check(&inv.actor, &cap)?;
        }
        tool.invoke(inv.args.clone())
    }
}
