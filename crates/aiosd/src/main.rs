//! aiosd — the AIOS supervisor.
//!
//! Subcommands:
//!   aiosd init               write etc/config.toml + create var/, notes/
//!   aiosd chat "<intent>"    run one intent through the supervisor loop
//!   aiosd repl               interactive prompt loop
//!   aiosd demo               scripted self-check (no model needed)
//!   aiosd tools              list the syscall table (tool manifests)
//!   aiosd audit [n]          tail the audit log
//!   aiosd serve              expose the tool bus over TCP (JSON lines)

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

use aios_agent::{client::LlmConfig, offline, runner::run_turn, ChatMessage};
use aios_core::{Audit, Capability, Invocation, Policy, ToolBus};
use aios_host_linux::{ExecTool, FsTool, SysInfoTool};

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(default)]
struct Config {
    agent: AgentCfg,
    serve: ServeCfg,
    exec_allow: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct AgentCfg {
    /// Base URL of any OpenAI-compatible endpoint. Empty => offline planner.
    base_url: String,
    model: String,
    temperature: f32,
    max_steps: u32,
    /// Directory the filesystem tool is jailed to. Empty => workspace root.
    jail_root: String,
    fs_max_read_bytes: u64,
    exec_timeout_ms: u64,
    exec_max_output_bytes: u64,
    exec_max_mem_mb: u64,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct ServeCfg {
    bind: String,
    /// Capability token required from TCP clients. "" => ipc denied entirely.
    ipc_token: String,
    ipc_allow_exec: bool,
}

impl Default for AgentCfg {
    fn default() -> Self {
        AgentCfg {
            base_url: String::new(),
            model: "qwen2.5:7b".into(),
            temperature: 0.2,
            max_steps: 8,
            jail_root: String::new(),
            fs_max_read_bytes: 262_144,
            exec_timeout_ms: 5_000,
            exec_max_output_bytes: 16_384,
            exec_max_mem_mb: 1_024,
        }
    }
}

impl Default for ServeCfg {
    fn default() -> Self {
        ServeCfg { bind: "127.0.0.1:9810".into(), ipc_token: String::new(), ipc_allow_exec: false }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            agent: AgentCfg::default(),
            serve: ServeCfg::default(),
            exec_allow: default_allow(),
        }
    }
}

fn default_allow() -> Vec<String> {
    ["ls", "cat", "head", "tail", "wc", "sort", "grep", "find", "echo", "date", "uptime", "df", "du", "free"]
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

fn build_bus(cfg: &Config, audit: Arc<Audit>) -> Result<ToolBus, String> {
    let jail = if cfg.agent.jail_root.is_empty() {
        workspace()
    } else {
        workspace().join(&cfg.agent.jail_root)
    };

    let fs = FsTool::new(&jail, cfg.agent.fs_max_read_bytes).map_err(|e| e.to_string())?;
    let jail_canon = fs.canonical_root().display().to_string();

    // --- grants -----------------------------------------------------
    // "agent": the supervisor itself — full jail RW + allowlisted exec.
    // "ipc"  : remote callers via `aiosd serve` — read-only unless the
    //          admin opts exec in, and it needs the token anyway.
    let mut policy = Policy::default();
    policy.allow(
        "agent",
        Capability::Fs { root: jail_canon.clone(), read: true, write: true },
    );
    policy.allow(
        "agent",
        Capability::Exec {
            allow: cfg.exec_allow.clone(),
            timeout_ms: cfg.agent.exec_timeout_ms,
            max_output_bytes: cfg.agent.exec_max_output_bytes,
        },
    );
    policy.allow("agent", Capability::SysInfo);
    policy.allow("ipc", Capability::Fs { root: jail_canon, read: true, write: false });
    policy.allow("ipc", Capability::SysInfo);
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

    let mut bus = ToolBus::new(policy, audit);
    let exec = ExecTool::new(
        cfg.exec_allow.clone(),
        cfg.agent.exec_timeout_ms,
        cfg.agent.exec_max_output_bytes,
        cfg.agent.exec_max_mem_mb,
        jail.canonicalize().map_err(|e| e.to_string())?,
    );
    bus.register(Arc::new(fs));
    bus.register(Arc::new(exec));
    bus.register(Arc::new(SysInfoTool));
    Ok(bus)
}

fn llm(cfg: &Config) -> Option<LlmConfig> {
    if cfg.agent.base_url.trim().is_empty() {
        return None;
    }
    Some(LlmConfig {
        base_url: cfg.agent.base_url.clone(),
        model: cfg.agent.model.clone(),
        api_key: std::env::var("AIOS_API_KEY").ok().filter(|s| !s.is_empty()),
        temperature: cfg.agent.temperature,
    })
}

fn jail_of(cfg: &Config) -> PathBuf {
    if cfg.agent.jail_root.is_empty() {
        workspace()
    } else {
        workspace().join(&cfg.agent.jail_root)
    }
}

fn print_report(rep: aios_agent::runner::TurnReport) {
    for line in &rep.trace {
        println!("  {line}");
    }
    println!("\n{}", rep.answer.trim());
}

fn run_intent(cfg: &Config, bus: &ToolBus, history: &mut Vec<ChatMessage>, intent: &str) {
    match llm(cfg) {
        Some(lcfg) => match run_turn(
            bus,
            &lcfg,
            "agent",
            cfg.agent.max_steps,
            history,
            &jail_of(cfg).display().to_string(),
            intent,
        ) {
            Ok(rep) => print_report(rep),
            Err(e) => {
                eprintln!("aiosd: llm turn failed ({e}); falling back to offline planner");
                print_report(offline(bus, "agent", intent));
            }
        },
        None => print_report(offline(bus, "agent", intent)),
    }
}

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
[agent]
# Any OpenAI-compatible endpoint (llama.cpp server, Ollama, LM Studio...).
# Leave base_url empty to run with the built-in offline planner.
base_url = ""            # e.g. "http://127.0.0.1:11434/v1"
model = "qwen2.5:7b"
temperature = 0.2
max_steps = 8
jail_root = ""           # empty => the whole AIOS workspace dir
fs_max_read_bytes = 262144
exec_timeout_ms = 5000
exec_max_output_bytes = 16384
exec_max_mem_mb = 1024

[serve]
bind = "127.0.0.1:9810"
ipc_token = ""           # set a secret to enable the IPC endpoint at all
ipc_allow_exec = false   # ipc actors are read-only by default

exec_allow = ["ls", "cat", "head", "tail", "wc", "sort", "grep", "find",
              "echo", "date", "uptime", "df", "du", "free"]
"#,
    )
    .map_err(|e| e.to_string())?;
    println!("aiosd: wrote {cfg_path:?}, created var/ and notes/");
    Ok(())
}

fn cmd_tools(cfg: &Config) -> Result<(), String> {
    let bus = build_bus(cfg, demo_audit(cfg)?)?;
    for m in bus.manifests() {
        println!("{}\n  {}\n  schema: {}", m.name, m.description, m.input_schema);
    }
    Ok(())
}

fn demo_audit(_cfg: &Config) -> Result<Arc<Audit>, String> {
    Audit::open(workspace().join("var/audit.jsonl")).map(Arc::new).map_err(|e| e.to_string())
}

fn cmd_chat(cfg: &Config, intent: &str) -> Result<(), String> {
    let bus = build_bus(cfg, demo_audit(cfg)?)?;
    let mut history = Vec::new();
    run_intent(cfg, &bus, &mut history, intent);
    Ok(())
}

fn cmd_repl(cfg: &Config) -> Result<(), String> {
    let bus = build_bus(cfg, demo_audit(cfg)?)?;
    let mode = if llm(cfg).is_some() { "model loop" } else { "offline planner" };
    println!("aiosd repl ({mode}). type an intent, or 'exit'.");
    let stdin = std::io::stdin();
    let mut history = Vec::new();
    loop {
        print!("aios> ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let t = line.trim();
        if t.eq_ignore_ascii_case("exit") || t.eq_ignore_ascii_case("quit") {
            break;
        }
        if !t.is_empty() {
            run_intent(cfg, &bus, &mut history, t);
        }
    }
    Ok(())
}

fn cmd_demo(cfg: &Config) -> Result<(), String> {
    let bus = build_bus(cfg, demo_audit(cfg)?)?;
    println!("=== AIOS boot self-check ===\n");
    for intent in [
        "status",
        "list",
        "write hello from aiosd to notes/boot.log",
        "read notes/boot.log",
        "run ls",
        "write x to ../../etc/passwd",
        "run sh -c id",
    ] {
        println!("intent: {intent}");
        print_report(offline(&bus, "agent", intent));
        println!();
    }
    println!("(last two intents are policy probes: both must be denied)");
    Ok(())
}

fn cmd_audit(cfg: &Config, n: usize) -> Result<(), String> {
    let _ = cfg;
    let audit = Audit::open(workspace().join("var/audit.jsonl")).map_err(|e| e.to_string())?;
    let lines = audit.tail(n);
    if lines.is_empty() {
        println!("audit log empty");
    }
    for l in lines {
        println!("{l}");
    }
    Ok(())
}

/// TCP tool bus: newline-delimited JSON in, JSON out. This is the seed of
/// the real OS syscall interface — remote actors get the "ipc" grant set.
fn cmd_serve(cfg: &Config) -> Result<(), String> {
    if cfg.serve.ipc_token.is_empty() {
        return Err(
            "aiosd: serve disabled — set [serve] ipc_token in etc/config.toml first".into(),
        );
    }
    let listener = std::net::TcpListener::bind(&cfg.serve.bind).map_err(|e| e.to_string())?;
    eprintln!("aiosd: tool bus listening on {}", cfg.serve.bind);
    let bus = Arc::new(build_bus(cfg, demo_audit(cfg)?)?);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let bus = Arc::clone(&bus);
        let token = cfg.serve.ipc_token.clone();
        std::thread::spawn(move || {
            let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_else(|_| "?".into());
            let Ok(reader_stream) = stream.try_clone() else { return };
            let reader = std::io::BufReader::new(reader_stream);
            let mut writer = stream;
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let resp = match serde_json::from_str::<serde_json::Value>(&line) {
                    Ok(req) => {
                        if req.get("token").and_then(|t| t.as_str()) != Some(token.as_str()) {
                            serde_json::json!({"ok": false, "error": "bad token"})
                        } else {
                            let tool = req.get("tool").and_then(|t| t.as_str()).unwrap_or("").to_string();
                            let args = req.get("args").cloned().unwrap_or(serde_json::json!({}));
                            let r = bus.call(Invocation { actor: "ipc".into(), tool, args });
                            serde_json::json!({"ok": r.ok, "ms": r.ms, "result": r.result})
                        }
                    }
                    Err(e) => serde_json::json!({"ok": false, "error": format!("bad json: {e}")}),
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

fn main() {
    let cfg = load_config();
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| "help".into());
    let rest: Vec<String> = args.collect();
    let r: Result<(), String> = match cmd.as_str() {
        "init" => cmd_init(),
        "tools" => cmd_tools(&cfg),
        "chat" => cmd_chat(&cfg, &rest.join(" ")),
        "repl" => cmd_repl(&cfg),
        "demo" => cmd_demo(&cfg),
        "audit" => cmd_audit(&cfg, rest.first().and_then(|s| s.parse().ok()).unwrap_or(20)),
        "serve" => cmd_serve(&cfg),
        other => {
            println!(
                "aiosd — AIOS supervisor\n\
                 \n\
                 usage:\n\
                 \x20 aiosd init               write etc/config.toml and create dirs\n\
                 \x20 aiosd chat \"<intent>\"    run one intent through the supervisor\n\
                 \x20 aiosd repl               interactive prompt loop\n\
                 \x20 aiosd demo               boot self-check (no model needed)\n\
                 \x20 aiosd tools              list the syscall table\n\
                 \x20 aiosd audit [n]          tail the audit log\n\
                 \x20 aiosd serve              expose the tool bus over TCP\n\
                 \n\
                 (unknown command: {other})"
            );
            Ok(())
        }
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
