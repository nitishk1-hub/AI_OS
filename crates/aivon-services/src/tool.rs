use std::sync::Arc;

use serde_json::{json, Value};

use aivon_core::{Capability, Tool, ToolError, ToolManifest};

use crate::store::ServiceStore;

/// The svc tool: how the agent interacts with the service registry.
/// NOTE: ops intentionally exclude approve/rollback — those are admin
/// CLI actions. The agent can PROPOSE (install), inspect (list/show/
/// history/verify), never self-promote.
pub struct SvcTool {
    store: Arc<ServiceStore>,
}

impl SvcTool {
    pub fn new(store: Arc<ServiceStore>) -> SvcTool {
        SvcTool { store }
    }
}

impl Tool for SvcTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "svc".into(),
            description: "Service registry (self-modification surface). ops: list, show{name}, history{name}, pending, verify{name?}, install{service{name,description,allowed_tools,steps:[{tool,args}]}}. install places a signed PENDING entry; activation requires an admin to run `aivond approve <name>` — the agent can never approve its own changes.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["list", "show", "history", "pending", "verify", "install"]},
                    "name": {"type": "string"},
                    "service": {"type": "object"},
                },
                "required": ["op"]
            }),
            max_use: vec![Capability::Services { read: true, write: true, approve: false }],
        }
    }

    fn required_for(&self, args: &Value) -> Result<Vec<Capability>, ToolError> {
        let op = args.get("op").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("op required".into()))?;
        Ok(match op {
            "install" => vec![Capability::Services { read: true, write: true, approve: false }],
            "list" | "show" | "history" | "pending" | "verify" => {
                vec![Capability::Services { read: true, write: false, approve: false }]
            }
            other => return Err(ToolError::BadArgs(format!("unknown op '{other}'"))),
        })
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let op = args.get("op").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("op required".into()))?;
        let name = args.get("name").and_then(Value::as_str).map(str::to_string);
        match op {
            "list" => {
                let s = self.store.summaries();
                Ok(json!({
                    "services": s.iter().map(|x| json!({
                        "name": x.name, "state": x.state, "description": x.description,
                        "allowed_tools": x.allowed_tools, "steps": x.steps,
                        "signature_verified": x.verified, "versions": x.versions,
                    })).collect::<Vec<_>>(),
                }))
            }
            "show" => {
                let n = name.ok_or_else(|| ToolError::BadArgs("name required".into()))?;
                match self.store.load_live(&n) {
                    Some((svc, verified)) => Ok(json!({ "state": "live", "signature_verified": verified, "service": svc })),
                    None => match self.store.read_pending(&n) {
                        Some(svc) => Ok(json!({ "state": "pending", "signature_verified": self.store.verify_pending(&n), "service": svc })),
                        None => Err(ToolError::BadArgs(format!("no service '{n}' live or pending"))),
                    },
                }
            }
            "history" => {
                let n = name.ok_or_else(|| ToolError::BadArgs("name required".into()))?;
                Ok(json!({ "name": n, "versions": self.store.history(&n) }))
            }
            "pending" => Ok(json!({
                "pending": self.store.list_pending().into_iter().map(|(n, sig)| json!({"name": n, "digest": sig})).collect::<Vec<_>>(),
            })),
            "verify" => match name {
                Some(n) => Ok(json!({ "name": n, "pending_signature_ok": self.store.verify_pending(&n) })),
                None => {
                    let all: Vec<Value> = self
                        .store
                        .list_pending()
                        .into_iter()
                        .map(|(n, _)| json!({ "name": n, "ok": self.store.verify_pending(&n) }))
                        .collect();
                    Ok(json!({ "pending": all }))
                }
            },
            "install" => {
                let svc: crate::model::Service = serde_json::from_value(
                    args.get("service").cloned().ok_or_else(|| ToolError::BadArgs("service object required".into()))?,
                )
                .map_err(|e| ToolError::BadArgs(format!("bad service spec: {e}")))?;
                let display = svc.name.clone();
                let digest = self.store.install(&svc).map_err(ToolError::BadArgs)?;
                Ok(json!({
                    "installed_pending": display,
                    "digest": digest,
                    "next": format!("admin must run: aivond approve {display}"),
                }))
            }
            other => Err(ToolError::BadArgs(format!("unknown op '{other}'"))),
        }
    }
}
