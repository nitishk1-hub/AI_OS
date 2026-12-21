//! The growth tool: the agent's hand on its own body.
//!
//! The agent can design, build, test, and (in autonomous mode) activate
//! new organs — compiled Rust add-ons callable as bus tools. Approval,
//! when autonomous mode is off, remains an admin CLI action.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use aivon_core::{clip, Capability, Tool, ToolError, ToolManifest};

use crate::ingest::{App, Ingestor};
use crate::model::{Addon, ADDON_GUIDE, ADDON_SKELETON};
use crate::pipeline::GrowthStore;
use crate::runner::AddonCallTool;

/// Called by the daemon when an addon becomes live/dead so it can
/// (un)register the tool and adjust grants.
pub type Hook = Box<dyn Fn(&Addon, bool) + Send + Sync>;
/// Called when an ingested app becomes live/dead (register `app.<name>`).
pub type AppHook = Box<dyn Fn(&App, bool) + Send + Sync>;

pub struct GrowthTool {
    store: Arc<GrowthStore>,
    ingestor: Arc<Ingestor>,
    hook: Mutex<Option<Hook>>,
    app_hook: Mutex<Option<AppHook>>,
    memory: Option<Arc<aivon_memory::Store>>,
}

impl GrowthTool {
    pub fn new(store: Arc<GrowthStore>, ingestor: Arc<Ingestor>, memory: Option<Arc<aivon_memory::Store>>) -> Arc<GrowthTool> {
        Arc::new(GrowthTool { store, ingestor, hook: Mutex::new(None), app_hook: Mutex::new(None), memory })
    }
    pub fn set_hook(&self, h: Hook) {
        if let Ok(mut g) = self.hook.lock() {
            *g = Some(h);
        }
    }
    pub fn set_app_hook(&self, h: AppHook) {
        if let Ok(mut g) = self.app_hook.lock() {
            *g = Some(h);
        }
    }
    fn fire(&self, addon: &Addon, live: bool) {
        if let Ok(g) = self.hook.lock() {
            if let Some(h) = g.as_ref() {
                h(addon, live);
            }
        }
    }
    fn fire_app(&self, app: &App, live: bool) {
        if let Ok(g) = self.app_hook.lock() {
            if let Some(h) = g.as_ref() {
                h(app, live);
            }
        }
    }
}

impl Tool for GrowthTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "growth".into(),
            description: format!(
                "Runtime self-reconfiguration. ops: guide, status, pending, show{{name}}, history{{name}}, propose{{name,description,source,lang?,timeout_ms?,mem_mb?,input_hint?}}, test{{name,args_json}}, disable{{name}}, heal{{name}}, ingest{{url,name?}} (install software from GitHub/local, build it, wrap as app.<name>), apps (list ingested), uningest{{name}}, rustify{{dir}} (plan porting foreign code to Rust organs). {}autonomous mode: {}.",
                "Proposed add-ons are built with rustc and health-tested before anything is registered. ",
                if self.store.autonomous { "ON (healthy add-ons auto-approve)" } else { "OFF (admin must approve)" }
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["guide", "status", "pending", "show", "history", "propose", "test", "disable", "heal", "ingest", "apps", "uningest", "rustify"]},
                    "name": {"type": "string"},
                    "description": {"type": "string"},
                    "source": {"type": "string"},
                    "lang": {"type": "string", "enum": ["rust", "python"]},
                    "timeout_ms": {"type": "integer"},
                    "mem_mb": {"type": "integer"},
                    "input_hint": {"type": "object"},
                    "args": {"type": "object"},
                    "url": {"type": "string"},
                    "dir": {"type": "string"},
                },
                "required": ["op"]
            }),
            max_use: vec![Capability::Services { read: true, write: true, approve: false }],
        }
    }

    fn required_for(&self, args: &Value) -> Result<Vec<Capability>, ToolError> {
        let op = args.get("op").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("op required".into()))?;
        Ok(match op {
            "propose" | "disable" | "heal" | "ingest" | "uningest" | "rustify" => {
                vec![Capability::Services { read: true, write: true, approve: false }]
            }
            _ => vec![Capability::Services { read: true, write: false, approve: false }],
        })
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let op = args.get("op").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("op required".into()))?;
        match op {
            "guide" => Ok(json!({ "guide": ADDON_GUIDE, "skeleton": ADDON_SKELETON })),
            "status" => {
                let live = self.store.list_live();
                Ok(json!({
                    "autonomous": self.store.autonomous,
                    "allow_python": self.store.allow_python,
                    "live": live.iter().map(|(a, b)| json!({
                        "name": a.name, "description": a.description, "lang": a.lang,
                        "recent_failures": self.store.read_state_fails(&a.name),
                        "bin": b.display().to_string(),
                    })).collect::<Vec<_>>(),
                    "pending": self.store.list_pending(),
                }))
            }
            "pending" => Ok(json!({ "pending": self.store.list_pending() })),
            "show" => {
                let n = need_name(&args)?;
                let (a, _) = self.store.load_live(&n).ok_or_else(|| ToolError::BadArgs(format!("no live addon '{n}'")))?;
                Ok(json!({ "addon": a }))
            }
            "history" => {
                let n = need_name(&args)?;
                Ok(json!({ "name": n, "history": self.store.history(&n) }))
            }
            "propose" => {
                let addon = Addon {
                    name: need_name(&args)?.to_string(),
                    description: args.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
                    input_hint: args.get("input_hint").cloned().unwrap_or(json!({"type":"object","properties":{"text":{"type":"string"}}})),
                    timeout_ms: args.get("timeout_ms").and_then(Value::as_u64).unwrap_or(2000),
                    mem_mb: args.get("mem_mb").and_then(Value::as_u64).unwrap_or(256),
                    lang: args.get("lang").and_then(Value::as_str).unwrap_or("rust").to_string(),
                };
                let source = args.get("source").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("source required (call op=guide first)".into()))?;
                let out = self.store.propose(&addon, source).map_err(ToolError::BadArgs)?;
                if out["state"] == "live" {
                    self.fire(&addon, true);
                }
                Ok(out)
            }
            "test" => {
                let n = need_name(&args)?;
                let (addon, bin) = self
                    .store
                    .load_live(&n)
                    .ok_or_else(|| ToolError::BadArgs(format!("no live addon '{n}'")))?;
                let a = args.get("args").cloned().unwrap_or(json!({"text": "sample input for the organ to process"}));
                let out = crate::pipeline::run_once(&addon, &bin, &a, 0).map_err(ToolError::Exec)?;
                Ok(json!({ "name": n, "args": a, "raw_output": clip(out.to_string(), 600) }))
            }
            "disable" => {
                let n = need_name(&args)?;
                if let Some((addon, _)) = self.store.load_live(&n) {
                    self.store.quarantine(&n).map_err(ToolError::Io)?;
                    self.fire(&addon, false);
                    Ok(json!({ "quarantined": n }))
                } else {
                    Err(ToolError::BadArgs(format!("no live addon '{n}'")))
                }
            }
            "heal" => {
                let n = need_name(&args)?;
                self.store.rollback(&n).map_err(ToolError::BadArgs)?;
                if let Some((addon, _)) = self.store.load_live(&n) {
                    self.fire(&addon, true);
                    Ok(json!({ "healed": n, "note": "restored last known-good build and re-registered" }))
                } else {
                    Ok(json!({ "healed": n }))
                }
            }
            "auto_exit_quarantine" => {
                let n = need_name(&args)?;
                let out = self.store.auto_exit_quarantine(&n).map_err(ToolError::Io)?;
                Ok(json!({ "auto_exited_quarantine": n, "note": out }))
            }
            "ingest" => {
                let url = args.get("url").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("url required".into()))?;
                let name = args.get("name").and_then(Value::as_str);
                let mem = self.memory.as_ref().map(Arc::as_ref);
                let report = self.ingestor.ingest(url, name, mem).map_err(ToolError::BadArgs)?;
                if let Some(app_name) = report.get("name").and_then(Value::as_str) {
                    if report.get("run").map(|r| !r.is_null()).unwrap_or(false) {
                        if let Some(app) = self.ingestor.load(app_name) {
                            self.fire_app(&app, true);
                        }
                    }
                }
                Ok(report)
            }
            "apps" => Ok(json!({
                "apps": self.ingestor.list().into_iter().map(|a| json!({
                    "name": a.name, "kind": a.kind, "origin": a.origin,
                    "runnable": !a.run.is_empty(), "notes": clip(a.notes.clone(), 120),
                })).collect::<Vec<_>>(),
            })),
            "uningest" => {
                let n = need_name(&args)?;
                if let Some(app) = self.ingestor.load(&n) {
                    self.fire_app(&app, false);
                    self.ingestor.remove(&n).map_err(ToolError::Io)?;
                    Ok(json!({ "removed": n }))
                } else {
                    Err(ToolError::BadArgs(format!("no app '{n}'")))
                }
            }
            "rustify" => {
                let dir = args.get("dir").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("dir required".into()))?;
                let p = std::path::Path::new(dir);
                if !p.exists() {
                    return Err(ToolError::BadArgs(format!("no such dir '{dir}'")));
                }
                Ok(crate::ingest::rustify_plan(p))
            }
            other => Err(ToolError::BadArgs(format!("unknown op '{other}'"))),
        }
    }
}

fn need_name(args: &Value) -> Result<String, ToolError> {
    args.get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ToolError::BadArgs("name required".into()))
}

/// Helper used by the daemon to construct a callable tool from a live addon.
pub fn call_tool(addon: Addon, bin: std::path::PathBuf, store: Arc<GrowthStore>, lessons: Option<Arc<aivon_memory::Store>>) -> Arc<AddonCallTool> {
    AddonCallTool::new(addon, bin, store, lessons)
}
