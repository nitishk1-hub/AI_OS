//! aiosd — the AIOS supervisor (init-style).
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

use aios_agent::client::LlmConfig;
use aios_agent::planner;
use aios_agent::runner::{run_turn, TurnReport};
use aios_agent::scheduler::{EndpointSpec, InferTool, Scheduler};
use aios_agent::ChatMessage;
use aios_core::{clip, Audit, Capability, Invocation, Policy, ToolBus};
use aios_host_linux::{ExecTool, FsTool, SysInfoTool};
use aios_memory::{Embedder, MemoryTool, Store};
use aios_services::{grant_for, run_service, Service, ServiceStore, SvcTool};

// ---------------------------------------------------------------- config

#[derive(Debug, Deserialize)]
#[serde(default)]
struct Config {
    agent: AgentCfg,
    memory: MemoryCfg,
    services: ServicesCfg,
    serve: ServeCfg,
    #[serde(default)]
    endpoints: Vec<EndpointCfg>,
    #[serde(default = "default_allow")]
    exec_allow: Vec<String>,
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
    fn default() -> Self { ServeCfg { bind: "127.0.0.1:9810".into(), ipc_token: String::new(), ipc_allow_exec: false } }
}
impl Default for Config {
    fn default() -> Self {
        Config {
            agent: AgentCfg::default(),
            memory: MemoryCfg::default(),
            services: ServicesCfg::default(),
            serve: ServeCfg::default(),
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
    std::env::current_dir().expect("no cwd")
}

fn load_config() -> Config {
    let path = workspace().join("etc/config.toml");
    match std::fs::read_to_string(&path) {
        Ok(raw) => toml::from_str(&raw).unwrap_or_else(|e| {
            eprintln!("aiosd: bad config ({e}), using defaults");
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
    let mut bus = ToolBus::new(policy, Arc::clone(&audit));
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
        bus.register(Arc::new(MemoryTool::new(store, embedder)));
    }
    bus.register(Arc::new(SvcTool::new(Arc::clone(&svc_store))));
    bus.register(Arc::new(InferTool::new(Arc::clone(&sched))));

    let os = Os { cfg, bus: Arc::new(bus), jail: jail_canon, sched, svc_store, audit, exec_tier };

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
            eprintln!("aiosd: boot services — {}", notes.join("; "));
        }
    }

    Ok(os)
}

// ---------------------------------------------------------------- intent routing

fn llm_for(ep: &aios_agent::scheduler::Endpoint) -> LlmConfig {
    LlmConfig {
        base_url: ep.spec.base_url.clone(),
        model: ep.spec.model.clone(),
        api_key: std::env::var("AIOS_API_KEY").ok().filter(|s| !s.is_empty()),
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
        let lcfg = llm_for(&ep);
        let mark = history.len();
        match run_turn(&os.bus, &lcfg, "agent", os.cfg.agent.max_steps, history, &os.jail.display().to_string(), &eff_intent) {
            Ok(rep) => return rep,
            Err(e) => {
                history.truncate(mark); // discard partial convo from the failed endpoint
                eprintln!("aiosd: endpoint '{}' failed ({e})", ep.spec.name);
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
    format!(
        "aiosd: jail={} sandbox={} inference={}",
        os.jail.display(),
        os.exec_tier,
        mode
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
        println!("aiosd: {cfg_path:?} already exists, left untouched");
        return Ok(());
    }
    std::fs::write(
        &cfg_path,
        r#"# AIOS supervisor configuration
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
jail_root = ""           # empty => the whole AIOS workspace dir
fs_max_read_bytes = 262144
exec_timeout_ms = 5000
exec_max_output_bytes = 16384
exec_max_mem_mb = 1024

[memory]
enabled = true
embed_base_url = ""      # OpenAI-compatible /embeddings endpoint (optional)
embed_model = ""

# Inference endpoints: local-first, then priority. `aiosd tools` / the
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

[serve]
bind = "127.0.0.1:9810"
ipc_token = ""           # set a secret to enable the IPC endpoint at all
ipc_allow_exec = false
"#,
    )
    .map_err(|e| e.to_string())?;
    println!("aiosd: wrote {cfg_path:?}, created var/ and notes/");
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

fn save_history(history: &[ChatMessage]) {
    let text_only: Vec<&ChatMessage> = history
        .iter()
        .filter(|m| m.role == "user" || (m.role == "assistant" && m.tool_calls.is_none() && m.content.is_some()))
        .collect();
    let tail = &text_only[text_only.len().saturating_sub(16)..];
    let _ = std::fs::write(history_path(), serde_json::to_vec_pretty(tail).unwrap_or_default());
}

fn cmd_chat(os: &Os, intent: &str) {
    println!("{}", boot_banner(os));
    let mut history = load_history();
    let rep = run_intent(os, &mut history, intent);
    print_report(rep);
    save_history(&history);
}

fn cmd_repl(os: &Os) -> Result<(), String> {
    println!("{}", boot_banner(os));
    let mut history = load_history();
    println!("aiosd repl. intent, 'audit [n]', or 'exit'.");
    let stdin = std::io::stdin();
    loop {
        print!("aios> ");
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
                save_history(&history);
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
            let n = os.svc_store.approve(name).map_err(|e| format!("aiosd: {e}"))?;
            if let Some((svc, true)) = os.svc_store.load_live(name) {
                grant_service(os, &svc);
                println!("aiosd: approved '{name}' (live, {n} history entr{}; capabilities granted — runnable now and at boot)", if n == 1 { "y" } else { "ies" });
            } else {
                println!("aiosd: approved '{name}' (live, {n} history entr{})", if n == 1 { "y" } else { "ies" });
            }
            Ok(())
        }
        ("rollback", Some(name)) => {
            let n = os.svc_store.rollback(name).map_err(|e| format!("aiosd: {e}"))?;
            println!("aiosd: rolled back '{name}' to previous live version ({n} history entries)");
            Ok(())
        }
        ("run", Some(name)) => {
            let (svc, verified) = os.svc_store.load_live(name).ok_or_else(|| format!("aiosd: '{name}' is not live"))?;
            if !verified {
                return Err("aiosd: refusing to run service with failed signature".into());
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
        (other, _) => Err(format!("usage: aiosd services <list|approve NAME|rollback NAME|run NAME> (got '{other}')")),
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
    println!("=== AIOS boot self-check ===  {}", boot_banner(os));
    println!();
    for intent in [
        "status",
        "list",
        "write hello from aiosd to notes/boot.log",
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
        args: json!({"op": "remember", "kind": "demo", "text": format!("AIOS self-check ran; sandbox tier {}", os.exec_tier)}),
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
        return Err("aiosd: serve disabled — set [serve] ipc_token in etc/config.toml first".into());
    }
    let listener = std::net::TcpListener::bind(&os.cfg.serve.bind).map_err(|e| e.to_string())?;
    eprintln!("aiosd: tool bus listening on {} (actor 'ipc': read-only grants, token-gated)", os.cfg.serve.bind);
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
            eprintln!("aiosd: ipc client {peer} disconnected");
        });
    }
    Ok(())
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
            eprintln!("aiosd: boot failed: {e}");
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
        "approve" if !rest.is_empty() => cmd_services(&os, Some("approve"), rest.first().map(String::as_str)),
        "rollback" if !rest.is_empty() => cmd_services(&os, Some("rollback"), rest.first().map(String::as_str)),
        "serve" => cmd_serve(&os),
        other => {
            println!(
                "aiosd — AIOS supervisor\n\
                 \n\
                 usage:\n\
                 \x20 aiosd init                    write etc/config.toml + dirs\n\
                 \x20 aiosd chat \"<intent>\"         one intent through the supervisor\n\
                 \x20 aiosd repl                    interactive loop\n\
                 \x20 aiosd demo                    boot self-check (v1-v4)\n\
                 \x20 aiosd tools                   syscall table\n\
                 \x20 aiosd call <tool> [json]      direct bus call (actor 'cli')\n\
                 \x20 aiosd audit [n]               tail audit log\n\
                 \x20 aiosd services [list|approve NAME|rollback NAME|run NAME]\n\
                 \x20 aiosd serve                   TCP tool bus (actor 'ipc')\n\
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
