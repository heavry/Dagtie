#[test]
fn real_terminal_home_keeps_options_and_requires_explicit_execution() {
    let output = std::process::Command::new("/usr/bin/python3")
        .args([
            "-I",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/home_pty.py"),
            env!("CARGO_BIN_EXE_dagtie"),
            if cfg!(all(feature = "http", feature = "acp")) {
                "full"
            } else {
                "default"
            },
            if cfg!(feature = "tui") { "tui" } else { "line" },
        ])
        .env_clear()
        .output()
        .expect("real PTY fixture");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
