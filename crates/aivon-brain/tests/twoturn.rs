//! Reproduce the daemon's two-turn native flow in isolation.

use aivon_brain::{Brain, ChatItem, GenParams};

fn model() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../var/models/qwen2.5-1.5b-instruct-q4km.gguf")
}

#[test]
#[ignore]
fn two_turn_reuse() {
    let mut brain = Brain::load(&model(), 4096).expect("load");
    let mut sys = String::from("You are aivond, the mind of AivonOS. You act ONLY through tools.\n");
    for i in 0..40 {
        sys.push_str(&format!(
            "- tool{i} {{\"type\":\"object\",\"properties\":{{\"op\":{{\"type\":\"string\"}},\"path\":{{\"type\":\"string\"}},\"content\":{{\"type\":\"string\"}},\"argv\":{{\"type\":\"array\"}}}}}} accepts JSON args returns JSON result op enum read write list stats remember\n"
        ));
    }
    let mut msgs = vec![ChatItem::new("system", &sys), ChatItem::new("user", "list the notes folder")];
    let p = GenParams { max_tokens: 120, temperature: 0.2, top_k: 40 };

    let r1 = brain.generate(&msgs, &p);
    eprintln!("TURN1: {:?}", r1.as_ref().map(|s| aivon_core::clip(s.clone(), 300)));
    let r1 = r1.expect("turn1");

    msgs.push(ChatItem::new("assistant", &r1));
    let feedback = String::from("[tool result for fs] ok=true {\"count\":3,\"entries\":[{\"name\":\"boot.log\"}]} — more feedback text so the prompt grows longer than turn one");
    msgs.push(ChatItem::new("user", &feedback));
    let r2 = brain.generate(&msgs, &p);
    eprintln!("TURN2: {:?}", r2.as_ref().map(|s| aivon_core::clip(s.clone(), 300)));
    let r2 = r2.expect("turn2");
    assert!(!r1.is_empty() && !r2.is_empty());
}
