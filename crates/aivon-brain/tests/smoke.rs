//! Ignored smoke tests: load the GGUF and generate.
//! Run with: cargo test -p aivon-brain -- --ignored --nocapture

use aivon_brain::{Brain, ChatItem, GenParams};

fn model() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../var/models/qwen2.5-1.5b-instruct-q4km.gguf")
}

#[test]
#[ignore]
fn native_generate_smoke() {
    let mut brain = Brain::load(&model(), 4096).expect("load");
    let out = brain
        .generate(
            &[ChatItem::new("user", "Say exactly: AivonOS online")],
            &GenParams { max_tokens: 24, temperature: 0.1, top_k: 10 },
        )
        .expect("generate");
    eprintln!("generated: {out:?}");
    assert!(!out.is_empty());
}

#[test]
#[ignore]
fn batch_debug() {
    eprintln!("{}", Brain::debug_batch());
}

#[test]
#[ignore]
fn big_system_prompt_generate() {
    // reproduce the aivond failure shape: long system prompt + short user msg
    let mut sys = String::from("You are aivond, the mind of AivonOS. You act ONLY through tools.\n");
    for i in 0..40 {
        sys.push_str(&format!("- tool{i}: accepts JSON args and returns JSON results, op enum [read, write, list, stats, remember]\n"));
    }
    let mut brain = Brain::load(&model(), 4096).expect("load");
    let out = brain.generate(
        &[ChatItem::new("system", &sys), ChatItem::new("user", "list the notes folder")],
        &GenParams { max_tokens: 32, temperature: 0.2, top_k: 40 },
    );
    eprintln!("big-prompt result: {:?}", out.map(|s| aivon_core::clip(s, 400)));
}
