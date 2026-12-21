//! Offline planner: a deterministic intent router that exercises the
//! exact same bus + policy + audit path as the LLM loop. This is what
//! lets the OS boot, demo, and self-test with no model reachable —
//! and it doubles as the behavior reference for model-driven planning.

use serde_json::{json, Value};

use aivon_core::{clip, Invocation, ToolBus};

use crate::runner::TurnReport;

/// Strip an ASCII-insensitive prefix (e.g. "run "), returning the
/// original-case remainder.
fn strip_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

pub fn offline(bus: &ToolBus, actor: &str, intent: &str) -> TurnReport {
    let t = intent.trim();
    let mut trace = Vec::new();

    if t.is_empty() {
        return TurnReport {
            answer: "offline planner: try  status | list [path] | read <path> | write <text> to <path> | run <argv...> | help".into(),
            trace,
        };
    }

    if t.eq_ignore_ascii_case("help") || t.eq_ignore_ascii_case("tools") {
        let lines: Vec<String> = bus
            .manifests()
            .into_iter()
            .map(|m| format!("{} — {}", m.name, clip(m.description.clone(), 100)))
            .collect();
        return TurnReport { answer: lines.join("\n"), trace };
    }

    let (tool, args): (&str, Value) = if t.eq_ignore_ascii_case("status") || t.eq_ignore_ascii_case("info") {
        ("sys.info", json!({}))
    } else if let Some(after) = strip_ci(t, "list").or_else(|| strip_ci(t, "ls")) {
        let path = after.split_whitespace().collect::<Vec<_>>().join("/");
        ("fs", json!({"op": "list", "path": if path.is_empty() { ".".to_string() } else { path }}))
    } else if let Some(after) = strip_ci(t, "read ").or_else(|| strip_ci(t, "cat ")) {
        let path = after.split_whitespace().next().unwrap_or(".").to_string();
        ("fs", json!({"op": "read", "path": path}))
    } else if let Some(after) = strip_ci(t, "write ") {
        match after.rfind(" to ") {
            Some(i) => (
                "fs",
                json!({
                    "op": "write",
                    "path": after[i + 4..].trim(),
                    "content": after[..i].trim(),
                }),
            ),
            None => {
                return TurnReport { answer: "usage: write <content> to <path>".into(), trace };
            }
        }
    } else if let Some(after) = strip_ci(t, "run ").or_else(|| strip_ci(t, "exec ")) {
        let argv: Vec<String> = after.split_whitespace().map(str::to_string).collect();
        if argv.is_empty() {
            return TurnReport { answer: "usage: run <program> [args...]  (allowlisted programs only)".into(), trace };
        }
        ("exec", json!({"argv": argv}))
    } else {
        return TurnReport {
            answer: format!(
                "offline planner cannot parse '{t}'.\nTry: status | list [path] | read <path> | write <text> to <path> | run <argv...> | help\n(For free-form intent, point agent.base_url at a local model in etc/config.toml.)"
            ),
            trace,
        };
    };

    trace.push(format!("-> {tool} {args}"));
    let r = bus.call(Invocation { actor: actor.to_string(), tool: tool.to_string(), args });
    let brief = clip(r.result.to_string(), 1500);
    trace.push(format!("<- ok={} {}ms", r.ok, r.ms));
    TurnReport { answer: brief, trace }
}
