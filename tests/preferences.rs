#[test]
fn local_language_profiles_and_project_index() {
    let output = std::process::Command::new("/usr/bin/python3")
        .args([
            "-I",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/preferences_cli.py"),
            env!("CARGO_BIN_EXE_dagtie"),
        ])
        .env_clear()
        .output()
        .expect("local preferences fixture");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
