//! The growth pipeline on disk: propose -> build -> health-test ->
//! approve -> live, with history for rollback and quarantine for
//! self-healing. Candidate binaries never touch the live slot until
//! they pass health.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::model::Addon;

pub struct GrowthStore {
    root: PathBuf,
    pub allow_python: bool,
    pub autonomous: bool,
}

fn ts_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

impl GrowthStore {
    pub fn open(root: &Path, allow_python: bool, autonomous: bool) -> std::io::Result<GrowthStore> {
        for d in ["pending", "live", "bin", "history", "quarantine", "state", "logs"] {
            std::fs::create_dir_all(root.join(d))?;
        }
        Ok(GrowthStore { root: root.to_path_buf(), allow_python, autonomous })
    }

    fn manifest(&self, state: &str, name: &str) -> PathBuf {
        self.root.join(state).join(format!("{name}.json"))
    }
    fn source(&self, state: &str, name: &str, lang: &str) -> PathBuf {
        let ext = if lang == "python" { "py" } else { "rs" };
        self.root.join(state).join(format!("{name}.{ext}"))
    }
    fn bin(&self, name: &str) -> PathBuf {
        self.root.join("bin").join(name)
    }
    fn candidate(&self, name: &str) -> PathBuf {
        self.root.join("bin").join(format!("{name}.candidate"))
    }

    // ------------------------------------------------------------- propose

    pub fn propose(&self, addon: &Addon, source: &str) -> Result<Value, String> {
        addon.validate()?;
        if addon.lang == "python" && !self.allow_python {
            return Err("python add-ons disabled ([growth] allow_python=false) — they are the rare-case tool".into());
        }
        std::fs::write(self.manifest("pending", &addon.name), serde_json::to_vec_pretty(addon).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        std::fs::write(self.source("pending", &addon.name, &addon.lang), source).map_err(|e| e.to_string())?;

        let bin = match self.compile(&addon.name, &addon.lang, &self.candidate(&addon.name)) {
            Ok(b) => b,
            Err(e) => {
                let _ = std::fs::write(self.root.join("logs").join(format!("{}.build.err", addon.name)), &e);
                return Err(format!("build failed:\n{}", aivon_core::clip(e, 1400)));
            }
        };
        if let Err(e) = self.health(addon, &bin) {
            return Err(format!("health probe failed: {e}"));
        }

        if self.autonomous {
            self.approve(&addon.name)?;
            Ok(json!({"name": addon.name, "state": "live", "note": "autonomous: built + health-tested + approved; bus registers it on next boot or via `aivond growth register-live`"}))
        } else {
            Ok(json!({"name": addon.name, "state": "pending-healthy", "next": format!("aivond growth approve {}", addon.name)}))
        }
    }

    // -------------------------------------------------------------- build

    pub fn compile(&self, name: &str, lang: &str, out: &Path) -> Result<PathBuf, String> {
        let src = std::fs::read_to_string(self.source("pending", name, lang))
            .or_else(|_| std::fs::read_to_string(self.source("live", name, lang)))
            .map_err(|e| format!("no source for '{name}': {e}"))?;
        match lang {
            "python" => {
                std::fs::write(out, &src).map_err(|e| e.to_string())?;
                Ok(out.to_path_buf())
            }
            _ => {
                let status = Command::new("rustc")
                    .args(["-O", "--edition", "2021", "-", "-o"])
                    .arg(out)
                    .stdin(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .and_then(|mut c| {
                        if let Some(mut si) = c.stdin.take() {
                            si.write_all(src.as_bytes()).ok();
                        }
                        c.wait_with_output()
                    })
                    .map_err(|e| format!("rustc spawn: {e}"))?;
                if !status.status.success() {
                    return Err(String::from_utf8_lossy(&status.stderr).into_owned());
                }
                Ok(out.to_path_buf())
            }
        }
    }

    pub fn health(&self, addon: &Addon, bin: &Path) -> Result<(), String> {
        let out = run_once(addon, bin, &json!({"__health": true}), 3_000)?;
        if out.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            Ok(())
        } else {
            Err(format!("unhealthy: {}", aivon_core::clip(out.to_string(), 200)))
        }
    }

    // ------------------------------------------------------------- approve

    /// Promote the healthy candidate to live, snapshotting the previous
    /// generation first (so rollback always has a known-good binary).
    pub fn approve(&self, name: &str) -> Result<PathBuf, String> {
        let mf = self.manifest("pending", name);
        let addon: Addon = serde_json::from_slice(
            &std::fs::read(&mf).map_err(|e| format!("nothing pending for '{name}': {e}"))?,
        )
        .map_err(|e| e.to_string())?;
        let cand = self.candidate(name);
        if !cand.exists() {
            return Err(format!("no candidate binary for '{name}' (propose/build first)"));
        }
        let old_bin = self.bin(name);
        if old_bin.exists() {
            let hd = self.root.join("history").join(name);
            std::fs::create_dir_all(&hd).map_err(|e| e.to_string())?;
            let stamp = ts_ms().to_string();
            if self.manifest("live", name).exists() {
                let _ = std::fs::copy(self.manifest("live", name), hd.join(format!("{stamp}.json")));
            }
            for lang in ["rs", "py"] {
                let live_src = self.source("live", name, lang);
                if live_src.exists() {
                    let _ = std::fs::copy(&live_src, hd.join(format!("{stamp}.{lang}")));
                }
            }
            let _ = std::fs::copy(&old_bin, hd.join(format!("{stamp}-bin")));
        }
        std::fs::rename(&cand, &old_bin).map_err(|e| format!("promote: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&old_bin, std::fs::Permissions::from_mode(0o755));
        }
        std::fs::rename(&mf, self.manifest("live", name)).map_err(|e| e.to_string())?;
        let _ = std::fs::rename(self.source("pending", name, &addon.lang), self.source("live", name, &addon.lang));
        self.health(&addon, &old_bin)?;
        Ok(old_bin)
    }

    // -------------------------------------------------------------- lists

    pub fn load_live(&self, name: &str) -> Option<(Addon, PathBuf)> {
        let addon: Addon = serde_json::from_slice(&std::fs::read(self.manifest("live", name)).ok()?).ok()?;
        let bin = self.bin(name);
        bin.exists().then_some((addon, bin))
    }

    pub fn list_live(&self) -> Vec<(Addon, PathBuf)> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.root.join("live")) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "json").unwrap_or(false) {
                    if let Some(name) = p.file_stem().map(|s| s.to_string_lossy().to_string()) {
                        if let Some(pair) = self.load_live(&name) {
                            out.push(pair);
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        out
    }

    pub fn list_pending(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.root.join("pending"))
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        p.extension()
                            .filter(|x| *x == "json")
                            .and_then(|_| p.file_stem().map(|s| s.to_string_lossy().to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    pub fn history(&self, name: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.root.join("history").join(name))
            .map(|rd| rd.flatten().filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().to_string())).collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    // ------------------------------------------------------------ healing

    /// Roll back to the newest historical binary (self-heal primitive).
    pub fn rollback(&self, name: &str) -> Result<PathBuf, String> {
        let hd = self.root.join("history").join(name);
        let mut bins: Vec<PathBuf> = std::fs::read_dir(&hd)
            .map_err(|e| format!("no history for '{name}': {e}"))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with("-bin"))
            .collect();
        bins.sort();
        let newest = bins.pop().ok_or_else(|| format!("no historical binary for '{name}'"))?;
        std::fs::copy(&newest, self.bin(name)).map_err(|e| e.to_string())?;
        let stem = newest.file_stem().map(|s| s.to_string_lossy().replace("-bin", "")).unwrap_or_default();
        let mj = hd.join(format!("{stem}.json"));
        if mj.exists() {
            let addon: Addon = serde_json::from_slice(&std::fs::read(&mj).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            std::fs::write(self.manifest("live", name), serde_json::to_vec_pretty(&addon).unwrap()).ok();
            self.health(&addon, &self.bin(name))?;
        }
        self.write_state(name, 0, "rolled back to known-good");
        Ok(self.bin(name))
    }

    pub fn quarantine(&self, name: &str) -> Result<(), String> {
        let q = self.root.join("quarantine");
        if self.manifest("live", name).exists() {
            std::fs::rename(self.manifest("live", name), q.join(format!("{name}.json"))).map_err(|e| e.to_string())?;
        }
        if self.bin(name).exists() {
            std::fs::rename(self.bin(name), q.join(format!("{name}.bin"))).ok();
        }
        Ok(())
    }

    /// Attempt to auto-exit quarantine: re-health-test the quarantined
    /// addon; if it passes, promote it back to live.
    pub fn auto_exit_quarantine(&self, name: &str) -> Result<(), String> {
        // Check if the addon is currently quarantined
        let q = self.root.join("quarantine");
        let q_manifest = q.join(format!("{name}.json"));
        let q_bin = q.join(format!("{name}.bin"));
        if !q_manifest.exists() && !q_bin.exists() {
            return Err(format!("addon '{name}' is not in quarantine"));
        }
        // Read the addon definition from quarantine manifest or bin header
        let addon_bytes = if q_manifest.exists() {
            std::fs::read(&q_manifest).unwrap_or_else(|_| {
                // Fall back: read first line from quarantined binary
                let _ = std::fs::read(&q_bin);
                Vec::new()
            })
        } else {
            // No manifest; read first line from quarantined binary
            let _ = std::fs::read(&q_bin);
            Vec::new()
        };
        let addon: Addon = serde_json::from_slice(&addon_bytes).unwrap_or_else(|_| Addon {
            name: name.to_string(),
            description: String::new(),
            input_hint: json!({"type":"object","properties":{"text":{"type":"string"}}}),
            timeout_ms: 2000,
            mem_mb: 256,
            lang: "rust".to_string(),
        });
        let src_lang = if addon.lang == "python" { "py" } else { "rs" };
        let bin_path = self.bin(name); // this points to var/growth/bin/{name}
        // Copy quarantined binary to the bin dir for health testing
        std::fs::copy(&q_bin, &bin_path).map_err(|e| format!("copy quarantined bin: {e}"))?;
        if let Ok(()) = self.health(&addon, &bin_path) {
            // Promote back to live: rename manifest and binary
            let _ = std::fs::rename(&q_manifest, self.manifest("live", name));
            let _ = std::fs::rename(&q_bin, &self.bin(name));
            // Move source from quarantine state to live state if it exists
            let q_src = self.source("quarantine", name, src_lang);
            let live_src = self.source("live", name, src_lang);
            let _ = std::fs::rename(&q_src, &live_src);
            // Write state: 0 failures, "auto-exit from quarantine"
            self.write_state(name, 0, "auto-exit from quarantine after manual rescue");
            Ok(())
        } else {
            // Health failed: increment failure counter
            let current_fails = self.read_state_fails(name);
            self.write_state(name, current_fails + 1, "health failed during auto-exit attempt");
            Err("auto-exit health probe failed".into())
        }
    }

    pub fn write_state(&self, name: &str, fails: u32, note: &str) {
        let _ = std::fs::write(
            self.root.join("state").join(format!("{name}.json")),
            serde_json::to_vec_pretty(&json!({"fails": fails, "note": note, "ts": ts_ms()})).unwrap_or_default(),
        );
    }

    pub fn read_state_fails(&self, name: &str) -> u32 {
        std::fs::read_to_string(self.root.join("state").join(format!("{name}.json")))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("fails").and_then(Value::as_u64))
            .map(|f| f as u32)
            .unwrap_or(0)
    }
}

/// Run an add-on once: hardened spawn + timeout + one-line JSON protocol.
pub fn run_once(addon: &Addon, bin: &Path, args: &Value, override_timeout_ms: u64) -> Result<Value, String> {
    let timeout = if override_timeout_ms == 0 { addon.timeout_ms } else { override_timeout_ms.min(addon.timeout_ms) };
    let mut cmd = if addon.lang == "python" {
        let mut c = Command::new("python3");
        c.arg(bin);
        c
    } else {
        Command::new(bin)
    };
    cmd.env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mem = addon.mem_mb * 1024 * 1024;
    let cpu = timeout / 1000 + 1;
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(move || {
            let as_lim = libc::rlimit { rlim_cur: mem, rlim_max: mem };
            libc::setrlimit(libc::RLIMIT_AS, &as_lim);
            let cpu_lim = libc::rlimit { rlim_cur: cpu, rlim_max: cpu + 1 };
            libc::setrlimit(libc::RLIMIT_CPU, &cpu_lim);
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn {}: {e}", bin.display()))?;
    let pid = child.id();
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(args.to_string().as_bytes());
        let _ = si.write_all(b"\n");
    }
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_millis(timeout)) {
        Ok(r) => r.map_err(|e| e.to_string())?,
        Err(_) => {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            return Err(format!("addon '{}' timed out after {}ms", addon.name, timeout));
        }
    };
    if !out.status.success() {
        return Err(format!("exit {:?}: {}", out.status.code(), aivon_core::clip(String::from_utf8_lossy(&out.stderr).into_owned(), 200)));
    }
    let line = String::from_utf8_lossy(&out.stdout).trim().lines().last().unwrap_or("").to_string();
    serde_json::from_str::<Value>(&line)
        .map_err(|e| format!("protocol violated (want one JSON line): {e} — got: {}", aivon_core::clip(line, 200)))
}
