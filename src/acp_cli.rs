use rust_agent_cli_dev::{
    acp::{Batch, Registry},
    scheduler::Status,
    workspace::Result,
};
use signal_hook::{
    consts::signal::{SIGINT, SIGTERM},
    flag,
};
use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

pub fn entry(args: &[String]) -> Result<()> {
    let [cmd, file, rest @ ..] = args else {
        return Err("expected acp run or batch CONFIG");
    };
    let valid = matches!((cmd.as_str(), rest),
        ("run", [_, _, flag]) if flag == "--allow-external")
        || matches!((cmd.as_str(), rest), ("batch", [flag]) if flag == "--allow-external");
    if !valid {
        return Err(
            "explicit --allow-external required: trusted executable, external cost and process access",
        );
    }
    let registry: Registry = super::read_config(file.clone())?;
    let registry = registry.prepare().map_err(|_| "invalid ACP registry")?;
    let cancel = Arc::new(AtomicBool::new(false));
    for sig in [SIGINT, SIGTERM] {
        flag::register(sig, cancel.clone()).map_err(|_| "cannot install ACP cancellation")?;
    }
    let input = super::input()?;
    let success = if cmd == "run" {
        let [agent, cwd, _] = rest else {
            return Err("invalid acp run");
        };
        let prompt = std::str::from_utf8(&input).map_err(|_| "ACP prompt must be UTF-8")?;
        let report = registry
            .run(agent, Path::new(cwd), prompt, &cancel)
            .map_err(|_| "invalid ACP run")?;
        println!(
            "{}",
            serde_json::to_string(&report).map_err(|_| "cannot encode ACP result")?
        );
        super::preferences::record_project_path(
            Path::new(cwd),
            "acp",
            None,
            None,
            &[report.status],
        );
        report.status == Status::Succeeded
    } else {
        let plan: Batch = serde_json::from_slice(&input).map_err(|_| "invalid ACP batch plan")?;
        let report = registry
            .batch(plan, &cancel)
            .map_err(|_| "invalid ACP batch")?;
        println!(
            "{}",
            serde_json::to_string(&report).map_err(|_| "cannot encode ACP result")?
        );
        report.status.iter().all(|s| *s == Status::Succeeded)
    };
    if success {
        Ok(())
    } else {
        Err("external ACP task did not complete")
    }
}
