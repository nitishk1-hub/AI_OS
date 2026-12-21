//! User preference management for AivonOS.
//! Persists user choices across reboots and applies them to
//! hardware-matched capability grants and feature enabling.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::hardware::HardwareMatch;

/// User preference profile, persisted across reboots.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPreferences {
    /// Voice gender preference: "girl", "guy", or "auto"
    pub voice_gender: String,
    /// Whether voice/STT is enabled
    pub voice_enabled: bool,
    /// Whether TTS is enabled
    pub tts_enabled: bool,
    /// Whether growth/organ auto-building is allowed
    pub growth_autonomous: bool,
    /// Preferred brain model size tier: "1.5B", "7B", "auto"
    pub brain_size_tier: String,
    /// Whether to enable screen capture feature
    pub screen_capture: bool,
    /// Whether Python add-ons are allowed (rare-case escape hatch)
    pub allow_python: bool,
    /// Custom per-feature toggles (override the built-in logic per feature)
    #[serde(default)]
    pub extras: HashMap<String, bool>,
}

impl Default for UserPreferences {
    fn default() -> Self {
        UserPreferences {
            voice_gender: "girl".to_string(),
            voice_enabled: true,
            tts_enabled: true,
            growth_autonomous: true,
            brain_size_tier: "auto".to_string(),
            screen_capture: true,
            allow_python: false,
            extras: HashMap::new(),
        }
    }
}

/// Load user preferences from persistent storage.
/// Falls back to Default::default() if no file exists or file is corrupt.
pub fn load_preferences() -> UserPreferences {
    if Path::new("/etc/aivon/user_preferences.json").exists() {
        if let Ok(content) = fs::read_to_string("/etc/aivon/user_preferences.json") {
            if let Ok(prefs) = serde_json::from_str::<UserPreferences>(&content) {
                return prefs;
            }
        }
    }
    eprintln!("No persistent preferences found; using defaults");
    UserPreferences::default()
}

/// Save user preferences to persistent storage.
/// Creates directory if needed, writes JSON atomically.
pub fn save_preferences(prefs: &UserPreferences) {
    let pref_dir = std::path::Path::new("/etc/aivon");
    let _ = fs::create_dir_all(pref_dir);

    let tmp_path = "/etc/aivon/user_preferences.json.tmp";
    let content = serde_json::to_string_pretty(prefs).unwrap_or_default();
    let _ = fs::write(tmp_path, &content);
    let _ = fs::rename(tmp_path, "/etc/aivon/user_preferences.json");
}

/// Apply user preferences to a HardwareMatch, returning an adjusted match.
/// This is the core bridge between "what the user wants" and
/// "what the OS can do given the hardware it's running on."
pub fn apply_to_match(
    base_match: &HardwareMatch,
    prefs: &UserPreferences,
) -> HardwareMatch {
    let mut result = base_match.clone();

    // Override brain size if user explicitly set it
    if !prefs.brain_size_tier.is_empty() && prefs.brain_size_tier != "auto" {
        result.notes.push(format!(
            "User overridden brain tier to: {}",
            prefs.brain_size_tier
        ));
    }

    // Override voice settings
    if !prefs.voice_gender.is_empty() && prefs.voice_gender != "auto" {
        result.notes.push(format!(
            "User voice gender set to: {}",
            prefs.voice_gender
        ));
    }

    // Toggle features on/off based on prefs (extras override built-in logic)
    for toggle in &result.toggleable_features {
        let enabled = prefs.extras.get(toggle).copied().unwrap_or_else(|| {
            match toggle.as_str() {
                "voice-enabled" => prefs.voice_enabled,
                "growth-auto-build" => prefs.growth_autonomous,
                "screen-capture" => prefs.screen_capture,
                "python-addons" => prefs.allow_python,
                _ => true, // unknown toggles stay enabled
            }
        });
        if enabled {
            if !result.enabled_features.contains(toggle) {
                result.enabled_features.push(toggle.clone());
            }
        } else {
            // Remove if present
            result.enabled_features.retain(|f| f != toggle);
        }
    }

    // Add preference-specific notes
    result.notes.push("--- User Preferences Applied ---".to_string());
    result.notes.push(format!("Voice gender: {}", prefs.voice_gender));
    result.notes.push(format!("Voice enabled: {}", prefs.voice_enabled));
    result.notes.push(format!("TTS enabled: {}", prefs.tts_enabled));
    result.notes.push(format!("Growth autonomous: {}", prefs.growth_autonomous));
    result.notes.push(format!("Brain size tier: {}", prefs.brain_size_tier));
    result.notes.push(format!("Screen capture: {}", prefs.screen_capture));
    result.notes.push(format!("Python add-ons allowed: {}", prefs.allow_python));

    result
}