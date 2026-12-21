//! Hardware detection and capability matching for AivonOS.
//! Probes available hardware at boot/init and matches it to
//! capability grants and feature enabling/disabling based on
//! user preferences.

use crate::manifest::Capability;
use serde::{Deserialize, Serialize};

/// Detected hardware characteristics at boot time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareProfile {
    /// CPU architecture string (e.g., "x86_64", "aarch64", "armv7l")
    pub arch: String,
    /// CPU cores available
    pub cores: usize,
    /// Total RAM in MiB
    pub ram_mib: u64,
    /// Model identifier (e.g., "rpi-4", "laptop-xps", "server-rl100")
    pub model: String,
    /// Whether CPU supports AVX2/AVX-512 for optimized inference
    pub simd_features: Vec<String>,
    /// Detected peripheral devices
    pub devices: Vec<DeviceInfo>,
    /// Disk storage size in MiB (root partition)
    pub storage_mib: u64,
}

/// Individual detected device.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Device type prefix
    pub r#type: String,
    /// Device identifier (e.g., "uart0", "i2c-1", "usb-0", "fb0")
    pub id: String,
    /// Human-readable description
    pub description: String,
}

// UserPreferences lives in `crate::preferences` (single canonical type).
// Re-exported here for convenience so hardware matching code can use it.
pub use crate::preferences::UserPreferences;

/// Probe the host's hardware characteristics.
/// Currently supports Linux and bare-metal x86_64/aarch64 probes.
/// Returns a HardwareProfile representing what the OS is running on.
pub fn probe_hardware() -> HardwareProfile {
    let arch = std::env::consts::ARCH.to_string();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    let ram_mib: u64 = {
        // Read /proc/meminfo for total memory
        if let Ok(content) = std::fs::read_to_string("/proc/meminfo") {
            for line in content.lines() {
                // Format: "MemTotal:        8178944 kB"
                let colon_pos = match line.find(':') {
                    Some(p) => p,
                    None => continue,
                };
                let value_part = line[colon_pos + 1..].trim();
                // First whitespace-delimited token is the value in kB
                let kb_str = value_part.split_whitespace().next().unwrap_or("");
                if let Ok(kb) = kb_str.parse::<u64>() {
                    return HardwareProfile {
                        arch,
                        cores,
                        ram_mib: kb / 1024, // Convert KiB to MiB
                        model: String::new(),
                        simd_features: Vec::new(),
                        devices: Vec::new(),
                        storage_mib: kb / 1024,
                    };
                }
            }
        }
        0
    };

    HardwareProfile {
        arch,
        cores,
        ram_mib,
        model: String::new(),
        simd_features: Vec::new(),
        devices: Vec::new(),
        storage_mib: ram_mib,
    }
}

/// Match hardware profile to recommended capabilities and config.
/// This determines what the OS boots with and what the user can enable/disable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareMatch {
    /// Capabilities to grant at boot
    pub granted_caps: Vec<Capability>,
    /// Features to enable by default
    pub enabled_features: Vec<String>,
    /// Features user can toggle on/off
    pub toggleable_features: Vec<String>,
    /// Recommended brain model path based on hardware
    pub recommended_brain: String,
    /// Recommended growth autonomy level
    pub recommended_autonomy: bool,
    /// Notes about the match
    pub notes: Vec<String>,
}

impl HardwareMatch {
    /// Probe hardware and generate a match config.
    /// In production this would use real sysfs/cpuid/etc probes.
    /// For now, builds a match based on the profile provided.
    pub fn from_profile(hardware: &HardwareProfile, prefs: &UserPreferences) -> Self {
        let mut granted_caps = Vec::new();
        let mut enabled_features = Vec::new();
        let mut notes = Vec::new();

        // Base caps always granted
        granted_caps.push(Capability::SysInfo);
        granted_caps.push(Capability::Memory {
            read: true,
            write: false,
        });

        // Architecture-specific notes
        notes.push(format!("Detected architecture: {}", hardware.arch));

        // Memory-based recommendations
        if hardware.ram_mib >= 8192 {
            granted_caps.push(Capability::Memory {
                read: true,
                write: true,
            });
            enabled_features.push("memory-heavy-tasks".to_string());
            notes.push(">=8 GiB RAM: full memory subsystem granted".to_string());
        } else if hardware.ram_mib >= 2048 {
            granted_caps.push(Capability::Memory {
                read: true,
                write: false,
            });
            enabled_features.push("light-memory-tasks".to_string());
            notes.push("2-8 GiB RAM: read-only memory subsystem".to_string());
        } else {
            granted_caps.push(Capability::Memory {
                read: true,
                write: false,
            });
            notes.push(" <2 GiB RAM: minimal memory subsystem".to_string());
        }

        // Brain size recommendation based on RAM
        let (recommended_brain_str, recommended_autonomy) = match hardware.ram_mib {
            r if r >= 16384 => {
                // 16+ GiB: can run 7B model
                if prefs.brain_size_tier == "auto" || prefs.brain_size_tier == "7B" {
                    // llama.cpp native split format: load part 1, siblings found automatically
                    ("var/models/qwen2.5-7b-instruct-q4_k_m-00001-of-00002.gguf", true)
                } else {
                    ("var/models/qwen2.5-1.5b-instruct-q4km.gguf", true)
                }
            }
            r if r >= 4096 => {
                // 4-16 GiB: 1.5B model recommended
                ("var/models/qwen2.5-1.5b-instruct-q4km.gguf", true)
            }
            r if r >= 1024 => {
                // 1-4 GiB: tiny model, lower autonomy
                ("var/models/qwen2.5-0.5b-instruct-q4km.gguf", false)
            }
            _ => {
                // <1 GiB: text-only, minimal features
                ("", false)
            }
        };

        if !recommended_brain_str.is_empty() {
            enabled_features.push("inference".to_string());
        }
        if recommended_autonomy {
            enabled_features.push("growth-autonomous".to_string());
        }

        // Voice features
        if prefs.voice_enabled {
            enabled_features.push("voice-stt".to_string());
            enabled_features.push("voice-tts".to_string());
            notes.push("Voice pipeline enabled per user preference".to_string());
        }

        // Screen features
        if prefs.screen_capture {
            enabled_features.push("screen-capture".to_string());
        }

        // Growth features
        if prefs.growth_autonomous {
            enabled_features.push("growth-auto-build".to_string());
        } else {
            enabled_features.push("growth-manual-propose".to_string());
        }

        // Python escape hatch
        if prefs.allow_python {
            enabled_features.push("python-addons".to_string());
            notes.push("Python add-on escape hatch enabled".to_string());
        }

        // Model tier notes
        notes.push(format!(
            "Brain tier: {} (recommended: {} for {} RAM)",
            prefs.brain_size_tier,
            recommended_brain_str,
            hardware.ram_mib
        ));

        // Toggleable features list
        let mut toggleable = Vec::new();
        if hardware.ram_mib >= 4096 {
            toggleable.push("growth-autonomous".to_string());
        }
        if prefs.voice_enabled {
            toggleable.push("voice-enabled".to_string());
        }
        if hardware.ram_mib >= 2048 {
            toggleable.push("screen-capture".to_string());
        }
        toggleable.push("growth-manual-propose".to_string()); // always toggleable
        toggleable.push("python-addons".to_string()); // always configurable

        HardwareMatch {
            granted_caps,
            enabled_features,
            toggleable_features: toggleable,
            recommended_brain: recommended_brain_str.to_string(),
            recommended_autonomy,
            notes,
        }
    }
}
