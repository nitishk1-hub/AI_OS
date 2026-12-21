use serde_json::{json, Value};

use aivon_core::{Capability, Tool, ToolError, ToolManifest};

/// Read-only kernel/system telemetry, straight from /proc. This is the
/// OS "status screen" the agent reads to understand its own host.
pub struct SysInfoTool;

fn first_line(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.lines().next().map(str::to_string))
}

impl Tool for SysInfoTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "sys.info".into(),
            description: "Kernel and system telemetry: hostname, kernel, distro, CPU count, uptime, load average, memory from /proc.".into(),
            input_schema: json!({ "type": "object", "properties": {} }),
            max_use: vec![Capability::SysInfo],
        }
    }

    fn required_for(&self, _args: &Value) -> Result<Vec<Capability>, ToolError> {
        Ok(vec![Capability::SysInfo])
    }

    fn invoke(&self, _args: Value) -> Result<Value, ToolError> {
        let mut mem = json!({});
        for line in std::fs::read_to_string("/proc/meminfo").unwrap_or_default().lines() {
            let mut it = line.split(':');
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                if matches!(k, "MemTotal" | "MemAvailable" | "SwapTotal" | "SwapFree") {
                    mem[k] = json!(v.trim());
                }
            }
        }
        let pretty = std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("PRETTY_NAME="))
                    .map(|l| l.trim_start_matches("PRETTY_NAME=").trim_matches('"').to_string())
            })
            .unwrap_or_else(|| "linux".into());
        Ok(json!({
            "hostname": first_line("/proc/sys/kernel/hostname").unwrap_or_else(|| "unknown".into()),
            "kernel": first_line("/proc/sys/kernel/osrelease").unwrap_or_else(|| "unknown".into()),
            "distro": pretty,
            "cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
            "uptime_s": first_line("/proc/uptime").and_then(|s| s.split_whitespace().next().map(String::from)),
            "loadavg": first_line("/proc/loadavg"),
            "memory": mem,
        }))
    }
}
