//! Voice persona: the user's choice of who speaks, and the affective frame.
//! On Android this maps to installed TTS voice packs + MediaRecorder; the
//! *selection is always the user's* (girl/guy/neutral) — never defaulted.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Persona {
    Girl,
    Guy,
    Neutral,
}

impl Default for Persona {
    fn default() -> Self {
        Persona::Neutral // neutral = "unset"; setup must prompt the user
    }
}

impl Persona {
    pub fn from_str(s: &str) -> Option<Persona> {
        match s.trim().to_lowercase().as_str() {
            "girl" | "female" | "she" | "her" => Some(Persona::Girl),
            "guy" | "male" | "he" | "him" => Some(Persona::Guy),
            "neutral" | "any" | "" => Some(Persona::Neutral),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Persona::Girl => "girl",
            Persona::Guy => "guy",
            Persona::Neutral => "neutral",
        }
    }
    /// The setup prompt: the persona is the user's decision, always.
    pub fn needs_choice(self) -> bool {
        self == Persona::Neutral
    }
}

/// The affective frame attached to each user turn (shared logic concept
/// with the desktop jarvis::emotional_frame; kept here so the Android
/// supervisor and the OS agree on tone vocabulary).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tone {
    pub tag: String,
    pub guidance: String,
}

pub fn tone_for(text: &str) -> Option<Tone> {
    let low = text.to_lowercase();
    let has = |k: &[&str]| k.iter().any(|x| low.contains(x));
    let (tag, guidance) = if has(&["thank", "great", "awesome", "perfect", "nice work"]) {
        ("pleased", "acknowledge warmly in one short phrase, then continue")
    } else if has(&["again", "broken", "stupid", "frustrat", "annoy", "hate", "not working", "wont", "cant"]) {
        ("frustrated", "be calm and razor-concise; act/fix first; at most one clarifying question")
    } else if has(&["tired", "exhaust", "sad", "depress", "lonely", "stress", "rough day"]) {
        ("low-energy", "gentle, brief, supportive; offer the easiest next step")
    } else if text.contains("!!") || has(&["urgent", "quickly", "right now", "asap", "hurry"]) {
        ("hurried", "act immediately; minimal words; results first")
    } else {
        return None;
    };
    Some(Tone { tag: tag.into(), guidance: guidance.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persona_is_never_auto_assigned() {
        assert!(Persona::default().needs_choice());
        assert!(!Persona::Girl.needs_choice());
        assert_eq!(Persona::from_str("female"), Some(Persona::Girl));
        assert_eq!(Persona::from_str("guy"), Some(Persona::Guy));
        assert_eq!(Persona::from_str("robot"), None);
    }

    #[test]
    fn tone_detects_feeling() {
        assert_eq!(tone_for("this is broken again, why wont it work").unwrap().tag, "frustrated");
        assert_eq!(tone_for("thanks!!").unwrap().tag, "pleased");
        assert!(tone_for("list files").is_none());
    }
}