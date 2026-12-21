use std::sync::Arc;

use serde_json::{json, Value};

use aivon_core::{clip, Capability, Tool, ToolError, ToolManifest};

use crate::embed::{cosine, Embedder};
use crate::store::{Episode, Store};

/// The memory tool: OS-level episodic recall surface.
pub struct MemoryTool {
    store: Arc<Store>,
    embedder: Option<Embedder>,
}

impl MemoryTool {
    pub fn new(store: Arc<Store>, embedder: Option<Embedder>) -> MemoryTool {
        MemoryTool { store, embedder }
    }
}

impl Tool for MemoryTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "memory".into(),
            description: format!(
                "OS memory subsystem (episodic store). ops: remember{{text,kind?}}, recall{{query,k?}}, forget{{id}}, stats{{}}. Recall mode: {}.",
                if self.embedder.is_some() { "vector with keyword fallback" } else { "keyword (no embedder configured)" }
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "op": {"type": "string", "enum": ["remember", "recall", "forget", "stats"]},
                    "text": {"type": "string"},
                    "kind": {"type": "string"},
                    "query": {"type": "string"},
                    "k": {"type": "integer"},
                    "id": {"type": "string"},
                },
                "required": ["op"]
            }),
            max_use: vec![Capability::Memory { read: true, write: true }],
        }
    }

    fn required_for(&self, args: &Value) -> Result<Vec<Capability>, ToolError> {
        let op = args.get("op").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("op required".into()))?;
        Ok(match op {
            "remember" | "forget" => vec![Capability::Memory { read: true, write: true }],
            "recall" | "stats" => vec![Capability::Memory { read: true, write: false }],
            other => return Err(ToolError::BadArgs(format!("unknown op '{other}'"))),
        })
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let op = args.get("op").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("op required".into()))?;
        match op {
            "remember" => {
                let text = args.get("text").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("text required".into()))?;
                let kind = args.get("kind").and_then(Value::as_str).unwrap_or("note");
                let ep = Episode::new(kind, text);
                let ep = if let Some(emb) = &self.embedder {
                    Episode { embedding: emb.embed_one(text), ..ep }
                } else {
                    ep
                };
                let saved = self.store.append(ep).map_err(|e| ToolError::Io(e.to_string()))?;
                Ok(json!({ "id": saved.id, "stored": true, "embedded": saved.embedding.is_some() }))
            }
            "recall" => {
                let query = args.get("query").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("query required".into()))?;
                let k = args.get("k").and_then(Value::as_u64).unwrap_or(5).clamp(1, 20) as usize;
                let mut hits: Vec<(f32, Episode)> = Vec::new();

                let mut vectorized = false;
                if let Some(emb) = &self.embedder {
                    if let Some(qv) = emb.embed_one(query) {
                        vectorized = true;
                        for e in self.store.all() {
                            if let Some(ev) = &e.embedding {
                                let sc = cosine(&qv, ev);
                                if sc > 0.05 {
                                    hits.push((sc, e));
                                }
                            }
                        }
                    }
                }
                if hits.is_empty() {
                    hits = self.store.recall_keyword(query, k);
                }
                hits.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
                hits.truncate(k);
                Ok(json!({
                    "mode": if vectorized && !hits.is_empty() { "vector+fallback" } else { "keyword" },
                    "hits": hits.into_iter().map(|(score, e)| json!({
                        "id": e.id, "kind": e.kind, "ts": e.ts,
                        "score": (score * 1000.0).round() / 1000.0,
                        "text": clip(e.text, 400),
                    })).collect::<Vec<_>>(),
                }))
            }
            "forget" => {
                let id = args.get("id").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("id required".into()))?;
                let removed = self.store.remove(id).map_err(|e| ToolError::Io(e.to_string()))?;
                Ok(json!({ "id": id, "removed": removed }))
            }
            "stats" => {
                let all = self.store.all();
                Ok(json!({
                    "episodes": all.len(),
                    "with_embeddings": all.iter().filter(|e| e.embedding.is_some()).count(),
                    "kinds": all.iter().fold(json!({}), |mut acc, e| {
                        let c = acc[e.kind.as_str()].as_u64().unwrap_or(0);
                        acc[e.kind.as_str()] = json!(c + 1);
                        acc
                    }),
                }))
            }
            other => Err(ToolError::BadArgs(format!("unknown op '{other}'"))),
        }
    }
}

impl Clone for MemoryTool {
    fn clone(&self) -> MemoryTool {
        MemoryTool { store: Arc::clone(&self.store), embedder: self.embedder.clone() }
    }
}
