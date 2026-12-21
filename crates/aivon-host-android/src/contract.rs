//! The bridge contract between the Rust OS core and the Android side.
//!
//! Deliberately identical in shape to desktop `aivond serve` JSON-lines:
//! one protocol, two hosts. The Kotlin supervisor answers `device`,
//! `appctl` and `media` tool calls over this; the pure crates (bus,
//! policy, agent, brain, growth) run unmodified inside it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeMsg {
    pub id: u64,
    /// "call" from core -> platform, "result" back.
    pub dir: String,
    pub tool: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl BridgeMsg {
    pub fn call(id: u64, tool: &str, args: Value) -> BridgeMsg {
        BridgeMsg { id, dir: "call".into(), tool: tool.to_string(), args, ok: None, result: None, error: None }
    }
    pub fn result(id: u64, tool: &str, ok: bool, result: Value) -> BridgeMsg {
        BridgeMsg { id, dir: "result".into(), tool: tool.to_string(), args: Value::Null, ok: Some(ok), result: Some(result), error: None }
    }
    pub fn to_line(&self) -> String {
        let mut s = serde_json::to_string(self).unwrap_or_else(|_| "{}".into());
        s.push('\n');
        s
    }
    pub fn from_line(line: &str) -> Result<BridgeMsg, String> {
        serde_json::from_str(line.trim()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roundtrip_line_protocol() {
        let c = BridgeMsg::call(7, "device", json!({"op":"torch","on":true}));
        let mut line = c.to_line();
        assert!(line.ends_with('\n'));
        let back = BridgeMsg::from_line(&line).unwrap();
        assert_eq!(back.id, 7);
        assert_eq!(back.tool, "device");
        assert_eq!(back.args["op"], "torch");
        let r = BridgeMsg::result(7, "device", true, json!({"done": true}));
        line = r.to_line();
        assert_eq!(BridgeMsg::from_line(&line).unwrap().ok, Some(true));
    }
}