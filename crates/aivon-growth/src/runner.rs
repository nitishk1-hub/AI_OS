//! Live add-on tools: bus-facing wrappers with built-in self-healing.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use aivon_core::{Capability, Tool, ToolError, ToolManifest};
use aivon_memory::{Episode, Store as MemoryStore};

use crate::model::Addon;
use crate::pipeline::{run_once, GrowthStore};

/// Consecutive failures before the tool tries to heal itself.
pub const HEAL_AFTER: u32 = 3;

pub struct AddonCallTool {
    addon: Addon,
    bin: Mutex<PathBuf>,
    fails: AtomicU32,
    store: Arc<GrowthStore>,
    lessons: Option<Arc<MemoryStore>>,
}

impl AddonCallTool {
    pub fn new(addon: Addon, bin: PathBuf, store: Arc<GrowthStore>, lessons: Option<Arc<MemoryStore>>) -> Arc<AddonCallTool> {
        Arc::new(AddonCallTool { addon, bin: Mutex::new(bin), fails: AtomicU32::new(0), store, lessons })
    }

    fn note(&self, text: &str) {
        if let Some(mem) = &self.lessons {
            let _ = mem.append(Episode::new("lesson", text));
        }
    }

    fn current_bin(&self) -> PathBuf {
        self.bin.lock().map(|b| b.clone()).unwrap_or_default()
    }

    /// Self-heal: swap to the last known-good build, then try again once.
    fn try_heal(&self, err: &str) {
        let n = self.fails.fetch_add(1, Ordering::SeqCst) + 1;
        self.store.write_state(&self.addon.name, n, err);
        if n >= HEAL_AFTER {
            match self.store.rollback(&self.addon.name) {
                Ok(bin) => {
                    if let Ok(mut b) = self.bin.lock() {
                        *b = bin;
                    }
                    self.fails.store(0, Ordering::SeqCst);
                    self.note(&format!("addon '{}' healed itself: rolled back after {n} failures ({})", self.addon.name, aivon_core::clip(err.to_string(), 140)));
                }
                Err(e) => {
                    self.note(&format!("addon '{}' needs quarantine: {n} failures and rollback failed: {}", self.addon.name, aivon_core::clip(e, 140)));
                }
            }
        }
    }
}

impl Tool for AddonCallTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: format!("addon.{}", self.addon.name),
            description: format!("Runtime-grown organ '{}'. {}", self.addon.name, self.addon.description),
            input_schema: self.addon.input_hint.clone(),
            max_use: vec![Capability::Addon { name: self.addon.name.clone() }],
        }
    }

    fn required_for(&self, _args: &Value) -> Result<Vec<Capability>, ToolError> {
        Ok(vec![Capability::Addon { name: self.addon.name.clone() }])
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let bin = self.current_bin();
        match run_once(&self.addon, &bin, &args, 0) {
            Ok(v) => {
                self.fails.store(0, Ordering::SeqCst);
                Ok(v.get("result").cloned().unwrap_or(v))
            }
            Err(e) => {
                self.try_heal(&e);
                Err(ToolError::Exec(format!("addon '{}': {}", self.addon.name, e)))
            }
        }
    }
}
