use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Episode {
    pub id: String,
    pub ts: u64,
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub meta: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<Vec<f32>>,
}

impl Episode {
    pub fn new(kind: &str, text: &str) -> Episode {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let mut h = DefaultHasher::new();
        (ts, text).hash(&mut h);
        Episode { id: format!("{:016x}", h.finish()), ts, kind: kind.to_string(), text: text.to_string(), meta: Value::Null, embedding: None }
    }
}

/// Append-only JSONL store with an in-memory cache (bounded).
pub struct Store {
    path: PathBuf,
    cache: Mutex<Vec<Episode>>,
    cap: usize,
}

impl Store {
    pub fn open(path: PathBuf, cap: usize) -> std::io::Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut episodes = Vec::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            for line in raw.lines() {
                if let Ok(e) = serde_json::from_str::<Episode>(line) {
                    episodes.push(e);
                }
            }
            if episodes.len() > cap {
                episodes.drain(0..episodes.len() - cap);
            }
        }
        Ok(Store { path, cache: Mutex::new(episodes), cap })
    }

    pub fn append(&self, mut ep: Episode) -> std::io::Result<Episode> {
        use std::io::Write;
        let bytes = serde_json::to_vec(&ep).map_err(std::io::Error::other)?;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.path)?;
        f.write_all(&bytes)?;
        f.write_all(b"\n")?;
        if let Ok(mut c) = self.cache.lock() {
            if c.len() >= self.cap {
                c.remove(0);
            }
            c.push(ep.clone());
        }
        ep.embedding = None; // don't echo vectors back in results
        Ok(ep)
    }

    pub fn all(&self) -> Vec<Episode> {
        self.cache.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn remove(&self, id: &str) -> std::io::Result<bool> {
        let kept: Vec<Episode> = self.all().into_iter().filter(|e| e.id != id).collect();
        let removed = kept.len() != self.all().len();
        if removed {
            let mut body = Vec::new();
            for e in &kept {
                body.extend(serde_json::to_vec(e).unwrap_or_default());
                body.push(b'\n');
            }
            std::fs::write(&self.path, body)?;
            if let Ok(mut c) = self.cache.lock() {
                *c = kept;
            }
        }
        Ok(removed)
    }

    /// Deterministic keyword recall: term frequency + recency bonus.
    pub fn recall_keyword(&self, query: &str, k: usize) -> Vec<(f32, Episode)> {
        let terms: Vec<String> = query
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.len() > 2)
            .map(str::to_string)
            .collect();
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let mut scored: Vec<(f32, Episode)> = Vec::new();
        for e in self.all() {
            let lower = e.text.to_lowercase();
            let mut score = 0.0f32;
            for t in &terms {
                let hits = lower.matches(t.as_str()).count();
                if hits > 0 {
                    score += 1.0 + (hits as f32).ln();
                }
            }
            if score > 0.0 {
                // recency bonus: max +0.5, halving per ~7 days of age
                let age_ms = now_ms.saturating_sub(e.ts) as f32;
                score += (0.5f32).min(86_400_000.0 * 7.0 / (age_ms + 86_400_000.0));
                scored.push((score, e));
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(k);
        scored
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_recall_ranks_and_persists() {
        let dir = std::env::temp_dir().join(format!("aivon-mem-{}", std::process::id()));
        let store = Store::open(dir.join("ep.jsonl"), 100).unwrap();
        store.append(Episode::new("note", "the GPU scheduler pages model weights to disk")).unwrap();
        store.append(Episode::new("note", "user prefers dark roast coffee")).unwrap();
        let hits = store.recall_keyword("model weights paging", 3);
        assert!(!hits.is_empty());
        assert!(hits[0].1.text.contains("weights"));
        let re = Store::open(dir.join("ep.jsonl"), 100).unwrap();
        assert_eq!(re.all().len(), 2);
        assert!(re.remove(&hits[0].1.id).unwrap());
        assert_eq!(re.all().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
