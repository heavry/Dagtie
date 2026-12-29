use crate::{
    billing::{Budget, Charge, Kind, Ledger},
    context::Report,
    protocol::{Outcome, Tool, Usage},
    view,
    workspace::Result,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Serialize)]
pub struct CacheObservation {
    pub calls: u64,
    pub input_tokens_reported: u64,
    pub input_tokens_with_cache_field: u64,
    pub cached_tokens_reported: u64,
    pub calls_missing_usage: u64,
    pub calls_missing_cache_field: u64,
}
fn add(x: &mut u64, n: u64) -> Result<()> {
    *x = x.checked_add(n).ok_or("health counter overflow")?;
    Ok(())
}
impl CacheObservation {
    pub fn record(&mut self, usage: Option<Usage>) -> Result<()> {
        add(&mut self.calls, 1)?;
        if let Some(u) = usage {
            add(&mut self.input_tokens_reported, u.input)?;
            if let Some(cache) = u.cached {
                if cache > u.input {
                    return Err("invalid cached token count");
                }
                add(&mut self.input_tokens_with_cache_field, u.input)?;
                add(&mut self.cached_tokens_reported, cache)?;
            } else {
                add(&mut self.calls_missing_cache_field, 1)?;
            }
        } else {
            add(&mut self.calls_missing_usage, 1)?;
        }
        Ok(())
    }
    pub fn report(&self) -> Value {
        let ratio = |n: u64, d: u64| (d != 0).then(|| ((n as u128 * 10000) / d as u128) as u64);
        let complete = self.calls_missing_usage == 0 && self.calls_missing_cache_field == 0;
        json!({"counts":self,"observed_hit_bps":ratio(self.cached_tokens_reported,self.input_tokens_with_cache_field),
            "coverage_of_reported_input_bps":ratio(self.input_tokens_with_cache_field,self.input_tokens_reported),
            "all_calls_hit_bps":if complete {ratio(self.cached_tokens_reported,self.input_tokens_reported)} else {None}})
    }
}
fn report_map(map: &BTreeMap<String, CacheObservation>) -> BTreeMap<&str, Value> {
    map.iter().map(|(k, v)| (k.as_str(), v.report())).collect()
}
fn usage(ledger: &Ledger, budget: &Budget) -> Result<Value> {
    let mut all = CacheObservation::default();
    let mut models: BTreeMap<String, CacheObservation> = BTreeMap::new();
    let mut by_kind: BTreeMap<String, CacheObservation> = BTreeMap::new();
    let mut charge = BTreeMap::<String, u64>::new();
    for e in &ledger.entries {
        let key = match e.charge {
            Charge::NotSent => "not_sent",
            Charge::Reserved => "reserved",
            Charge::Success => "success",
            Charge::Failed => "failed",
            Charge::Interrupted => "interrupted",
            Charge::Cancelled => "cancelled",
            Charge::Timeout => "timeout",
        };
        *charge.entry(key.into()).or_default() += 1;
        if matches!(e.charge, Charge::Reserved | Charge::NotSent) {
            continue;
        }
        all.record(e.usage)?;
        models.entry(e.model.clone()).or_default().record(e.usage)?;
        let k = match e.kind {
            Kind::Worker => "worker",
            Kind::Summary => "summary",
            Kind::Scan => "scan",
        };
        by_kind.entry(k.into()).or_default().record(e.usage)?;
    }
    let mut estimated_cost = BTreeMap::new();
    for (label, kind) in [
        ("worker", Kind::Worker),
        ("summary", Kind::Summary),
        ("scan", Kind::Scan),
    ] {
        let part = Ledger {
            source: ledger.source,
            entries: ledger
                .entries
                .iter()
                .filter(|e| e.kind == kind)
                .cloned()
                .collect(),
            wall_us: 0,
        };
        estimated_cost.insert(label, part.report(budget)?.project);
    }
    Ok(
        json!({"source":ledger.source,"price_basis":"local_rate_estimate_not_invoice","totals":ledger.report(budget)?,
        "cache":all.report(),"cache_by_model":report_map(&models),"cache_by_call_kind":report_map(&by_kind),
        "usage_by_call_kind":estimated_cost,"charge_states":charge}),
    )
}
fn context_row(before: u64, pruned: Option<u64>, after: &Report) -> Value {
    json!({"before_tokens":before,"pruned_tokens":pruned,"after_tokens":after.used,
        "locally_removed_tokens":before.saturating_sub(after.used),"tools_schema_tokens":after.counts.tools,
        "observation_tokens":after.counts.observations,"summary_tokens":after.counts.summary,
        "available_tokens":after.available,"pressure":after.pressure})
}

pub fn journal(bytes: &[u8], model: &str, summary: &str, budget: &Budget) -> Result<Value> {
    let (v, ledger) = view::journal_with_ledger(bytes, model, summary, budget)?;
    let mut sources = BTreeSet::new();
    let mut context = vec![];
    let mut tools = BTreeMap::<&str, [u64; 4]>::new();
    let mut max = None::<u64>;
    let mut retries = vec![];
    let mut last_compaction = None;
    for t in &v.turns {
        retries.extend(t.retries.iter().map(|f| json!({"turn":t.turn,"failure":f})));
        if let Some(a) = t.context.as_deref() {
            max = Some(max.unwrap_or(0).max(a.after.used));
            sources.extend(t.sources.iter().copied());
            last_compaction = a.compaction;
            context.push(json!({"turn":t.turn,"counter":t.counter,"counts":context_row(a.before.used,Some(a.pruned.used),&a.after),
                "omitted_or_summarized_sources":t.sources.len(),"compaction_snapshot":a.compaction,"summary_attempts":a.summary_attempts}));
        }
        for tool in &t.tools {
            let name = match tool.tool {
                Tool::Read => "read",
                Tool::Recall => "recall",
                Tool::Create => "create",
                Tool::Command => "command",
                Tool::McpEcho => "mcp_echo",
                Tool::McpCount => "mcp_count",
                Tool::Plugin => "plugin",
                Tool::Unknown => "unknown",
            };
            let n = match tool.outcome {
                Outcome::Approved => 0,
                Outcome::Denied => 1,
                Outcome::Succeeded => 2,
                Outcome::Error => 3,
            };
            tools.entry(name).or_default()[n] += 1;
        }
    }
    let tool_counts: BTreeMap<_,_> = tools.into_iter().map(|(k,[pending,denied,succeeded,error])|(k,json!({"approved_without_result":pending,"denied":denied,"succeeded":succeeded,"error":error}))).collect();
    Ok(
        json!({"v":1,"scope":"journal","state":v.state,"failure":v.failure,"partial_tail":v.partial_tail,
        "usage":usage(&ledger,budget)?,"context":{"basis":"local_counter_not_provider_usage","measurements":context,
        "peak_after_tokens":max,"distinct_omitted_or_summarized_sources":max.map(|_| sources.len()),"last_compaction_snapshot":last_compaction,"duplicate_read_count":last_compaction.map(|c|c.duplicate_reads)},
        "local_tool_outcomes":tool_counts,"tool_external_cost_nusd":null,"retry_reasons":retries,
        "notes":["Cache basis points are measured over reported cache fields only; mock is synthetic.","Local context removals are per-view estimates, not cumulative billed savings. Older journal source IDs do not classify duplicates separately; new compaction counts are snapshots, never summed.","MCP and plugin event counts do not reveal external tool charges or their private token usage."]}),
    )
}

pub fn team(run: &crate::team::Run) -> Result<Value> {
    let v = view::team(run)?;
    let rows:Vec<_> = v.tasks.iter().filter_map(|t|t.context.map(|c|json!({"task":t.id,"counter":c.counter,"counts":context_row(c.before,None,&c.after),"prepare_us":c.prepare_us}))).collect();
    let failures: Vec<_> = v
        .tasks
        .iter()
        .filter(|t| t.state.unsuccessful())
        .map(|t| json!({"task":t.id,"state":t.state}))
        .collect();
    let peak = v
        .tasks
        .iter()
        .filter_map(|t| t.context.map(|c| c.after.used))
        .max();
    Ok(
        json!({"v":1,"scope":"team_checkpoint","state":v.state,"usage":usage(&run.ledger,&run.spec.budget)?,
        "context":{"basis":"last_local_measurement_per_task","measurements":rows,"peak_of_retained_measurements_tokens":peak,"duplicate_read_count":null},
        "unsuccessful_tasks":failures,"local_tool_outcomes":null,"tool_external_cost_nusd":null,
        "notes":["Only retained checkpoints are measured; this is not the full context trace.","Cache and cost derive from recorded usage and local rates, not external provider invoices."]}),
    )
}
