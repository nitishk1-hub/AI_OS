//! screen capture tool for Linux host layer.
use std::io::Read;
use serde_json::{json, Value};
use std::process::{Command, Stdio};
use aivon_core::{Capability, Tool, ToolError, ToolManifest};

/// Capture the screen region and return raw pixel data.
/// The `region` parameter currently only supports "full"; future expansion
/// can support "rect:x,y,w,h" geometry strings.
fn capture_screen(region: &str) -> Result<Vec<u8>, String> {
    // Try scrot first (most Linux systems have it)
    let mut child = Command::new("scrot")
        .args(&["-z", "-q", "75", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("scrot spawn: {}", e))?;
    let mut child_stdout = match child.stdout.take() {
        Some(p) => p,
        None => return Err("scrot no stdout pipe".into()),
    };
    // Drain stdout using the Read trait
    let mut buf = Vec::new();
    child_stdout.read_to_end(&mut buf).map_err(|e| format!("scrot read: {}", e))?;
    // Wait for scrot to finish and check status
    let status = child.wait().map_err(|e| format!("scrot wait: {}", e))?;
    if !status.success() {
        // scrot failed; fall back to reading /dev/fb0
        match std::fs::read("/dev/fb0") {
            Ok(raw) => return Ok(raw),
            Err(_) => return Err("no screen data captured".into()),
        }
    }
    Ok(buf)
}

pub struct ScreenTool;

impl Tool for ScreenTool {
    fn manifest(&self) -> ToolManifest {
        let desc = "Capture screen region in specified format. region: 'full' or 'rect:x,y,w,h'. format: 'base64' | 'ansi' | 'text'";
        ToolManifest {
            name: "screen.capture".into(),
            description: desc.into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "region": {"type": "string", "description": "Region descriptor, e.g. 'full' or 'rect:100,200,500,600'"},
                    "format": {"type": "string", "enum": ["base64", "ansi", "text"], "description": "Output format"}
                },
                "required": ["region", "format"]
            }),
            max_use: vec![Capability::Screen { region: "full".into(), format: "base64".into() }],
        }
    }

    fn required_for(&self, args: &Value) -> Result<Vec<Capability>, ToolError> {
        let region = args.get("region").and_then(|v| v.as_str()).unwrap_or("full");
        let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("base64");
        Ok(vec![Capability::Screen {
            region: region.into(),
            format: format.into(),
        }])
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let region: String = args.get("region").and_then(|v| v.as_str()).unwrap_or("full").into();
        let format: String = args.get("format").and_then(|v| v.as_str()).unwrap_or("base64").into();
        let data = capture_screen(&region).map_err(|e| ToolError::BadArgs(e))?;
        // Return structured output depending on format
        match format.as_str() {
            "ansi" => Ok(json!({"region": region, "format": "ansi", "content": json!(data)})),
            "text" => {
                // For text format, try to interpret as UTF-8; otherwise note it's base64
                match String::from_utf8(data) {
                    Ok(text) => Ok(json!({"region": region, "format": "text", "content": text})),
                    Err(_) => Ok(json!({"region": region, "format": "text", "note": "base64-encoded data, not UTF-8"})),
                }
            }
            _ => Ok(json!({"region": region, "format": "base64", "data_len": data.len()})),
        }
    }
}