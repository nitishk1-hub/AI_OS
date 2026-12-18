use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::os::unix::process::CommandExt;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use aios_core::{clip, Capability, Tool, ToolError, ToolManifest};

/// Process execution tool. Deliberately NOT a shell: argv is passed
/// straight to execve, so there is no interpolation surface. Sandboxing
/// in v0 = allowlist + env_clear + rlimits via pre_exec + wall-clock
/// timeout with SIGKILL. (v1 target: namespaces + seccomp-bpf.)
pub struct ExecTool {
    allow: Vec<String>,
    timeout_ms: u64,
    max_output: u64,
    max_mem_mb: u64,
    cwd: PathBuf,
}

impl ExecTool {
    pub fn new(
        allow: Vec<String>,
        timeout_ms: u64,
        max_output: u64,
        max_mem_mb: u64,
        cwd: PathBuf,
    ) -> ExecTool {
        ExecTool { allow, timeout_ms, max_output, max_mem_mb, cwd }
    }

    fn argv(args: &Value) -> Result<Vec<String>, ToolError> {
        let arr = args
            .get("argv")
            .and_then(Value::as_array)
            .ok_or_else(|| ToolError::BadArgs("argv: non-empty array of strings required".into()))?;
        if arr.is_empty() {
            return Err(ToolError::BadArgs("argv must not be empty".into()));
        }
        arr.iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| ToolError::BadArgs("argv items must be strings".into()))
            })
            .collect()
    }
}

impl Tool for ExecTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "exec".into(),
            description: format!(
                "Run one allowlisted program directly (no shell: no pipes, no $(), no globs). Allowed programs: {}. Working dir is the jail root. Hard caps: {}ms, {}MB address space.",
                self.allow.join(", "),
                self.timeout_ms,
                self.max_mem_mb,
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}, "minItems": 1,
                             "description": "program and its arguments, e.g. [\"ls\", \"-la\"]"},
                    "timeout_ms": {"type": "integer", "description": "optional, must be <= the cap"}
                },
                "required": ["argv"]
            }),
            max_use: vec![Capability::Exec {
                allow: self.allow.clone(),
                timeout_ms: self.timeout_ms,
                max_output_bytes: self.max_output,
            }],
        }
    }

    fn required_for(&self, args: &Value) -> Result<Vec<Capability>, ToolError> {
        let argv = Self::argv(args)?;
        let requested = args
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(self.timeout_ms);
        let t = requested.min(self.timeout_ms);
        Ok(vec![Capability::Exec {
            allow: vec![argv[0].clone()],
            timeout_ms: t,
            max_output_bytes: self.max_output,
        }])
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let argv = Self::argv(&args)?;
        if !self.allow.contains(&argv[0]) {
            return Err(ToolError::Denied(format!(
                "'{}' is not on the exec allowlist",
                argv[0]
            )));
        }
        let requested = args
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(self.timeout_ms);
        let timeout = requested.min(self.timeout_ms);

        let mem_bytes = self.max_mem_mb.saturating_mul(1024 * 1024);
        let cpu_secs = timeout / 1000 + 1;

        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .current_dir(&self.cwd)
            .env_clear()
            .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
            .env("HOME", self.cwd.display().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        unsafe {
            cmd.pre_exec(move || {
                let as_lim = libc::rlimit { rlim_cur: mem_bytes, rlim_max: mem_bytes };
                libc::setrlimit(libc::RLIMIT_AS, &as_lim);
                let cpu_lim = libc::rlimit { rlim_cur: cpu_secs, rlim_max: cpu_secs + 1 };
                libc::setrlimit(libc::RLIMIT_CPU, &cpu_lim);
                Ok(())
            });
        }

        let child = cmd
            .spawn()
            .map_err(|e| ToolError::Exec(format!("spawn '{}': {e}", argv[0])))?;
        let pid = child.id();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let out = match rx.recv_timeout(Duration::from_millis(timeout)) {
            Ok(r) => r.map_err(|e| ToolError::Exec(e.to_string()))?,
            Err(_) => {
                unsafe {
                    libc::kill(pid as i32, libc::SIGKILL);
                }
                return Err(ToolError::Timeout(timeout));
            }
        };

        Ok(json!({
            "argv": argv,
            "exit": out.status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into()),
            "ok": out.status.success(),
            "stdout": clip(String::from_utf8_lossy(&out.stdout).into_owned(), self.max_output as usize),
            "stderr": clip(String::from_utf8_lossy(&out.stderr).into_owned(), self.max_output as usize),
        }))
    }
}
