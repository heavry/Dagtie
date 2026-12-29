//! Integer estimates from supplied rates and recorded usage. One unit is one nano-USD.
use crate::{
    protocol::{Data, Event, Usage},
    workspace::Result,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rate {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Budget {
    pub rates: BTreeMap<String, Rate>,
    pub project_nusd: Option<u64>,
    pub model_nusd: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Worker,
    Summary,
    Scan,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Charge {
    NotSent,
    Reserved,
    Success,
    Failed,
    Interrupted,
    Cancelled,
    Timeout,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub task: String,
    pub agent: String,
    pub model: String,
    pub attempt: u32,
    pub kind: Kind,
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_nusd: Option<u64>,
    pub charge: Charge,
    pub work_us: u64,
}

impl Entry {
    pub fn price(&self, budget: &Budget) -> Result<Option<u64>> {
        budget.price(&self.model, self.usage)
    }
}

impl Budget {
    pub fn ceiling(&self, p: &crate::context::Profile) -> Result<Option<u64>> {
        let Some(rate) = self.rates.get(&p.model) else {
            return Ok(None);
        };
        let input = p.service_input_limit()?;
        input
            .checked_mul(rate.input.max(rate.cached))
            .and_then(|n| n.checked_add(p.output.checked_mul(rate.output)?))
            .map(Some)
            .ok_or("fee overflow")
    }
    pub fn price(&self, model: &str, usage: Option<Usage>) -> Result<Option<u64>> {
        let Some(u) = usage else { return Ok(None) };
        if u.cached.is_some_and(|n| n > u.input) || u.reasoning.is_some_and(|n| n > u.output) {
            return Err("invalid usage");
        }
        let Some(rate) = self.rates.get(model) else {
            return Ok(None);
        };
        if u.cached.is_none() && rate.cached != rate.input && u.input > 0 {
            return Ok(None);
        }
        let cache = u.cached.unwrap_or(0);
        let amount = [
            (u.input - cache, rate.input),
            (cache, rate.cached),
            (u.output, rate.output),
        ]
        .into_iter()
        .try_fold(0u64, |sum, (n, p)| sum.checked_add(n.checked_mul(p)?))
        .ok_or("fee overflow")?;
        Ok(Some(amount))
    }
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Totals {
    pub calls: u64,
    pub retries: u64,
    pub failures: u64,
    pub reserved: u64,
    pub reserved_nusd: u64,
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub reasoning: u64,
    pub unknown_usage: u64,
    pub unknown_cache: u64,
    pub unknown_reasoning: u64,
    pub unknown_cost: u64,
    pub known_nusd: u64,
    pub cost_nusd: Option<u64>,
    pub work_us: u64,
}
fn add(n: &mut u64, value: u64) -> Result<()> {
    *n = n.checked_add(value).ok_or("usage overflow")?;
    Ok(())
}
impl Totals {
    fn include(&mut self, e: &Entry, price: Option<u64>, source: UsageSource) -> Result<()> {
        if source == UsageSource::Http && e.charge == Charge::Reserved {
            self.reserved += 1;
            if let Some(amount) = e.reserved_nusd {
                add(&mut self.reserved_nusd, amount)?;
            } else {
                self.unknown_cost += 1;
                self.cost_nusd = None;
            }
            return Ok(());
        }
        if e.charge == Charge::NotSent {
            self.failures += 1;
            add(&mut self.work_us, e.work_us)?;
            self.cost_nusd = (self.unknown_cost == 0).then_some(self.known_nusd);
            return Ok(());
        }
        self.retries += u64::from(e.attempt > 1);
        self.reserved += u64::from(e.charge == Charge::Reserved);
        self.failures += u64::from(!matches!(e.charge, Charge::Success | Charge::Reserved));
        add(&mut self.work_us, e.work_us)?;
        self.record_usage(e.usage, price)
    }
    pub fn record_usage(&mut self, usage: Option<Usage>, price: Option<u64>) -> Result<()> {
        add(&mut self.calls, 1)?;
        if let Some(u) = usage {
            add(&mut self.input, u.input)?;
            add(&mut self.output, u.output)?;
            add(&mut self.cached, u.cached.unwrap_or(0))?;
            add(&mut self.reasoning, u.reasoning.unwrap_or(0))?;
            self.unknown_reasoning += u64::from(u.reasoning.is_none());
            self.unknown_cache += u64::from(u.cached.is_none());
        } else {
            self.unknown_usage += 1;
        }
        if let Some(p) = price {
            add(&mut self.known_nusd, p)?;
        } else {
            self.unknown_cost += 1;
        }
        self.cost_nusd = (self.unknown_cost == 0).then_some(self.known_nusd);
        Ok(())
    }
    fn permits(&self, cap: u64) -> bool {
        self.unknown_cost == 0
            && self
                .known_nusd
                .checked_add(self.reserved_nusd)
                .is_some_and(|n| n <= cap)
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    #[default]
    Mock,
    Http,
}

#[derive(Default, Debug, Serialize)]
pub struct Report {
    pub source: UsageSource,
    pub project: Totals,
    pub models: BTreeMap<String, Totals>,
    pub agents: BTreeMap<String, Totals>,
    pub tasks: BTreeMap<String, Totals>,
    pub summaries: Totals,
    pub wall_us: u64,
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    pub source: UsageSource,
    pub entries: Vec<Entry>,
    pub wall_us: u64,
}
impl Ledger {
    pub fn report(&self, budget: &Budget) -> Result<Report> {
        let mut report = Report {
            source: self.source,
            wall_us: self.wall_us,
            ..Report::default()
        };
        for e in &self.entries {
            let price = e.price(budget)?;
            report.project.include(e, price, self.source)?;
            report
                .agents
                .entry(e.agent.clone())
                .or_default()
                .include(e, price, self.source)?;
            report
                .models
                .entry(e.model.clone())
                .or_default()
                .include(e, price, self.source)?;
            report
                .tasks
                .entry(e.task.clone())
                .or_default()
                .include(e, price, self.source)?;
            if e.kind == Kind::Summary {
                report.summaries.include(e, price, self.source)?;
            }
        }
        Ok(report)
    }

    /// Reserve before dispatch, including every outstanding sibling reservation.
    pub fn reserve(&mut self, budget: &Budget, entry: Entry) -> Result<Option<usize>> {
        if entry.charge != Charge::Reserved {
            return Err("expected reservation");
        }
        let index = self.entries.len();
        self.entries.push(entry);
        let check = self.report(budget).map(|report| {
            budget
                .project_nusd
                .is_none_or(|cap| report.project.permits(cap))
                && budget
                    .model_nusd
                    .iter()
                    .all(|(m, cap)| report.models.get(m).is_none_or(|t| t.permits(*cap)))
        });
        if !matches!(check, Ok(true)) {
            self.entries.pop();
        }
        check.map(|ok| ok.then_some(index))
    }
    pub fn settle(&mut self, index: usize, charge: Charge, work_us: u64) -> Result<()> {
        let entry = self.entries.get_mut(index).ok_or("missing reservation")?;
        if entry.charge != Charge::Reserved || charge == Charge::Reserved {
            return Err("already settled");
        }
        entry.charge = charge;
        entry.reserved_nusd = None;
        entry.work_us = work_us;
        Ok(())
    }

    pub fn from_events(
        events: impl IntoIterator<Item = Event>,
        model: &str,
        summary_model: &str,
    ) -> Result<Self> {
        let mut ledger = Self::default();
        let mut run = None;
        let mut seq = 0;
        let mut current = None;
        let mut terminal = false;
        let mut start_ms = 0;
        let mut blocked = false;
        for e in events {
            if run.is_none() {
                ledger.source = match e.data {
                    Data::Started => UsageSource::Mock,
                    Data::HttpStarted => UsageSource::Http,
                    _ => return Err("missing start"),
                };
            } else if matches!(e.data, Data::Started | Data::HttpStarted) {
                return Err("duplicate start");
            }
            if terminal
                || e.v != 1
                || e.seq != seq + 1
                || run.get_or_insert(e.run.clone()) != &e.run
                || e.elapsed_ms < ledger.wall_us / 1000
            {
                return Err("invalid journal order");
            }
            seq = e.seq;
            ledger.wall_us = e.elapsed_ms.checked_mul(1000).ok_or("clock overflow")?;
            let entry = |kind, model: &str, attempt, usage, charge| Entry {
                task: e.run.clone(),
                agent: "session".into(),
                model: model.into(),
                attempt,
                kind,
                usage,
                reserved_nusd: None,
                charge,
                work_us: 0,
            };
            match e.data {
                Data::Turn { .. } => {
                    if current.is_some() {
                        return Err("unclosed turn");
                    }
                    blocked = false;
                    start_ms = e.elapsed_ms;
                    current = Some(ledger.entries.len());
                    ledger
                        .entries
                        .push(entry(Kind::Worker, model, 1, None, Charge::Interrupted));
                }
                Data::Retry { code, .. } => {
                    let index = current.ok_or("retry without turn")?;
                    let previous = &mut ledger.entries[index];
                    if ledger.source != UsageSource::Http
                        || previous.attempt >= 3
                        || !matches!(
                            code,
                            crate::protocol::Failure::RateLimited
                                | crate::protocol::Failure::Server
                        )
                    {
                        return Err("unexpected retry");
                    }
                    previous.charge = Charge::Failed;
                    previous.work_us = (e.elapsed_ms - start_ms) * 1000;
                    let attempt = previous.attempt + 1;
                    start_ms = e.elapsed_ms;
                    current = Some(ledger.entries.len());
                    ledger.entries.push(entry(
                        Kind::Worker,
                        model,
                        attempt,
                        None,
                        Charge::Interrupted,
                    ));
                }
                Data::Usage { tokens, .. } => {
                    let event = &mut ledger.entries[current.take().ok_or("usage without turn")?];
                    event.usage = tokens;
                    event.charge = Charge::Success;
                    event.work_us = (e.elapsed_ms - start_ms) * 1000;
                }
                Data::SummaryFailed { attempts, .. } => {
                    for (i, usage) in attempts.into_iter().enumerate() {
                        ledger.entries.push(entry(
                            Kind::Summary,
                            summary_model,
                            i as u32 + 1,
                            usage,
                            Charge::Failed,
                        ));
                    }
                    blocked = true;
                }
                Data::Context { audit, .. } => {
                    blocked = audit.after.pressure == crate::context::Pressure::Over;
                    for i in 1..=audit.summary_attempts {
                        let last = i == audit.summary_attempts;
                        ledger.entries.push(entry(
                            Kind::Summary,
                            summary_model,
                            u32::from(i),
                            if last { audit.summary_usage } else { None },
                            if last {
                                Charge::Success
                            } else {
                                Charge::Failed
                            },
                        ));
                    }
                }
                Data::Failed { code } => {
                    if let Some(index) = current.take() {
                        // Budget failures after dispatch already have a Usage event.
                        if blocked
                            || code == crate::protocol::Failure::Context
                            || (ledger.source == UsageSource::Http
                                && code == crate::protocol::Failure::Budget)
                        {
                            ledger.entries.remove(index);
                        } else {
                            ledger.entries[index].charge = Charge::Failed;
                            ledger.entries[index].work_us = (e.elapsed_ms - start_ms) * 1000;
                        }
                    }
                    terminal = true;
                }
                Data::Completed => {
                    if current.is_some() {
                        return Err("unfinished turn");
                    }
                    terminal = true;
                }
                _ => {}
            }
        }
        if seq == 0 {
            return Err("empty journal");
        }
        Ok(ledger)
    }
}
