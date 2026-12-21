//! Reflection: turning daily activity into lasting knowledge.
//!
//! Deterministic rules (no model required) mine the audit journal and
//! chat history for: repeated failures (lessons), repeated user
//! preferences (memory episodes), frequent tool pairings (candidate
//! services awaiting approval), and usage metrics. The learned material
//! flows back into every future turn through v2's auto-recall.

use std::path::Path;

use serde_json::{json, Value};

use aivon_memory::{Episode, Store as MemoryStore};

#[derive(Debug, Default)]
pub struct ReflectReport {
    pub scanned: usize,
    pub lessons: usize,
    pub preferences: usize,
    pub candidates: Vec<String>,
    pub tool_stats: Value,
}

fn cursor_path(root: &Path) -> std::path::PathBuf {
    root.join("var/.cache/reflect.cursor")
}

pub fn reflect(root: &Path, memory: &MemoryStore, journal: &Path, services: Option<&aivon_services::ServiceStore>) -> std::io::Result<ReflectReport> {
    let raw = std::fs::read_to_string(journal).unwrap_or_default();
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    let since = std::fs::read_to_string(cursor_path(root)).ok().and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(0);
    let fresh = &lines[since.min(lines.len())..];

    let mut rep = ReflectReport::default();
    let mut fail_counts: std::collections::BTreeMap<(String, String), usize> = Default::default();
    let mut tool_counts: std::collections::BTreeMap<String, usize> = Default::default();
    let mut prev: Option<(String, Value, String)> = None; // tool,args,actor
    let mut pair_counts: std::collections::BTreeMap<(String, String), (Value, Value)> = Default::default();

    let known: Vec<String> = memory.all().into_iter().map(|e| e.text).collect();
    let remember = |kind: &str, text: String, rep: &mut ReflectReport| {
        if !known.iter().any(|k| k == &text) {
            let _ = memory.append(Episode::new(kind, &text));
            match kind {
                "lesson" => rep.lessons += 1,
                "preference" => rep.preferences += 1,
                _ => {}
            }
        }
    };

    for line in fresh {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        rep.scanned += 1;
        let tool = entry.get("tool").and_then(Value::as_str).unwrap_or("?").to_string();
        let ok = entry.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let actor = entry.get("actor").and_then(Value::as_str).unwrap_or("?").to_string();
        *tool_counts.entry(tool.clone()).or_default() += 1;

        if !ok && actor == "agent" {
            let detail = entry.get("detail").and_then(Value::as_str).unwrap_or("").to_string();
            let key = (tool.clone(), aivon_core::clip(detail, 60));
            *fail_counts.entry(key).or_default() += 1;
        }
        // frequent successful pairs -> automation candidates
        if ok && tool != "memory" && tool != "svc" {
            if let Some((pt, pargs, pactor)) = prev.take() {
                if pactor == actor && pt != tool {
                    let args = entry.get("args").cloned().unwrap_or(json!({}));
                    pair_counts.insert((pt.clone(), tool.clone()), (pargs, args));
                }
            }
            prev = Some((tool.clone(), entry.get("args").cloned().unwrap_or(json!({})), actor.clone()));
        } else {
            prev = None;
        }

        // preference capture from chat-side notes
        if ok && tool == "memory" {
            if let Some(t) = entry.get("args").and_then(|a| a.get("text")).and_then(Value::as_str) {
                let low = t.to_lowercase();
                if low.starts_with("i prefer") || low.starts_with("remember that") || low.starts_with("my name is") || low.starts_with("always ") || low.starts_with("never ") {
                    remember("preference", format!("User preference observed: {t}"), &mut rep);
                }
            }
        }
    }

    for ((tool, detail), n) in &fail_counts {
        if *n >= 3 {
            remember("lesson", format!("lesson: '{tool}' failed {n}x recently — last error: {detail}. Check grants/config before retrying blind."), &mut rep);
        }
    }
    let mut stats = serde_json::Map::new();
    for (t, n) in tool_counts {
        stats.insert(t, json!(n));
    }
    rep.tool_stats = Value::Object(stats);

    // candidate services: pairs seen in this window (>= 1 occurrence is
    // enough to PROPOSE; approval is still the human gate)
    for ((a, b), (aargs, bargs)) in pair_counts {
        if (a == "fs" && b == "memory") || (a == "memory" && b == "fs") {
            continue; // boot-note already covers this shape
        }
        rep.candidates.push(format!("{a} then {b}"));
        if let Some(store) = services {
            let name: String = format!("learn-{}-{}", a.replace('.', "-"), b.replace('.', "-")).chars().take(32).collect();
            let svc = aivon_services::Service {
                name: name.clone(),
                description: format!("learned pattern: {a} followed by {b} (proposed by reflection)"),
                allowed_tools: vec![a.clone(), b.clone()],
                steps: vec![
                    aivon_services::Step { tool: a, args: aargs },
                    aivon_services::Step { tool: b, args: bargs },
                ],
            };
            // validate() inside install may reject (e.g. unknown tools) — that is fine
            if store.install(&svc).is_ok() {
                rep.candidates.push(format!("{name} -> proposed as pending service"));
            }
        }
    }

    std::fs::create_dir_all(root.join("var/.cache")).ok();
    let _ = std::fs::write(cursor_path(root), lines.len().to_string());
    Ok(rep)
}
