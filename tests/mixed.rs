#![cfg(all(feature = "acp", feature = "http"))]

#[test]
fn mixed_cli_dag_handoff_and_budget() {
    let output = std::process::Command::new("/usr/bin/python3")
        .args([
            "-I",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/mixed_cli.py"),
            env!("CARGO_BIN_EXE_dagtie"),
        ])
        .env_clear()
        .output()
        .expect("local mixed fixture");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
