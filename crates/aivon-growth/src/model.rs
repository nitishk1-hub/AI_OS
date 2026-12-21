use serde::{Deserialize, Serialize};
use serde_json::Value;

/// An add-on: a compiled Rust binary grown at runtime, callable as a tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Addon {
    pub name: String,
    pub description: String,
    /// JSON-Schema-ish hint shown to the model for the args object.
    pub input_hint: Value,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    #[serde(default = "default_mem")]
    pub mem_mb: u64,
    /// "rust" (rustc build) or "python" (interpreter script; gated by config)
    #[serde(default = "default_lang")]
    pub lang: String,
}

fn default_timeout() -> u64 {
    2_000
}
fn default_mem() -> u64 {
    256
}
fn default_lang() -> String {
    "rust".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddonState {
    Pending,
    Live,
    Quarantined,
}

impl Addon {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty()
            || !self
                .name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
            || self.name.len() > 32
        {
            return Err("name must be 1-32 chars of [a-z0-9_-]".into());
        }
        if self.description.len() < 10 {
            return Err("description must explain what this organ does (>=10 chars)".into());
        }
        if !matches!(self.lang.as_str(), "rust" | "python") {
            return Err("lang must be rust or python".into());
        }
        if self.timeout_ms == 0 || self.timeout_ms > 60_000 {
            return Err("timeout_ms must be 1..60000".into());
        }
        Ok(())
    }
}

/// The skeleton the proposing model is told to fill in. Std-only so the
/// build is fast, hermetic, and matches the "max Rust" policy.
pub const ADDON_SKELETON: &str = r#"// AivonOS add-on skeleton (std only). Protocol:
//   stdin : one JSON line of args, e.g. {"text":"hello"}
//   stdout: exactly one JSON line {"ok":true,"result":...}
//   args containing "__health" -> reply instantly, exit 0.
use std::io::Read;

/// Minimal flat-JSON string field reader (no crates allowed).
fn field(json: &str, key: &str) -> String {
    let pat = format!("\"{key}\":\"");
    match json.find(&pat) {
        Some(i) => {
            let mut out = String::new();
            let mut esc = false;
            for ch in json[i + pat.len()..].chars() {
                if esc { out.push(ch); esc = false; }
                else if ch == '\\' { esc = true; }
                else if ch == '"' { break; }
                else { out.push(ch); }
            }
            out
        }
        None => String::new(),
    }
}

fn main() {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).ok();
    if line.contains("__health") {
        println!("{{\"ok\":true,\"result\":\"alive\"}}");
        return;
    }
    let text = field(&line, "text");
    // ==== the organ's job lives here ====
    let words = text.split_whitespace().count();
    println!("{{\"ok\":true,\"result\":{{\"words\":{words},\"chars\":{}}}}}", text.chars().count());
}
"#;

pub const ADDON_GUIDE: &str = "Add-on contract:\n\
  1. A single Rust file, std-only (no crates). rustc -O compiles it in ~1s.\n\
  2. Runtime protocol: one JSON line arrives on stdin (the args), you print\n\
     exactly one JSON line to stdout: {\"ok\": bool, \"result\": any}.\n\
  3. If stdin contains \"__health\", respond immediately with any valid JSON.\n\
  4. You are stateless pure computation: no fs, no net, no exec, no env.\n\
     Data you need must arrive in the args (the model passes it).\n\
  5. If you need JSON parsing without crates, keep args FLAT and parse\n\
     manually, or echo fields back. Example shape: {\"text\": \"...\"}.\n\
  6. Stay tiny; you run under seccomp-style rlimits and a hard timeout.";
