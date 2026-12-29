#![cfg(feature = "tui")]
mod support;
use std::{fs, os::unix::fs::symlink, process::Command};
use support::TestRepo;

fn command(repo: &TestRepo, bin: &str) -> Command {
    let mut command = Command::new(bin);
    command.env_clear().current_dir(&repo.0);
    command
}
const CLI: &str = env!("CARGO_BIN_EXE_dagtie");
const TUI: &str = env!("CARGO_BIN_EXE_agent-tui");

#[test]
fn local_events_context_and_terminal_safety() {
    let repo = TestRepo::new();
    fs::write(
        repo.0.join("profile"),
        include_bytes!("../examples/profile.json"),
    )
    .unwrap();
    fs::write(repo.0.join("rates"), br#"{"project_nusd":500}"#).unwrap();
    let run = command(&repo, CLI)
        .args(["run", "--context", "profile", "private-goal"])
        .output()
        .unwrap();
    assert!(run.status.success());
    let err = std::str::from_utf8(&run.stderr).unwrap();
    let file = err.lines().next().unwrap().split_once("events=").unwrap().1;
    let original = fs::read(repo.0.join(file)).unwrap();
    let out = command(&repo, TUI)
        .args([
            "--once",
            "journal",
            "x\x1b[2J\n\u{202e}y",
            "small",
            "rates",
            file,
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    for field in [
        "completed",
        "本地实测",
        "估算费用 未知",
        "剩余 未知",
        "x?[2J??y",
        "上下文估算",
        "/ 8064",
        "首文本",
    ] {
        assert!(text.contains(field), "{text}");
    }
    assert!(!text.contains(['\x1b', '\u{202e}']) && !text.contains("private-goal"));
    assert_eq!(original, fs::read(repo.0.join(file)).unwrap());
}

#[test]
fn team_dashboard_dag_and_budget() {
    let repo = TestRepo::new();
    let file = fs::File::open("examples/team.json").unwrap();
    let run = command(&repo, CLI)
        .args(["team", "start", "ui"])
        .stdin(file)
        .output()
        .unwrap();
    assert!(run.status.success());
    let path = repo.0.join(".git/agent-team/ui/run.json");
    let original = fs::read(&path).unwrap();
    let out = command(&repo, TUI)
        .args(["--once", "team", "ui"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    for field in [
        "团队",
        "峰值 2",
        "server <- spec",
        "client <- spec",
        "custom/two",
        "32K",
        "模拟用量未知",
        "估算费用 未知",
        "累计工作",
    ] {
        assert!(text.contains(field), "{text}");
    }
    assert!(!text.contains("其中摘要 0 次"));
    assert!(!text.contains("确定接口版本") && !text.contains("contract.txt"));
    assert_eq!(original, fs::read(path).unwrap());
}

#[test]
fn priced_replay_and_invalid_sources() {
    let repo = TestRepo::new();
    fs::write(repo.0.join("rates"),br#"{"rates":{"m":{"input":3,"cached":1,"output":5}},"project_nusd":60,"model_nusd":{"m":50}}"#).unwrap();
    fs::write(repo.0.join("log"),r#"{"v":1,"run":"a","seq":1,"elapsed_ms":0,"kind":"started"}
{"v":1,"run":"a","seq":2,"elapsed_ms":2,"kind":"turn","turn":1}
{"v":1,"run":"a","seq":3,"elapsed_ms":8,"kind":"usage","turn":1,"tokens":{"input":10,"output":4,"cached":2}}
{"v":1,"run":"a","seq":4,"elapsed_ms":9,"kind":"failed","code":"tool"}"#).unwrap();
    let read = |file: &str| {
        command(&repo, TUI)
            .args(["--once", "journal", "m", "s", "rates", file])
            .output()
            .unwrap()
    };
    let text = String::from_utf8(read("log").stdout).unwrap();
    for field in [
        "failed · Tool",
        "估算费用 46 nUSD",
        "剩余 14",
        "剩余 4",
        "累计工作 6 ms",
        "墙钟 9 ms",
    ] {
        assert!(text.contains(field), "{text}");
    }
    symlink("log", repo.0.join("link")).unwrap();
    fs::write(repo.0.join("bad"), "do-not-display").unwrap();
    fs::File::create(repo.0.join("large"))
        .unwrap()
        .set_len(1024 * 1024 + 1)
        .unwrap();
    for file in ["link", "bad", "large", ".", "missing"] {
        let out = read(file);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("do-not-display"));
    }
}

#[test]
fn promptless_watch_requires_a_tty_and_restores_it_on_exit() {
    let repo = TestRepo::new();
    fs::write(
        repo.0.join("profile"),
        include_bytes!("../examples/profile.json"),
    )
    .unwrap();
    fs::write(repo.0.join("rates"), "{}").unwrap();
    let out = command(&repo, TUI)
        .args(["journal", "m", "s", "rates", "log"])
        .output()
        .unwrap();
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--once"));
    let status = command(&repo, "/usr/bin/python3")
        .args([
            "-I",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/tui_pty.py"),
            CLI,
            TUI,
            concat!(env!("CARGO_MANIFEST_DIR"), "/examples/team.json"),
            if cfg!(feature = "plugins") {
                "plugins"
            } else {
                "default"
            },
        ])
        .status()
        .unwrap();
    assert!(status.success());
}
