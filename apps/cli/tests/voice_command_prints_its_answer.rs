//! `openclicky voice` prints `answer_text`, so that call must price the answer.

#[test]
fn the_voice_command_asks_for_a_priced_answer() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"))
        .expect("apps/cli/src/main.rs must be readable");
    assert!(
        source.contains("on_hotkey_up_with_trail(None, true)"),
        "the voice command prints answer_text, so it must pass answer_is_shown: true: \
         false prices a string the user reads as if nobody read it"
    );
}
