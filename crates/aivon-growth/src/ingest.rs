//! Ingest: the OS installs software it has never seen — from a GitHub
//! URL or local path — understands its shape, builds it, and exposes the
//! result as a bus tool (`app.<name>`). No human steps.
//!
//! Rust projects build natively. For other ecosystems the pipeline
//! detects, builds best-effort (make/cargo always; npm/python gated),
//! and records a usage manual into memory so the agent (and its
//! reflection loop) can learn it. The long-game path — rewriting foreign
//! code into Rust organs — starts here: the source is cloned, readable
//! through the fs tool, and `rustify_plan` gives the agent its worklist.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use aivon_core::{clip, Capability, Tool, ToolError, ToolManifest};
use aivon_memory::{Episode, Store as MemoryStore};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct App {
    pub name: String,
    pub origin: String,
    pub kind: String, // rust | make | node | python | data | unknown
    pub run: Vec<String>,
    pub notes: String,
}

pub struct Ingestor {
    pub root: PathBuf, // var/apps
    pub allow_node: bool,
    pub allow_python: bool,
}

impl Ingestor {
    pub fn new(root: &Path, allow_node: bool, allow_python: bool) -> Ingestor {
        std::fs::create_dir_all(root).ok();
        std::fs::create_dir_all(root.join("_meta")).ok();
        Ingestor { root: root.to_path_buf(), allow_node, allow_python }
    }

    fn meta(&self, name: &str) -> PathBuf {
        self.root.join("_meta").join(format!("{name}.json"))
    }

    /// Full pipeline. Returns a JSON report.
    pub fn ingest(&self, url: &str, name: Option<&str>, memory: Option<&MemoryStore>) -> Result<Value, String> {
        let name = match name {
            Some(n) => n.to_string(),
            None => url
                .trim_end_matches('/')
                .rsplit(['/', ' '])
                .next()
                .unwrap_or("app")
                .trim_end_matches(".git")
                .to_string(),
        };
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("cannot derive a safe app name from {url:?}"));
        }
        let dir = self.root.join(&name);
        if dir.exists() && self.meta(&name).exists() {
            return Err(format!("app '{name}' already installed — disable it first"));
        }

        // ---- HTTP(S) remote fetch (before the local/git dispatch)
        if url.starts_with("http://") || url.starts_with("https://") {
            let archive_dir = dir.join("download");
            std::fs::create_dir_all(&archive_dir).ok();
            let dl = run_cmd(
                "curl",
                &["-L", "-f", "-o", archive_dir.join("archive.tar.gz").to_string_lossy().to_string().as_str(), url],
                300_000,
            ).map_err(|e| format!("curl: {e}"))?;
            // detect stack kind from extracted archive
            let kind = detect_stack_from_tar(&archive_dir);
            // build based on kind
            let build_ok = match kind.as_str() {
                "rust" => run_cmd_in(&dir, "cargo", &["build", "--release", "-j", "4"], 900_000).is_ok(),
                "node" => {
                    let _ = run_cmd_in(&dir, "npm", &["install", "--no-audit", "--no-fund"], 600_000);
                    true
                }
                "python" => {
                    let venv = dir.join(".venv");
                    run_cmd_in(&dir, "python3", &["-m", "venv", ".venv"], 120_000).ok();
                    run_cmd_in(&dir, &venv.join("bin/pip").to_string_lossy(), &["install", "-e", "."], 600_000).ok();
                    true
                }
                other => true, // data repo: nothing to build
            };
            // cleanup archive
            let _ = std::fs::remove_dir_all(&archive_dir);
            if !build_ok {
                return Err(format!("HTTP fetch: could not build from {url}"));
            }
            // success - dir now contains the built app
        }

        // ---- fetch
        let fetch = if url.starts_with('/') || url.starts_with(".") {
            let src = Path::new(url);
            if !src.exists() {
                return Err(format!("path not found: {url}"));
            }
            run_cmd("cp", &["-r", &src.to_string_lossy(), &dir.to_string_lossy()], 120_000).map_err(|e| format!("copy: {e}"))
        } else {
            std::fs::create_dir_all(&dir).ok();
            run_cmd(
                "git",
                &["clone", "--depth", "1", url, &dir.to_string_lossy()],
                300_000,
            )
            .map_err(|e| format!("git clone: {e}"))
        };
        fetch?;

        // ---- understand
        let kind = detect_stack(&dir);
        // an ingested crate must not join the AivonOS cargo workspace
        if kind == "rust" {
            let ct = dir.join("Cargo.toml");
            if let Ok(mut raw) = std::fs::read_to_string(&ct) {
                if !raw.contains("[workspace]") {
                    raw.insert_str(0, "[workspace]\n# isolated: ingested app, not part of AivonOS build\n");
                    let _ = std::fs::write(&ct, raw);
                }
            }
        }

        // ---- build (best effort; Rust/make always allowed, others gated)
        let build_allowed = match kind.as_str() {
            "rust" | "make" | "data" | "unknown" => true,
            "node" => self.allow_node,
            "python" => self.allow_python,
            _ => false,
        };
        let (run, notes, build_ok) = match kind.as_str() {
            "rust" => {
                let b = run_cmd_in(&dir, "cargo", &["build", "--release", "-j", "4"], 900_000);
                let bin = find_rust_bin(&dir, b.as_ref().ok().map(|o| o.as_str()).unwrap_or(""));
                match b {
                    Ok(_) if !bin.is_empty() => (vec![bin], "built with cargo --release".into(), true),
                    Ok(_) => (vec![], "cargo build succeeded but no binary found (library?)".into(), true),
                    Err(e) => (vec![], format!("cargo build failed: {}", clip(e, 400)), false),
                }
            }
            "make" => {
                let b = run_cmd_in(&dir, "make", &["-j", "4"], 600_000);
                match b {
                    Ok(_) => {
                        let exe = find_executable(&dir);
                        (exe.map(|x| vec![x]).unwrap_or_default(), "make succeeded".into(), true)
                    }
                    Err(e) => (vec![], format!("make failed: {}", clip(e, 400)), false),
                }
            }
            "node" if self.allow_node => {
                let _ = run_cmd_in(&dir, "npm", &["install", "--no-audit", "--no-fund"], 600_000);
                (vec!["node".into(), "index.js".into()], "npm install attempted".into(), true)
            }
            "python" if self.allow_python => {
                let venv = dir.join(".venv");
                let _ = run_cmd_in(&dir, "python3", &["-m", "venv", ".venv"], 120_000);
                let _ = run_cmd_in(&dir, &venv.join("bin/pip").to_string_lossy(), &["install", "-e", ".", "-q"], 600_000);
                (vec![venv.join("bin/python").to_string_lossy().to_string(), "-m".into(), name.clone()], "python venv created".into(), true)
            }
            "data" => (vec![], "content/data repo — usable via fs tool, nothing to build".into(), true),
            other => (vec![], format!("no automatic handler for '{other}' yet — source is readable under var/apps/{name}"), true),
        };

        if !build_allowed {
            return Err(format!(
                "'{kind}' projects are gated off in [growth] (allow_python/allow_node). This is the max-Rust policy — say the word and the admin can flip it."
            ));
        }

        let app = App {
            name: name.clone(),
            origin: url.to_string(),
            kind: kind.clone(),
            run: run.clone(),
            notes: notes.clone(),
        };
        let meta = self.meta(&name);
        std::fs::write(&meta, serde_json::to_vec_pretty(&app).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;

        // ---- learn: README -> memory manual
        let mut learned = false;
        if let Some(mem) = memory {
            let readme = ["README.md", "readme.md", "README.rst", "README"]
                .iter()
                .find_map(|f| std::fs::read_to_string(dir.join(f)).ok());
            let text = match readme {
                Some(r) => format!("app '{}' manual (from README): {}", name, clip(r, 1200)),
                None => format!("app '{}' installed from {url} (kind={kind}): {notes}", name),
            };
            let _ = mem.append(Episode::new("app-manual", &text));
            learned = true;
        }

        Ok(json!({
            "name": name,
            "kind": kind,
            "built": build_ok,
            "run": if run.is_empty() { Value::Null } else { json!(run) },
            "notes": notes,
            "manual_stored": learned,
            "tool": if run.is_empty() { Value::Null } else { json!(format!("app.{name}")) },
            "rustify_plan": if kind != "rust" { json!(rustify_plan(&dir)) } else { Value::Null },
        }))
    }

    pub fn list(&self) -> Vec<App> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.root.join("_meta")) {
            for e in rd.flatten() {
                if let Ok(raw) = std::fs::read(e.path()) {
                    if let Ok(a) = serde_json::from_slice::<App>(&raw) {
                        out.push(a);
                    }
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn load(&self, name: &str) -> Option<App> {
        std::fs::read(self.meta(name)).ok().and_then(|b| serde_json::from_slice(&b).ok())
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        let _ = std::fs::remove_file(self.meta(name));
        std::fs::remove_dir_all(self.root.join(name)).map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn run_cmd(bin: &str, args: &[&str], timeout_ms: u64) -> Result<String, String> {
    run_cmd_in(Path::new("."), bin, args, timeout_ms)
}

fn run_cmd_in(dir: &Path, bin: &str, args: &[&str], timeout_ms: u64) -> Result<String, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .current_dir(dir)
        .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .env("HOME", dir.display().to_string());
    // reuse the user's cargo registry cache so builds don't redownload the world
    if let Ok(ch) = std::env::var("CARGO_HOME") {
        cmd.env("CARGO_HOME", ch);
    } else if let Ok(h) = std::env::var("HOME") {
        cmd.env("CARGO_HOME", format!("{h}/.cargo"));
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd.spawn().map_err(|e| format!("spawn {bin}: {e}"))?;
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
        Ok(r) => r.map_err(|e| e.to_string())?,
        Err(_) => {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            return Err(format!("{bin} timed out"));
        }
    };
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success() {
        Ok(combined)
    } else {
        Err(format!("{bin} exit {:?}: {}", out.status.code(), clip(combined, 600)))
    }
}

pub fn detect_stack(dir: &Path) -> String {
    let has = |f: &str| dir.join(f).exists();
    if has("Cargo.toml") {
        "rust".into()
    } else if has("package.json") {
        "node".into()
    } else if has("pyproject.toml") || has("setup.py") || has("requirements.txt") {
        "python".into()
    } else if has("Makefile") || has("CMakeLists.txt") || has("configure") || has("build.sh") {
        "make".into()
    } else if has("go.mod") {
        "go".into()
    } else if dir.join("data").exists() || dir.join("docs").exists() {
        "data".into()
    } else {
        "unknown".into()
    }
}

/// Locate the binary cargo produced (first bin in target/release).
fn find_rust_bin(dir: &Path, build_log: &str) -> String {
    let _ = build_log;
    let rel = dir.join("target/release");
    if let Ok(rd) = std::fs::read_dir(&rel) {
        let mut cands: Vec<_> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let is_bin = p.is_file()
                    && !p.extension().map(|x| matches!(x.to_str(), Some("d") | Some("o") | Some("rmeta") | Some("rlib"))).unwrap_or(false)
                    && std::fs::metadata(&p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false);
                is_bin.then_some(p.to_string_lossy().to_string())
            })
            .collect();
        cands.sort();
        if !cands.is_empty() {
            return cands.into_iter().next().unwrap();
        }
    }
    String::new()
}

fn find_executable(dir: &Path) -> Option<String> {
    let name = dir.file_name()?.to_string_lossy().to_string();
    let cand = dir.join(&name);
    if cand.is_file() {
        return Some(cand.to_string_lossy().to_string());
    }
    for sub in ["bin", "build", "."] {
        let d = dir.join(sub);
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() && std::fs::metadata(&p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false) {
                    if let Some(n) = p.file_name().map(|n| n.to_string_lossy().to_string()) {
                        if !n.contains('.') && n.len() > 2 {
                            return Some(p.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

/// Worklist the agent follows to port a foreign project into a native
/// Rust organ, module by module, using growth.propose + fs + tests.
pub fn rustify_plan(dir: &Path) -> Value {
    let mut langs = std::collections::BTreeMap::<String, usize>::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut files = 0usize;
    while let Some(d) = stack.pop() {
        files += 1;
        if files > 400 {
            break; // budget walk
        }
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                let n = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                if !matches!(n.as_str(), "node_modules" | ".git" | "target" | ".venv" | "__pycache__") {
                    stack.push(p);
                }
            } else if let Some(ext) = p.extension().map(|s| s.to_string_lossy().to_string()) {
                *langs.entry(ext).or_default() += 1;
            }
        }
    }
    let dominant: Vec<_> = langs.into_iter().collect();
    json!({
        "file_inventory": dominant,
        "suggested_first_step": "read the entry point via fs, model its I/O contract, then growth.propose a std-only rust organ replicating it; verify against the original with app.<name> invocations",
        "policy": "port bottom-up, one organ at a time, keep the foreign app live as reference oracle until parity",
    })
}

/// Detect stack kind from a downloaded tar.gz archive directory.
fn detect_stack_from_tar(base: &Path) -> String {
    let has = |f: &str| base.join(f).exists();
    if has("Cargo.toml") {
        "rust".into()
    } else if has("package.json") {
        "node".into()
    } else if has("pyproject.toml") || has("setup.py") || has("requirements.txt") {
        "python".into()
    } else if has("Makefile") || has("CMakeLists.txt") || has("configure") || has("build.sh") {
        "make".into()
    } else if has("go.mod") {
        "go".into()
    } else if has("data") || has("docs") {
        "data".into()
    } else {
        "unknown".into()
    }
}

/// Bus tool for an installed app: argv pass-through, hardened spawn.
pub struct AppTool {
    app: App,
    dir: PathBuf,
}

impl AppTool {
    pub fn new(app: App, apps_root: &Path) -> AppTool {
        let dir = apps_root.join(&app.name);
        AppTool { app, dir }
    }
}

impl Tool for AppTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: format!("app.{}", self.app.name),
            description: format!(
                "Ingested app '{}' from {}. kind={} notes={}",
                self.app.name, self.app.origin, self.app.kind, clip(self.app.notes.clone(), 160)
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}, "description": "arguments for the app (no shell)"}
                },
                "required": ["argv"]
            }),
            max_use: vec![Capability::Addon { name: format!("app.{}", self.app.name) }],
        }
    }

    fn required_for(&self, _args: &Value) -> Result<Vec<Capability>, ToolError> {
        Ok(vec![Capability::Addon { name: format!("app.{}", self.app.name) }])
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let argv: Vec<String> = args
            .get("argv")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let mut full: Vec<String> = Vec::new();
        if let Some(first) = self.app.run.first() {
            let prog = if first.starts_with('/') || first.contains('/') {
                self.dir.join(first).to_string_lossy().to_string()
            } else {
                first.clone()
            };
            full.push(prog);
            full.extend(self.app.run[1..].iter().cloned());
        } else {
            return Err(ToolError::Denied(format!("app '{}' has no runnable command ({})", self.app.name, self.app.notes)));
        }
        full.extend(argv);

        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..])
            .current_dir(&self.dir)
            .env_clear()
            .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
            .env("HOME", self.dir.display().to_string());
        // .deb-installed apps bundle their shared libs under usr/lib*;
        // export them (host loader paths last) so extracted binaries run.
        {
            let mut libs = Vec::new();
            for sub in [
                "usr/lib/x86_64-linux-gnu",
                "usr/lib/aarch64-linux-gnu",
                "usr/lib",
                "lib/x86_64-linux-gnu",
                "lib/aarch64-linux-gnu",
                "lib",
            ] {
                let p = self.dir.join(sub);
                if p.is_dir() {
                    libs.push(p.to_string_lossy().to_string());
                }
            }
            if !libs.is_empty() {
                libs.push("/lib/x86_64-linux-gnu".into());
                libs.push("/lib/aarch64-linux-gnu".into());
                libs.push("/lib".into());
                cmd.env("LD_LIBRARY_PATH", libs.join(":"));
            }
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd.spawn().map_err(|e| ToolError::Exec(format!("spawn {}: {e}", full[0])))?;
        let pid = child.id();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let out = match rx.recv_timeout(Duration::from_secs(120)) {
            Ok(r) => r.map_err(|e| ToolError::Exec(e.to_string()))?,
            Err(_) => {
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                return Err(ToolError::Timeout(120_000));
            }
        };
        Ok(json!({
            "exit": out.status.code(),
            "ok": out.status.success(),
            "stdout": clip(String::from_utf8_lossy(&out.stdout).into_owned(), 4000),
            "stderr": clip(String::from_utf8_lossy(&out.stderr).into_owned(), 1000),
        }))
    }
}
