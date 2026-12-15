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

#[test]
fn concurrent_provider_writes_are_refused_while_doctor_still_works() {
    use openclicky_platform::{paths::Paths, singleton::Singleton};
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let paths = Paths::resolve(Some(root.path()));
    paths.ensure().unwrap();
    let run = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_openclicky"));
        cmd.env("OPENCLICKY_LANG", "en")
            .arg("--data-dir")
            .arg(root.path())
            .args(args);
        cmd
    };
    let _save = Singleton::acquire(&paths.data_dir.join("provider.lock")).unwrap();
    let model = run(&["model", "use", "vision"]).output().unwrap();
    let input = root.path().join("input");
    fs::write(&input, b"fixture").unwrap();
    let key = run(&["set-key", "--no-check", "--remember-file"])
        .stdin(fs::File::open(input).unwrap())
        .output()
        .unwrap();

    assert!(
        !paths.config_file().exists(),
        "model use wrote during a save"
    );
    assert!(!paths.data_dir.join("secrets.enc").exists());
    let wipe = run(&["delete", "--yes"]).output().unwrap();
    for out in [key, model, wipe] {
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("provider"));
    }
    assert!(run(&["doctor"]).output().unwrap().status.success());
    for args in [
        &["ask", "--text", "Which button?"][..],
        &["voice"],
        &["dictate"],
        &["doctor", "--online"],
    ] {
        let out = run(args).output().unwrap();
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && message.contains("Another operation is changing"),
            "{args:?} read the profile during a save: {message}"
        );
    }
}
