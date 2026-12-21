//! Tool-call grammar parsing for native generations.
//!
//! Protocol: fenced blocks (```tool, ```json, or ```) carrying a JSON
//! object {"tool": name, "args": {...}} or {"tools": [...]} are calls.
//! Everything else is speech. Tolerant of partial/invalid output: never
//! executes anything it cannot parse, and says so.

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub enum ParsedCall {
    /// The model wants to call one or more tools.
    Call { name: String, args: Value },
    /// The model is done acting: speak to the user.
    Say { text: String },
}

/// Locate a fence opening whose tag is empty|tool|json; returns
/// (fence_start, content_start).
fn find_fence(s: &str) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        if &s[i..i + 3] == "```" {
            let after = i + 3;
            let eol = s[after..].find('\n').map(|n| after + n).unwrap_or(s.len());
            let tag = s[after..eol].trim();
            if tag.is_empty() || tag == "tool" || tag == "json" {
                let content = if eol < s.len() { eol + 1 } else { eol };
                return Some((i, content));
            }
            i = after;
        } else {
            i += 1;
        }
    }
    None
}

/// Parse one assistant generation into an ordered action list.
pub fn parse_output(raw: &str) -> Vec<ParsedCall> {
    let mut out = Vec::new();
    let mut rest = raw.to_string();

    while let Some((start, content)) = find_fence(&rest) {
        let before = rest[..start].trim();
        if !before.is_empty() {
            out.push(ParsedCall::Say { text: before.to_string() });
        }
        let region = &rest[content..];
        let close = region.find("```").map(|i| content + i).unwrap_or(rest.len());
        let body = rest[content..close].trim().to_string();
        let after_close = if close < rest.len() { close + 3 } else { rest.len() };

        match serde_json::from_str::<Value>(&body) {
            Ok(v) => {
                let calls = calls_from_value(&v);
                if calls.is_empty() {
                    // valid JSON but not a call (e.g. code sample): speech
                    out.push(ParsedCall::Say { text: format!("```{body}```") });
                } else {
                    out.extend(calls);
                }
            }
            Err(e) => {
                // a tool-shaped block that failed to parse: report, never run
                if body.contains("\"tool\"") || body.contains("\"tools\"") {
                    out.push(ParsedCall::Say {
                        text: format!("[discarded malformed tool block: {e}] {}", aivon_core::clip(body.clone(), 120)),
                    });
                } else {
                    out.push(ParsedCall::Say { text: format!("```{body}```") });
                }
            }
        }
        rest = rest[after_close..].to_string();
    }

    let tail = rest.trim();
    if !tail.is_empty() {
        out.push(ParsedCall::Say { text: tail.to_string() });
    }
    out
}

fn calls_from_value(v: &Value) -> Vec<ParsedCall> {
    let mut calls = Vec::new();
    if let Some(batch) = v.get("tools").and_then(Value::as_array) {
        for item in batch {
            calls.extend(calls_from_value(item));
        }
        return calls;
    }
    if let Some(name) = v.get("tool").and_then(Value::as_str) {
        let args = v.get("args").cloned().unwrap_or(json!({}));
        calls.push(ParsedCall::Call { name: name.to_string(), args });
    }
    calls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_calls_and_prose() {
        let raw = "Let me check.\n```tool\n{\"tool\":\"fs\",\"args\":{\"op\":\"list\",\"path\":\".\"}}\n```\nDone.";
        let p = parse_output(raw);
        assert_eq!(p.len(), 3);
        assert!(matches!(&p[0], ParsedCall::Say { text: t } if t == "Let me check."));
        assert!(matches!(&p[1], ParsedCall::Call { name, .. } if name == "fs"));
        assert!(matches!(&p[2], ParsedCall::Say { text: t } if t == "Done."));
    }

    #[test]
    fn accepts_json_and_bare_fences() {
        let raw = "```json\n{\"tool\":\"sys.info\",\"args\":{}}\n```";
        assert!(matches!(&parse_output(raw)[0], ParsedCall::Call { name, .. } if name == "sys.info"));
        let raw2 = "```\n{\"tool\":\"memory\",\"args\":{\"op\":\"stats\"}}\n```";
        assert!(matches!(&parse_output(raw2)[0], ParsedCall::Call { name, .. } if name == "memory"));
    }

    #[test]
    fn batched_and_malformed() {
        let raw = "```tool\n{\"tools\":[{\"tool\":\"sys.info\",\"args\":{}},{\"tool\":\"memory\",\"args\":{\"op\":\"stats\"}}]}\n```";
        assert_eq!(parse_output(raw).len(), 2);

        let bad = "```tool\n{\"tool\": not json at all\n```";
        let p = parse_output(bad);
        assert!(matches!(&p[0], ParsedCall::Say { text: t } if t.contains("malformed")));
    }

    #[test]
    fn code_blocks_stay_speech() {
        let raw = "look:\n```rust\nfn main() {}\n```";
        let p = parse_output(raw);
        assert!(!p.iter().any(|x| matches!(x, ParsedCall::Call { .. })));
    }

    #[test]
    fn plain_speech_passes_through() {
        let p = parse_output("hello world");
        assert_eq!(p.len(), 1);
        assert!(matches!(&p[0], ParsedCall::Say { text: t } if t == "hello world"));
    }
}
