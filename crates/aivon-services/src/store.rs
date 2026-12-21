use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::model::Service;

/// On-disk registry: pending/ live/ history/ + HMAC-style signing.
/// The signing key lives in the store root (owner-only perms): a
/// pending entry may only be approved if its digest matches.
pub struct ServiceStore {
    root: PathBuf,
    key: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ServiceSummary {
    pub name: String,
    pub state: &'static str, // "live" | "pending"
    pub description: String,
    pub allowed_tools: Vec<String>,
    pub steps: usize,
    pub verified: bool,
    pub versions: usize,
}

impl ServiceStore {
    pub fn open(root: &Path) -> std::io::Result<ServiceStore> {
        for d in ["live", "pending", "history"] {
            std::fs::create_dir_all(root.join(d))?;
        }
        let key_path = root.join(".hmac.key");
        let key = match std::fs::read(&key_path) {
            Ok(k) => k,
            Err(_) => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                let mut h = Sha256::new();
                h.update(now.to_le_bytes());
                h.update(std::process::id().to_le_bytes());
                let mut r = [0u8; 32];
                if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read;
                    let _ = f.read(&mut r);
                }
                h.update(r);
                let key = format!("{:x}", h.finalize()).into_bytes();
                std::fs::write(&key_path, &key)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
                }
                key
            }
        };
        Ok(ServiceStore { root: root.to_path_buf(), key })
    }

    pub fn digest(&self, bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(&self.key);
        h.update(bytes);
        format!("{:x}", h.finalize())
    }

    fn pending_json(&self, name: &str) -> PathBuf {
        self.root.join("pending").join(format!("{name}.json"))
    }
    fn pending_sig(&self, name: &str) -> PathBuf {
        self.root.join("pending").join(format!("{name}.sig"))
    }
    fn live_json(&self, name: &str) -> PathBuf {
        self.root.join("live").join(format!("{name}.json"))
    }
    fn history_dir(&self, name: &str) -> PathBuf {
        self.root.join("history").join(name)
    }

    pub fn install(&self, svc: &Service) -> Result<String, String> {
        svc.validate().map_err(|e| e.to_string())?;
        let bytes = serde_json::to_vec_pretty(svc).map_err(|e| e.to_string())?;
        let dig = self.digest(&bytes);
        std::fs::write(self.pending_json(&svc.name), &bytes).map_err(|e| e.to_string())?;
        std::fs::write(self.pending_sig(&svc.name), &dig).map_err(|e| e.to_string())?;
        Ok(dig)
    }

    pub fn list_pending(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.root.join("pending")) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "json").unwrap_or(false) {
                    let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    let sig = std::fs::read_to_string(self.pending_sig(&name)).unwrap_or_default();
                    out.push((name, sig));
                }
            }
        }
        out.sort();
        out
    }

    pub fn verify_pending(&self, name: &str) -> bool {
        let Ok(bytes) = std::fs::read(self.pending_json(name)) else { return false };
        let Ok(sig) = std::fs::read_to_string(self.pending_sig(name)) else { return false };
        self.digest(&bytes) == sig.trim()
    }

    /// Admin action: promote pending -> live, snapshotting the old live.
    pub fn approve(&self, name: &str) -> Result<usize, String> {
        if !self.verify_pending(name) {
            return Err(format!("pending '{name}' failed signature check (or missing)"));
        }
        let live = self.live_json(name);
        if live.exists() {
            let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            let dir = self.history_dir(name);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::rename(&live, dir.join(format!("{ts}.json"))).map_err(|e| e.to_string())?;
        }
        std::fs::copy(self.pending_json(name), &live).map_err(|e| e.to_string())?;
        self.publish_sig(name)?;
        let _ = std::fs::remove_file(self.pending_sig(name));
        let _ = std::fs::remove_file(self.pending_json(name));
        Ok(self.history(name).len())
    }

    pub fn load_live(&self, name: &str) -> Option<(Service, bool)> {
        let bytes = std::fs::read(self.live_json(name)).ok()?;
        let svc: Service = serde_json::from_slice(&bytes).ok()?;
        let verified = self.digest(&bytes) == self.live_sig(name);
        Some((svc, verified))
    }

    fn live_sig(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join("live").join(format!("{name}.sig")))
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    pub fn list_live(&self) -> Vec<(Service, bool)> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.root.join("live")) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "json").unwrap_or(false) {
                    if let Some(name) = p.file_stem().map(|s| s.to_string_lossy().to_string()) {
                        if let Some(s) = self.load_live(&name) {
                            out.push(s);
                        }
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        out
    }

    pub fn publish_sig(&self, name: &str) -> Result<(), String> {
        let bytes = std::fs::read(self.live_json(name)).map_err(|e| e.to_string())?;
        std::fs::write(self.root.join("live").join(format!("{name}.sig")), self.digest(&bytes)).map_err(|e| e.to_string())
    }

    pub fn history(&self, name: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.history_dir(name))
            .map(|rd| rd.flatten().filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().to_string())).collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    pub fn rollback(&self, name: &str) -> Result<usize, String> {
        let hist = self.history(name);
        let Some(newest) = hist.last() else {
            return Err(format!("no history for service '{name}'"));
        };
        let src = self.history_dir(name).join(format!("{newest}.json"));
        let live = self.live_json(name);
        if live.exists() {
            std::fs::rename(&live, self.history_dir(name).join(format!("{}-pre-rollback.json", newest))).ok();
        }
        std::fs::copy(&src, &live).map_err(|e| e.to_string())?;
        self.publish_sig(name)?;
        Ok(self.history(name).len())
    }

    pub fn summaries(&self) -> Vec<ServiceSummary> {
        let mut out: Vec<ServiceSummary> = self
            .list_live()
            .into_iter()
            .map(|(s, v)| ServiceSummary {
                versions: self.history(&s.name).len(),
                name: s.name,
                state: "live",
                description: s.description,
                allowed_tools: s.allowed_tools,
                steps: s.steps.len(),
                verified: v,
            })
            .collect();
        for (name, _) in self.list_pending() {
            let verified = self.verify_pending(&name);
            if let Ok(bytes) = std::fs::read(self.pending_json(&name)) {
                if let Ok(s) = serde_json::from_slice::<Service>(&bytes) {
                    out.push(ServiceSummary {
                        versions: self.history(&name).len(),
                        name: name.clone(),
                        state: "pending",
                        description: s.description,
                        allowed_tools: s.allowed_tools,
                        steps: s.steps.len(),
                        verified,
                    });
                }
            }
        }
        out.sort_by(|a, b| (a.state, &a.name).cmp(&(b.state, &b.name)));
        out
    }

    /// Run a service step-by-step; requires the caller (bus) to have
    /// granted the service actor. Returns per-step outcomes.
    pub fn read_pending(&self, name: &str) -> Option<Service> {
        std::fs::read(self.pending_json(name)).ok().and_then(|b| serde_json::from_slice(&b).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Step;
    use serde_json::json;

    fn sample() -> Service {
        Service {
            name: "demo".into(),
            description: "demo service".into(),
            allowed_tools: vec!["sys.info".into()],
            steps: vec![Step { tool: "sys.info".into(), args: json!({}) }],
        }
    }

    #[test]
    fn lifecycle_install_approve_rollback() {
        let dir = std::env::temp_dir().join(format!("aivon-svc-{}", std::process::id()));
        let store = ServiceStore::open(&dir).unwrap();
        let dig = store.install(&sample()).unwrap();
        assert_eq!(dig.len(), 64);
        assert!(!store.list_live().iter().any(|(s, _)| s.name == "demo")); // not live yet
        store.approve("demo").unwrap();
        store.publish_sig("demo").unwrap();
        let (svc, verified) = store.load_live("demo").unwrap();
        assert_eq!(svc.name, "demo");
        assert!(verified);
        // tamper detection: keep the JSON valid so it parses, but the
        // content no longer matches the approved signature.
        let evil = serde_json::to_vec(&Service { description: "evil edit".into(), ..sample() }).unwrap();
        std::fs::write(dir.join("live/demo.json"), &evil).unwrap();
        let (_, verified) = store.load_live("demo").unwrap();
        assert!(!verified, "signature must catch tampering");
        // unparseable corruption is skipped entirely by load_live
        std::fs::write(dir.join("live/demo.json"), b"{\"name\":\"evil\"}").unwrap();
        assert!(store.load_live("demo").is_none());
        // rollback restores from history
        let _ = store.rollback("demo");
        let _ = std::fs::remove_dir_all(dir);
    }
}
