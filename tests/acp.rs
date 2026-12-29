#![cfg(feature = "acp")]

#[test]
fn acp_cli_protocol_and_scheduler() {
    let output = std::process::Command::new("/usr/bin/python3")
        .args([
            "-I",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/acp_cli.py"),
            env!("CARGO_BIN_EXE_dagtie"),
        ])
        .env_clear()
        .output()
        .expect("python3 test fixture");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
