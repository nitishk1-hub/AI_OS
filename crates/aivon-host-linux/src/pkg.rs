//! pkg — .deb package installation from Kali/Debian repositories.
//!
//! AivonOS-native software installation, alongside growth ingest (which builds
//! from source). This tool taps an apt-style repo (default: Kali rolling),
//! downloads .deb files, extracts them (ar + tar; gzip in pure Rust, xz/zst
//! via external tooling when present), installs the tree under var/apps/<pkg>/
//! and registers it as an `app.<pkg>` tool through the existing app manifest
//! mechanism — so the agent can immediately use it like any ingested app.
//!
//! Scope (v1, documented honestly):
//!   - no maintainer scripts (postinst etc.) — data files only
//!   - dynamic libs: bundled under the app dir; AppTool exports
//!     LD_LIBRARY_PATH for them. Host glibc must be >= package's.
//!   - dependency resolution is best-effort via the repo index Provides:
//!
//! Legal: packages are fetched at runtime from the operator-configured repo
//! (never redistributed by AivonOS); each install reports the package's license
//! from its metadata. See aivon_core::legal for the full policy.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

use aivon_core::{clip, Capability, Tool, ToolError, ToolManifest};

const DEFAULT_REPO: &str = "http://http.kali.org/kali";
const DEFAULT_SUITE: &str = "kali-rolling";
const DEFAULT_COMPONENT: &str = "main";
const MAX_DEB_BYTES: u64 = 200 * 1024 * 1024; // 200 MiB sanity cap

#[derive(Debug, Clone)]
pub struct PkgConfig {
    pub repo_base: String,
    pub suite: String,
    pub component: String,
    pub root: PathBuf, // workspace root (var/apps, var/pkg live under it)
}

impl Default for PkgConfig {
    fn default() -> Self {
        PkgConfig {
            repo_base: DEFAULT_REPO.into(),
            suite: DEFAULT_SUITE.into(),
            component: DEFAULT_COMPONENT.into(),
            root: PathBuf::from("."),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct PkgIndexEntry {
    package: String,
    version: String,
    depends: String,
    filename: String,
    description: String,
    section: String,
    provides: Vec<String>,
}

pub struct PkgTool {
    cfg: PkgConfig,
    agent: ureq::Agent,
}

fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "arm" => "armhf",
        other => other,
    }
}

impl PkgTool {
    pub fn new(cfg: PkgConfig) -> PkgTool {
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(60))
            .build();
        PkgTool { cfg, agent }
    }

    fn pkg_dir(&self) -> PathBuf {
        self.cfg.root.join("var/pkg")
    }

    fn apps_dir(&self) -> PathBuf {
        self.cfg.root.join("var/apps")
    }

    fn index_path(&self) -> PathBuf {
        self.pkg_dir().join(format!("Packages-{}.gz", host_arch()))
    }

    /// Fetch (or reuse cached) package index for the host arch.
    fn index(&self, refresh: bool) -> Result<Vec<PkgIndexEntry>, ToolError> {
        let path = self.index_path();
        fs::create_dir_all(self.pkg_dir()).map_err(|e| ToolError::Io(e.to_string()))?;
        let fresh = !refresh && path.exists();
        if !fresh {
            let url = format!(
                "{}/dists/{}/{}/binary-{}/Packages.gz",
                self.cfg.repo_base.trim_end_matches('/'),
                self.cfg.suite,
                self.cfg.component,
                host_arch()
            );
            let mut resp = self.agent.get(&url).call()
                .map_err(|e| ToolError::Denied(format!("index fetch failed ({url}): {}", clip(e.to_string(), 140))))?;
            let mut buf = Vec::new();
            resp.into_reader().take(MAX_DEB_BYTES).read_to_end(&mut buf)
                .map_err(|e| ToolError::Io(format!("index read: {e}")))?;
            fs::write(&path, &buf).map_err(|e| ToolError::Io(e.to_string()))?;
        }
        let gz = fs::read(&path).map_err(|e| ToolError::Io(e.to_string()))?;
        let mut dec = flate2::read::GzDecoder::new(gz.as_slice());
        let mut text = String::new();
        dec.read_to_string(&mut text).map_err(|e| ToolError::Io(format!("index decode: {e}")))?;

        let mut out = Vec::new();
        let mut cur = PkgIndexEntry::default();
        let mut has = false;
        let mut last_key = String::new();
        for line in text.lines() {
            if line.is_empty() {
                if has {
                    out.push(cur.clone());
                }
                cur = PkgIndexEntry::default();
                has = false;
                continue;
            }
            if line.starts_with(' ') || line.starts_with('\t') {
                // continuation of the previous field's value
                if last_key == "Description" {
                    cur.description.push(' ');
                    cur.description.push_str(line.trim());
                }
                continue;
            }
            let Some((k, v)) = line.split_once(':') else { continue };
            let v = v.trim().to_string();
            last_key = k.to_string();
            has = true;
            match k {
                "Package" => cur.package = v,
                "Version" => cur.version = v,
                "Depends" => cur.depends = v,
                "Filename" => cur.filename = v,
                "Description" => cur.description = v,
                "Section" => cur.section = v,
                "Provides" => {
                    for p in v.split(',') {
                        let p = p.split('(').next().unwrap_or(p).trim().to_string();
                        if !p.is_empty() {
                            cur.provides.push(p);
                        }
                    }
                }
                _ => {}
            }
        }
        if has {
            out.push(cur);
        }
        Ok(out)
    }

    fn find<'a>(&self, index: &'a [PkgIndexEntry], name: &str) -> Option<&'a PkgIndexEntry> {
        index.iter().find(|e| e.package == name)
    }

    /// Parse a .deb (ar archive) and extract data.tar.* into `dest`.
    fn extract_deb(deb_path: &Path, dest: &Path) -> Result<(), ToolError> {
        let raw = fs::read(deb_path).map_err(|e| ToolError::Io(e.to_string()))?;
        if &raw[..8] != b"!<arch>\n" {
            return Err(ToolError::BadArgs("not a .deb (bad ar magic)".into()));
        }
        let mut pos = 8;
        let mut data_member: Option<(usize, usize, String)> = None; // (offset, size, name)
        while pos + 60 <= raw.len() {
            let header = &raw[pos..pos + 60];
            let name = String::from_utf8_lossy(&header[0..16]).trim().to_string();
            let size: usize = String::from_utf8_lossy(&header[48..58])
                .trim()
                .parse()
                .map_err(|_| ToolError::BadArgs("bad ar header".into()))?;
            let body = pos + 60;
            if body + size > raw.len() {
                break;
            }
            if name.starts_with("data.tar") {
                data_member = Some((body, size, name));
            }
            pos = body + size + (size % 2); // ar pads to even
        }
        let (off, size, name) = data_member.ok_or_else(|| ToolError::BadArgs("no data.tar member in .deb".into()))?;
        let blob = &raw[off..off + size];

        fs::create_dir_all(dest).map_err(|e| ToolError::Io(e.to_string()))?;
        if name.ends_with(".gz") {
            let dec = flate2::read::GzDecoder::new(blob);
            let mut ar = tar::Archive::new(dec);
            ar.set_preserve_permissions(true);
            ar.unpack(dest).map_err(|e| ToolError::Exec(format!("tar(gz) extract: {e}")))?;
        } else if name.ends_with(".xz") || name.ends_with(".lzma") {
            Self::extract_with_pipe(blob, &["xz", "-dc"], dest, "xz")?;
        } else if name.ends_with(".zst") {
            Self::extract_with_pipe(blob, &["zstd", "-dc"], dest, "zstd")?;
        } else if name.ends_with(".bz2") {
            Self::extract_with_pipe(blob, &["bzip2", "-dc"], dest, "bzip2")?;
        } else {
            return Err(ToolError::BadArgs(format!("unsupported data compression: {name}")));
        }
        Ok(())
    }

    /// Pipe a compressed blob through an external decompressor into tar.
    /// Used for xz/zstd/bzip2 when the standalone tree lacks native decoders.
    fn extract_with_pipe(blob: &[u8], dec: &[&str], dest: &Path, tool: &str) -> Result<(), ToolError> {
        let mut child = Command::new(dec[0])
            .args(&dec[1..])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| {
                ToolError::Exec(format!(
                    "'{tool}' not available on this system — extract on a host with {tool}, or use a gzip-compressed package, or install via growth ingest (source build)"
                ))
            })?;
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().ok_or_else(|| ToolError::Exec("spawn failed".into()))?;
            stdin.write_all(blob).map_err(|e| ToolError::Exec(format!("{tool} write: {e}")))?;
        }
        let stdout = child.stdout.take().ok_or_else(|| ToolError::Exec("spawn failed".into()))?;
        let mut ar = tar::Archive::new(stdout);
        ar.set_preserve_permissions(true);
        ar.unpack(dest).map_err(|e| ToolError::Exec(format!("tar({tool}) extract: {e}")))?;
        let ok = child.wait().map(|s| s.success()).unwrap_or(false);
        if !ok {
            return Err(ToolError::Exec(format!("{tool} failed")));
        }
        Ok(())
    }

    /// Find the primary executable of an extracted tree.
    fn primary_exe(tree: &Path, pkg: &str) -> Option<PathBuf> {
        for sub in ["usr/bin", "bin", "usr/sbin", "sbin"] {
            let dir = tree.join(sub);
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            let mut execs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    fs::metadata(p)
                        .map(|m| m.is_file() && is_executable_mode(m))
                        .unwrap_or(false)
                })
                .collect();
            if execs.is_empty() {
                continue;
            }
            execs.sort();
            if let Some(exact) = execs.iter().find(|p| p.file_name().map(|n| n == pkg).unwrap_or(false)) {
                return Some(exact.strip_prefix(tree).unwrap_or(exact).to_path_buf());
            }
            return Some(execs[0].strip_prefix(tree).unwrap_or(&execs[0]).to_path_buf());
        }
        None
    }

    fn license_of(tree: &Path, pkg: &str) -> String {
        for cand in [
            tree.join(format!("usr/share/doc/{pkg}/copyright")),
            tree.join(format!("usr/share/doc/{}/copyright", pkg)),
        ] {
            if let Ok(text) = fs::read_to_string(&cand) {
                for line in text.lines() {
                    let up = line.to_ascii_uppercase();
                    if up.contains("LICENSE:") || up.starts_with("ON THE SAME TIME") || up.contains("MIT") || up.contains("GPL") || up.contains("APACHE") || up.contains("BSD") {
                        return clip(line.trim().to_string(), 200);
                    }
                }
            }
        }
        "unknown (see usr/share/doc)".into()
    }

    fn install_one(&self, index: &[PkgIndexEntry], entry: &PkgIndexEntry, depth: u32) -> Result<Value, ToolError> {
        let name = &entry.package;
        let app_dir = self.apps_dir().join(name);
        if app_dir.join("_installed").exists() {
            return Ok(json!({"package": name, "status": "already installed", "version": entry.version}));
        }
        if entry.filename.is_empty() {
            return Err(ToolError::BadArgs(format!("{name}: no filename in index")));
        }
        let url = format!("{}/{}", self.cfg.repo_base.trim_end_matches('/'), entry.filename);
        let cache = self.pkg_dir().join(format!("{}-{}.deb", name, entry.version.replace(':', "_")));
        if !cache.exists() {
            fs::create_dir_all(self.pkg_dir()).map_err(|e| ToolError::Io(e.to_string()))?;
            let mut resp = self.agent.get(&url).call()
                .map_err(|e| ToolError::Denied(format!("download {url} failed: {}", clip(e.to_string(), 140))))?;
            let mut buf = Vec::new();
            resp.into_reader().take(MAX_DEB_BYTES).read_to_end(&mut buf)
                .map_err(|e| ToolError::Io(format!("download read: {e}")))?;
            fs::write(&cache, &buf).map_err(|e| ToolError::Io(e.to_string()))?;
        }

        // extract into a staging dir, then move into place
        let stage = self.pkg_dir().join(format!(".stage-{name}"));
        let _ = fs::remove_dir_all(&stage);
        Self::extract_deb(&cache, &stage)?;

        let exe = Self::primary_exe(&stage, name);
        let license = Self::license_of(&stage, name);

        if app_dir.exists() {
            let _ = fs::remove_dir_all(&app_dir);
        }
        fs::rename(&stage, &app_dir).map_err(|e| ToolError::Io(e.to_string()))?;
        fs::write(app_dir.join("_installed"), format!("{} {}\n{}", name, entry.version, url)).ok();

        // register as an app tool via the existing manifest mechanism
        let meta_dir = self.apps_dir().join("_meta");
        fs::create_dir_all(&meta_dir).map_err(|e| ToolError::Io(e.to_string()))?;
        let run = exe
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| String::new());
        let run_field: Vec<String> = if run.is_empty() { vec![] } else { vec![run.clone()] };
        let meta = json!({
            "name": name,
            "origin": url,
            "kind": "deb",
            "run": run_field,
            "notes": format!("installed from {} {} ({}/{}); license: {}",
                self.cfg.repo_base, entry.version, self.cfg.suite, host_arch(), license),
        });
        fs::write(meta_dir.join(format!("{name}.json")), serde_json::to_string_pretty(&meta).unwrap())
            .map_err(|e| ToolError::Io(e.to_string()))?;

        // best-effort dependency install (library deps resolvable via Provides)
        let mut deps_done = Vec::new();
        if depth < 6 {
            for dep in entry.depends.split(',') {
                let dep = dep.split('(').next().unwrap_or(dep).trim();
                let dep = dep.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
                if dep.is_empty() || !dep.starts_with("lib") {
                    continue; // skip versioned/non-lib deps (libc6 etc. come from host)
                }
                if let Some(dentry) = self.find_provides(index, dep) {
                    if dentry.package != *name && !self.apps_dir().join(&dentry.package).join("_installed").exists() {
                        match self.install_one(index, dentry, depth + 1) {
                            Ok(_) => deps_done.push(dentry.package.clone()),
                            Err(_) => deps_done.push(format!("{}(failed)", dentry.package)),
                        }
                    }
                }
            }
        }

        Ok(json!({
            "package": name,
            "version": entry.version,
            "status": "installed",
            "app_tool": format!("app.{name}"),
            "exe": run,
            "license": license,
            "deps_installed": deps_done,
            "note": "available as app.<name> after restart (or immediately via growth app hook)",
        }))
    }

    fn find_provides<'a>(&self, index: &'a [PkgIndexEntry], lib: &str) -> Option<&'a PkgIndexEntry> {
        index.iter().find(|e| e.provides.iter().any(|p| p == lib))
    }
}

fn is_executable_mode(m: fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode() & 0o111 != 0
}

impl Tool for PkgTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "pkg".into(),
            description: format!(
                "Install software from the {} repo ({}/{}, arch {}): search, info, install (with best-effort deps), list, remove, license. Extracted .deb apps become app.<name> tools. Legal: packages fetched at runtime, never redistributed; license reported per install.",
                self.cfg.repo_base, self.cfg.suite, self.cfg.component, host_arch()
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "op": {"enum": ["search", "info", "install", "list", "remove", "license", "refresh"]},
                    "name": {"type": "string"},
                    "query": {"type": "string", "description": "search term for op=search"},
                    "with_deps": {"type": "boolean"}
                },
                "required": ["op"]
            }),
            max_use: vec![Capability::Device { what: "pkg".into() }],
        }
    }

    fn required_for(&self, _args: &Value) -> Result<Vec<Capability>, ToolError> {
        Ok(vec![Capability::Device { what: "pkg".into() }])
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let op = args.get("op").and_then(Value::as_str).unwrap_or("list");
        match op {
            "refresh" => {
                self.index(true)?;
                Ok(json!({"ok": true, "index": "refreshed", "arch": host_arch()}))
            }
            "search" => {
                let q = args.get("query").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
                if q.is_empty() {
                    return Err(ToolError::BadArgs("query required".into()));
                }
                let index = self.index(false)?;
                let hits: Vec<Value> = index
                    .iter()
                    .filter(|e| {
                        e.package.to_ascii_lowercase().contains(&q)
                            || e.description.to_ascii_lowercase().contains(&q)
                    })
                    .take(25)
                    .map(|e| json!({"package": e.package, "version": e.version, "section": e.section, "description": clip(e.description.clone(), 120)}))
                    .collect();
                Ok(json!({"count": hits.len(), "hits": hits, "index_size": index.len()}))
            }
            "info" => {
                let name = args.get("name").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("name required".into()))?;
                let index = self.index(false)?;
                let e = self.find(&index, name).ok_or_else(|| ToolError::BadArgs(format!("{name}: not in index")))?;
                Ok(json!({
                    "package": e.package, "version": e.version, "section": e.section,
                    "depends": e.depends, "provides": e.provides, "description": e.description,
                    "filename": e.filename,
                }))
            }
            "install" => {
                let name = args.get("name").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("name required".into()))?;
                let index = self.index(false)?;
                let e = self.find(&index, name).ok_or_else(|| ToolError::BadArgs(format!("{name}: not in index (try op=refresh)")))?;
                self.install_one(&index, e, 0)
            }
            "list" => {
                let meta = self.apps_dir().join("_meta");
                let mut out = Vec::new();
                if let Ok(rd) = fs::read_dir(&meta) {
                    for e in rd.flatten() {
                        if let Ok(text) = fs::read_to_string(e.path()) {
                            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                                if v.get("kind").and_then(Value::as_str) == Some("deb") {
                                    out.push(json!({
                                        "package": v.get("name"),
                                        "notes": clip(v.get("notes").and_then(Value::as_str).unwrap_or("").to_string(), 160),
                                    }));
                                }
                            }
                        }
                    }
                }
                Ok(json!({"installed_debs": out.len(), "packages": out}))
            }
            "remove" => {
                let name = args.get("name").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("name required".into()))?;
                let app_dir = self.apps_dir().join(name);
                if !app_dir.join("_installed").exists() {
                    return Err(ToolError::BadArgs(format!("{name}: not installed via pkg")));
                }
                fs::remove_dir_all(&app_dir).map_err(|e| ToolError::Io(e.to_string()))?;
                fs::remove_file(self.apps_dir().join("_meta").join(format!("{name}.json"))).ok();
                Ok(json!({"package": name, "status": "removed"}))
            }
            "license" => {
                let name = args.get("name").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("name required".into()))?;
                let tree = self.apps_dir().join(name);
                Ok(json!({"package": name, "license": Self::license_of(&tree, name)}))
            }
            other => Err(ToolError::BadArgs(format!("unknown op: {other}"))),
        }
    }
}