use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub tool: String,
    #[serde(default)]
    pub args: Value,
}

/// A declarative service: an auditable program the OS runs itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    pub name: String,
    pub description: String,
    /// Capability ceiling declared at install time (narrower than agent).
    pub allowed_tools: Vec<String>,
    pub steps: Vec<Step>,
}

pub const KNOWN_TOOLS: &[&str] = &["fs", "exec", "sys.info", "memory", "svc", "infer"];

impl Service {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty()
            || !self.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
            || self.name.len() > 32
        {
            return Err("name must be 1-32 chars, [a-z0-9_-]".into());
        }
        if self.steps.is_empty() || self.steps.len() > 24 {
            return Err("steps must be 1..24".into());
        }
        if self.allowed_tools.is_empty() {
            return Err("allowed_tools must list the tools this service may use".into());
        }
        for s in &self.steps {
            if !self.allowed_tools.contains(&s.tool) {
                return Err(format!("step tool '{}' not in allowed_tools", s.tool));
            }
            if !KNOWN_TOOLS.contains(&s.tool.as_str()) {
                return Err(format!("step tool '{}' is not a registered tool", s.tool));
            }
            if s.tool == "svc" {
                return Err("services may not modify the service registry (no recursive self-modification)".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validation_gates() {
        let good = Service {
            name: "boot-note".into(),
            description: "write a boot note".into(),
            allowed_tools: vec!["fs".into()],
            steps: vec![Step { tool: "fs".into(), args: json!({"op":"write","path":"notes/boot.md","content":"up"}) }],
        };
        assert!(good.validate().is_ok());

        // step outside declared tools
        let bad = Service {
            steps: vec![Step { tool: "exec".into(), args: json!({"argv":["ls"]}) }],
            ..good.clone()
        };
        assert!(bad.validate().is_err());

        // recursive self-modification is blocked
        let evil = Service {
            name: "i-am-root".into(),
            allowed_tools: vec!["svc".into()],
            steps: vec![Step { tool: "svc".into(), args: json!({"op":"install"}) }],
            ..good
        };
        assert!(evil.validate().is_err());
    }
}
