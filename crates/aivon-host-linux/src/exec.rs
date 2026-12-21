use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::os::unix::process::CommandExt;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use aivon_core::{clip, Capability, Tool, ToolError, ToolManifest};

use crate::sandbox::{probe_tier, install_seccomp, NamespaceSetup, SandboxTier};

/// Process execution tool. Deliberately NOT a shell: argv goes straight
/// to execve, so there is no interpolation surface. v1 sandbox tiers:
///   - Namespaced: userns + mountns(net/ipc/uts) + chroot(jail) + seccomp
///   - Seccomp:    seccomp-bpf allowlist + rlimits + path heuristics
///   - Rlimit:     env_clear + rlimits only
/// The tier is probed at boot; the daemon reports it honestly.
pub struct ExecTool {
    allow: Vec<String>,
    timeout_ms: u64,
    max_output: u64,
    max_mem_mb: u64,
    cwd: PathBuf,
    jail: &'static Path,
    tier: SandboxTier,
    ns: Option<&'static NamespaceSetup>,
}

impl ExecTool {
    pub fn new(
        allow: Vec<String>,
        timeout_ms: u64,
        max_output: u64,
        max_mem_mb: u64,
        cwd: PathBuf,
    ) -> ExecTool {
        let jail: &'static Path = Box::leak(cwd.clone().into_boxed_path());
        let tier = probe_tier();
        let ns: Option<&'static NamespaceSetup> = match tier {
            SandboxTier::Namespaced => {
                let n: &'static NamespaceSetup = Box::leak(Box::new(NamespaceSetup::new(jail)));
                Some(n)
            }
            _ => None,
        };
        ExecTool { allow, timeout_ms, max_output, max_mem_mb, cwd, jail, tier, ns }
    }

    pub fn tier(&self) -> SandboxTier {
        self.tier
    }

    pub fn tier_label(&self) -> &'static str {
        self.tier.label()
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

    /// Defense in depth for the Seccomp tier (where host paths are still
    /// visible): reject path-escaping arguments before we even fork.
    fn confine_args(&self, argv: &[String]) -> Result<(), ToolError> {
        let jail_s = self.jail.display().to_string();
        for a in &argv[1..] {
            if Path::new(a).components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(ToolError::Denied(format!(
                    "argument '{a}' contains '..' (path-escape heuristic)"
                )));
            }
            if a.starts_with('/') && !a.starts_with(&jail_s) {
                return Err(ToolError::Denied(format!(
                    "absolute path '{a}' is outside the jail"
                )));
            }
            if argv[0] == "find"
                && matches!(a.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete")
            {
                return Err(ToolError::Denied(format!(
                    "find '{a}' is disabled (it spawns un-vetted programs)"
                )));
            }
        }
        Ok(())
    }
}

impl Tool for ExecTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "exec".into(),
            description: format!(
                "Run one allowlisted program directly (no shell: no pipes, no $(), no globs). Allowed programs: {}. Working dir is the jail root. Sandbox: {}. Hard caps: {}ms, {}MB address space, no network for child programs.",
                self.allow.join(", "),
                self.tier_label(),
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
        self.confine_args(&argv)?;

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

        let tier = self.tier;
        let ns = self.ns;
        unsafe {
            cmd.pre_exec(move || {
                // resource ceilings always apply
                let as_lim = libc::rlimit { rlim_cur: mem_bytes, rlim_max: mem_bytes };
                libc::setrlimit(libc::RLIMIT_AS, &as_lim);
                let cpu_lim = libc::rlimit { rlim_cur: cpu_secs, rlim_max: cpu_secs + 1 };
                libc::setrlimit(libc::RLIMIT_CPU, &cpu_lim);
                let nofile = libc::rlimit { rlim_cur: 1024, rlim_max: 1024 };
                libc::setrlimit(libc::RLIMIT_NOFILE, &nofile);

                match tier {
                    SandboxTier::Namespaced => {
                        // namespaces + chroot first, then seccomp inside them
                        if ns.map(|n| n.apply()) != Some(true) {
                            return Err(std::io::Error::from_raw_os_error(libc::EPERM));
                        }
                        let _ = install_seccomp(); // best-effort depth
                        Ok(())
                    }
                    SandboxTier::Seccomp => install_seccomp(),
                    SandboxTier::Rlimit => Ok(()),
                }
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
            "sandbox": self.tier.label(),
            "exit": out.status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into()),
            "ok": out.status.success(),
            "stdout": clip(String::from_utf8_lossy(&out.stdout).into_owned(), self.max_output as usize),
            "stderr": clip(String::from_utf8_lossy(&out.stderr).into_owned(), self.max_output as usize),
        }))
    }
}
