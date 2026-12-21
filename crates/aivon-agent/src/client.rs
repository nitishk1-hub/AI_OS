use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use aivon_core::clip;

use crate::error::AgentError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// JSON-encoded arguments string (OpenAI convention).
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// Any OpenAI-compatible endpoint: llama.cpp server, Ollama, LM Studio,
/// or a remote API. Local-first by configuration, not by code.
#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub base_url: String, // e.g. http://127.0.0.1:11434/v1
    pub model: String,
    pub api_key: Option<String>,
    pub temperature: f32,
}

impl LlmConfig {
    pub fn complete(&self, messages: &[ChatMessage], tools: &[Value]) -> Result<ChatMessage, AgentError> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "temperature": self.temperature,
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            body["tool_choice"] = json!("auto");
        }
        let mut req = ureq::post(&url).timeout(Duration::from_secs(180));
        if let Some(k) = &self.api_key {
            req = req.set("Authorization", &format!("Bearer {k}"));
        }
        let resp = match req.send_json(body) {
            Ok(r) => r,
            Err(ureq::Error::Status(code, resp)) => {
                let resp_body = clip(resp.into_string().unwrap_or_default(), 400);
                return Err(AgentError::Api { code, body: resp_body });
            }
            Err(e) => return Err(AgentError::Transport(e.to_string())),
        };
        let v: Value = resp
            .into_json()
            .map_err(|e| AgentError::BadResponse(e.to_string()))?;
        let msg = v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .cloned()
            .ok_or_else(|| AgentError::BadResponse(clip(v.to_string(), 400)))?;
        serde_json::from_value(msg).map_err(|e| AgentError::BadResponse(e.to_string()))
    }
}
