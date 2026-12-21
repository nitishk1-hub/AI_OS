use serde_json::{json, Value};

use aivon_core::{clip, Invocation, ToolBus, ToolManifest};

use crate::client::{ChatMessage, LlmConfig};
use crate::error::AgentError;

pub struct TurnReport {
    pub answer: String,
    /// Human-readable trace of the plan-execute steps ("syscall log").
    pub trace: Vec<String>,
}

pub fn openai_tools(manifests: &[ToolManifest]) -> Vec<Value> {
    manifests
        .iter()
        .map(|m| {
            json!({
                "type": "function",
                "function": {
                    "name": m.name,
                    "description": m.description,
                    "parameters": m.input_schema,
                }
            })
        })
        .collect()
}

fn system_prompt(jail: &str) -> String {
    format!(
        "You are the supervising agent of AivonOS, a capability-scoped AI operating layer. \
         The tool bus is your syscall table; act through tools, never invent results. \
         The filesystem is jailed to '{jail}'. exec takes argv arrays only (no shell). \
         If a tool is denied, report the denial plainly rather than working around policy. \
         Plan minimally, then answer concisely."
    )
}

/// One intent -> bounded loop of model/tool rounds -> final answer.
/// `history` persists across turns (episodic memory lite).
pub fn run_turn(
    bus: &ToolBus,
    llm: &LlmConfig,
    actor: &str,
    max_steps: u32,
    history: &mut Vec<ChatMessage>,
    jail: &str,
    intent: &str,
) -> Result<TurnReport, AgentError> {
    let mut trace = Vec::new();
    let tools = openai_tools(&bus.manifests());

    if history.first().map(|m| m.role.as_str()) != Some("system") {
        history.insert(
            0,
            ChatMessage { role: "system".into(), content: Some(system_prompt(jail)), tool_calls: None, tool_call_id: None },
        );
    }
    history.push(ChatMessage {
        role: "user".into(),
        content: Some(intent.to_string()),
        tool_calls: None,
        tool_call_id: None,
    });

    for step in 0..max_steps {
        let msg = llm.complete(history, &tools)?;
        let calls = msg.tool_calls.clone().unwrap_or_default();
        history.push(msg.clone());
        if calls.is_empty() {
            let answer = msg.content.clone().unwrap_or_default();
            return Ok(TurnReport { answer, trace });
        }
        trace.push(format!("plan round {}: {} tool call(s)", step + 1, calls.len()));
        for c in calls {
            let args: Value = serde_json::from_str(&c.function.arguments).unwrap_or_else(|_| json!({}));
            trace.push(format!("-> {} {}", c.function.name, clip(args.to_string(), 200)));
            let r = bus.call(Invocation {
                actor: actor.to_string(),
                tool: c.function.name.clone(),
                args,
            });
            let brief = clip(r.result.to_string(), 1200);
            trace.push(format!("<- ok={} {}ms {}", r.ok, r.ms, clip(brief.clone(), 160)));
            history.push(ChatMessage {
                role: "tool".into(),
                content: Some(brief),
                tool_calls: None,
                tool_call_id: Some(c.id.clone()),
            });
        }
    }
    Err(AgentError::StepLimit(max_steps))
}
