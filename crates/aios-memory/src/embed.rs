use std::time::Duration;

use serde_json::{json, Value};

/// OpenAI-compatible embedding client (llama.cpp, Ollama, tei, remote).
/// Optional by design: the memory subsystem degrades to keyword recall.
#[derive(Debug, Clone)]
pub struct Embedder {
    pub base_url: String,
    pub model: String,
}

impl Embedder {
    pub fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let url = format!("{}/embeddings", self.base_url.trim_end_matches('/'));
        let body = json!({ "model": self.model, "input": texts });
        let resp = ureq::post(&url)
            .timeout(Duration::from_secs(20))
            .send_json(body)
            .map_err(|e| e.to_string())?;
        let v: Value = resp.into_json().map_err(|e| e.to_string())?;
        let data = v.get("data").and_then(Value::as_array).ok_or("no data array")?;
        let mut out = Vec::with_capacity(data.len());
        for d in data {
            let emb = d.get("embedding").and_then(Value::as_array).ok_or("no embedding")?;
            out.push(emb.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect());
        }
        Ok(out)
    }

    pub fn embed_one(&self, text: &str) -> Option<Vec<f32>> {
        self.embed(&[text.to_string()]).ok().and_then(|mut v| v.pop())
    }
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for i in 0..a.len() {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

#[cfg(test)]
mod tests {
    use super::cosine;

    #[test]
    fn cosine_basics() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert_eq!(cosine(&[], &[1.0]), 0.0);
    }
}
