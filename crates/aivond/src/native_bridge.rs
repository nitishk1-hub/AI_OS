use std::sync::{Arc, Mutex};

use serde_json::Value;

use aivon_agent::{NativeBrain, NativeCall, NativeItem};
use aivon_brain::{Brain, ChatItem, GenParams, parse_output, ParsedCall};
use aivon_core::clip;

#[derive(Debug, Clone)]
pub struct BrainCfg {
    pub enabled: bool,
    pub model_path: String,
    pub n_ctx: u32,
    pub max_tokens: u32,
    pub temperature: f32,
}

/// Lazy, mutex-guarded in-process brain implementing the agent's
/// NativeBrain trait. First use loads the GGUF; afterwards inference is
/// in the same address space as the supervisor.
pub struct NativeBridge {
    cfg: BrainCfg,
    brain: Arc<Mutex<Option<Brain>>>,
}

impl NativeBridge {
    pub fn new(cfg: BrainCfg) -> NativeBridge {
        NativeBridge { cfg, brain: Arc::new(Mutex::new(None)) }
    }

    pub fn ensure(&self) -> Result<(), String> {
        let mut slot = self.brain.lock().map_err(|e| e.to_string())?;
        if slot.is_none() {
            let b = Brain::load(std::path::Path::new(&self.cfg.model_path), self.cfg.n_ctx)
                .map_err(|e| e.to_string())?;
            eprintln!("aivond: brain loaded — {} ({} ctx tokens, CPU)", b.model_name(), b.n_ctx());
            *slot = Some(b);
        }
        Ok(())
    }

    pub fn status_json(&self) -> Value {
        let loaded = self.brain.lock().map(|g| g.is_some()).unwrap_or(false);
        serde_json::json!({
            "enabled": self.cfg.enabled,
            "loaded": loaded,
            "model_path": self.cfg.model_path,
            "model": if loaded {
                serde_json::json!(self.brain.lock().ok().and_then(|g| g.as_ref().map(|b| b.model_name())))
            } else { Value::Null },
            "mode": "in-process (llama.cpp, no external runtime)",
        })
    }

    /// One-shot raw generation (for `aivond brain ask ...`).
    pub fn ask(&self, prompt: &str) -> Result<String, String> {
        self.ensure()?;
        let items = [ChatItem { role: "user".into(), content: prompt.to_string() }];
        let params = GenParams { max_tokens: self.cfg.max_tokens, temperature: self.cfg.temperature, top_k: 40 };
        let mut slot = self.brain.lock().map_err(|e| e.to_string())?;
        let brain = slot.as_mut().ok_or("brain not loaded")?;
        brain.generate(&items, &params).map_err(|e| e.to_string())
    }
}

impl NativeBrain for NativeBridge {
    fn generate(&mut self, messages: &[NativeItem]) -> Result<String, String> {
        self.ensure()?;
        let items: Vec<ChatItem> = messages.iter().map(|m| ChatItem { role: m.role.clone(), content: m.content.clone() }).collect();
        let params = GenParams {
            max_tokens: self.cfg.max_tokens,
            temperature: self.cfg.temperature,
            top_k: 40,
        };
        let mut slot = self.brain.lock().map_err(|e| e.to_string())?;
        let brain = slot.as_mut().ok_or("brain not loaded")?;
        brain.generate(&items, &params).map_err(|e| e.to_string())
    }

    fn parse_calls(&self, raw: &str) -> Vec<(Option<NativeCall>, String)> {
        parse_output(raw)
            .into_iter()
            .map(|p| match p {
                ParsedCall::Call { name, args } => (Some(NativeCall { name, args }), String::new()),
                ParsedCall::Say { text } => (None, text),
            })
            .collect()
    }

    fn tool_feedback(&self, call: &NativeCall, ok: bool, result: &Value) -> String {
        if ok {
            format!("[tool result for {}] ok=true {}", call.name, clip(result.to_string(), 900))
        } else {
            format!(
                "[tool result for {}] ok=false {} — fix your arguments and call again; only give up after two failed attempts.",
                call.name,
                clip(result.to_string(), 400)
            )
        }
    }
}
