//! Native supervisor loop: the SAME plan-execute loop as run_turn, but
//! driven by an in-process brain instead of an HTTP endpoint. The brain
//! is injected as a trait so this crate stays free of inference deps.

use serde_json::Value;

use aivon_core::{clip, Invocation, ToolBus, ToolManifest};

use crate::error::AgentError;
use crate::runner::TurnReport;

pub struct NativeItem {
    pub role: String,
    pub content: String,
}

pub struct NativeCall {
    pub name: String,
    pub args: Value,
}

pub trait NativeBrain {
    fn generate(&mut self, messages: &[NativeItem]) -> Result<String, String>;
    /// Extract tool calls (and prose) from one generation.
    fn parse_calls(&self, raw: &str) -> Vec<(Option<NativeCall>, String)>;
    /// How a tool result is phrased back to this model family.
    fn tool_feedback(&self, call: &NativeCall, ok: bool, result: &Value) -> String;
}

/// System prompt teaching the tool protocol, derived from the live
/// syscall table — the model always sees what the bus actually allows.
pub fn native_system_prompt(jail: &str, manifests: &[ToolManifest]) -> String {
    let mut s = format!(
        "You are aivond, the mind of AivonOS, an agent-first operating layer. \
         The tool bus is your syscall table; act ONLY through tools, never invent results. \
         The filesystem is jailed to '{jail}'. \
         IMPORTANT: fs/exec paths MUST be jail-relative (e.g. 'crates', 'notes/todo.md'), \
         never start with '/', never use '..'. \
         To act, emit one fenced block per response:\n\
         ```tool\n{{\"tool\": \"<name>\", \"args\": {{...}}}}\n```\n\
         Or several at once: {{\"tools\": [{{\"tool\": ..., \"args\": ...}}, ...]}}\n\
         If a tool returns an error, READ it, fix your arguments, and try again \
         before giving up. When you have the answer, reply in plain text (no block).\n\n\
         # Tools\n"
    );
    for m in manifests {
        s.push_str(&format!(
            "- {} args:{}\n  {}\n",
            m.name,
            m.input_schema,
            clip(m.description.clone(), 220)
        ));
    }
    s
}

pub fn run_turn_native(
    brain: &mut dyn NativeBrain,
    bus: &ToolBus,
    actor: &str,
    jail: &str,
    max_steps: u32,
    messages: &mut Vec<NativeItem>,
    intent: &str,
) -> Result<TurnReport, AgentError> {
    if messages.is_empty() || messages[0].role != "system" {
        messages.insert(
            0,
            NativeItem { role: "system".into(), content: native_system_prompt(jail, &bus.manifests()) },
        );
    }
    messages.push(NativeItem { role: "user".into(), content: intent.to_string() });

    let mut trace = Vec::new();
    let mut last_prose = String::new();
    let mut nudged = false;

    for step in 0..max_steps {
        let raw = brain.generate(messages).map_err(AgentError::Brain)?;
        let parsed = brain.parse_calls(&raw);
        let prose: String = parsed
            .iter()
            .filter(|(c, _)| c.is_none())
            .map(|(_, t)| t.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let calls: Vec<&NativeCall> = parsed.iter().filter_map(|(c, _)| c.as_ref()).collect();

        if calls.is_empty() {
            // Nudge: small models often chat instead of acting. If this turn
            // looks like a task and we haven't nudged yet, prompt once to act.
            let tasky = [
                "find", "list", "show", "read", "write", "check", "many", "what", "where",
                "which", "run", "count", "open", "search", "file", "folder", "log", "how",
            ]
            .iter()
            .any(|k| intent.to_lowercase().contains(k));
            if !nudged && tasky && step == 0 {
                nudged = true;
                trace.push("nudged: first reply had no tool call — prompting to act".to_string());
                messages.push(NativeItem { role: "assistant".into(), content: raw.clone() });
                messages.push(NativeItem {
                    role: "user".into(),
                    content: "[system note] You answered without calling any tool. If this needs real system information or an action, emit the ```tool block NOW. Only reply in plain text if genuinely no tool applies.".into(),
                });
                continue;
            }
            let answer = if prose.is_empty() { last_prose } else { prose };
            messages.push(NativeItem { role: "assistant".into(), content: answer.clone() });
            return Ok(TurnReport { answer, trace });
        }

        trace.push(format!("plan round {}: {} call(s)", step + 1, calls.len()));
        messages.push(NativeItem { role: "assistant".into(), content: raw.clone() });
        last_prose = prose;

        let mut feedback = Vec::new();
        for c in calls {
            trace.push(format!("-> {} {}", c.name, clip(c.args.to_string(), 160)));
            let r = bus.call(Invocation { actor: actor.into(), tool: c.name.clone(), args: c.args.clone() });
            trace.push(format!("<- ok={} {}ms {}", r.ok, r.ms, clip(r.result.to_string(), 120)));
            feedback.push(brain.tool_feedback(c, r.ok, &r.result));
        }
        messages.push(NativeItem { role: "user".into(), content: feedback.join("\n") });
    }
    Err(AgentError::StepLimit(max_steps))
}
