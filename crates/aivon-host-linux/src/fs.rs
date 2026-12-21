use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};

use aivon_core::{Capability, Tool, ToolError, ToolManifest};

/// Filesystem tool jailed to a canonical root. Absolute paths, `..`, and
/// symlink escapes are rejected before any syscall is made.
pub struct FsTool {
    root: PathBuf, // canonicalized at construction
    max_read: u64,
}

impl FsTool {
    pub fn new(root: &Path, max_read: u64) -> Result<FsTool, ToolError> {
        std::fs::create_dir_all(root).map_err(|e| ToolError::Io(e.to_string()))?;
        let root = root.canonicalize().map_err(|e| ToolError::Io(e.to_string()))?;
        Ok(FsTool { root, max_read })
    }

    pub fn canonical_root(&self) -> &Path {
        &self.root
    }

    /// Map a jail-relative path to a host path, rejecting escapes.
    fn resolve(&self, rel: &str) -> Result<PathBuf, ToolError> {
        let p = Path::new(rel);
        if p.is_absolute() {
            return Err(ToolError::BadArgs(format!(
                "absolute path not allowed: {rel}. Use a JAIL-RELATIVE path like 'crates' or 'notes/x.md'."
            )));
        }
        for c in p.components() {
            if matches!(c, Component::ParentDir) {
                return Err(ToolError::BadArgs(format!(
                    "'..' not allowed: {rel}. All paths stay inside the jail root."
                )));
            }
        }
        let joined = self.root.join(p);
        // Canonicalize the deepest existing ancestor so a symlinked
        // component (even for paths that don't exist yet) cannot redirect
        // the operation outside the jail.
        let probe = if joined.exists() {
            joined.clone()
        } else {
            joined
                .ancestors()
                .find(|a| a.exists())
                .map(PathBuf::from)
                .unwrap_or_else(|| self.root.clone())
        };
        let canon = probe.canonicalize().map_err(|e| ToolError::Io(e.to_string()))?;
        if !canon.starts_with(&self.root) {
            return Err(ToolError::BadArgs(format!("path escapes jail via symlink: {rel}")));
        }
        Ok(joined)
    }
}

impl Tool for FsTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "fs".into(),
            description: format!(
                "Read, write, list, delete files confined to the jail root '{}' (paths are jail-relative; no '..').",
                self.root.display()
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["read", "write", "list", "delete"]},
                    "path": {"type": "string", "description": "jail-relative path, e.g. 'notes/todo.md'"},
                    "content": {"type": "string", "description": "required for op=write"}
                },
                "required": ["op", "path"]
            }),
            max_use: vec![Capability::Fs {
                root: self.root.display().to_string(),
                read: true,
                write: true,
            }],
        }
    }

    fn required_for(&self, args: &Value) -> Result<Vec<Capability>, ToolError> {
        let op = args
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::BadArgs("op is required".into()))?;
        let write = matches!(op, "write" | "delete");
        Ok(vec![Capability::Fs {
            root: self.root.display().to_string(),
            read: true,
            write,
        }])
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let op = args
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::BadArgs("op is required".into()))?;
        let rel = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::BadArgs("path is required".into()))?;
        let p = self.resolve(rel)?;
        match op {
            "read" => {
                let meta = std::fs::metadata(&p).map_err(|e| ToolError::Io(e.to_string()))?;
                if meta.is_dir() {
                    return Err(ToolError::BadArgs(format!("'{rel}' is a directory; use op=list")));
                }
                let bytes = std::fs::read(&p).map_err(|e| ToolError::Io(e.to_string()))?;
                let take = bytes.len().min(self.max_read as usize);
                Ok(json!({
                    "path": rel,
                    "size": bytes.len(),
                    "truncated": bytes.len() > take,
                    "content": String::from_utf8_lossy(&bytes[..take]).into_owned(),
                }))
            }
            "write" => {
                let content = args
                    .get("content")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ToolError::BadArgs("content is required for write".into()))?;
                if let Some(dir) = p.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| ToolError::Io(e.to_string()))?;
                }
                std::fs::write(&p, content.as_bytes()).map_err(|e| ToolError::Io(e.to_string()))?;
                Ok(json!({ "path": rel, "bytes_written": content.len() }))
            }
            "list" => {
                let mut entries = Vec::new();
                for e in std::fs::read_dir(&p).map_err(|er| ToolError::Io(format!("{er} ({rel})")))? {
                    let e = e.map_err(|e| ToolError::Io(e.to_string()))?;
                    let ft = e.file_type().map_err(|e| ToolError::Io(e.to_string()))?;
                    entries.push(json!({
                        "name": e.file_name().to_string_lossy(),
                        "kind": if ft.is_dir() { "dir" } else if ft.is_file() { "file" } else { "link/other" },
                        "size": e.metadata().map(|m| m.len()).unwrap_or(0),
                    }));
                }
                entries.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
                Ok(json!({ "path": rel, "count": entries.len(), "entries": entries }))
            }
            "delete" => {
                std::fs::remove_file(&p).map_err(|e| ToolError::Io(e.to_string()))?;
                Ok(json!({ "path": rel, "deleted": true }))
            }
            other => Err(ToolError::BadArgs(format!("unknown op '{other}'"))),
        }
    }
}
