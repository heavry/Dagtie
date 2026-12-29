#![cfg(feature = "plugins")]
mod support;
use rust_agent_cli_dev::plugin::FILE;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::{Command, Output},
};
use support::TestRepo;
const CLI: &str = env!("CARGO_BIN_EXE_dagtie");
const PIN: &str = "words@1.0.0";
const TEMPLATE: &str = include_str!("../examples/plugins/words.json");
fn exec(r: &TestRepo, args: &[&str], ok: bool) -> Output {
    let out = Command::new(CLI)
        .args(args)
        .env_clear()
        .current_dir(&r.0)
        .output()
        .unwrap();
    assert_eq!(out.status.success(), ok, "{args:?} {out:?}");
    out
}
fn list(r: &TestRepo) -> Value {
    serde_json::from_slice(&exec(r, &["plugin", "list"], true).stdout).unwrap()
}
fn setup() -> TestRepo {
    let r = TestRepo::new();
    fs::write(r.0.join("words.json"), TEMPLATE).unwrap();
    r
}

#[test]
fn project_and_agent_control_are_explicit_and_pinned() {
    let r = setup();
    exec(&r, &["plugin", "inspect", "words.json"], true);
    assert_eq!(list(&r)["entries"], json!({}));
    assert!(!r.0.join(FILE).exists());
    let enable = ["plugin", "enable", "words.json", "--pin", PIN];
    exec(
        &r,
        &["plugin", "enable", "words.json", "--pin", "words@1.0.1"],
        false,
    );
    exec(&r, &enable, true);
    exec(&r, &["plugin", "disable", PIN, "--agent", "qa"], true);
    let state = list(&r);
    assert_eq!(state["entries"][PIN]["agents"], json!({"qa":false}));
    assert_eq!(state["entries"][PIN]["project"], true);
    assert_eq!(
        fs::metadata(r.0.join(FILE)).unwrap().permissions().mode() & 0o777,
        0o600
    );
    exec(&r, &["plugin", "disable", PIN], true);
    exec(&r, &[&enable[..], &["--agent", "dev"]].concat(), true);
    assert_eq!(list(&r)["entries"][PIN]["project"], false);
    exec(&r, &["plugin", "disable", PIN], true);
    assert_eq!(list(&r)["entries"][PIN]["agents"], json!({"qa":false}));
    fs::write(
        r.0.join("words.json"),
        TEMPLATE.replace("count_words", "count_chars"),
    )
    .unwrap();
    exec(&r, &enable, false);
    assert_eq!(list(&r)["recent"].as_array().unwrap().len(), 5);
}
#[test]
fn reject_incompatible_or_executable_manifests_and_unsafe_state() {
    let r = setup();
    for (field, value) in [
        ("abi", json!(2)),
        ("id", json!("../x")),
        ("version", json!("1.*")),
        ("command", json!("untrusted")),
        ("capabilities", json!(["network"])),
        ("capabilities", json!(["run_finished", "run_finished"])),
        ("capabilities", json!(["count_chars", "count_words"])),
    ] {
        let mut m: Value = serde_json::from_str(TEMPLATE).unwrap();
        m[field] = value;
        fs::write(r.0.join("bad.json"), m.to_string()).unwrap();
        exec(&r, &["plugin", "inspect", "bad.json"], false);
    }
    symlink("words.json", r.0.join(FILE)).unwrap();
    exec(&r, &["plugin", "enable", "words.json", "--pin", PIN], false);
    exec(&r, &["plugin", "list"], false);
    assert_eq!(
        fs::read_to_string(r.0.join("words.json")).unwrap(),
        TEMPLATE
    );
}

fn pipe(r: &TestRepo, args: &[&str], input: &[u8]) -> Output {
    use std::{io::Write, process::Stdio};
    let mut p = Command::new(CLI)
        .args(args)
        .current_dir(&r.0)
        .env_clear()
        .env("TEST_SECRET", "synthetic-marker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    p.stdin.take().unwrap().write_all(input).unwrap();
    p.wait_with_output().unwrap()
}

#[test]
fn call_is_private_scoped_and_uses_the_pinned_copy() {
    let r = setup();
    exec(
        &r,
        &[
            "plugin",
            "enable",
            "words.json",
            "--pin",
            PIN,
            "--agent",
            "dev",
        ],
        true,
    );
    fs::remove_file(r.0.join("words.json")).unwrap();
    exec(&r, &["plugin", "call", PIN], false);
    assert_eq!(list(&r)["recent"][1]["status"], "denied");
    let args = ["plugin", "call", PIN, "--agent", "dev"];
    let out = pipe(&r, &args, "private-sample 💻 rust".as_bytes());
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"3\n");
    let state = list(&r);
    assert_eq!(state["recent"][2]["status"], "started");
    assert_eq!(state["recent"][3]["status"], "ok");
    for value in ["private-sample", "synthetic-marker"] {
        assert!(!state.to_string().contains(value));
    }
    assert!(!pipe(&r, &args, &[b'x'; 1025]).status.success());
    assert_eq!(list(&r), state);
    exec(&r, &["plugin", "disable", PIN], true);
    exec(&r, &args, false);
}

#[test]
fn worker_rejects_inherited_env_and_wrong_abi() {
    let r = setup();
    let good = br#"{"abi":1,"body":{"kind":"count_chars","text":"x"}}"#;
    assert!(!pipe(&r, &["--internal-plugin"], good).status.success());
    let mut buf = good.to_vec();
    buf[7] = b'2';
    let output = Command::new(CLI)
        .arg("--internal-plugin")
        .env_clear()
        .current_dir(&r.0)
        .stdin({
            fs::write(r.0.join("frame"), buf).unwrap();
            fs::File::open(r.0.join("frame")).unwrap()
        })
        .output()
        .unwrap();
    assert!(!output.status.success());
}

fn journal(r: &TestRepo, o: &Output) -> Value {
    let err = std::str::from_utf8(&o.stderr).unwrap();
    let path = err.lines().next().unwrap().split_once("events=").unwrap().1;
    let report = pipe(
        r,
        &["view", "journal", "offline", "other", "rates"],
        &fs::read(r.0.join(path)).unwrap(),
    );
    assert!(report.status.success(), "{report:?}");
    serde_json::from_slice(&report.stdout).unwrap()
}

fn enabled() -> TestRepo {
    let r = setup();
    fs::write(r.0.join("rates"), r#"{"rates":{}}"#).unwrap();
    fs::write(
        r.0.join("context"),
        r#"{"profile":{"model":"offline","window_tokens":4096,"output":100,"margin":32}}"#,
    )
    .unwrap();
    fs::write(
        r.0.join("demo"),
        include_bytes!("../examples/plugins/words.replay"),
    )
    .unwrap();
    exec(&r, &["plugin", "enable", "words.json", "--pin", PIN], true);
    r
}

#[test]
fn only_selected_capabilities_enter_the_context_and_tool_results_pair() {
    let r = enabled();
    let original = list(&r);
    let base = journal(
        &r,
        &exec(&r, &["run", "--context", "context", "example"], true),
    );
    let cost = |v: &Value| {
        v["turns"][0]["context"]["after"]["counts"]["tools"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(cost(&base), 0);
    let denied = exec(&r, &["run", "--replay", "demo", "example"], false);
    assert_eq!(journal(&r, &denied)["failure"], "permission");
    assert_eq!(list(&r), original);
    let run = exec(
        &r,
        &[
            "run",
            "--plugin",
            PIN,
            "--context",
            "context",
            "--save-context",
            "test",
            "--replay",
            "demo",
            "example",
        ],
        true,
    );
    let v = journal(&r, &run);
    assert!(cost(&v) > 0);
    assert_eq!(v["turns"][0]["tools"][0]["outcome"], "succeeded");
    assert_eq!(v["turns"][0]["tools"][0]["tool"], "plugin");
    let snap: Value =
        serde_json::from_slice(&fs::read(r.0.join(".agent-context-test.2.json")).unwrap()).unwrap();
    let last = &snap["snapshot"]["state"]["history"]["groups"][2]["messages"][1];
    assert_eq!(
        *last,
        json!({"role":"tool","tool_call_id":"w","content":"3"})
    );
    assert_eq!(
        snap["snapshot"]["tools"][0]["function"]["name"],
        "plugin_words"
    );
    let events = list(&r);
    assert_eq!(events["recent"][2]["action"], "tool");
    assert_eq!(events["recent"][2]["status"], "ok");
    assert_eq!(events["recent"][4]["action"], "hook");
    assert_eq!(events["recent"][4]["status"], "ok");
}

#[test]
fn hook_only_is_not_a_tool_and_agent_denial_precedes_session() {
    let r = enabled();
    let m = json!({"abi":1,"id":"observer","version":"1.0.0","capabilities":["run_finished"]});
    fs::write(r.0.join("observe"), m.to_string()).unwrap();
    let pin = "observer@1.0.0";
    exec(
        &r,
        &["plugin", "enable", "observe", "--pin", pin, "--agent", "qa"],
        true,
    );
    let out = exec(&r, &["run", "--plugin", pin, "example"], false);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("events="));
    let run = exec(
        &r,
        &[
            "run",
            "--agent",
            "qa",
            "--plugin",
            pin,
            "--context",
            "context",
            "example",
        ],
        true,
    );
    let log = journal(&r, &run);
    assert_eq!(log["turns"][0]["context"]["after"]["counts"]["tools"], 0);
    let state = list(&r);
    assert_eq!(state["recent"][4]["action"], "hook");
    assert_eq!(state["recent"][4]["agent"], "qa");
    exec(
        &r,
        &["run", "--plugin", PIN, "--plugin", PIN, "example"],
        false,
    );
    exec(&r, &["plugin", "disable", PIN, "--agent", "qa"], true);
    exec(
        &r,
        &["run", "--agent", "qa", "--plugin", PIN, "example"],
        false,
    );
}

#[test]
fn mixed_batch_denial_never_starts_the_first_worker_and_hook_cannot_change_failure() {
    let r = enabled();
    let call = |i, arguments: Value| {
        json!({"index":i,"id":format!("t{i}"),"type":"function",
        "function":{"name":"plugin_words","arguments":arguments.to_string()}})
    };
    let calls = [
        call(0, json!({"text":"a"})),
        call(1, json!({"text":"b","path":"x"})),
    ];
    let frame =
        json!({"choices":[{"index":0,"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]});
    fs::write(
        r.0.join("demo"),
        format!("data: {frame}\n\ndata: [DONE]\n\n"),
    )
    .unwrap();
    let run = exec(
        &r,
        &["run", "--plugin", PIN, "--replay", "demo", "example"],
        false,
    );
    let log = journal(&r, &run);
    assert_eq!(log["failure"], "permission");
    assert_eq!(log["turns"][0]["tools"][0]["index"], 1);
    let events = list(&r);
    assert_eq!(events["recent"].as_array().unwrap().len(), 3);
    assert_eq!(events["recent"][1]["action"], "hook");
    assert_eq!(events["recent"][2]["status"], "ok");
}

#[cfg(feature = "http")]
#[test]
fn http_plugin_combination_fails_before_reading_provider_configuration() {
    let r = enabled();
    let out = exec(
        &r,
        &[
            "run",
            "--http",
            "UNSET_ENDPOINT",
            "UNSET_SECRET",
            "--model",
            "fake",
            "--plugin",
            PIN,
            "test",
        ],
        false,
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("plugins are local only"));
    assert_eq!(list(&r)["recent"].as_array().unwrap().len(), 1);
}
