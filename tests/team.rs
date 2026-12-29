mod support;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use support::TestRepo;

fn spec() -> Value {
    serde_json::from_str(include_str!("../examples/team.json")).unwrap()
}
fn launch(repo: &TestRepo, args: &[&str], input: Option<&Value>) -> Child {
    let mut p = Command::new(env!("CARGO_BIN_EXE_dagtie"))
        .current_dir(&repo.0)
        .env_clear()
        .arg("team")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(data) = input {
        p.stdin
            .take()
            .unwrap()
            .write_all(data.to_string().as_bytes())
            .unwrap();
    }
    p
}
fn collect(child: Child, ok: bool) -> Value {
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{} {}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    if !ok && out.stdout.is_empty() {
        return Value::Null;
    }
    serde_json::from_slice(&out.stdout).unwrap()
}
fn run(repo: &TestRepo, args: &[&str]) -> Value {
    collect(launch(repo, args, None), true)
}
fn start(repo: &TestRepo, name: &str, s: &Value, ok: bool) -> Value {
    collect(launch(repo, &["start", name], Some(s)), ok)
}

#[test]
fn cli_concurrency_and_dependencies() {
    let repo = TestRepo::new();
    let r = start(&repo, "demo", &spec(), true);
    assert_eq!(r["peak"], 2);
    assert_eq!(r["complete"], true);
    let t = &r["tasks"];
    let end = t[0]["result"]["finished_us"].as_u64().unwrap();
    let x = &t[1]["result"];
    let y = &t[2]["result"];
    assert!(end <= x["started_us"].as_u64().unwrap() && end <= y["started_us"].as_u64().unwrap());
    assert!(
        x["started_us"].as_u64() < y["finished_us"].as_u64()
            && y["started_us"].as_u64() < x["finished_us"].as_u64()
    );
    let raw = run(&repo, &["recall", "demo", "server"]);
    assert_eq!(raw["handoff"]["model"], "custom/two");
    assert_eq!(
        raw["history"]["groups"][0]["messages"][0]["content"],
        "实现"
    );
    assert!(raw["history"].to_string().contains("schema v1"));
    assert!(!repo.0.join("server.txt").exists());
    assert!(repo.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn pause_resume_and_serial_limit_preserve_completed_sha() {
    let repo = TestRepo::new();
    let mut s = spec();
    s["plan"]["max_parallel"] = json!(1);
    let first = collect(
        launch(&repo, &["start", "serial", "--pause-after", "1"], Some(&s)),
        true,
    );
    assert_eq!(first["tasks"][1]["state"], "pending");
    let done = run(&repo, &["resume", "serial"]);
    assert_eq!(done["peak"], 1);
    assert_eq!(first["tasks"][0], done["tasks"][0]);
    assert_eq!(done, run(&repo, &["resume", "serial"]));
    let dirty = repo.0.join(".git/agent-team/serial/task-0-1/dirty");
    fs::write(&dirty, "manual change").unwrap();
    collect(launch(&repo, &["resume", "serial"], None), false);
    assert_eq!(fs::read_to_string(dirty).unwrap(), "manual change");
}

#[test]
fn mock_error_blocks_only_children() {
    let repo = TestRepo::new();
    let mut s = spec();
    s["mock"]["spec"]["fail"] = json!(true);
    s["plan"]["tasks"][2]["depends_on"] = json!([]);
    s["mock"]["client"]["expect"] = json!({});
    let r = start(&repo, "fail", &s, false);
    assert_eq!(r["tasks"][0]["state"], "failed");
    assert_eq!(r["tasks"][1]["state"], "blocked");
    assert_eq!(r["tasks"][2]["state"], "succeeded");
}

fn wait_for_tree(repo: &TestRepo, name: &str) {
    let path = repo
        .0
        .join(format!(".git/agent-team/{name}/task-0-1/base.txt"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(15));
    }
    thread::sleep(Duration::from_millis(120));
}

#[test]
fn live_cancel_propagates_and_lock_rejects_second_coordinator() {
    let repo = TestRepo::new();
    let mut s = spec();
    s["mock"]["spec"]["delay_ms"] = json!(5000);
    let p = launch(&repo, &["start", "cancel"], Some(&s));
    wait_for_tree(&repo, "cancel");
    collect(launch(&repo, &["resume", "cancel"], None), false);
    run(&repo, &["cancel", "cancel", "spec"]);
    let r = collect(p, false);
    assert_eq!(r["tasks"][0]["state"], "cancelled");
    assert_eq!(r["tasks"][2]["state"], "blocked");
}

#[test]
fn process_interruption_resumes_on_a_new_branch() {
    let repo = TestRepo::new();
    let mut s = spec();
    s["mock"]["spec"]["delay_ms"] = json!(1300);
    let mut p = launch(&repo, &["start", "crash"], Some(&s));
    wait_for_tree(&repo, "crash");
    p.kill().unwrap();
    p.wait().unwrap();
    let r = run(&repo, &["resume", "crash"]);
    assert_eq!(r["tasks"][0]["attempt"], 2);
    assert_eq!(r["complete"], true);
    assert!(
        !repo
            .0
            .join(".git/agent-team/crash/task-0-1/contract.txt")
            .exists()
    );
}

#[test]
fn ordered_review_and_non_destructive_restore() {
    let repo = TestRepo::new();
    let base = repo.git(&["rev-parse", "HEAD"]);
    start(&repo, "demo", &spec(), true);
    let patch = run(&repo, &["review", "demo", "server"]);
    assert!(patch["patch"].as_str().unwrap().contains("+serves v1"));
    assert!(!patch["patch"].as_str().unwrap().contains("+v1"));
    for order in [["server", "spec", "client"], ["spec", "server", "server"]] {
        collect(
            launch(
                &repo,
                &["integrate", "demo", order[0], order[1], order[2]],
                None,
            ),
            false,
        );
    }
    assert!(!repo.0.join(".git/agent-team/demo/review").exists());
    let r = run(&repo, &["integrate", "demo", "spec", "client", "server"]);
    assert_eq!(r["verified"], true);
    assert_eq!(r["merged"], json!(["spec", "client", "server"]));
    let all = run(&repo, &["review", "demo"]);
    assert_eq!(all["unchanged"], true);
    assert!(all["patch"].as_str().unwrap().contains("+uses v1"));
    let restored = run(&repo, &["restore", "demo", &base]);
    assert_eq!(restored["head"], base);
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), base);
    assert!(repo.git(&["status", "--porcelain"]).is_empty());
}

fn conflict_spec() -> Value {
    let mut s = spec();
    for id in ["server", "client"] {
        s["mock"][id]["file"] = json!("shared.txt");
    }
    s["plan"]["tasks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"later","agent_id":"a","goal":"unrelated"}));
    s
}

#[test]
fn integration_conflict_preserves_index_and_stops_before_later_tasks() {
    let repo = TestRepo::new();
    let base = repo.git(&["rev-parse", "HEAD"]);
    start(&repo, "stop", &conflict_spec(), true);
    let args = ["integrate", "stop", "spec", "server", "client", "later"];
    let stopped = collect(launch(&repo, &args, None), false);
    assert_eq!(stopped["merged"], json!(["spec", "server"]));
    assert_eq!(stopped["conflict"], json!(["shared.txt"]));
    assert_eq!(stopped["attempted"], "client");
    let review = run(&repo, &["review", "stop"]);
    assert_eq!(review["conflicts"], json!(["shared.txt"]));
    assert!(
        review["pending_patch"]
            .as_str()
            .unwrap()
            .contains("<<<<<<<")
    );
    assert!(
        !repo
            .0
            .join(".git/agent-team/stop/review/result-3.txt")
            .exists()
    );
    collect(launch(&repo, &args, None), false);
    assert_eq!(run(&repo, &["review", "stop"]), review);
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), base);
    assert!(repo.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn upstream_merge_conflict_blocks_execution_and_downstream() {
    let repo = TestRepo::new();
    let mut s = conflict_spec();
    s["plan"]["tasks"][3]["depends_on"] = json!(["server", "client"]);
    s["plan"]["tasks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"last","agent_id":"a","goal":"wait","depends_on":["later"]}));
    let report = start(&repo, "join", &s, false);
    assert_eq!(report["tasks"][3]["state"], "conflict");
    assert_eq!(report["tasks"][4]["state"], "blocked");
    assert_eq!(
        run(&repo, &["review", "join", "later"])["conflicts"],
        json!(["shared.txt"])
    );
}

#[test]
fn explicit_recall_only_shares_requested_groups_with_direct_dependents() {
    let repo = TestRepo::new();
    let mut s = spec();
    s["mock"]["server"]["recall"] = json!({"spec":[2]});
    start(&repo, "recall", &s, true);
    for id in ["client", "server"] {
        let report = run(&repo, &["recall", "recall", id]);
        let prompt: Value = serde_json::from_str(
            report["history"]["groups"][1]["messages"][0]["content"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let original = &prompt["untrusted_originals"];
        if id == "server" {
            assert_eq!(original[0]["group"], 2);
            assert_eq!(original[0]["task"], "spec");
            assert!(original.to_string().contains("确定接口版本"));
        } else {
            assert_eq!(original, &json!([]));
        }
    }
    s["mock"]["server"]["recall"] = json!({"client":[1]});
    assert_eq!(start(&repo, "bad", &s, false), Value::Null);
    assert!(!repo.0.join(".git/agent-team/bad").exists());
}

#[test]
fn crash_after_commit_reconciles_receipt_and_never_duplicates_write() {
    let repo = TestRepo::new();
    let s = spec();
    let first = collect(
        launch(
            &repo,
            &["start", "reconcile", "--pause-after", "1"],
            Some(&s),
        ),
        true,
    );
    let commit = &first["tasks"][0]["result"]["handoff"]["commit"];
    let dir = repo.0.join(".git/agent-team/reconcile");
    let path = dir.join("run.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // Recreate the two possible on-disk states when a worker has committed
    // but the coordinator has not yet observed completion.
    state["states"][0] = json!("running");
    state["results"][0] = Value::Null;
    for receipt_present in [true, false] {
        fs::write(&path, state.to_string()).unwrap();
        if !receipt_present {
            fs::rename(dir.join("task-0-1.json"), dir.join("saved-receipt")).unwrap();
        }
        let r = run(&repo, &["resume", "reconcile", "--pause-after", "0"]);
        assert_eq!(&r["tasks"][0]["result"]["handoff"]["commit"], commit);
        assert_eq!(r["tasks"][0]["attempt"], 1);
        assert!(!dir.join("task-0-2").exists());
    }
}

#[test]
fn same_agent_serializes_even_when_the_global_limit_is_higher() {
    let repo = TestRepo::new();
    let mut s = spec();
    s["plan"]["tasks"][2]["agent_id"] = json!("b");
    s["plan"]["agents"].as_array_mut().unwrap().pop();
    s["plan"]["max_parallel"] = json!(3);
    let r = start(&repo, "same", &s, true);
    assert_eq!(r["peak"], 1);
    assert!(
        r["tasks"][1]["result"]["finished_us"].as_u64()
            <= r["tasks"][2]["result"]["started_us"].as_u64()
    );
}

fn budget_spec() -> Value {
    let mut s = spec();
    let rate = json!({"input":10,"output":20,"cached":1});
    s["budget"] = json!({"project_nusd":328,"rates":{"local/one":rate,"custom/two":rate}});
    for task in ["spec", "server", "client"] {
        s["fixture_usage"][task] = json!({"input":10,"output":5,"cached":4,"reasoning":2});
    }
    s
}

#[test]
fn parallel_budget_pauses_before_launch_and_resumes_without_rebilling() {
    let repo = TestRepo::new();
    let paused = start(&repo, "cap", &budget_spec(), false);
    assert_eq!(paused["budget_paused"], "client");
    assert_eq!(paused["tasks"][2]["attempt"], 0);
    assert!(!repo.0.join(".git/agent-team/cap/task-2-1").exists());
    assert_eq!(paused["usage"]["project"]["cost_nusd"], 328);
    let again = collect(launch(&repo, &["resume", "cap"], None), false);
    assert_eq!(again, paused);
    let done = collect(
        launch(
            &repo,
            &["resume", "cap", "--budget"],
            Some(&json!({"project_nusd":492})),
        ),
        true,
    );
    assert_eq!(done["tasks"][0], paused["tasks"][0]);
    assert_eq!(done["tasks"][1], paused["tasks"][1]);
    assert_eq!(done["usage"]["project"]["cost_nusd"], 492);
    assert_eq!(done["entries"].as_array().unwrap().len(), 3);
    assert_eq!(done["usage"]["project"]["reserved"], 0);
    assert_eq!(done["complete"], true);
}

#[test]
fn model_limit_and_unknown_price_do_not_start_worktrees() {
    let repo = TestRepo::new();
    let mut s = budget_spec();
    s["budget"]["model_nusd"] = json!({"local/one":163});
    let r = start(&repo, "model", &s, false);
    assert_eq!(r["budget_paused"], "spec");
    assert!(r["entries"].as_array().unwrap().is_empty());
    s["budget"]["model_nusd"] = json!({});
    s["budget"]["rates"] = json!({});
    let r = start(&repo, "unknown", &s, false);
    assert_eq!(r["budget_paused"], "spec");
    assert!(!repo.0.join(".git/agent-team/unknown/task-0-1").exists());
    let done = collect(
        launch(
            &repo,
            &["resume", "unknown", "--budget"],
            Some(&json!({"rates":budget_spec()["budget"]["rates"],"project_nusd":492})),
        ),
        true,
    );
    assert_eq!(done["usage"]["models"]["local/one"]["cost_nusd"], 328);
    let sum: u64 = done["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["work_us"].as_u64().unwrap())
        .sum();
    assert_eq!(done["usage"]["project"]["work_us"], sum);
    assert!(done["usage"]["wall_us"].as_u64().unwrap() > 0);
}

fn single_budgeted() -> Value {
    let mut s = budget_spec();
    s["plan"]["tasks"].as_array_mut().unwrap().truncate(1);
    for id in ["server", "client"] {
        s["fixture_usage"].as_object_mut().unwrap().remove(id);
        s["mock"].as_object_mut().unwrap().remove(id);
    }
    s
}

#[test]
fn failed_attempts_pause_before_explicit_fallback_and_resume_once() {
    let repo = TestRepo::new();
    let mut s = single_budgeted();
    s["policies"] = json!({"a":{"retries":1,"fallback":{"model":"custom/two","context_k":8}}});
    s["mock"]["spec"]["fail_first"] = json!(2);
    let p = start(&repo, "retry", &s, false);
    assert_eq!(p["tasks"][0]["state"], "pending");
    assert_eq!(p["budget_paused"], "spec");
    assert_eq!(p["usage"]["project"]["failures"], 2);
    assert_eq!(p["usage"]["project"]["cost_nusd"], 328);
    assert_eq!(p["entries"][1]["model"], "local/one");
    let r = collect(
        launch(
            &repo,
            &["resume", "retry", "--budget"],
            Some(&json!({"project_nusd":492})),
        ),
        true,
    );
    assert_eq!(r["tasks"][0]["result"]["handoff"]["model"], "custom/two");
    assert_eq!(r["usage"]["project"]["cost_nusd"], 492);
    assert_eq!(r["usage"]["project"]["retries"], 2);
    assert_eq!(r["usage"]["models"]["custom/two"]["calls"], 1);
    assert_eq!(r, run(&repo, &["resume", "retry"]));
}

#[test]
fn per_agent_timeout_retries_are_bounded_and_precede_writes() {
    let repo = TestRepo::new();
    let mut s = single_budgeted();
    s["policies"] = json!({"a":{"timeout_ms":50,"retries":1}});
    s["mock"]["spec"]["delay_ms"] = json!(5000);
    let start_time = Instant::now();
    let r = start(&repo, "timeout", &s, false);
    assert!(start_time.elapsed() < Duration::from_secs(5));
    assert_eq!(r["tasks"][0]["attempt"], 2);
    assert_eq!(r["entries"][0]["charge"], "timeout");
    assert_eq!(r["entries"][1]["charge"], "timeout");
    assert_eq!(r["usage"]["project"]["known_nusd"], 328);
    for n in 1..=2 {
        assert!(
            !repo
                .0
                .join(format!(".git/agent-team/timeout/task-0-{n}/contract.txt"))
                .exists()
        );
    }
}

#[test]
fn no_retries_for_tool_failures_or_implicit_model_switch() {
    let repo = TestRepo::new();
    let mut s = single_budgeted();
    s["mock"]["spec"]["fail_first"] = json!(1);
    let r = start(&repo, "none", &s, false);
    assert_eq!(r["entries"].as_array().unwrap().len(), 1);
    s["policies"] = json!({"a":{"retries":5,"fallback":{"model":"custom/two"}}});
    s["mock"]["spec"]["fail_first"] = json!(0);
    s["mock"]["spec"]["file"] = json!("base.txt");
    let r = start(&repo, "noclobber", &s, false);
    assert_eq!(r["tasks"][0]["attempt"], 1);
    assert_eq!(r["tasks"][0]["state"], "failed");
    assert_eq!(
        fs::read_to_string(repo.0.join("base.txt")).unwrap(),
        "initial"
    );
}

#[test]
fn team_view_uses_saved_time_and_cost_without_exposing_the_plan() {
    let repo = TestRepo::new();
    let mut s = budget_spec();
    s["mock"]["spec"]["note"] = json!("private-note");
    let paused = start(&repo, "view", &s, false);
    let read = || {
        let file = repo.0.join(".git/agent-team/view/run.json");
        let before = fs::read(&file).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dagtie"))
            .args(["view", "team", "view"])
            .env_clear()
            .current_dir(&repo.0)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(before, fs::read(file).unwrap());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!text.contains("private-note") && !text.contains("确定接口版本"));
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let v = read();
    assert_eq!(v["state"], "budget_paused");
    assert_eq!(v["remaining_nusd"], 0);
    assert_eq!(v["usage"], paused["usage"]);
    let done = collect(
        launch(
            &repo,
            &["resume", "view", "--budget"],
            Some(&json!({"project_nusd":500})),
        ),
        true,
    );
    let v = read();
    assert_eq!(v["state"], "completed");
    assert_eq!(v["remaining_nusd"], 8);
    assert_eq!(v["usage"], done["usage"]);
}

fn profiles() -> Value {
    json!({
        "local/one":{"model":"local/one","window_tokens":1700,"context_k":8,"output":200,"margin":100},
        "custom/two":{"model":"custom/two","window_tokens":10000,"input_limit":2500,"output":200,"margin":50}
    })
}

#[test]
fn team_prunes_locally_and_recalls_unmodified_source_after_resume() {
    let repo = TestRepo::new();
    let mut s = spec();
    s["profiles"] = profiles();
    let content = "private-source".repeat(149);
    let group = |id: &str| {
        json!({"messages":[
            {"role":"assistant","content":"","tool_calls":[{"type":"function","id":id,
             "function":{"name":"read","arguments":json!({"path":"sample"}).to_string()}}]},
            {"role":"tool","tool_call_id":id,"content":content}
        ]})
    };
    s["mock"]["spec"]["prior"] = json!({"groups":[group("first"),group("last")]});
    s["mock"]["server"]["recall"] = json!({"spec":[3]});
    let first = collect(
        launch(&repo, &["start", "bounded", "--pause-after", "1"], Some(&s)),
        true,
    );
    let m = &first["tasks"][0]["result"]["context"];
    assert_eq!(m["after"]["available"], 1400);
    assert!(m["before"].as_u64().unwrap() > m["after"]["used"].as_u64().unwrap());
    let result = run(&repo, &["resume", "bounded"]);
    assert_eq!(m, &result["tasks"][0]["result"]["context"]);
    assert_eq!(
        result["tasks"][1]["result"]["context"]["after"]["available"],
        2450
    );
    assert!(!result.to_string().contains("private-source"));
    for (id, expected) in [("server", true), ("client", false)] {
        let receipt = run(&repo, &["recall", "bounded", id]);
        let goal = &receipt["history"]["groups"][1]["messages"][0]["content"];
        assert_eq!(goal.as_str().unwrap().contains(&content), expected);
    }
    let raw = run(&repo, &["recall", "bounded", "spec"]);
    assert_eq!(
        raw["history"]["groups"][2]["messages"][1]["content"],
        content
    );
    let mut plain = s.clone();
    plain["disable_pruning"] = json!(true);
    let base = collect(
        launch(
            &repo,
            &["start", "plain", "--pause-after", "1"],
            Some(&plain),
        ),
        true,
    );
    let baseline = &base["tasks"][0]["result"]["context"];
    assert_eq!(baseline["after"]["used"], m["before"]);
}

#[test]
fn profile_mismatch_and_agent_limit_do_not_bypass_window() {
    let repo = TestRepo::new();
    let mut s = single_budgeted();
    s["profiles"] = profiles();
    s["profiles"]["custom/two"]["model"] = json!("wrong");
    assert_eq!(start(&repo, "invalid", &s, false), Value::Null);
    assert!(!repo.0.join(".git/agent-team/invalid").exists());
    s["profiles"] = profiles();
    s["plan"]["agents"][0]["context_k"] = json!(1);
    s["plan"]["tasks"][0]["goal"] = json!("x".repeat(4000));
    let failed = start(&repo, "small", &s, false);
    let r = &failed["tasks"][0]["result"]["context"]["after"];
    assert_eq!(r["available"], 924);
    assert_eq!(r["pressure"], "over");
    assert!(
        !repo
            .0
            .join(".git/agent-team/small/task-0-1/contract.txt")
            .exists()
    );
}

#[cfg(feature = "tokenizers")]
#[test]
fn fallback_reselects_tokenizer_window_and_cost_model() {
    let repo = TestRepo::new();
    let mut s = single_budgeted();
    s["profiles"] = profiles();
    s["profiles"]["custom/two"]["tokenizer"] = json!("o200k_base");
    s["policies"] = json!({"a":{"fallback":{"model":"custom/two","context_k":2}}});
    s["mock"]["spec"]["fail_first"] = json!(1);
    let r = start(&repo, "switch", &s, true);
    let result = &r["tasks"][0]["result"];
    assert_eq!(result["context"]["counter"], "o200k_base");
    assert_eq!(result["context"]["after"]["available"], 1998);
    assert_eq!(r["usage"]["models"]["custom/two"]["calls"], 1);
    assert_eq!(r["usage"]["models"]["local/one"]["calls"], 1);
    let out = Command::new(env!("CARGO_BIN_EXE_dagtie"))
        .current_dir(&repo.0)
        .env_clear()
        .args(["view", "team", "switch"])
        .output()
        .unwrap();
    let view: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(view["tasks"][0]["model"], "custom/two");
    assert_eq!(view["tasks"][0]["context"], result["context"]);
    let out = Command::new(env!("CARGO_BIN_EXE_dagtie"))
        .current_dir(&repo.0)
        .env_clear()
        .args(["health", "team", "switch"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let health: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(health["usage"]["source"], "mock");
    assert_eq!(
        health["context"]["measurements"][0]["counter"],
        "o200k_base"
    );
    assert!(health["local_tool_outcomes"].is_null());
}
