//! Jarvis loop: ears (arecord + faster-whisper) -> AivonOS intent -> voice.
//!
//! Speech is NOT baked into the kernel: this module shells out to tools
//! already on the box, and everything it feeds the supervisor goes
//! through the same capability-checked bus as any other actor.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct VoiceCfg {
    pub python: String,
    pub whisper_model: String,
    pub record_secs: u64,
    pub tts_enabled: bool,
    pub piper_voice: String,
    pub gender: String,
}

const STT_SCRIPT: &str = "\
import sys
from faster_whisper import WhisperModel
m = WhisperModel(sys.argv[1], device='cpu', compute_type='int8')
segs, _ = m.transcribe(sys.argv[2], beam_size=1, vad_filter=True)
print(' '.join(s.text.strip() for s in segs).strip())
";

pub fn ensure_stt_script(root: &Path) -> std::io::Result<std::path::PathBuf> {
    let dir = root.join("var/.cache");
    std::fs::create_dir_all(&dir)?;
    let p = dir.join("stt.py");
    if !p.exists() {
        std::fs::write(&p, STT_SCRIPT)?;
    }
    Ok(p)
}

/// Record N seconds from the default input into a wav file.
pub fn capture(cfg: &VoiceCfg, out_path: &Path) -> Result<(), String> {
    let status = Command::new("arecord")
        .args([
            "-q",
            "-f", "S16_LE",
            "-r", "16000",
            "-c", "1",
            "-d", &cfg.record_secs.to_string(),
            "-t", "wav",
        ])
        .arg(out_path)
        .status()
        .map_err(|e| format!("arecord: {e} (install alsa-utils or use aplay-compatible input)"))?;
    if !status.success() {
        return Err(format!("arecord exited {status}"));
    }
    Ok(())
}

/// wav -> text via the venv's faster-whisper.
pub fn stt(cfg: &VoiceCfg, script: &Path, wav: &Path) -> Result<String, String> {
    let out = Command::new(&cfg.python)
        .arg(script)
        .arg(&cfg.whisper_model)
        .arg(wav)
        // whisper model download goes to the HF cache under HOME
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("{}: {e}", cfg.python))?;
    if !out.status.success() {
        return Err(format!("stt failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Text-based affective cue detection for spoken/typed intents.
/// Returns (tone, guidance) when something beyond neutral shows up.
pub fn emotional_frame(text: &str) -> Option<(String, String)> {
    let low = text.to_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| low.contains(k));
    let found = if has(&["thank", "great", "awesome", "love it", "nice work", "perfect"]) {
        ("pleased", "mirror the warmth in one short phrase, then keep helping")
    } else if has(&["again", "broken", "stupid", "frustrat", "annoy", "hate", "not working", "not working", "why wont", "why wont", "cant ", "what is wrong"]) {
        ("frustrated", "skip pleasantries, be calm and razor-concise, fix the problem first, one clarifying question max")
    } else if has(&["tired", "exhaust", "sad", "depress", "lonely", "sleepy", "rough day", "stress"]) {
        ("low-energy", "be gentle and brief, supportive tone, offer the easiest path forward")
    } else if text.contains("!!") || has(&["urgent", "quickly", "right now", "asap", "hurry"]) {
        ("hurried", "act immediately, minimal chatter, results first")
    } else if text.len() > 3 && text == text.to_uppercase() && text.chars().any(|c| c.is_alphabetic()) {
        ("shouting", "stay calm and steady; answer fast, do not match volume")
    } else {
        return None;
    };
    Some((found.0.to_string(), found.1.to_string()))
}

/// Wraps a raw utterance with persona + detected tone for the brain.
pub fn frame_intent(raw: &str, gender: &str) -> String {
    let voice_word = match gender {
        "guy" | "male" => "guy's voice",
        _ => "girl's voice",
    };
    let mut s = format!(
        "[persona] You are AivonOS speaking through a {voice_word}: warm, sharp, human, like a capable companion. Rules: if a tool can answer or fix the request, CALL THE TOOL FIRST — never ask the user for information you could look up yourself; only after acting, acknowledge their feeling in one brief sentence; keep the answer short and speakable: no markdown, no code blocks, no bullet lists (say lists in plain words).\n"
    );
    if let Some((tone, guidance)) = emotional_frame(raw) {
        s.push_str(&format!("[user tone: {tone} — {guidance}; act, don't interview]\n"));
    }
    s.push_str("[user said]\n");
    s.push_str(raw);
    s
}

/// text -> speech. Prefers piper (neural, local); falls back to espeak-ng;
/// prints the reply either way.
pub fn speak(cfg: &VoiceCfg, text: &str) {
    println!("aivond: {text}");
    if !cfg.tts_enabled || text.trim().is_empty() {
        return;
    }
    // strip code/markup noise; TTS should speak prose
    let clean: String = text.chars().filter(|c| !matches!(c, '`' | '#' | '*' | '|' | '>')).collect();
    let spoken = aivon_core::clip(clean, 700);
    let wav = "/tmp/opencode/aivon-say.wav";
    let piper = piper_bin(cfg);
    let child = Command::new(&piper)
        .args(["-m", &cfg.piper_voice, "-f", wav])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut c) = child {
        if let Some(mut si) = c.stdin.take() {
            let _ = si.write_all(spoken.as_bytes());
            drop(si);
        }
        if c.wait().map(|s| s.success()).unwrap_or(false) {
            let _ = Command::new("aplay").args(["-q", wav]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            return;
        }
    }
    let _ = Command::new("espeak-ng").arg(spoken).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// piper lives in the venv bin next to the configured python.
fn piper_bin(cfg: &VoiceCfg) -> String {
    std::path::Path::new(&cfg.python)
        .parent()
        .map(|d| d.join("piper"))
        .filter(|x| x.exists())
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_else(|| "piper".into())
}
