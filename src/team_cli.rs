use rust_agent_cli_dev::{
    scheduler::Status,
    team::{RouteRef, Run, Spec, lock},
    workspace::{Repo, Result},
};
use serde_json::json;
use std::path::Path;

fn limit(rest: &[String]) -> Result<usize> {
    match rest {
        [] => Ok(usize::MAX),
        [flag, n] if flag == "--pause-after" => n.parse().map_err(|_| "invalid pause count"),
        _ => Err("expected --pause-after N"),
    }
}
pub fn entry(args: &[String]) -> Result<()> {
    let [cmd, name, rest @ ..] = args else {
        return Err("expected team command and name");
    };
    let root = Path::new(".");
    if matches!(cmd.as_str(), "start" | "resume") {
        let (vars, mut rest) = match rest {
            [flag, url, key, rest @ ..] if flag == "--http" => {
                (Some((url.clone(), key.clone())), rest)
            }
            _ => (None, rest),
        };
        let mut routes = Vec::new();
        while let [flag, model, url, key, tail @ ..] = rest {
            if !matches!(flag.as_str(), "--route" | "--summary-route") {
                break;
            }
            if vars.is_some() {
                return Err("choose --http or explicit routes");
            }
            routes.push(RouteRef {
                summary: flag == "--summary-route",
                model: model.clone(),
                url_env: url.clone(),
                key_env: key.clone(),
            });
            rest = tail;
        }
        routes.sort();
        let http = vars.is_some() || !routes.is_empty();
        let (account, rest) = match rest {
            [flag, name, rest @ ..] if flag == "--account" && cmd == "start" && http => {
                (Some(name.clone()), rest)
            }
            _ => (None, rest),
        };
        let (shared, rest) = match rest {
            [flag, path, rest @ ..] if flag == "--shared" && cmd == "start" && http => {
                (Some(super::read_config(path.clone())?), rest)
            }
            _ => (None, rest),
        };
        let remote =
            |spec: &mut Spec| -> Result<Option<Box<dyn rust_agent_cli_dev::worker::Remote>>> {
                match (spec.http.is_some(), http) {
                    (false, false) => Ok(None),
                    #[cfg(feature = "http")]
                    (true, true) => Ok(Some(Box::new(super::http::team(vars, &routes, spec)?))),
                    #[cfg(not(feature = "http"))]
                    (true, true) => Err("rebuild with --features http"),
                    _ => Err("expected matching HTTP plan and CLI routes"),
                }
            };
        let patch = cmd == "resume" && rest == ["--budget"];
        let n = if patch { usize::MAX } else { limit(rest)? };
        let (repo, _lock, mut run, provider) = if cmd == "start" {
            let mut spec = Spec::parse(&super::input()?)?;
            if let Some(value) = shared
                && spec.shared.replace(value).is_some()
            {
                return Err("provide shared context once");
            }
            if let Some(name) = account
                && spec.account.replace(name).is_some()
            {
                return Err("provide budget account once");
            }
            let provider = remote(&mut spec)?;
            let repo = Repo::open(root, name, true)?;
            let guard = lock(&repo)?;
            let run = Run::start_with_routes(&repo, spec, routes)?;
            (repo, guard, run, provider)
        } else {
            let repo = Repo::open(root, name, false)?;
            let guard = lock(&repo)?;
            let mut run = Run::load(&repo)?;
            if run.route_refs != routes {
                return Err("HTTP route references differ from checkpoint");
            }
            if patch {
                let budget = serde_json::from_slice(&super::input()?)
                    .map_err(|_| "invalid budget update")?;
                run.update_budget(budget)?;
            }
            let provider = remote(&mut run.spec)?;
            (repo, guard, run, provider)
        };
        super::preferences::record_current("team", Some(name), None, &run.states);
        run.drive_with(&repo, n, provider.as_deref())?;
        super::preferences::record_current("team", Some(name), None, &run.states);
        println!("{}", run.report(&repo)?);
        if run.budget_paused.is_some() {
            return Err("budget paused, review status before resuming");
        }
        if run.states.iter().any(|s| s.unsuccessful()) {
            return Err("team stopped with unsuccessful tasks");
        }
        return Ok(());
    }
    let repo = Repo::open(root, name, false)?;
    let _guard = matches!(cmd.as_str(), "integrate" | "restore")
        .then(|| lock(&repo))
        .transpose()?;
    let run = Run::load(&repo)?;
    let output = match (cmd.as_str(), rest) {
        ("review", []) => run.review(&repo, None)?,
        ("review", [id]) => run.review(&repo, Some(id))?,
        ("restore", [sha]) => run.restore(&repo, sha)?,
        ("integrate", order) => {
            let integration = run.integrate(&repo, order)?;
            println!("{}", json!(integration));
            if !integration.verified {
                return Err("merge conflict retained in review worktree");
            }
            return Ok(());
        }
        ("status", []) => run.report(&repo)?,
        ("cancel", [id]) => {
            run.cancel(&repo, id)?;
            json!({"task":id,"cancel_requested":true})
        }
        ("summary", [version]) => {
            run.summary(&repo, version.parse().map_err(|_| "invalid revision")?)?
        }
        ("recall", [id]) => {
            let i = run.index(id)?;
            if run.states[i] != Status::Succeeded {
                return Err("no successful handoff");
            }
            json!(run.receipt(&repo, i)?)
        }
        _ => return Err("invalid team command, see --help"),
    };
    println!("{output}");
    Ok(())
}
