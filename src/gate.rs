//! Operator-authorized, bounded local checks. A gate never calls a model or merges a branch.
use crate::{mixed::gate_source, preferences::credential_like};
use rust_agent_cli_dev::{
    team::lock,
    worker::{read_private, write_private},
    workspace::{GitInspection, Repo, Result, content_id, valid_name},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use signal_hook::{consts::TERM_SIGNALS, flag};
use std::{
    collections::HashSet,
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    id: String,
    binary: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    inherit_env: Vec<String>,
    timeout_ms: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    max_attempts: u8,
    #[serde(default)]
    allow_untracked: bool,
    #[serde(default)]
    checks: Vec<Check>,
}
impl Config {
    fn prepare(&mut self) -> Result<()> {
        if !(1..=3).contains(&self.max_attempts)
            || self.checks.len() > 8
            || credential_like(&serde_json::to_string(self).map_err(|_| "invalid gate config")?)
        {
            return Err("invalid gate limits or credential-like configuration");
        }
        let mut ids = HashSet::new();
        for c in &mut self.checks {
            if !valid_name(&c.id)
                || !ids.insert(&c.id)
                || !c.binary.is_absolute()
                || c.args.len() > 32
                || c.args.iter().any(|a| a.len() > 4096 || a.contains('\0'))
                || !(100..=600000).contains(&c.timeout_ms)
                || c.inherit_env.len() > 8
                || c.inherit_env.iter().any(|n| {
                    !matches!(
                        n.as_str(),
                        "HOME" | "PATH" | "LANG" | "LC_ALL" | "LC_CTYPE" | "TMPDIR"
                    )
                })
            {
                return Err("invalid authorized check");
            }
            c.binary = c
                .binary
                .canonicalize()
                .map_err(|_| "check executable unavailable")?;
            if !fs::metadata(&c.binary)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            {
                return Err("check must name an executable");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct CheckResult {
    id: String,
    status: String,
    exit_code: Option<i32>,
    elapsed_ms: u64,
}
impl Check {
    fn run(&self, cwd: &Path, cancel: &AtomicBool) -> CheckResult {
        let start = Instant::now();
        let mut result = CheckResult {
            id: self.id.clone(),
            status: "launch_failed".into(),
            exit_code: None,
            elapsed_ms: 0,
        };
        if cancel.load(Ordering::Relaxed) {
            result.status = "cancelled".into();
            return result;
        }
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(cwd)
            .args(&self.args)
            .env_clear()
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for name in &self.inherit_env {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        let Ok(mut child) = cmd.spawn() else {
            return result;
        };
        let deadline = start + Duration::from_millis(self.timeout_ms);
        loop {
            if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
                result.status = if cancel.load(Ordering::Relaxed) {
                    "cancelled"
                } else {
                    "timeout"
                }
                .into();
                let _ = Command::new("/bin/kill")
                    .env_clear()
                    .args(["-KILL", &format!("-{}", child.id())])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    result.status = if status.success() { "passed" } else { "failed" }.into();
                    result.exit_code = status.code();
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    result.status = "wait_failed".into();
                    break;
                }
            }
        }
        result.elapsed_ms = start.elapsed().as_millis() as u64;
        result
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    config_id: String,
    receipt_id: String,
    max_attempts: u8,
    attempts: u8,
    in_flight: bool,
    passed: bool,
    failures: Vec<String>,
    report: Option<serde_json::Value>,
}
fn allowed_git(g: &GitInspection, c: &Config) -> bool {
    g.diff_check_passed && (c.allow_untracked || g.untracked_files == 0)
}

fn gate_path(repo: &Repo, index: usize) -> PathBuf {
    repo.storage.join(format!("gate-{index}.json"))
}
fn state(repo: &Repo, index: usize) -> Result<State> {
    read_private(&gate_path(repo, index))
}

fn run(repo: &Repo, task: &str, path: &str) -> Result<()> {
    let _guard = lock(repo)?;
    let source = gate_source(repo, task)?;
    let mut config: Config = super::read_config(path.into())?;
    config.prepare()?;
    let config_id = content_id(
        &repo.storage,
        &serde_json::to_vec(&config).map_err(|_| "invalid gate config")?,
    )?;
    let state_path = gate_path(repo, source.index);
    let mut gate = if state_path
        .try_exists()
        .map_err(|_| "cannot inspect gate state")?
    {
        state(repo, source.index)?
    } else {
        State {
            config_id: config_id.clone(),
            receipt_id: source.receipt_id.clone(),
            max_attempts: config.max_attempts,
            attempts: 0,
            in_flight: false,
            passed: false,
            failures: vec![],
            report: None,
        }
    };
    if gate.config_id != config_id
        || gate.receipt_id != source.receipt_id
        || gate.in_flight
        || gate.passed
        || gate.attempts >= gate.max_attempts
        || gate.max_attempts != config.max_attempts
    {
        return Err(
            "gate already passed, interrupted, changed, or attempt limit reached; inspect report",
        );
    }
    let cancel = Arc::new(AtomicBool::new(false));
    for sig in TERM_SIGNALS {
        flag::register(*sig, cancel.clone()).map_err(|_| "cannot install gate cancellation")?;
    }
    gate.attempts += 1;
    gate.in_flight = true;
    write_private(&state_path, &gate)?;
    let before = source.tree.inspect_diff(&source.base)?;
    let mut failures = vec![];
    let mut results = vec![];
    if !allowed_git(&before, &config) {
        if !before.diff_check_passed {
            failures.push("Git diff --check failed".into());
        }
        if !config.allow_untracked && before.untracked_files > 0 {
            failures.push("Untracked files require separate review".into());
        }
    } else {
        for check in &config.checks {
            let result = check.run(&source.tree.path, &cancel);
            if result.status != "passed" {
                failures.push(format!(
                    "check {}: {} (exit {:?})",
                    result.id, result.status, result.exit_code
                ));
            }
            let stop = result.status == "cancelled" || result.status == "timeout";
            results.push(result);
            if stop {
                break;
            }
        }
    }
    let after = source.tree.inspect_diff(&source.base)?;
    if !allowed_git(&after, &config) && failures.is_empty() {
        failures.push("Git check failed after authorized tests".into());
    }
    if cancel.load(Ordering::Relaxed) && failures.is_empty() {
        failures.push("gate cancelled".into());
    }
    gate.passed = failures.is_empty() && results.len() == config.checks.len();
    gate.in_flight = false;
    gate.failures = failures;
    gate.report = Some(
        json!({"task":task,"source_receipt_id":source.receipt_id,"attempt":gate.attempts,
        "max_attempts":gate.max_attempts,"passed":gate.passed,"git_before":before,"git_after":after,
        "untracked_explicitly_allowed":config.allow_untracked,"checks":results,
        "checks_skipped":config.checks.len()-results.len(),"failures":gate.failures,
        "auto_merge":false,"model_calls":0}),
    );
    write_private(&state_path, &gate)?;
    println!("{}", gate.report.as_ref().ok_or("missing gate report")?);
    if !gate.passed {
        return Err("gate failed; inspect report before explicit bounded recheck");
    }
    Ok(())
}

pub fn entry(args: &[String]) -> Result<()> {
    let [cmd, name, task, rest @ ..] = args else {
        return Err("expected gate run|status|repair RUN TASK");
    };
    let repo = Repo::open(Path::new("."), name, false)?;
    match (cmd.as_str(), rest) {
        ("run", [config, flag]) if flag == "--allow-checks" => run(&repo, task, config),
        ("status", []) => {
            let source = gate_source(&repo, task)?;
            let gate = state(&repo, source.index)?;
            println!(
                "{}",
                serde_json::to_string(&gate).map_err(|_| "invalid gate report")?
            );
            Ok(())
        }
        ("repair", []) => {
            let source = gate_source(&repo, task)?;
            let gate = state(&repo, source.index)?;
            let remaining = gate.max_attempts.saturating_sub(gate.attempts);
            println!(
                "{}",
                json!({"task":task,"source_receipt_id":source.receipt_id,
                "repair_candidate":!gate.passed&&!gate.in_flight&&remaining>0,
                "actual_failure_feedback":gate.failures,"remaining_rechecks":remaining,
                "instruction":"Review and repair in the isolated worktree, then explicitly re-run the same gate. No automatic model repair, permission change or merge."})
            );
            Ok(())
        }
        _ => Err("gate run requires explicit --allow-checks; use status/repair to inspect"),
    }
}
