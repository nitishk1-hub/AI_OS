use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Append-only JSONL audit log: every syscall through the bus lands here.
/// In the full OS this becomes the kernel event ring.
pub struct Audit {
    path: PathBuf,
    file: Mutex<std::fs::File>,
}

impl Audit {
    pub fn open(path: PathBuf) -> std::io::Result<Audit> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Audit {
            path,
            file: Mutex::new(file),
        })
    }

    pub fn record(&self, actor: &str, tool: &str, args: &str, ok: bool, detail: &str, ms: u64) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let line = serde_json::json!({
            "ts": ts, "actor": actor, "tool": tool,
            "args": args, "ok": ok, "detail": detail, "ms": ms,
        });
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }

    pub fn tail(&self, n: usize) -> Vec<String> {
        let Ok(all) = std::fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        all.lines().rev().take(n).map(String::from).collect::<Vec<_>>().into_iter().rev().collect()
    }
}
