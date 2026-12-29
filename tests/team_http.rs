#![cfg(feature = "http")]

#[test]
fn team_cli_loopback() {
    let mut cmd = std::process::Command::new("/usr/bin/python3");
    cmd.env_clear().args([
        "-I",
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/team_http.py"),
        env!("CARGO_BIN_EXE_dagtie"),
    ]);
    #[cfg(feature = "tui")]
    cmd.arg(env!("CARGO_BIN_EXE_agent-tui"));
    assert!(cmd.status().unwrap().success());
}
