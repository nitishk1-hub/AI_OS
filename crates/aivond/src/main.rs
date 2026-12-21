//! aivond — the AivonOS supervisor (init-style).
//!
//! v1: sandboxed exec (namespaces/seccomp tiers, probed at boot)
//! v2: memory subsystem (episodic store, hybrid recall, auto-injection)
//! v3: inference scheduler (endpoint registry, probes, local-first routing)
//! v4: services (propose -> sign -> approve -> run -> rollback)

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{json, Value};

use aivon_agent::client::LlmConfig;
use aivon_agent::planner;
use aivon_agent::runner::{run_turn, TurnReport};
use aivon_agent::scheduler::{EndpointSpec, InferTool, Scheduler};
use aivon_agent::{run_turn_native, ChatMessage, NativeItem};
use aivon_core::{clip, Audit, Capability, Invocation, Policy, ToolBus};
use aivon_host_linux::{ExecTool, FsTool, PkgConfig, PkgTool, SysInfoTool, WebTool};
use aivon_host_android::AndroidBootTool;
use aivon_memory::{Embedder, MemoryTool, Store};
use aivon_services::{grant_for, run_service, Service, ServiceStore, SvcTool};
use aivon_growth::{reflect, AddonCallTool, AppTool, GrowthStore, GrowthTool, Ingestor, runner::HEAL_AFTER};

mod jarvis;
mod update;

mod face;

mod native_bridge;
use jarvis::VoiceCfg;
use native_bridge::{BrainCfg, NativeBridge};

// ---------------------------------------------------------------- config

#[derive(Debug, Deserialize)]
#[serde(default)]
struct Config {
    agent: AgentCfg,
    memory: MemoryCfg,
    services: ServicesCfg,
    serve: ServeCfg,
    brain: BrainSec,
    voice: VoiceSec,
    growth: GrowthSec,
    learning: LearnSec,
    web: WebSec,
    pkg: PkgSec,
    #[serde(default)]
    endpoints: Vec<EndpointCfg>,
    #[serde(default = "default_allow")]
    exec_allow: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct BrainSec {
    enabled: bool,
    model_path: String,
    n_ctx: u32,
    max_tokens: u32,
    temperature: f32,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct VoiceSec {
    python: String,
    whisper_model: String,
    record_secs: u64,
    tts_enabled: bool,
    piper_voice: String,
    gender: String,
}

impl Default for BrainSec {
    fn default() -> Self {
        BrainSec {
            enabled: false,
            model_path: String::new(),
            n_ctx: 4096,
            max_tokens: 480,
            temperature: 0.4,
        }
    }
}
impl Default for VoiceSec {
    fn default() -> Self {
        VoiceSec {
            python: "/home/cyber/.local/share/opencode/document-tools/venv/bin/python".into(),
            whisper_model: "base.en".into(),
            record_secs: 5,
            tts_enabled: false,
            piper_voice: String::new(), // empty => derived from gender
            gender: "girl".into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct AgentCfg {
    base_url: String,
    model: String,
    temperature: f32,
    max_steps: u32,
    probe_timeout_ms: u64,
    jail_root: String,
    fs_max_read_bytes: u64,
    exec_timeout_ms: u64,
    exec_max_output_bytes: u64,
    exec_max_mem_mb: u64,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct MemoryCfg {
    enabled: bool,
    embed_base_url: String,
    embed_model: String,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct ServicesCfg {
    run_at_boot: bool,
    allow_self_approve: bool,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct ServeCfg {
    bind: String,
    ipc_token: String,
    ipc_allow_exec: bool,
    #[serde(default = "default_face_bind")]
    face_bind: String,
}

fn default_face_bind() -> String {
    "127.0.0.1:9811".to_string()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EndpointCfg {
    name: String,
    base_url: String,
    model: String,
    #[serde(default = "default_kind")]
    kind: String,
    priority: u8,
}

fn default_kind() -> String {
    "local".into()
}

impl Default for AgentCfg {
    fn default() -> Self {
        AgentCfg {
            base_url: String::new(),
            model: "qwen2.5:7b".into(),
            temperature: 0.2,
            max_steps: 8,
            probe_timeout_ms: 700,
            jail_root: String::new(),
            fs_max_read_bytes: 262_144,
            exec_timeout_ms: 5_000,
            exec_max_output_bytes: 16_384,
            exec_max_mem_mb: 1_024,
        }
    }
}
impl Default for MemoryCfg {
    fn default() -> Self {
        MemoryCfg { enabled: true, embed_base_url: String::new(), embed_model: String::new() }
    }
}
impl Default for ServicesCfg {
    fn default() -> Self { ServicesCfg { run_at_boot: true, allow_self_approve: false } }
}
impl Default for ServeCfg {
    fn default() -> Self { ServeCfg { bind: "127.0.0.1:9810".into(), ipc_token: String::new(), ipc_allow_exec: false, face_bind: default_face_bind() } }
}
#[derive(Debug, Deserialize)]
#[serde(default)]
struct GrowthSec {
    autonomous: bool,
    allow_python: bool,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct LearnSec {
    reflect_at_boot: bool,
    reflect_threshold: usize,
}

/// Automated browsing policy. robots.txt enforcement is hardcoded in the
/// tool and CANNOT be disabled here (see legal.rs policy).
#[derive(Debug, Deserialize)]
#[serde(default)]
struct WebSec {
    enabled: bool,
    allow_private_network: bool,
}

impl Default for WebSec {
    fn default() -> Self {
        WebSec { enabled: true, allow_private_network: true }
    }
}

/// .deb package installation from an apt-style repo (Kali/Debian).
/// Packages are fetched at runtime by the operator's AivonOS, never
/// redistributed by AivonOS; each install reports its license (aivon-core::legal).
#[derive(Debug, Deserialize)]
#[serde(default)]
struct PkgSec {
    enabled: bool,
    repo_base: String,
    suite: String,
    component: String,
}

impl Default for PkgSec {
    fn default() -> Self {
        PkgSec {
            enabled: true,
            repo_base: "http://http.kali.org/kali".into(),
            suite: "kali-rolling".into(),
            component: "main".into(),
        }
    }
}

impl Default for GrowthSec {
    fn default() -> Self { GrowthSec { autonomous: true, allow_python: false } }
}
impl Default for LearnSec {
    fn default() -> Self { LearnSec { reflect_at_boot: true, reflect_threshold: 150 } }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            agent: AgentCfg::default(),
            memory: MemoryCfg::default(),
            services: ServicesCfg::default(),
            serve: ServeCfg::default(),
            brain: BrainSec::default(),
            voice: VoiceSec::default(),
            growth: GrowthSec::default(),
            learning: LearnSec::default(),
            web: WebSec::default(),
            pkg: PkgSec::default(),
            endpoints: Vec::new(),
            exec_allow: default_allow(),
        }
    }
}

fn default_allow() -> Vec<String> {
    ["ls", "cat", "head", "tail", "wc", "sort", "grep", "echo", "date", "uptime", "df", "du", "free"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn workspace() -> PathBuf {
    // Standalone-OS boot: the OS root is wherever aivond is launched from,
    // or AIVON_HOME when running as an installed init service.
    if let Ok(dir) = std::env::var("AIVON_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::current_dir().expect("no cwd")
}

fn load_config() -> Config {
    let path = workspace().join("etc/config.toml");
    match std::fs::read_to_string(&path) {
        Ok(raw) => toml::from_str(&raw).unwrap_or_else(|e| {
            eprintln!("aivond: bad config ({e}), using defaults");
            Config::default()
        }),
        Err(_) => Config::default(),
    }
}

// ---------------------------------------------------------------- boot

struct Os {
    cfg: Config,
    bus: Arc<ToolBus>,
    jail: PathBuf,
    sched: Arc<Mutex<Scheduler>>,
    svc_store: Arc<ServiceStore>,
    audit: Arc<Audit>,
    exec_tier: &'static str,
    bridge: Option<Mutex<NativeBridge>>,
    voice: VoiceCfg,
    growth_store: Arc<GrowthStore>,
    memory_store: Arc<aivon_memory::Store>,
}

fn endpoint_specs(cfg: &Config) -> Vec<EndpointSpec> {
    let mut specs: Vec<EndpointSpec> = cfg
        .endpoints
        .iter()
        .filter(|e| !e.base_url.trim().is_empty())
        .map(|e| EndpointSpec {
            name: e.name.clone(),
            base_url: e.base_url.clone(),
            model: e.model.clone(),
            kind: if e.kind == "remote" { "remote".into() } else { "local".into() },
            priority: e.priority,
        })
        .collect();
    if !cfg.agent.base_url.trim().is_empty() {
        specs.push(EndpointSpec {
            name: "primary".into(),
            base_url: cfg.agent.base_url.clone(),
            model: cfg.agent.model.clone(),
            kind: "local".into(),
            priority: 0,
        });
    }
    // v5: the in-process brain is an endpoint too — no server involved.
    let model_path = {
        let p = PathBuf::from(&cfg.brain.model_path);
        if p.is_absolute() { p } else { workspace().join(p) }
    };
    if cfg.brain.enabled && model_path.exists() {
        specs.push(EndpointSpec {
            name: "native".into(),
            base_url: "native://in-process".into(),
            model: model_path.to_string_lossy().to_string(),
            kind: "local".into(),
            priority: 1,
        });
    }
    specs
}

fn boot() -> Result<Os, String> {
    let cfg = load_config();
    let root = workspace();
    let audit = Arc::new(Audit::open(root.join("var/audit.jsonl")).map_err(|e| e.to_string())?);

    let jail = if cfg.agent.jail_root.is_empty() { root.clone() } else { root.join(&cfg.agent.jail_root) };
    let fs = FsTool::new(&jail, cfg.agent.fs_max_read_bytes).map_err(|e| e.to_string())?;
    let jail_canon = fs.canonical_root().to_path_buf();
    let jail_s = jail_canon.display().to_string();

    // services live under var/services
    let svc_store = Arc::new(ServiceStore::open(&root.join("var/services")).map_err(|e| e.to_string())?);
    let live = svc_store.list_live();

    // --- grants ---
    let mut policy = Policy::default();
    let self_approve = cfg.services.allow_self_approve;
    for actor in ["agent", "cli"] {
        policy.allow(actor, Capability::Fs { root: jail_s.clone(), read: true, write: true });
        policy.allow(
            actor,
            Capability::Exec {
                allow: cfg.exec_allow.clone(),
                timeout_ms: cfg.agent.exec_timeout_ms,
                max_output_bytes: cfg.agent.exec_max_output_bytes,
            },
        );
        policy.allow(actor, Capability::SysInfo);
        policy.allow(actor, Capability::Memory { read: true, write: true });
        policy.allow(actor, Capability::Services { read: true, write: true, approve: self_approve });
        // Automated browsing (robots.txt enforced in-tool; see aivon-host-linux/src/web.rs)
        policy.allow(actor, Capability::Device { what: "web".into() });
        // .deb package installation (runtime-fetched, license-reported; aivon-host-linux/src/pkg.rs)
        policy.allow(actor, Capability::Device { what: "pkg".into() });
        // Android boot-image surgery (vendor-kernel reuse; aivon-host-android/src/bootimg.rs)
        policy.allow(actor, Capability::Device { what: "android".into() });
    }
    policy.allow("ipc", Capability::Fs { root: jail_s.clone(), read: true, write: false });
    policy.allow("ipc", Capability::SysInfo);
    policy.allow("ipc", Capability::Memory { read: true, write: false });
    policy.allow("ipc", Capability::Services { read: true, write: false, approve: false });
    if cfg.serve.ipc_allow_exec {
        policy.allow(
            "ipc",
            Capability::Exec {
                allow: cfg.exec_allow.clone(),
                timeout_ms: cfg.agent.exec_timeout_ms,
                max_output_bytes: cfg.agent.exec_max_output_bytes,
            },
        );
    }
    for (svc, _) in &live {
        for cap in grant_for(svc, &jail_s, &cfg.exec_allow, cfg.agent.exec_timeout_ms, cfg.agent.exec_max_output_bytes) {
            policy.allow(&format!("service:{}", svc.name), cap);
        }
    }
    policy.allow("boot", Capability::SysInfo);

    // --- scheduler ---
    let sched = Arc::new(Mutex::new(Scheduler::new(endpoint_specs(&cfg), cfg.agent.probe_timeout_ms)));

    // --- bus ---
    let bus = ToolBus::new(policy, Arc::clone(&audit));
    let exec = ExecTool::new(
        cfg.exec_allow.clone(),
        cfg.agent.exec_timeout_ms,
        cfg.agent.exec_max_output_bytes,
        cfg.agent.exec_max_mem_mb,
        jail_canon.clone(),
    );
    let exec_tier: &'static str = Box::leak(exec.tier_label().to_string().into_boxed_str());
    let store = Arc::new(Store::open(root.join("var/memory/episodes.jsonl"), 2000).map_err(|e| e.to_string())?);
    let embedder = if cfg.memory.embed_base_url.trim().is_empty() {
        None
    } else {
        Some(Embedder { base_url: cfg.memory.embed_base_url.clone(), model: cfg.memory.embed_model.clone() })
    };
    bus.register(Arc::new(fs));
    bus.register(Arc::new(exec));
    bus.register(Arc::new(SysInfoTool));
    if cfg.memory.enabled {
        bus.register(Arc::new(MemoryTool::new(Arc::clone(&store), embedder)));
    }
    bus.register(Arc::new(SvcTool::new(Arc::clone(&svc_store))));
    bus.register(Arc::new(InferTool::new(Arc::clone(&sched))));
    if cfg.web.enabled {
        bus.register(Arc::new(WebTool::new(cfg.web.allow_private_network)));
    }
    if cfg.pkg.enabled {
        bus.register(Arc::new(PkgTool::new(PkgConfig {
            repo_base: cfg.pkg.repo_base.clone(),
            suite: cfg.pkg.suite.clone(),
            component: cfg.pkg.component.clone(),
            root: root.clone(),
        })));
    }
    // Android device adaptation (boot-image inspect/pack — vendor kernel reuse)
    bus.register(Arc::new(AndroidBootTool::new(&root)));

    let bus = Arc::new(bus);

    // v6: growth layer — hot organs, hooks, live registration, boot heal
    let growth_store = Arc::new(
        GrowthStore::open(&root.join("var/growth"), cfg.growth.allow_python, cfg.growth.autonomous)
            .map_err(|e| e.to_string())?,
    );
    let ingestor = Arc::new(Ingestor::new(&root.join("var/apps"), false, cfg.growth.allow_python));
    let growth_tool = GrowthTool::new(Arc::clone(&growth_store), Arc::clone(&ingestor), Some(Arc::clone(&store)));
    {
        let bus2 = Arc::clone(&bus);
        let store2 = Arc::clone(&growth_store);
        let mem2 = Arc::clone(&store);
        growth_tool.set_hook(Box::new(move |addon, live| {
            if live {
                if let Some((a, bin)) = store2.load_live(&addon.name) {
                    register_addon(&bus2, &store2, &mem2, a, bin);
                }
            } else {
                bus2.unregister(&format!("addon.{}", addon.name));
            }
        }));
        let bus3 = Arc::clone(&bus);
        let apps3 = root.join("var/apps");
        growth_tool.set_app_hook(Box::new(move |app, live| {
            if live {
                bus3.register(Arc::new(AppTool::new(app.clone(), &apps3)));
                for actor in ["agent", "cli", "ipc"] {
                    bus3.grant(actor, Capability::Addon { name: format!("app.{}", app.name) });
                }
            } else {
                bus3.unregister(&format!("app.{}", app.name));
            }
        }));
    }
    bus.register(growth_tool);

    // re-register ingested apps on boot
    let mut app_notes = Vec::new();
    for app in ingestor.list() {
        if app.run.is_empty() {
            continue;
        }
        os_register_app(&bus, &app, &root.join("var/apps"));
        app_notes.push(app.name);
    }
    if !app_notes.is_empty() {
        eprintln!("aivond: apps online — {}", app_notes.join(", "));
    }

    let mut heal_notes = Vec::new();
    for (addon, bin) in growth_store.list_live() {
        if growth_store.read_state_fails(&addon.name) >= HEAL_AFTER {
            match growth_store.rollback(&addon.name) {
                Ok(bin) => {
                    heal_notes.push(format!("{}: auto-rolled-back after failures", addon.name));
                    register_addon(&bus, &growth_store, &store, addon, bin);
                }
                Err(_) => {
                    let _ = growth_store.quarantine(&addon.name);
                    heal_notes.push(format!("{}: quarantined (unrecoverable)", addon.name));
                }
            }
        } else {
            match aivon_growth::run_once(&addon, &bin, &json!({"__health": true}), 3_000) {
                Ok(_) => register_addon(&bus, &growth_store, &store, addon, bin),
                Err(e) => {
                    let _ = growth_store.quarantine(&addon.name);
                    heal_notes.push(format!("{}: boot health probe failed, quarantined ({})", addon.name, clip(e, 60)));
                }
            }
        }
    }
    if !heal_notes.is_empty() {
        eprintln!("aivond: boot heal — {}", heal_notes.join("; "));
    }

    // --- v5: hardware-aware configuration ---
    // Probe host hardware, load user preferences, and let the match inform
    // model selection and boot notes. Preferences are advisory: they never
    // grant capabilities beyond the policy below.
    let hardware = aivon_core::hardware::probe_hardware();
    let prefs = aivon_core::preferences::load_preferences();
    let base_match = aivon_core::hardware::HardwareMatch::from_profile(&hardware, &prefs);
    let matched = aivon_core::preferences::apply_to_match(&base_match, &prefs);
    for note in &matched.notes {
        eprintln!("aivond: config: {}", note);
    }
    eprintln!(
        "aivond: hardware: {} cores, {} MiB RAM, arch={}",
        hardware.cores, hardware.ram_mib, hardware.arch
    );

    let os = Os {
        bridge: if cfg.brain.enabled {
            // Hardware-recommended model wins if present on disk.
            let rec = &matched.recommended_brain;
            let rec_path = root.join(rec);
            let cfg_path = PathBuf::from(&cfg.brain.model_path);
            let cfg_path = if cfg_path.is_absolute() { cfg_path } else { root.join(&cfg_path) };
            let p = if !rec.is_empty() && rec_path.exists() {
                rec_path
            } else {
                if !rec.is_empty() {
                    eprintln!("aivond: recommended model '{}' not found, using configured path", rec);
                }
                cfg_path
            };
            if p.exists() {
                 Some(Mutex::new(NativeBridge::new(BrainCfg {
                     enabled: true,
                     model_path: p.to_string_lossy().to_string(),
                     n_ctx: cfg.brain.n_ctx,
                     max_tokens: cfg.brain.max_tokens,
                     temperature: cfg.brain.temperature,
                 })))
            } else {
                None
            }
        } else {
            None
        },
        voice: VoiceCfg {
            python: {
                let p = &cfg.voice.python;
                if std::path::Path::new(p).is_absolute() { p.clone() } else { root.join(p).to_string_lossy().to_string() }
            },
            whisper_model: cfg.voice.whisper_model.clone(),
            record_secs: cfg.voice.record_secs,
            tts_enabled: cfg.voice.tts_enabled,
            // the user picks the voice persona; nobody else decides
            piper_voice: if cfg.voice.piper_voice.is_empty() {
                let v = match cfg.voice.gender.as_str() {
                    "guy" | "male" => "en_US-ryan-high.onnx",
                    _ => "en_US-lessac-medium.onnx",
                };
                root.join("var/voices").join(v).to_string_lossy().to_string()
            } else {
                cfg.voice.piper_voice.clone()
            },
            gender: cfg.voice.gender.clone(),
        },
        cfg,
        bus: Arc::clone(&bus),
        jail: jail_canon,
        sched,
        svc_store,
        audit,
        exec_tier,
        growth_store,
        memory_store: store,
    };

    // v4: run approved services at boot (each under its own narrower grants)
    if os.cfg.services.run_at_boot {
        let mut notes = Vec::new();
        for (svc, verified) in os.svc_store.list_live() {
            if !verified {
                notes.push(format!("{}: signature FAILED, refused", svc.name));
                continue;
            }
            let results = run_service(&os.bus, &svc);
            let okn = results.iter().filter(|(_, ok, _)| *ok).count();
            notes.push(format!("{}: {okn}/{} steps ok", svc.name, results.len()));
        }
        if !notes.is_empty() {
            eprintln!("aivond: boot services — {}", notes.join("; "));
        }
    }

    // v6: reflect on accumulated activity when enough new journal lines exist
    if os.cfg.learning.reflect_at_boot {
        let journal = root.join("var/audit.jsonl");
        let lines = std::fs::read_to_string(&journal).map(|s| s.lines().count()).unwrap_or(0);
        let since = std::fs::read_to_string(root.join("var/.cache/reflect.cursor"))
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if lines.saturating_sub(since) >= os.cfg.learning.reflect_threshold {
            match reflect(&root, &os.memory_store, &journal, Some(&os.svc_store)) {
                Ok(r) => eprintln!(
                    "aivond: reflected {} journal entries — {} lessons, {} preferences, candidates: {:?}",
                    r.scanned, r.lessons, r.preferences, r.candidates
                ),
                Err(e) => eprintln!("aivond: reflect failed: {e}"),
            }
        }
    }

    Ok(os)
}

fn register_addon(
    bus: &ToolBus,
    store: &Arc<GrowthStore>,
    mem: &Arc<aivon_memory::Store>,
    addon: aivon_growth::Addon,
    bin: PathBuf,
) {
    bus.register(AddonCallTool::new(addon.clone(), bin, Arc::clone(store), Some(Arc::clone(mem))));
    for actor in ["agent", "cli", "ipc"] {
        bus.grant(actor, Capability::Addon { name: addon.name.clone() });
    }
}

fn os_register_app(bus: &ToolBus, app: &aivon_growth::App, apps_root: &std::path::Path) {
    bus.register(Arc::new(AppTool::new(app.clone(), apps_root)));
    for actor in ["agent", "cli", "ipc"] {
        bus.grant(actor, Capability::Addon { name: format!("app.{}", app.name) });
    }
}

// ---------------------------------------------------------------- intent routing

fn llm_for(ep: &aivon_agent::scheduler::Endpoint) -> LlmConfig {
    LlmConfig {
        base_url: ep.spec.base_url.clone(),
        model: ep.spec.model.clone(),
        api_key: std::env::var("AIVON_API_KEY").ok().filter(|s| !s.is_empty()),
        temperature: 0.2,
    }
}

fn memory_context(os: &Os, intent: &str) -> Option<String> {
    if !os.cfg.memory.enabled {
        return None;
    }
    let r = os.bus.call(Invocation { actor: "agent".into(), tool: "memory".into(), args: json!({"op": "recall", "query": intent, "k": 3}) });
    let hits = r.result.get("hits").and_then(Value::as_array)?;
    if hits.is_empty() {
        return None;
    }
    let lines: Vec<String> = hits.iter().filter_map(|h| h.get("text").and_then(Value::as_str)).map(|t| format!("- {t}")).collect();
    Some(lines.join("\n"))
}

/// Try every up endpoint in order; offline planner as the floor.
fn run_intent(os: &Os, history: &mut Vec<ChatMessage>, intent: &str) -> TurnReport {
    {
        let mut sched = os.sched.lock().unwrap();
        sched.probe_all();
    }
    let mctx = memory_context(os, intent);
    let mut down: Vec<String> = Vec::new();
    loop {
        let next = {
            let sched = os.sched.lock().unwrap();
            sched.candidates().into_iter().find(|e| !down.contains(&e.spec.name)).cloned()
        };
        let Some(ep) = next else { break };
        let mut eff_intent = intent.to_string();
        if let Some(ctx) = &mctx {
            eff_intent = format!("[recalled OS memory — context only]\n{ctx}\n\n[intent]\n{intent}");
        }
        let mark = history.len();
        // v5: in-process brain endpoint — no HTTP at all
        if ep.spec.base_url.starts_with("native://") {
            let attempt = (|| -> Result<TurnReport, aivon_agent::AgentError> {
                let b = os.bridge.as_ref().ok_or_else(|| aivon_agent::AgentError::Brain("bridge disabled".into()))?;
                let mut br = b.lock().map_err(|e| aivon_agent::AgentError::Brain(e.to_string()))?;
                let mut items: Vec<NativeItem> = history
                    .iter()
                    .filter(|m| m.role != "system" && m.role != "tool" && m.tool_calls.is_none())
                    .map(|m| NativeItem { role: m.role.clone(), content: m.content.clone().unwrap_or_default() })
                    .collect();
                run_turn_native(&mut *br, &os.bus, "agent", &os.jail.display().to_string(), os.cfg.agent.max_steps, &mut items, &eff_intent)
            })();
            match attempt {
                Ok(rep) => {
                    history.push(ChatMessage { role: "user".into(), content: Some(intent.to_string()), tool_calls: None, tool_call_id: None });
                    history.push(ChatMessage { role: "assistant".into(), content: Some(rep.answer.clone()), tool_calls: None, tool_call_id: None });
                    return rep;
                }
                Err(e) => {
                    history.truncate(mark);
                    eprintln!("aivond: native brain failed ({e})");
                    os.sched.lock().unwrap().mark_failed(&ep.spec.name);
                    down.push(ep.spec.name.clone());
                    continue;
                }
            }
        }
        let lcfg = llm_for(&ep);
        let mark = history.len();
        match run_turn(&os.bus, &lcfg, "agent", os.cfg.agent.max_steps, history, &os.jail.display().to_string(), &eff_intent) {
            Ok(rep) => return rep,
            Err(e) => {
                history.truncate(mark); // discard partial convo from the failed endpoint
                eprintln!("aivond: endpoint '{}' failed ({e})", ep.spec.name);
                os.sched.lock().unwrap().mark_failed(&ep.spec.name);
                down.push(ep.spec.name.clone());
            }
        }
    }
    // floor: deterministic offline planner (works with zero models)
    planner::offline(&os.bus, "agent", intent)
}

fn print_report(rep: TurnReport) {
    for line in &rep.trace {
        println!("  {line}");
    }
    println!("\n{}", rep.answer.trim());
}

fn boot_banner(os: &Os) -> String {
    let sched = os.sched.lock().unwrap();
    let up: Vec<&str> = sched.endpoints.iter().filter(|e| e.available).map(|e| e.spec.name.as_str()).collect();
    let mode = if up.is_empty() { "offline planner (no endpoints up)".to_string() } else { format!("model loop via {}", up.join(", ")) };
    let brain = if os.bridge.is_some() { " in-process" } else { "" };
    format!(
        "aivond: jail={} sandbox={} inference={} brain={}",
        os.jail.display(),
        os.exec_tier,
        mode,
        if brain.is_empty() { "remote/endpoints only" } else { "NATIVE (loaded on demand)" }
    )
}

// ---------------------------------------------------------------- commands

fn cmd_init() -> Result<(), String> {
    let root = workspace();
    std::fs::create_dir_all(root.join("etc")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(root.join("var")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(root.join("notes")).map_err(|e| e.to_string())?;
    let cfg_path = root.join("etc/config.toml");
    if cfg_path.exists() {
        println!("aivond: {cfg_path:?} already exists, left untouched");
        return Ok(());
    }
    std::fs::write(
        &cfg_path,
        r#"# AivonOS supervisor configuration
# NOTE: top-level keys must precede all [sections].
exec_allow = ["ls", "cat", "head", "tail", "wc", "sort", "grep",
              "echo", "date", "uptime", "df", "du", "free"]

[agent]
# Legacy single endpoint; equivalent to an [[endpoints]] entry named
# "primary" with priority 0. Empty => offline planner unless other
# [[endpoints]] are configured.
base_url = ""            # e.g. "http://127.0.0.1:11434/v1"
model = "qwen2.5:7b"
temperature = 0.2
max_steps = 8
probe_timeout_ms = 700
jail_root = ""           # empty => the whole AivonOS workspace dir
fs_max_read_bytes = 262144
exec_timeout_ms = 5000
exec_max_output_bytes = 16384
exec_max_mem_mb = 1024

[memory]
enabled = true
embed_base_url = ""      # OpenAI-compatible /embeddings endpoint (optional)
embed_model = ""

# Inference endpoints: local-first, then priority. `aivond tools` / the
# infer tool shows liveness; failed endpoints are marked down per session.
# [[endpoints]]
# name = "ollama"
# base_url = "http://127.0.0.1:11434/v1"
# model = "qwen2.5:7b"
# kind = "local"
# priority = 10

[services]
run_at_boot = true
allow_self_approve = false   # keep false: agent proposes, admin approves

# v5: in-process intelligence — the OS thinks in its own binary.
# No Ollama, no server, no HTTP. kind auto-registers as endpoint "native".
[brain]
enabled = false
model_path = ""              # e.g. "var/models/qwen2.5-1.5b-instruct-q4km.gguf"
n_ctx = 4096
max_tokens = 480
temperature = 0.4

# v5: voice (Jarvis loop): arecord -> faster-whisper -> bus -> piper
[voice]
python = "var/voice-venv/bin/python"   # dedicated voice venv (faster-whisper + piper)
whisper_model = "base.en"
record_secs = 5
tts_enabled = true
piper_voice = ""             # empty => chosen by gender (var/voices/*)
gender = "girl"              # girl | guy — always the user's choice (aivond voice girl|guy)

# v6: self-reconfiguration — the OS grows compiled Rust organs at runtime.
[growth]
autonomous = true      # healthy self-written add-ons auto-approve; false = admin gate
allow_python = false   # rare-case escape hatch; off by default (max-Rust policy)

[learning]
reflect_at_boot = true
reflect_threshold = 150   # new audit lines before boot-time reflection runs

[serve]
bind = "127.0.0.1:9810"
ipc_token = ""           # set a secret to enable the IPC endpoint at all
ipc_allow_exec = false
"#,
    )
    .map_err(|e| e.to_string())?;
    println!("aivond: wrote {cfg_path:?}, created var/ and notes/");
    Ok(())
}

fn cmd_tools(os: &Os) {
    for m in os.bus.manifests() {
        println!("{}\n  {}\n  schema: {}\n", m.name, m.description, clip(m.input_schema.to_string(), 400));
    }
}

fn cmd_call(os: &Os, tool: &str, args: &str) -> Result<(), String> {
    let args: Value = if args.trim().is_empty() { Ok(json!({})) } else { serde_json::from_str(args).map_err(|e| e.to_string()) }?;
    let r = os.bus.call(Invocation { actor: "cli".into(), tool: tool.to_string(), args });
    println!("ok={} {}ms\n{}", r.ok, r.ms, serde_json::to_string_pretty(&r.result).unwrap_or_default());
    Ok(())
}

fn history_path() -> PathBuf {
    workspace().join("var/history.json")
}

fn load_history() -> Vec<ChatMessage> {
    std::fs::read(history_path())
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<ChatMessage>>(&b).ok())
        .unwrap_or_default()
}

fn save_history(history: &mut Vec<ChatMessage>) {
    let cleaned: Vec<ChatMessage> = history
        .iter()
        .filter_map(|m| {
            let c = m.content.clone().unwrap_or_default();
            if m.role == "user" {
                if c.starts_with("[system note]") {
                    return None; // nudge scaffolding must not persist
                }
                let c = match c.find("[user said]\n") {
                    Some(i) => c[i + "[user said]\n".len()..].to_string(),
                    None => c,
                };
                Some(ChatMessage { role: "user".into(), content: Some(c), tool_calls: None, tool_call_id: None })
            } else if m.role == "assistant" && m.tool_calls.is_none() {
                // never persist apology/no-action turns: small models mimic
                // their own failures from history
                if c.contains("I'm sorry") || c.contains("cannot proceed") || c.starts_with("[") {
                    return None;
                }
                Some(ChatMessage { role: "assistant".into(), content: Some(c), tool_calls: None, tool_call_id: None })
            } else {
                None
            }
        })
        .collect();
    let tail: Vec<ChatMessage> = cleaned.into_iter().rev().take(16).collect::<Vec<_>>().into_iter().rev().collect();
    // sanitize the live in-memory copy too, so one session doesn't accumulate scaffolding
    *history = tail.clone();
    let _ = std::fs::write(history_path(), serde_json::to_vec_pretty(&tail).unwrap_or_default());
}

impl Os {
    /// One-shot raw generation through the in-process brain (face /ask).
    fn bridge_ask(&self, prompt: &str) -> Result<String, String> {
        let b = self.bridge.as_ref().ok_or("brain is disabled in config ([brain].enabled)")?;
        b.lock().map_err(|e| e.to_string())?.ask(prompt)
    }
}

/// Full agent turn for the face UI: runs the normal intent pipeline and
/// streams state transitions (thinking -> tool* -> speak -> idle) to any
/// connected faces. No-op event emission when no face is connected.
fn run_chat_for_face(os: &mut Os, prompt: &str) -> Result<String, String> {
    face::emit_state("thinking", "agent turn started");
    let mut history = load_history();
    let rep = run_intent(os, &mut history, prompt);
    for t in &rep.trace {
        if let Some(call) = t.strip_prefix("->") {
            face::emit_state("tool", call.trim());
        }
    }
    face::emit_answer(&rep.answer);
    face::emit_state("speak", "answer ready");
    face::emit_state("idle", "");
    save_history(&mut history);
    Ok(rep.answer)
}

fn cmd_chat(os: &Os, intent: &str) {
    println!("{}", boot_banner(os));
    let mut history = load_history();
    let rep = run_intent(os, &mut history, intent);
    print_report(rep);
    save_history(&mut history);
}

fn cmd_repl(os: &Os) -> Result<(), String> {
    println!("{}", boot_banner(os));
    let mut history = load_history();
    println!("aivond repl. intent, 'audit [n]', or 'exit'.");
    let stdin = std::io::stdin();
    loop {
        print!("aivon> ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let t = line.trim();
        match t {
            "" => continue,
            "exit" | "quit" => break,
            _ if t.starts_with("audit") => {
                let n = t.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(10);
                for l in os.audit.tail(n) {
                    println!("{l}");
                }
            }
            _ => {
                let rep = run_intent(os, &mut history, t);
                print_report(rep);
                save_history(&mut history);
            }
        }
    }
    Ok(())
}

fn grant_service(os: &Os, svc: &Service) {
    let jail_s = os.jail.display().to_string();
    for cap in grant_for(svc, &jail_s, &os.cfg.exec_allow, os.cfg.agent.exec_timeout_ms, os.cfg.agent.exec_max_output_bytes) {
        os.bus.grant(&format!("service:{}", svc.name), cap);
    }
}

fn cmd_services(os: &Os, sub: Option<&str>, arg: Option<&str>) -> Result<(), String> {
    match (sub.unwrap_or("list"), arg) {
        ("approve", Some(name)) => {
            let n = os.svc_store.approve(name).map_err(|e| format!("aivond: {e}"))?;
            if let Some((svc, true)) = os.svc_store.load_live(name) {
                grant_service(os, &svc);
                println!("aivond: approved '{name}' (live, {n} history entr{}; capabilities granted — runnable now and at boot)", if n == 1 { "y" } else { "ies" });
            } else {
                println!("aivond: approved '{name}' (live, {n} history entr{})", if n == 1 { "y" } else { "ies" });
            }
            Ok(())
        }
        ("rollback", Some(name)) => {
            let n = os.svc_store.rollback(name).map_err(|e| format!("aivond: {e}"))?;
            println!("aivond: rolled back '{name}' to previous live version ({n} history entries)");
            Ok(())
        }
        ("run", Some(name)) => {
            let (svc, verified) = os.svc_store.load_live(name).ok_or_else(|| format!("aivond: '{name}' is not live"))?;
            if !verified {
                return Err("aivond: refusing to run service with failed signature".into());
            }
            let results = run_service(&os.bus, &svc);
            for (tool, ok, res) in results {
                println!("  {tool}: ok={} {}", ok, clip(res.to_string(), 160));
            }
            Ok(())
        }
        ("list", _) => {
            let s = os.svc_store.summaries();
            if s.is_empty() {
                println!("no services (agent can propose one via the svc tool; admin approves)");
            }
            for x in s {
                println!("{:<8} {:<20} tools=[{}] steps={} versions={} verified={}", x.state, x.name, x.allowed_tools.join(","), x.steps, x.versions, x.verified);
            }
            Ok(())
        }
        (other, _) => Err(format!("usage: aivond services <list|approve NAME|rollback NAME|run NAME> (got '{other}')")),
    }
}

fn install_demo_service(os: &Os) -> Result<(), String> {
    let svc: Service = serde_json::from_value(json!({
        "name": "boot-note",
        "description": "writes a boot note and logs system status to memory",
        "allowed_tools": ["fs", "memory"],
        "steps": [
            {"tool": "fs", "args": {"op": "write", "path": "notes/service-boot.log", "content": "boot-note service ran"}},
            {"tool": "memory", "args": {"op": "remember", "kind": "service", "text": "boot-note ran successfully"}},
        ],
    }))
    .map_err(|e| e.to_string())?;
    let digest = os.svc_store.install(&svc).map_err(|e| e.to_string())?;
    println!("  svc install: pending 'boot-note' digest={}...", &digest[..16]);
    Ok(())
}

fn cmd_demo(os: &Os) -> Result<(), String> {
    println!("=== AivonOS boot self-check ===  {}", boot_banner(os));
    println!();
    for intent in [
        "status",
        "list",
        "write hello from aivond to notes/boot.log",
        "read notes/boot.log",
        "run ls",
        "write x to ../../etc/passwd",
        "run sh -c id",
        "run df /",
    ] {
        println!("intent: {intent}");
        let rep = planner::offline(&os.bus, "agent", intent);
        print_report(rep);
        println!();
    }
    println!("(two probes above must be denied: jail escape + non-allowlisted program; 'run df /' shows the absolute-path heuristic)");

    println!("\n=== v2 memory subsystem ===");
    let rep = os.bus.call(Invocation {
        actor: "agent".into(),
        tool: "memory".into(),
        args: json!({"op": "remember", "kind": "demo", "text": format!("AivonOS self-check ran; sandbox tier {}", os.exec_tier)}),
    });
    println!("remember: {}", clip(rep.result.to_string(), 120));
    let rep = os.bus.call(Invocation {
        actor: "agent".into(),
        tool: "memory".into(),
        args: json!({"op": "recall", "query": "sandbox tier", "k": 2}),
    });
    println!("recall:   {}", clip(rep.result.to_string(), 300));

    println!("\n=== v4 service lifecycle (propose -> approve -> run) ===");
    install_demo_service(os)?;
    println!("  pending check: {}", os.svc_store.verify_pending("boot-note"));
    let n = os.svc_store.approve("boot-note").map_err(|e| e.to_string())?;
    println!("  admin approves -> live ({n} history entries)");
    let (svc, verified) = os.svc_store.load_live("boot-note").unwrap();
    grant_service(os, &svc); // admin approval grants the service its narrower caps
    println!("  signature verified: {verified}");
    for (tool, ok, res) in run_service(&os.bus, &svc) {
        println!("  run {tool}: ok={} {}", ok, clip(res.to_string(), 100));
    }
    println!("  (the agent could have done all of the above via the svc tool EXCEPT approve)");

    println!("\n=== v3 inference scheduler ===");
    let rep = os.bus.call(Invocation { actor: "agent".into(), tool: "infer".into(), args: json!({"op": "probe"}) });
    println!("{}", clip(rep.result.to_string(), 600));

    println!("\n=== v6 growth layer (self-reconfiguration + self-healing + learning) ===");
    let source = aivon_growth::model::ADDON_SKELETON;
    let rep = os.bus.call(Invocation {
        actor: "agent".into(),
        tool: "growth".into(),
        args: json!({
            "op": "propose", "name": "wordcount",
            "description": "counts words and chars in a text field",
            "source": source,
            "input_hint": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]},
        }),
    });
    println!("growth propose: {}", clip(rep.result.to_string(), 220));
    let rep = os.bus.call(Invocation {
        actor: "agent".into(),
        tool: "addon.wordcount".into(),
        args: json!({"text": "the grown organ sees ten words here"}),
    });
    println!("addon.wordcount: {}", clip(rep.result.to_string(), 200));
    let rep = os.bus.call(Invocation { actor: "agent".into(), tool: "growth".into(), args: json!({"op": "status"}) });
    println!("growth status: {}", clip(rep.result.to_string(), 260));
    match reflect(&os.jail, &os.memory_store, &workspace().join("var/audit.jsonl"), Some(&os.svc_store)) {
        Ok(r) => println!("reflect: {} entries scanned, {} lessons, {} preferences, candidates: {:?}", r.scanned, r.lessons, r.preferences, r.candidates),
        Err(e) => println!("reflect: {e}"),
    }

    println!("\n(last intents above are policy probes: jail escapes must be denied)");
    Ok(())
}

fn cmd_audit(os: &Os, n: usize) {
    let lines = os.audit.tail(n);
    if lines.is_empty() {
        println!("audit log empty");
    }
    for l in lines {
        println!("{l}");
    }
}

fn cmd_serve(os: &Os) -> Result<(), String> {
    if os.cfg.serve.ipc_token.is_empty() {
        return Err("aivond: serve disabled — set [serve] ipc_token in etc/config.toml first".into());
    }
    let listener = std::net::TcpListener::bind(&os.cfg.serve.bind).map_err(|e| e.to_string())?;
    eprintln!("aivond: tool bus listening on {} (actor 'ipc': read-only grants, token-gated)", os.cfg.serve.bind);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let bus = Arc::clone(&os.bus);
        let token = os.cfg.serve.ipc_token.clone();
        std::thread::spawn(move || {
            let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_else(|_| "?".into());
            let Ok(reader_stream) = stream.try_clone() else { return };
            let reader = std::io::BufReader::new(reader_stream);
            let mut writer = stream;
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let resp = match serde_json::from_str::<Value>(&line) {
                    Ok(req) => {
                        if req.get("token").and_then(Value::as_str) != Some(token.as_str()) {
                            json!({"ok": false, "error": "bad token"})
                        } else {
                            let tool = req.get("tool").and_then(Value::as_str).unwrap_or("").to_string();
                            let args = req.get("args").cloned().unwrap_or(json!({}));
                            let r = bus.call(Invocation { actor: "ipc".into(), tool, args });
                            json!({"ok": r.ok, "ms": r.ms, "result": r.result})
                        }
                    }
                    Err(e) => json!({"ok": false, "error": format!("bad json: {e}")}),
                };
                if writeln!(writer, "{resp}").is_err() {
                    break;
                }
            }
            eprintln!("aivond: ipc client {peer} disconnected");
        });
    }
    Ok(())
}

fn cmd_brain(os: &Os, args: &[String]) -> Result<(), String> {
    let sub = args.first().map(String::as_str).unwrap_or("status");
    let Some(bridge) = &os.bridge else {
        return Err("aivond: no in-process brain — set [brain] enabled=true and model_path in etc/config.toml".into());
    };
    match sub {
        "status" => {
            println!("{}", serde_json::to_string_pretty(&bridge.lock().unwrap().status_json()).unwrap());
            Ok(())
        }
        "ask" => {
            let prompt = if args.len() > 1 { args[1..].join(" ") } else { "Introduce yourself in one short sentence.".into() };
            let t0 = std::time::Instant::now();
            let out = bridge.lock().unwrap().ask(&prompt).map_err(|e| format!("aivond: {e}"))?;
            println!("{out}\n\n[{} words in {:.1}s — inference in-process, no server]", out.split_whitespace().count(), t0.elapsed().as_secs_f64());
            Ok(())
        }
        other => Err(format!("usage: aivond brain <status|ask PROMPT...> (got '{other}')")),
    }
}

fn cmd_jarvis(os: &Os, mode: Option<&str>) -> Result<(), String> {
    // modes: (default) one utterance from mic | loop | text | file <path>
    match mode {
        Some("text") => return cmd_jarvis_text(os),
        Some("file") => {
            let path = workspace().join("var/.cache/utterance.wav");
            return cmd_jarvis_file(os, &path);
        }
        Some(m) if m.ends_with(".wav") => return cmd_jarvis_file(os, std::path::Path::new(m)),
        _ => {}
    }
    let loop_mode = mode == Some("loop");
    let script = jarvis::ensure_stt_script(&workspace()).map_err(|e| e.to_string())?;
    let wav = workspace().join("var/.cache/utterance.wav");
    let mut history = load_history();
    println!("{}", boot_banner(os));
    println!("jarvis: ears on ({:?} stt, {}s captures). say 'exit' or 'stop listening' to quit.", os.voice.whisper_model, os.voice.record_secs);
    loop {
        eprintln!("🎙 listening {}s...", os.voice.record_secs);
        if let Err(e) = jarvis::capture(&os.voice, &wav) {
            eprintln!("aivond: mic unavailable here ({e}).");
            eprintln!("aivond: fallback -> text mode (same persona, type instead of speak):");
            return cmd_jarvis_text(os);
        }
        let text = jarvis::stt(&os.voice, &script, &wav)?;
        if text.is_empty() {
            jarvis::speak(&os.voice, "I did not catch that.");
            if !loop_mode { return Ok(()); }
            continue;
        }
        println!("you said: {text}");
        if text.to_lowercase().contains("stop listening") || text.to_lowercase() == "exit" {
            jarvis::speak(&os.voice, "Standing by.");
            return Ok(());
        }
        let framed = jarvis::frame_intent(&text, &os.voice.gender);
        if let Some((tone, _)) = jarvis::emotional_frame(&text) {
            println!("(tone: {tone})");
        }
        let rep = run_intent(os, &mut history, &framed);
        for line in &rep.trace {
            println!("  {line}");
        }
        jarvis::speak(&os.voice, &rep.answer);
        save_history(&mut history);
        if !loop_mode {
            return Ok(());
        }
    }
}

fn cmd_jarvis_file(os: &Os, wav: &std::path::Path) -> Result<(), String> {
    let script = jarvis::ensure_stt_script(&workspace()).map_err(|e| e.to_string())?;
    let text = jarvis::stt(&os.voice, &script, wav)?;
    println!("audio said: {text}");
    let framed = jarvis::frame_intent(&text, &os.voice.gender);
    let mut history = load_history();
    let rep = run_intent(os, &mut history, &framed);
    for line in &rep.trace {
        println!("  {line}");
    }
    jarvis::speak(&os.voice, &rep.answer);
    save_history(&mut history);
    Ok(())
}

fn cmd_jarvis_text(os: &Os) -> Result<(), String> {
    println!("{}", boot_banner(os));
    println!("jarvis (text mode, persona='{}'): type; 'exit' to quit.", os.voice.gender);
    let stdin = std::io::stdin();
    let mut history = load_history();
    loop {
        print!("you> ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if matches!(t.to_lowercase().as_str(), "exit" | "quit") {
            jarvis::speak(&os.voice, "Standing by.");
            break;
        }
        let framed = jarvis::frame_intent(t, &os.voice.gender);
        if let Some((tone, _)) = jarvis::emotional_frame(t) {
            eprintln!("(tone: {tone})");
        }
        let rep = run_intent(os, &mut history, &framed);
        for l in &rep.trace {
            eprintln!("  {l}");
        }
        jarvis::speak(&os.voice, &rep.answer);
        save_history(&mut history);
    }
    Ok(())
}

fn cmd_growth(os: &Os, args: &[String]) -> Result<(), String> {
    let sub = args.first().map(String::as_str).unwrap_or("status");
    match sub {
        "status" => {
            let live = os.growth_store.list_live();
            println!(
                "growth: autonomous={} python={} live={} pending={:?}",
                os.cfg.growth.autonomous,
                os.cfg.growth.allow_python,
                live.len(),
                os.growth_store.list_pending()
            );
            for (a, _b) in &live {
                println!("  {:<16} fails={} desc={}", a.name, os.growth_store.read_state_fails(&a.name), clip(a.description.clone(), 60));
            }
            for p in os.growth_store.list_pending() {
                println!("  pending: {p} (aivond growth approve {p})");
            }
            Ok(())
        }
        "approve" => {
            let n = args.get(1).ok_or("usage: aivond growth approve NAME")?;
            let _ = os.growth_store.approve(n).map_err(|e| format!("aivond: {e}"))?;
            let (addon, bin) = os.growth_store.load_live(n).ok_or("aivond: approved but live entry missing")?;
            register_addon(&os.bus, &os.growth_store, &os.memory_store, addon, bin);
            println!("aivond: addon '{n}' approved, health-verified, registered live with scoped grants");
            Ok(())
        }
        "rollback" => {
            let n = args.get(1).ok_or("usage: aivond growth rollback NAME")?;
            os.growth_store.rollback(n).map_err(|e| format!("aivond: {e}"))?;
            if let Some((addon, bin)) = os.growth_store.load_live(n) {
                register_addon(&os.bus, &os.growth_store, &os.memory_store, addon, bin);
            }
            println!("aivond: addon '{n}' rolled back to last known-good build");
            Ok(())
        }
        "disable" => {
            let n = args.get(1).ok_or("usage: aivond growth disable NAME")?;
            os.growth_store.quarantine(n).map_err(|e| format!("aivond: {e}"))?;
            os.bus.unregister(&format!("addon.{n}"));
            println!("aivond: addon '{n}' quarantined and unhooked from the bus");
            Ok(())
        }
        other => Err(format!("usage: aivond growth <status|approve|rollback|disable> [NAME] (got '{other}')")),
    }
}

fn cmd_reflect(os: &Os) -> Result<(), String> {
    let journal = workspace().join("var/audit.jsonl");
    let rep = reflect(&workspace(), &os.memory_store, &journal, Some(&os.svc_store)).map_err(|e| e.to_string())?;
    println!(
        "{}",
        json!({
            "scanned": rep.scanned, "lessons": rep.lessons, "preferences": rep.preferences,
            "candidates": rep.candidates, "tool_stats": rep.tool_stats,
        })
    );
    Ok(())
}

fn cmd_voice(os_unused: &Os, args: &[String]) -> Result<(), String> {
    let _ = os_unused;
    let path = workspace().join("etc/config.toml");
    let mut raw = std::fs::read_to_string(&path).map_err(|e| format!("aivond: {e} (run aivond init first)"))?;
    match args.first().map(String::as_str).unwrap_or("status") {
        "girl" | "guy" => {
            let g = args[0].as_str();
            // rewrite (or inject) gender + enable tts inside [voice]
            let gender_line = format!("gender = \"{g}\"");
            if raw.contains("gender = ") {
                raw = raw.lines().map(|l| if l.trim_start().starts_with("gender = ") { gender_line.clone() } else { l.to_string() }).collect::<Vec<_>>().join("\n") + "\n";
            } else if let Some(i) = raw.find("[voice]") {
                let insert_at = raw[i..].find('\n').map(|n| i + n + 1).unwrap_or(raw.len());
                raw.insert_str(insert_at, &format!("{gender_line}\ntts_enabled = true\n"));
            }
            if raw.contains("tts_enabled = false") {
                raw = raw.replace("tts_enabled = false", "tts_enabled = true");
            }
            std::fs::write(&path, raw).map_err(|e| format!("aivond: {e}"))?;
            println!("aivond: voice persona set to a {g}'s voice; TTS on. Next `aivond jarvis` speaks it.");
            Ok(())
        }
        "status" => {
            let cfg: Config = toml::from_str(&raw).unwrap_or_default();
            println!("voice: gender={} tts={} python={} whisper={} piper={}", cfg.voice.gender, cfg.voice.tts_enabled, cfg.voice.python, cfg.voice.whisper_model, cfg.voice.piper_voice);
            println!("switch anytime: aivond voice girl | aivond voice guy");
            Ok(())
        }
        other => Err(format!("usage: aivond voice <status|girl|guy> (got '{other}')")),
    }
}

// ---------------------------------------------------------------- main

fn main() {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| "help".into());
    let rest: Vec<String> = args.collect();

    // commands that don't need the full bus
    if cmd == "init" {
        if let Err(e) = cmd_init() {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }

    let os = match boot() {
        Ok(os) => os,
        Err(e) => {
            eprintln!("aivond: boot failed: {e}");
            std::process::exit(1);
        }
    };

    let r: Result<(), String> = match cmd.as_str() {
        "tools" => {
            cmd_tools(&os);
            Ok(())
        }
        "call" if rest.len() >= 1 => cmd_call(&os, &rest[0], rest.get(1).map(String::as_str).unwrap_or("")),
        "chat" => {
            cmd_chat(&os, &rest.join(" "));
            Ok(())
        }
        "repl" => cmd_repl(&os),
        "demo" => cmd_demo(&os),
        "audit" => {
            cmd_audit(&os, rest.first().and_then(|s| s.parse().ok()).unwrap_or(20));
            Ok(())
        }
        "services" => {
            cmd_services(&os, rest.first().map(String::as_str), rest.get(1).map(String::as_str))
        }
        "jarvis" => cmd_jarvis(&os, rest.first().map(String::as_str)),
        "voice" => cmd_voice(&os, &rest),
        "brain" => cmd_brain(&os, &rest),
        "growth" => cmd_growth(&os, &rest),
        "reflect" => cmd_reflect(&os),
        "face" => {
            let bind = os.cfg.serve.face_bind.clone();
            face::serve(os, bind)
        }
        "endpoints" => {
            // Show the inference routing table with live probes.
            let mut sched = os.sched.lock().unwrap();
            sched.probe_all();
            println!("{:<14} {:<44} {:<28} {:<8} {:<9} {}", "name", "base_url", "model", "kind", "prio", "status");
            for ep in &sched.endpoints {
                let status = if ep.available {
                    format!("UP ({}ms)", ep.latency_ms.unwrap_or(0))
                } else {
                    format!("DOWN ({})", ep.last_error.as_deref().unwrap_or("-"))
                };
                println!(
                    "{:<14} {:<44} {:<28} {:<8} {:<9} {}",
                    ep.spec.name,
                    clip(ep.spec.base_url.clone(), 44),
                    clip(ep.spec.model.clone(), 28),
                    ep.spec.kind,
                    ep.spec.priority,
                    status
                );
            }
            let pick = sched.pick().map(|e| e.spec.name.clone());
            println!("\nrouting: local-first, then priority -> selected: {}", pick.unwrap_or_else(|| "(none — offline planner)".into()));
            if std::env::var("AIVON_API_KEY").map(|k| !k.is_empty()).unwrap_or(false) {
                println!("AIVON_API_KEY: set (env)");
            } else {
                println!("AIVON_API_KEY: not set (fine for local/LAN endpoints without auth)");
            }
            Ok(())
        }
        "legal" => {
            println!("{}", aivon_core::legal::LEGAL_POLICY);
            println!("--- repository audit ---");
            let findings = aivon_core::legal::audit(&workspace());
            for f in &findings {
                println!("  {f}");
            }
            if aivon_core::legal::is_distributable(&findings) {
                println!("\nRESULT: distributable (no violations). Warnings need human review before release.");
                Ok(())
            } else {
                eprintln!("\nRESULT: BLOCKED — violations above must be fixed before distribution.");
                Err("legal audit failed".into())
            }
        }
        "update" => {
            match rest.first().map(String::as_str).unwrap_or("check") {
                "check" => match update::check() {
                    Ok(s) => {
                        update::print_status(&s);
                        Ok(())
                    }
                    Err(e) => Err(e),
                },
                "apply" => {
                    let yes = rest.get(1).map(|s| s == "--yes").unwrap_or(false);
                    update::apply(yes).map(|_| ())
                }
                other => Err(format!("unknown update subcommand: {} (use check|apply)", other)),
            }
        }
        "approve" if !rest.is_empty() => cmd_services(&os, Some("approve"), rest.first().map(String::as_str)),
        "rollback" if !rest.is_empty() => cmd_services(&os, Some("rollback"), rest.first().map(String::as_str)),
        "serve" => cmd_serve(&os),
        other => {
            println!(
                "aivond — AivonOS supervisor\n\
                 \n\
                 usage:\n\
                 \x20 aivond init                    write etc/config.toml + dirs\n\
                 \x20 aivond chat \"<intent>\"         one intent through the supervisor\n\
                 \x20 aivond repl                    interactive loop\n\
                 \x20 aivond demo                    boot self-check (v1-v4)\n\
                 \x20 aivond tools                   syscall table\n\
                 \x20 aivond call <tool> [json]      direct bus call (actor 'cli')\n\
                 \x20 aivond audit [n]               tail audit log\n\
                 \x20 aivond services [list|approve NAME|rollback NAME|run NAME]\n\
                 \x20 aivond brain [status|ask PROMPT]  in-process model\n\
                 \x20 aivond jarvis [once|loop]         voice: mic -> intent -> speech\n\
                 \x20 aivond growth [status|approve NAME|rollback NAME|disable NAME]\n\
                 \x20 aivond reflect                   mine the journal into memory\n\
                 \x20 aivond serve                   TCP tool bus (actor 'ipc')\n\
                 \x20 aivond update check            check remote for updates (read-only)\n\
                 \x20 aivond update apply [--yes]    approved update: pull+build+backup\n\
                 \x20 aivond face                    Jarvis-style visual face (http UI + live events)\n\
                 \x20 aivond legal                   show hardcoded legal policy + audit repo\n\
                 \x20 aivond endpoints               show inference endpoints + liveness\n\
                 \n\
                 (got: {other})"
            );
            Ok(())
        }
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
