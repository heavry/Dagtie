use rust_agent_cli_dev::{
    archive::Snapshot,
    context::{BudgetRequest, Pressure, Tokenizer},
    history::{Group, History, LocalCounter},
    summary::{Config, MockSummary, State},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    base: u64,
    config: Config,
    #[serde(default)]
    groups: Vec<Group>,
    tools: Option<Value>,
    #[serde(default)]
    manual: bool,
}

fn show(v: &impl Serialize) -> Result<(), &'static str> {
    println!(
        "{}",
        serde_json::to_string(v).map_err(|_| "cannot encode result")?
    );
    Ok(())
}
fn number(s: &str) -> Result<u64, &'static str> {
    s.parse().map_err(|_| "expected generation number")
}

pub fn entry(args: &[String]) -> Result<(), &'static str> {
    match args {
        [cmd, name] if cmd == "count" => {
            let counter: Tokenizer =
                serde_json::from_value(json!(name)).map_err(|_| "unknown encoding")?;
            let bytes = super::input()?;
            let text = std::str::from_utf8(&bytes).map_err(|_| "expected UTF-8 input")?;
            show(&json!({"counter":counter,"tokens":counter.count(text)?,"bytes":bytes.len()}))
        }
        [cmd] if cmd == "budget" => {
            let req: BudgetRequest =
                serde_json::from_slice(&super::input()?).map_err(|_| "invalid budget JSON")?;
            show(&req.profile.measure(req.counts)?)
        }
        [cmd, name] if cmd == "prepare" => {
            let u: Update =
                serde_json::from_slice(&super::input()?).map_err(|_| "invalid update JSON")?;
            u.config.check_counters()?;
            let generation = Snapshot::next(name, u.base)?;
            let (mut state, old_tools) = if u.base == 0 {
                (State::default(), None)
            } else {
                let prev = Snapshot::load(name, u.base)?;
                (prev.state, prev.tools)
            };
            state.append(History { groups: u.groups })?;
            let tools = u.tools.or(old_tools);
            let result = state.prepare(
                &u.config,
                tools.as_ref(),
                &LocalCounter,
                u.manual,
                &mut MockSummary,
            );
            let snapshot = Snapshot {
                v: 1,
                name: name.clone(),
                generation,
                restored_from: None,
                config: u.config,
                state,
                tools,
                audit: result.clone().ok(),
            };
            snapshot.publish()?;
            show(
                &json!({"generation":generation,"counter":snapshot.config.profile.tokenizer,"audit":snapshot.audit,
                "changes":snapshot.state.view.changes,"groups":snapshot.state.history.groups.len(),
                "paused":!result.as_ref().is_ok_and(|a|a.after.pressure!=Pressure::Over)}),
            )?;
            if result?.after.pressure == Pressure::Over {
                return Err("context still exceeds budget, snapshot preserved");
            }
            Ok(())
        }
        [cmd, name, n] if cmd == "summary-plan" => {
            let snap = Snapshot::load(name, number(n)?)?;
            let policy = snap
                .config
                .summary
                .as_ref()
                .ok_or("missing summary profile")?;
            let sources =
                snap.state
                    .summary_sources(&snap.config, snap.tools.as_ref(), &LocalCounter)?;
            show(
                &json!({"base":snap.generation,"model":policy.profile.model,"sources":sources,"next_revision":snap.state.revisions.len()+1,"output":policy.profile.output}),
            )
        }
        #[cfg(feature = "http")]
        [cmd, name, n, options @ ..] if cmd == "summarize" => {
            super::context_http::summarize(name, number(n)?, options)
        }
        [cmd, name, n] if cmd == "share" => {
            let snapshot = Snapshot::load(name, number(n)?)?;
            let summaries = snapshot
                .state
                .revisions
                .into_iter()
                .map(|r| r.delta)
                .collect::<Vec<_>>();
            show(&json!({"summaries":summaries}))
        }
        [cmd, name, n] if cmd == "inspect" => {
            let s = Snapshot::load(name, number(n)?)?;
            show(
                &json!({"generation":s.generation,"counter":s.config.profile.tokenizer,"restored_from":s.restored_from,"audit":s.audit,
                "groups":s.state.history.groups.len(),"changes":s.state.view.changes,"revisions":s.state.revisions}),
            )
        }
        [cmd, name, n, id] if cmd == "recall" => {
            let s = Snapshot::load(name, number(n)?)?;
            show(
                s.state
                    .history
                    .recall(id.parse().map_err(|_| "invalid source id")?)?,
            )
        }
        [cmd, name, n, old] if cmd == "restore" => {
            let base = number(n)?;
            let from = number(old)?;
            if from > base {
                return Err("restore source is newer than base");
            }
            let generation = Snapshot::next(name, base)?;
            let mut s = Snapshot::load(name, from)?;
            s.restored_from = Some(from);
            s.generation = generation;
            s.publish()?;
            show(&json!({"generation":generation,"restored_from":from}))
        }
        _ => Err("invalid context command, see --help"),
    }
}
