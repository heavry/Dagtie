//! Per-turn request preparation. Full source stays in memory by default.
use crate::{
    archive::Snapshot,
    context::{Pressure, Report, Tokenizer},
    history::{History, LocalCounter},
    protocol::{Data, Failure, Usage},
    runner::Provider,
    stream::Reply,
    summary::{Config, MockSummary, State},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Default)]
struct MeteredSummary(Vec<Option<Usage>>);
impl Provider for MeteredSummary {
    fn complete(
        &mut self,
        req: &Value,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Reply, Failure> {
        let result = MockSummary.complete(req, emit);
        self.0
            .push(result.as_ref().ok().and_then(|reply| reply.usage));
        result
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Measurement {
    pub counter: Tokenizer,
    #[serde(default)]
    pub prepare_us: u64,
    pub before: u64,
    pub after: Report,
}

pub struct Preflight {
    config: Config,
    state: State,
    pub(crate) prior: History,
    pub(crate) last: Option<Measurement>,
    archive: Option<String>,
    generation: u64,
}

impl Preflight {
    pub fn new(config: Config, archive: Option<String>) -> Result<Self, &'static str> {
        config.check_counters()?;
        if let Some(name) = &archive {
            Snapshot::next(name, 0)?;
        }
        Ok(Self {
            config,
            state: State::default(),
            prior: History::default(),
            last: None,
            archive,
            generation: 0,
        })
    }

    pub(crate) fn into_source(self) -> History {
        self.state.history
    }

    pub(crate) fn recall_read(&self, source: usize) -> Option<&str> {
        self.state.view.changes.get(&source)?;
        let group = self.state.history.recall(source).ok()?;
        if group.protected()
            || group.messages.len() != 2
            || group.messages[0]["tool_calls"][0]["function"]["name"] != "read"
        {
            return None;
        }
        group.messages[1]["content"].as_str()
    }

    pub fn prepare(
        &mut self,
        raw: &Value,
        turn: u32,
        mut record: impl FnMut(Data) -> Result<(), Failure>,
    ) -> Result<Value, Failure> {
        if raw["model"] != self.config.profile.model {
            return Err(Failure::InvalidPlan);
        }
        let mut input = History::from_messages(raw["messages"].as_array().ok_or(Failure::Context)?)
            .map_err(|_| Failure::Context)?;
        if !self.prior.groups.is_empty() {
            if input.groups.len() < 2 {
                return Err(Failure::Context);
            }
            input.groups.splice(2..2, self.prior.groups.iter().cloned());
        }
        if !input.groups.starts_with(&self.state.history.groups) {
            return Err(Failure::Context);
        }
        self.state.history = input;
        let tools = raw.get("tools");
        let mut provider = MeteredSummary::default();
        let start = std::time::Instant::now();
        let result = self
            .state
            .prepare(&self.config, tools, &LocalCounter, false, &mut provider);
        let prepare_us = start.elapsed().as_micros() as u64;
        if result.is_err() && !provider.0.is_empty() {
            record(Data::SummaryFailed {
                turn,
                attempts: provider.0,
            })?;
        }
        if let Some(name) = &self.archive {
            let generation = Snapshot::next(name, self.generation).map_err(|_| Failure::Io)?;
            Snapshot {
                v: 1,
                name: name.clone(),
                generation,
                restored_from: None,
                config: self.config.clone(),
                state: self.state.clone(),
                tools: tools.cloned(),
                audit: result.clone().ok(),
            }
            .publish()
            .map_err(|_| Failure::Io)?;
            self.generation = generation;
        }
        let audit = result.map_err(|_| Failure::Context)?;
        self.last = Some(Measurement {
            counter: self.config.profile.tokenizer,
            prepare_us,
            before: audit.before.used,
            after: audit.after,
        });
        let over = audit.after.pressure == Pressure::Over;
        record(Data::Context {
            counter: self.config.profile.tokenizer,
            turn,
            audit: Box::new(audit),
            sources: self.state.view.changes.keys().copied().collect(),
            generation: self.archive.as_ref().map(|_| self.generation),
        })?;
        if over {
            return Err(Failure::Limit);
        }
        let messages = self
            .state
            .render(&self.config, tools, &LocalCounter)
            .map_err(|_| Failure::Context)?
            .0;
        let mut req = raw.clone();
        req["messages"] = Value::Array(messages);
        req["max_completion_tokens"] = json!(self.config.profile.output);
        Ok(req)
    }
}
