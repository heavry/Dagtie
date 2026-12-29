use crate::http::{Http, Options};
use rust_agent_cli_dev::{
    archive::Snapshot,
    billing::Kind,
    context::Pressure,
    history::LocalCounter,
    protocol::{Failure, Usage},
    runner::Provider,
    stream::Reply,
    workspace::Result,
};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    time::Duration,
};

struct Summarizer {
    http: Http,
    path: String,
    ceiling: u64,
    receipt: Option<File>,
    usage: Option<Usage>,
}

impl Summarizer {
    fn record(&mut self, row: Value) -> Result<()> {
        let f = self.receipt.as_mut().ok_or("missing summary reservation")?;
        writeln!(f, "{row}")
            .and_then(|_| f.sync_all())
            .map_err(|_| "cannot persist summary charge")
    }
}

impl Provider for Summarizer {
    fn complete(
        &mut self,
        req: &Value,
        emit: &mut dyn FnMut(&str) -> std::result::Result<(), Failure>,
    ) -> std::result::Result<Reply, Failure> {
        let mut request = req.clone();
        request["stream"] = json!(true);
        request["stream_options"] = json!({"include_usage":true});
        if self.http.sensitive(&request.to_string()) {
            return Err(Failure::Permission);
        }
        // One durable reservation per source generation, including interrupted attempts.
        self.receipt = Some(
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&self.path)
                .map_err(|_| Failure::Permission)?,
        );
        self.record(
            json!({"phase":"reserved","ceiling_nusd":self.ceiling,"model":request["model"]}),
        )
        .map_err(|_| Failure::Io)?;
        let reply = self.http.complete(&request, emit)?;
        self.usage = reply.usage;
        self.http.settle(reply.usage, false)?;
        Ok(reply)
    }
}

pub fn summarize(name: &str, base: u64, opts: &[String]) -> Result<()> {
    let [
        http,
        url,
        key,
        model_flag,
        model,
        sources_flag,
        ids,
        budget_flag,
        file,
    ] = opts
    else {
        return Err("expected HTTP summary options, see --help");
    };
    if http != "--http"
        || model_flag != "--model"
        || sources_flag != "--sources"
        || !matches!(budget_flag.as_str(), "--http-budget" | "--account")
    {
        return Err("invalid summary options, see --help");
    }
    let generation = Snapshot::next(name, base)?;
    let mut snap = Snapshot::load(name, base)?;
    let policy = snap
        .config
        .summary
        .as_ref()
        .ok_or("missing summary profile")?;
    if model != &policy.profile.model || policy.retries != 0 {
        return Err("explicit summary model must match and retries must be zero");
    }
    let sources = snap
        .state
        .summary_sources(&snap.config, snap.tools.as_ref(), &LocalCounter)?;
    if sources.is_empty()
        || sources
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",")
            != *ids
    {
        return Err("review exact source IDs with context summary-plan");
    }
    let account = (budget_flag == "--account")
        .then(|| crate::account::Account::open(file))
        .transpose()?;
    let budget = match &account {
        Some(a) => a.policy.clone(),
        None => crate::read_config(file.clone())?,
    };
    let ceiling = budget
        .ceiling(&policy.profile)?
        .ok_or("missing summary rate")?;
    let mut http = Options {
        vars: Some((url.clone(), key.clone())),
        output: Some(policy.profile.output),
        budget: Some(budget.clone()),
        retries: Some(0),
    }
    .open(model, Duration::from_secs(30), Some(&policy.profile))?;
    let path = format!(".agent-context-{name}.{base}.summary.jsonl");
    if http.sensitive(&path) {
        return Err("invalid summary name");
    }
    if let Some(a) = account {
        http.bind(a, &policy.profile, Kind::Summary);
        if !http.reserve()? {
            return Err("budget unavailable, check budget status");
        }
    }
    let mut remote = Summarizer {
        http,
        path,
        ceiling,
        receipt: None,
        usage: None,
    };
    let result = snap.state.prepare(
        &snap.config,
        snap.tools.as_ref(),
        &LocalCounter,
        true,
        &mut remote,
    );
    if remote.receipt.is_none() {
        return Err("summary not sent: check source window, permissions and prior reservation");
    }
    let cost = budget.price(model, remote.usage)?;
    remote.record(json!({"phase":"returned","usage":remote.usage,"cost_nusd":cost}))?;
    let audit = result?;
    if cost.is_none() {
        return Err("unknown summary charge, inspect billing before continuing");
    }
    if audit.after.pressure == Pressure::Over || audit.after.used >= audit.pruned.used {
        return Err("summary insufficient; original generation retained");
    }
    let revision = snap
        .state
        .revisions
        .last()
        .ok_or("missing summary revision")?;
    if revision.delta.sources != sources
        || remote
            .http
            .sensitive(&serde_json::to_string(&revision.delta).map_err(|_| "invalid delta")?)
    {
        return Err("unsafe summary output");
    }
    let report = json!({"generation":generation,"revision":audit.revision,"sources":sources,"usage":remote.usage,"cost_nusd":cost,"reserved_nusd":ceiling});
    snap.generation = generation;
    snap.restored_from = None;
    snap.audit = Some(audit);
    snap.publish()?;
    remote.record(json!({"phase":"published","generation":generation}))?;
    println!("{report}");
    Ok(())
}
