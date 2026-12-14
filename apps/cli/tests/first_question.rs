//! A fresh Linux profile has no system keychain. Stop before any network or capture.
#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn a_first_typed_question_explains_how_to_add_the_key() {
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_openclicky"))
            .arg("--data-dir")
            .arg(root.path())
            .args(args)
            .output()
            .unwrap()
    };
    let selected = run(&[
        "model",
        "use",
        "vision",
        "--base-url",
        "https://example.invalid/v1",
    ]);
    assert!(selected.status.success(), "{selected:?}");

    let answer = run(&["ask", "--text", "Which button?"]);
    assert!(!answer.status.success());
    let error = String::from_utf8_lossy(&answer.stderr);
    assert!(error.contains("openclicky set-key"), "{error}");
}
