//! Inference scheduler: model endpoints as managed OS resources.
//!
//! v3 scope: endpoint registry with priority + liveness probes, host RAM
//! and (where the driver exposes it) GPU VRAM telemetry, and a route()
//! that picks the best available endpoint local-first. Weight paging /
//! VRAM preemption is the future step; routing around dead endpoints is
//! what the supervisor actually needs today.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct EndpointSpec {
    pub name: String,
    pub base_url: String,
    pub model: String,
    /// "local" or "remote" — locals are preferred when both are up.
    pub kind: String,
    /// Lower number = higher priority.
    pub priority: u8,
}

#[derive(Debug, Clone)]
pub struct Endpoint {
    pub spec: EndpointSpec,
    pub available: bool,
    pub latency_ms: Option<u64>,
    pub last_error: Option<String>,
}

pub struct Scheduler {
    pub endpoints: Vec<Endpoint>,
    probe_timeout_ms: u64,
}

fn vram_bytes() -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/sys/class/drm") {
        for card in rd.flatten() {
            let dev = card.path().join("device");
            let total = std::fs::read_to_string(dev.join("mem_info_vram_total")).ok();
            let used = std::fs::read_to_string(dev.join("mem_info_vram_used")).ok();
            if let (Some(t), Some(u)) = (total, used) {
                if let (Ok(t), Ok(u)) = (t.trim().parse::<u64>(), u.trim().parse::<u64>()) {
                    out.push((card.file_name().to_string_lossy().to_string(), u, t));
                }
            }
        }
    }
    out
}

fn meminfo_kb() -> (u64, u64) {
    let mut total = 0u64;
    let mut avail = 0u64;
    for line in std::fs::read_to_string("/proc/meminfo").unwrap_or_default().lines() {
        let mut it = line.split(':');
        let (Some(k), Some(v)) = (it.next(), it.next()) else { continue };
        let val = v.trim().split_whitespace().next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        if k == "MemTotal" { total = val; }
        if k == "MemAvailable" { avail = val; }
    }
    (total, avail)
}

impl Scheduler {
    pub fn new(specs: Vec<EndpointSpec>, probe_timeout_ms: u64) -> Scheduler {
        Scheduler {
            endpoints: specs
                .into_iter()
                .map(|spec| Endpoint { spec, available: false, latency_ms: None, last_error: None })
                .collect(),
            probe_timeout_ms,
        }
    }

    pub fn probe_all(&mut self) {
        for ep in &mut self.endpoints {
            if ep.spec.base_url.starts_with("native://") {
                ep.available = true;
                ep.latency_ms = Some(0);
                ep.last_error = None;
                continue;
            }
            let url = format!("{}/models", ep.spec.base_url.trim_end_matches('/'));
            let start = Instant::now();
            match ureq::get(&url).timeout(Duration::from_millis(self.probe_timeout_ms)).call() {
                Ok(_) => {
                    ep.available = true;
                    ep.latency_ms = Some(start.elapsed().as_millis() as u64);
                    ep.last_error = None;
                }
                Err(e) => {
                    ep.available = false;
                    ep.latency_ms = None;
                    ep.last_error = Some(aivon_core::clip(e.to_string(), 120));
                }
            }
        }
    }

    /// local-first, then by priority
    pub fn pick(&self) -> Option<&Endpoint> {
        self.candidates().into_iter().next()
    }

    /// All available endpoints, best first (local before remote, then priority).
    pub fn candidates(&self) -> Vec<&Endpoint> {
        let mut v: Vec<&Endpoint> = self.endpoints.iter().filter(|e| e.available).collect();
        v.sort_by_key(|e| (if e.spec.kind == "local" { 0u8 } else { 1 }, e.spec.priority));
        v
    }

    pub fn mark_failed(&mut self, name: &str) {
        if let Some(ep) = self.endpoints.iter_mut().find(|e| e.spec.name == name) {
            ep.available = false;
            ep.last_error = Some("turn failed; marked down".into());
        }
    }

    pub fn status_json(&self) -> Value {
        let (total_kb, avail_kb) = meminfo_kb();
        json!({
            "endpoints": self.endpoints.iter().map(|e| json!({
                "name": e.spec.name,
                "kind": e.spec.kind,
                "priority": e.spec.priority,
                "model": e.spec.model,
                "base_url": e.spec.base_url,
                "available": e.available,
                "probe_latency_ms": e.latency_ms,
                "last_error": e.last_error,
            })).collect::<Vec<_>>(),
            "selected": self.pick().map(|e| e.spec.name.clone()),
            "ram": {
                "total_mb": total_kb / 1024,
                "available_mb": avail_kb / 1024,
            },
            "vram": vram_bytes().into_iter().map(|(dev, used, total)| json!({
                "device": dev,
                "used_mb": used / 1_048_576,
                "total_mb": total / 1_048_576,
            })).collect::<Vec<_>>(),
            "policy": "local-first, then priority; RAM/VRAM reported for planning; weight paging not implemented",
        })
    }
}

/// The bus surface of the scheduler. Registered as tool "infer".
pub struct InferTool {
    pub sched: std::sync::Arc<std::sync::Mutex<Scheduler>>,
}

impl InferTool {
    pub fn new(sched: std::sync::Arc<std::sync::Mutex<Scheduler>>) -> InferTool {
        InferTool { sched }
    }
}

impl aivon_core::Tool for InferTool {
    fn manifest(&self) -> aivon_core::ToolManifest {
        aivon_core::ToolManifest {
            name: "infer".into(),
            description: "Inference resource manager. ops: status (endpoints, selection, RAM/VRAM telemetry), probe (re-run liveness checks), route (which endpoint a new turn would get).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["status", "probe", "route"]},
                },
                "required": ["op"]
            }),
            max_use: vec![aivon_core::Capability::SysInfo],
        }
    }

    fn required_for(&self, _args: &Value) -> Result<Vec<aivon_core::Capability>, aivon_core::ToolError> {
        Ok(vec![aivon_core::Capability::SysInfo])
    }

    fn invoke(&self, args: Value) -> Result<Value, aivon_core::ToolError> {
        let op = args.get("op").and_then(Value::as_str).unwrap_or("status");
        let mut sched = self.sched.lock().map_err(|_| aivon_core::ToolError::Exec("scheduler lock poisoned".into()))?;
        match op {
            "probe" => sched.probe_all(),
            "status" | "route" => {}
            other => return Err(aivon_core::ToolError::BadArgs(format!("unknown op '{other}'"))),
        }
        let status = sched.status_json();
        if op == "route" {
            return Ok(json!({ "route": status.get("selected"), "endpoints_up": status.get("endpoints").and_then(Value::as_array).map(|a| a.iter().filter(|e| e["available"].as_bool().unwrap_or(false)).count()) }));
        }
        Ok(status)
    }
}
