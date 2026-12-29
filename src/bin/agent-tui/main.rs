#![forbid(unsafe_code)]
mod dashboard;
mod terminal;

use dashboard::Dashboard;
use rust_agent_cli_dev::{
    team::Run,
    view,
    workspace::{Repo, Result},
};
use std::{
    env,
    fs::OpenOptions,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitCode,
};

const HELP: &str = "Dagtie · agent-tui · 离线只读
  agent-tui [--once] journal MODEL SUMMARY_MODEL BUDGET_FILE EVENTS_FILE
  agent-tui [--once] team NAME
  agent-tui [--once] plugins (feature plugins)

1-4 / Tab 切页，上下键滚动，r 刷新，q 或 Ctrl-C 退出。管道输出请用 --once。";

fn read(path: &str) -> Result<Vec<u8>> {
    const LIMIT: u64 = 1024 * 1024;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "cannot open input file")?;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
    {
        return Err("expected regular file up to 1 MiB");
    }
    let mut bytes = vec![];
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read input")?;
    if bytes.len() > LIMIT as usize {
        return Err("input grew beyond 1 MiB");
    }
    Ok(bytes)
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() || args == ["--help"] {
        println!("{HELP}");
        return Ok(());
    }
    let once = args[0] == "--once";
    let args = &args[usize::from(once)..];
    match args {
        [mode, model, summary, rates, events] if mode == "journal" => {
            display(once, &[rates.into(), events.into()], || {
                let budget = serde_json::from_slice(&read(rates)?).map_err(|_| "invalid budget")?;
                let log = view::journal(&read(events)?, model, summary, &budget)?;
                Ok(Dashboard::journal(&log, &budget, model))
            })
        }
        #[cfg(feature = "plugins")]
        [mode] if mode == "plugins" => {
            use rust_agent_cli_dev::plugin;
            display(once, &[plugin::FILE.into()], || {
                plugin::load().map(Dashboard::plugins)
            })
        }
        [mode, name] if mode == "team" => {
            let repo = Repo::open(Path::new("."), name, false)?;
            display(once, &[repo.storage.join("run.json")], || {
                Dashboard::team(&Run::load(&repo)?)
            })
        }
        _ => Err(HELP),
    }
}

fn display(once: bool, files: &[PathBuf], load: impl Fn() -> Result<Dashboard>) -> Result<()> {
    if once {
        return io::stdout()
            .write_all(load()?.plain().as_bytes())
            .map_err(|_| "stdout unavailable");
    }
    terminal::watch(files, load)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
