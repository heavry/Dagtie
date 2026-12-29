#![cfg(feature = "http")]

#[test]
fn loopback_cli_contract() {
    let mut test = std::process::Command::new("/usr/bin/python3");
    test.env_clear().args([
        "-I",
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/http_server.py"),
        env!("CARGO_BIN_EXE_dagtie"),
    ]);
    #[cfg(feature = "tokenizers")]
    test.env("TEST_TOKENIZERS", "1");
    #[cfg(feature = "tui")]
    test.arg(env!("CARGO_BIN_EXE_agent-tui"));
    assert!(test.status().unwrap().success());
}
