//! aiosd — the AIOS supervisor (init-style).
//!
//! v1: sandboxed exec (namespaces/seccomp tiers, probed at boot)
//! v2: memory subsystem (episodic store, hybrid recall, auto-injection)
//! v3: inference scheduler (endpoint registry, probes, local-first routing)
//! v4: services (propose -> sign -> approve -> run -> rollback)
//! v5: hardware-aware reconfiguration — auto-detects host hardware and
//!     applies user preferences to enable/disable features accordingly.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{json, Value};

use aios_agent::scheduler::{EndpointSpec, InferTool, Scheduler};
use aios_agent::{run_turn_native, NativeBrain, NativeItem};
use aios_core::{clip, Audit, Capability, Invocation, Policy, ToolBus};
use aios_host_linux::{ExecTool, FsTool, SysInfoTool};
use aios_memory::{Embedder, MemoryTool, Store};
use aios_services::{grant_for, run_service, Service, ServiceStore, SvcTool};
use aios_growth::{reflect, AddonCallTool, AppTool, GrowthStore, GrowthTool, Ingestor, runner::HEAL_AFTER};
use aios_core::hardware::{probe_hardware, HardwareMatch, HardwareProfile};
use aios_core::preferences::{apply_to_match, load_preferences, save_preferences, UserPreferences};

mod native_bridge;
use native_bridge::{BrainCfg, NativeBridge};

mod update;

// ---------------------------------------------------------------- config

#[derive(Debug, Default, Deserialize)]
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
    #[serde(default)]
    endpoints: Vec<EndpointCfg>,
    #[serde(default = "default_allow")]
    exec_allow: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AgentCfg {
    jail_root: String,
    fs_max_read_bytes: u64,
    exec_max_mem_mb: u64,
    exec_max_output_bytes: u64,
    exec_timeout_ms: u64,
    max_steps: u32,
    probe_timeout_ms: u64,
    temperature: f64,
    model: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MemoryCfg {
    embed_base_url: String,
    embed_model: String,
    enabled: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ServicesCfg {
    allow_self_approve: bool,
    run_at_boot: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ServeCfg {
    bind: String,
    ipc_allow_exec: bool,
    ipc_token: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct BrainSec {
    enabled: bool,
    max_tokens: u32,
    model_path: String,
    n_ctx: u32,
    temperature: f32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct VoiceSec {
    gender: String,
    piper_voice: String,
    python: String,
    record_secs: u64,
    tts_enabled: bool,
    vad_seconds: f64,
    whisper_model: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct GrowthSec {
    allow_python: bool,
    autonomous: bool,
    mem_mb_default: u64,
    timeout_ms_default: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LearnSec {
    reflect_at_boot: bool,
    reflect_threshold: u64,
}

// ---------------------------------------------------------------- config end

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EndpointCfg {
    name: String,
    base_url: String,
    model: String,
    kind: String,
    priority: u8,
}

fn endpoint_specs(cfg: &Config) -> Vec<EndpointSpec> {
    let mut specs = Vec::new();

    let model_path = Path::new(&cfg.brain.model_path);
    if cfg.brain.enabled && model_path.exists() {
        specs.push(EndpointSpec {
            name: "native".into(),
            base_url: "native://in-process".into(),
            model: cfg.brain.model_path.clone(),
            kind: "local".into(),
            priority: 1,
        });
    }

    for ep in &cfg.endpoints {
        if ep.name.is_empty() || ep.base_url.is_empty() {
            continue;
        }
        let kind = if ep.kind.is_empty() { "remote".to_string() } else { ep.kind.clone() };
        specs.push(EndpointSpec {
            name: ep.name.clone(),
            base_url: ep.base_url.clone(),
            model: ep.model.clone(),
            kind,
            priority: if ep.priority == 0 { 10 } else { ep.priority },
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

    // --- hardware detection ---
    // Probe host hardware to configure capabilities and features appropriately.
    let hardware = probe_hardware();
    let prefs = load_preferences();

    // Build configuration from hardware, then apply user preferences on top.
    let base_match = HardwareMatch::from_profile(&hardware, &prefs);
    let matched = apply_to_match(&base_match, &prefs);

    // Log the hardware/preference configuration for auditability.
    for note in &matched.notes {
        eprintln!("aiosd: config: {}", note);
    }
    eprintln!(
        "aiosd: hardware: {} cores, {} MiB RAM, arch={}",
        hardware.cores, hardware.ram_mib, hardware.arch
    );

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
    // keep matched alive for feature gating in later versions
    let _ = matched;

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

    // --- register tools on the bus (the model's syscall table) ---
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
                    bus2.register(AddonCallTool::new(a, bin, Arc::clone(&store2), Some(Arc::clone(&mem2))));
                    for actor in ["agent", "cli", "ipc"] {
                        bus2.grant(actor, Capability::Addon { name: format!("addon.{}", addon.name) });
                    }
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
                bus3.unregister(&format!("addon.{}", app.name));
            }
        }));
    }
    bus.register(growth_tool);

    // Hardware-matched model wins if it exists on disk; otherwise fall back
    // to the configured model_path.
    let rec = &matched.recommended_brain;
    let model_path = if !rec.is_empty() && root.join(rec).exists() {
        rec.clone()
    } else {
        if !rec.is_empty() {
            eprintln!("aiosd: recommended model '{}' not found, using configured path", rec);
        }
        cfg.brain.model_path.clone()
    };
    let bridge = NativeBridge::new(BrainCfg {
        enabled: cfg.brain.enabled,
        model_path,
        n_ctx: cfg.brain.n_ctx,
        max_tokens: cfg.brain.max_tokens,
        temperature: cfg.brain.temperature,
    });

    Ok(Os {
        audit,
        bus,
        growth_store,
        bridge,
        prefs,
        cfg,
        root,
        jail,
    })
}

fn workspace() -> PathBuf {
    // Standalone-OS boot: the OS root is wherever aiosd is launched from,
    // or AIOS_HOME when running as an installed init service.
    if let Ok(dir) = std::env::var("AIOS_HOME") {
        return PathBuf::from(dir);
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn default_allow() -> Vec<String> {
    vec![
        "ls".to_string(), "cat".to_string(), "head".to_string(), "tail".to_string(),
        "wc".to_string(), "sort".to_string(), "grep".to_string(), "echo".to_string(),
        "date".to_string(), "uptime".to_string(), "df".to_string(), "du".to_string(),
        "free".to_string(),
    ]
}

struct Os {
    audit: Arc<Audit>,
    bus: Arc<ToolBus>,
    growth_store: Arc<GrowthStore>,
    bridge: NativeBridge,
    prefs: UserPreferences,
    cfg: Config,
    root: PathBuf,
    jail: PathBuf,
}

fn load_config() -> Config {
    // Prefer on-disk config (etc/config.toml); fall back to built-in defaults.
    let path = workspace().join("etc/config.toml");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        return toml::from_str(&raw).unwrap_or_else(|e| {
            eprintln!("aiosd: bad config ({e}), using defaults");
            default_config()
        });
    }
    default_config()
}

/// Built-in defaults for standalone AIOS boot.
fn default_config() -> Config {
    Config {
        agent: AgentCfg {
            jail_root: String::new(),
            fs_max_read_bytes: 262144,
            exec_max_mem_mb: 1024,
            exec_max_output_bytes: 16384,
            exec_timeout_ms: 5000,
            max_steps: 8,
            probe_timeout_ms: 700,
            temperature: 0.2,
            model: "qwen2.5:7b".into(),
        },
        memory: MemoryCfg {
            embed_base_url: String::new(),
            embed_model: String::new(),
            enabled: false,
        },
        services: ServicesCfg {
            allow_self_approve: false,
            run_at_boot: true,
        },
        serve: ServeCfg {
            bind: "127.0.0.1:9810".into(),
            ipc_allow_exec: false,
            ipc_token: "t0st".into(),
        },
        brain: BrainSec {
            enabled: true,
            max_tokens: 500,
            model_path: "var/models/qwen2.5-1.5b-instruct-q4km.gguf".into(),
            n_ctx: 4096,
            temperature: 0.3,
        },
        voice: VoiceSec {
            gender: "girl".into(),
            piper_voice: String::new(),
            python: "var/voice-venv/bin/python".into(),
            record_secs: 5,
            tts_enabled: true,
            vad_seconds: 1.0,
            whisper_model: "base.en".into(),
        },
        growth: GrowthSec {
            allow_python: false,
            autonomous: true,
            mem_mb_default: 256,
            timeout_ms_default: 3000,
        },
        learning: LearnSec {
            reflect_at_boot: true,
            reflect_threshold: 100,
        },
        endpoints: Vec::new(),
        exec_allow: default_allow(),
    }
}

fn run_chat(os: &mut Os, prompt: &str, messages: &mut Vec<NativeItem>) -> Result<(), String> {
    if !os.cfg.brain.enabled {
        return Err("brain is disabled in config ([brain].enabled)".into());
    }
    let jail = os.jail.display().to_string();
    let report = run_turn_native(
        &mut os.bridge,
        &os.bus,
        "cli",
        &jail,
        os.cfg.agent.max_steps,
        messages,
        prompt,
    )
    .map_err(|e| e.to_string())?;
    for t in &report.trace {
        eprintln!("  [trace] {}", t);
    }
    println!("{}", report.answer);
    Ok(())
}

fn print_help() {
    eprintln!("usage:");
    eprintln!("  aiosd                      interactive chat session");
    eprintln!("  aiosd chat \"<prompt>\"      one-shot agent turn");
    eprintln!("  aiosd brain ask \"<p>\"      one-shot raw generation (no tools)");
    eprintln!("  aiosd brain status         show brain/model status");
    eprintln!("  aiosd update check         check remote for new updates (read-only)");
    eprintln!("  aiosd update apply         check + ask approval + build/install (with backup)");
}

fn main() {
    let mut os = boot().unwrap_or_else(|e| {
        eprintln!("aiosd boot failed: {}", e);
        std::process::exit(1);
    });

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();
    match args.as_slice() {
        [] => {}
        ["chat", prompt] => {
            let mut messages: Vec<NativeItem> = Vec::new();
            if let Err(e) = run_chat(&mut os, prompt, &mut messages) {
                eprintln!("aiosd: chat failed: {}", e);
                std::process::exit(1);
            }
            return;
        }
        ["brain", "ask", prompt] => {
            match os.bridge.ask(prompt) {
                Ok(out) => println!("{}", out),
                Err(e) => {
                    eprintln!("aiosd: brain ask failed: {}", e);
                    std::process::exit(1);
                }
            }
            return;
        }
        ["brain", "status"] => {
            println!("{}", os.bridge.status_json());
            return;
        }
        ["update", "check"] => {
            match update::check() {
                Ok(s) => update::print_status(&s),
                Err(e) => {
                    println!("{}", e);
                    std::process::exit(1);
                }
            }
            return;
        }
        ["update", "apply"] | ["update", "apply", "--yes"] => {
            let yes = args.len() == 3;
            // Boot is not required for updates; keep it lightweight.
            match update::apply(yes) {
                Ok(_) => {}
                Err(e) => {
                    eprintln!("aiosd: update failed: {}", e);
                    std::process::exit(1);
                }
            }
            return;
        }
        ["-h"] | ["--help"] | ["help"] => {
            print_help();
            return;
        }
        _ => {
            print_help();
            std::process::exit(1);
        }
    }

    // Interactive chat session (conversation history persists across turns)
    eprintln!("aiosd — AIOS supervisor started (interactive; `exit` to quit)");
    let mut messages: Vec<NativeItem> = Vec::new();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.unwrap_or_default();
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        if line == "exit" || line == "quit" {
            break;
        }
        if let Err(e) = run_chat(&mut os, &line, &mut messages) {
            eprintln!("aiosd: error: {}", e);
        }
    }
}