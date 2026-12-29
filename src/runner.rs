use crate::{
    preflight::Preflight,
    protocol::{Data, Event, Failure, Outcome, Plan, Usage, VERSION},
    stream::Reply,
    tools::{Grants, tool_name},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub trait Provider {
    fn settle(&mut self, _usage: Option<Usage>, _needs_followup: bool) -> Result<(), Failure> {
        Ok(())
    }

    fn transport_started(&self) -> bool {
        false
    }
    fn is_http(&self) -> bool {
        false
    }
    fn cancelled(&self) -> bool {
        false
    }
    fn retry_delay(&self, _retries: u32) -> Option<Duration> {
        None
    }

    fn complete(
        &mut self,
        request: &Value,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Reply, Failure>;
}

pub struct Journal<W> {
    run: String,
    seq: u64,
    start: Instant,
    writer: W,
    pub(crate) last_usage: Option<Usage>,
}

impl Journal<File> {
    pub fn local() -> Result<(Self, String), Failure> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Failure::Io)?
            .as_nanos();
        let run = format!("{}-{stamp}", std::process::id());
        let path = format!(".agent-{run}.jsonl");
        let writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|_| Failure::Io)?;
        Ok((Self::new(run, writer), path))
    }
}

impl<W: Write> Journal<W> {
    pub fn usage(&self) -> Option<Usage> {
        self.last_usage
    }

    pub fn new(run: String, writer: W) -> Self {
        Self {
            run,
            writer,
            last_usage: None,
            seq: 0,
            start: Instant::now(),
        }
    }
    fn record(&mut self, data: Data) -> Result<(), Failure> {
        if let Data::Usage { tokens, .. } = &data {
            self.last_usage = *tokens;
        }
        self.seq += 1;
        let event = Event {
            v: VERSION,
            run: self.run.clone(),
            seq: self.seq,
            elapsed_ms: self.start.elapsed().as_millis() as u64,
            data,
        };
        let mut line = serde_json::to_vec(&event).map_err(|_| Failure::Io)?;
        line.push(b'\n');
        self.writer
            .write_all(&line)
            .and_then(|_| self.writer.flush())
            .map_err(|_| Failure::Io)
    }
}

#[derive(Debug, Default)]
pub struct Totals {
    pub turns: u32,
    pub known_input: u128,
    pub known_output: u128,
    pub unknown_turns: u32,
}

impl Totals {
    fn add(&mut self, usage: Option<Usage>) {
        self.turns += 1;
        if let Some(u) = usage {
            self.known_input += u128::from(u.input);
            self.known_output += u128::from(u.output);
        } else {
            self.unknown_turns += 1;
        }
    }
}

fn schema(name: &str, keys: &[&str]) -> Value {
    let props: serde_json::Map<String, Value> = keys
        .iter()
        .map(|&k| (k.into(), json!({"type":"string"})))
        .collect();
    json!({"type":"function","function":{"name":name,
        "parameters":{"type":"object","properties":props,"required":keys,"additionalProperties":false}}})
}

fn request(plan: &Plan, grants: &Grants) -> Value {
    let agent = &plan.agents[0];
    let mut req = json!({"model":agent.model,"stream":true,"stream_options":{"include_usage":true},
        "messages":[{"role":"system","content":agent.role},{"role":"user","content":plan.tasks[0].goal}]});
    let mut tools = Vec::new();
    if !grants.read.is_empty() {
        tools.push(schema("read", &["path"]));
    }
    if !grants.recall.is_empty() {
        tools.push(schema("recall", &["source"]));
    }
    if !grants.create.is_empty() {
        tools.push(schema("create", &["path", "content"]));
    }
    if !grants.commands.is_empty() {
        tools.push(schema("command", &["program"]));
    }
    #[cfg(feature = "plugins")]
    for (name, binding) in &grants.plugins {
        if let Some(desc) = binding.description() {
            let mut entry = schema(name, &["text"]);
            entry["function"]["description"] = json!(desc);
            tools.push(entry);
        }
    }
    if !tools.is_empty() {
        req["tools"] = json!(tools);
    }
    req
}

pub struct Session<'a> {
    pub plan: &'a Plan,
    pub grants: &'a Grants,
    pub max_turns: u32,
    pub timeout: Duration,
}

impl Session<'_> {
    pub fn run<W: Write>(
        &self,
        provider: &mut dyn Provider,
        log: &mut Journal<W>,
        emit: impl FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Totals, Failure> {
        self.run_with_context(provider, log, None, emit)
    }

    pub fn run_with_context<W: Write>(
        &self,
        provider: &mut dyn Provider,
        log: &mut Journal<W>,
        engine: Option<&mut Preflight>,
        mut emit: impl FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Totals, Failure> {
        log.record(if provider.is_http() {
            Data::HttpStarted
        } else {
            Data::Started
        })?;
        let result = self.drive(provider, log, engine, &mut emit);
        log.record(match &result {
            Ok(_) => Data::Completed,
            Err(code) => Data::Failed { code: *code },
        })?;
        result
    }

    fn drive<W: Write>(
        &self,
        provider: &mut dyn Provider,
        log: &mut Journal<W>,
        mut engine: Option<&mut Preflight>,
        emit: &mut dyn FnMut(&str) -> Result<(), Failure>,
    ) -> Result<Totals, Failure> {
        if self.plan.validate().is_err()
            || self.plan.agents.len() != 1
            || self.plan.tasks.len() != 1
            || self.plan.max_parallel != 1
            || !self.grants.valid()
            || !(1..=32).contains(&self.max_turns)
        {
            return Err(Failure::InvalidPlan);
        }
        #[cfg(feature = "plugins")]
        if self.grants.plugins.len() > 8
            || self.grants.plugins.iter().any(|(name, b)| {
                provider.is_http() || b.agent != self.plan.agents[0].id || b.name() != *name
            })
        {
            return Err(Failure::Permission);
        }
        let deadline = Instant::now()
            .checked_add(self.timeout)
            .ok_or(Failure::Limit)?;
        let check = || {
            if Instant::now() >= deadline {
                Err(Failure::Timeout)
            } else {
                Ok(())
            }
        };
        let active = |p: &dyn Provider| {
            check()?;
            if p.cancelled() {
                Err(Failure::Cancelled)
            } else {
                Ok(())
            }
        };
        active(provider)?;
        let mut req = request(self.plan, self.grants);
        let mut mcp = None;
        if !self.grants.mcp.is_empty() {
            let mut host = crate::mcp_wire::Host::default();
            host.registry.enable().map_err(|_| Failure::Tool)?;
            let tools: Vec<_> = self.grants.mcp.iter().cloned().collect();
            for name in &tools {
                host.registry
                    .decide(Some("session"), name, true)
                    .map_err(|_| Failure::Permission)?;
            }
            let extra = host.inject("session", &tools).map_err(|_| Failure::Tool)?;
            if req.get("tools").is_none() {
                req["tools"] = json!([]);
            }
            req["tools"]
                .as_array_mut()
                .ok_or(Failure::InvalidPlan)?
                .extend(extra);
            mcp = Some(host);
        }
        let mut totals = Totals::default();
        let mut ids = HashSet::new();
        for turn in 1..=self.max_turns {
            active(provider)?;
            log.record(Data::Turn { turn })?;
            let mut first = true;
            let prepared = engine
                .as_deref_mut()
                .map(|ctx| ctx.prepare(&req, turn, |event| log.record(event)))
                .transpose()?;
            let mut retries = 0;
            let reply = loop {
                active(provider)?;
                let result = provider.complete(prepared.as_ref().unwrap_or(&req), &mut |part| {
                    check()?;
                    if first {
                        log.record(Data::FirstText { turn })?;
                        first = false;
                    }
                    emit(part)
                });
                let code = match result {
                    Ok(reply) => break reply,
                    Err(code @ (Failure::RateLimited | Failure::Server))
                        if first && retries < 2 && provider.is_http() =>
                    {
                        code
                    }
                    Err(code) => return Err(code),
                };
                let delay = provider.retry_delay(retries).ok_or(code)?;
                let next = Instant::now()
                    .checked_add(delay)
                    .filter(|n| *n < deadline)
                    .ok_or(code)?;
                while Instant::now() < next {
                    active(provider)?;
                    std::thread::sleep(
                        next.saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(25)),
                    );
                }
                active(provider)?;
                retries += 1;
                log.record(Data::Retry { turn, code })?;
            };
            log.record(Data::Usage {
                turn,
                tokens: reply.usage,
            })?;
            totals.add(reply.usage);
            provider.settle(reply.usage, !reply.calls.is_empty())?;
            active(provider)?;
            if reply.calls.is_empty() {
                return Ok(totals);
            }
            // Reserve the follow-up turn and validate the whole batch before any side effect.
            if turn == self.max_turns {
                return Err(Failure::Limit);
            }
            let mut approved = Vec::new();
            let mut functions = Vec::new();
            for (index, c) in reply.calls.iter().enumerate() {
                if !ids.insert(c.id.clone()) {
                    return Err(Failure::Stream);
                }
                let tool = tool_name(&c.name);
                let Some(action) = self.grants.authorize_with(c, engine.as_deref()) else {
                    log.record(Data::Tool {
                        turn,
                        index,
                        tool,
                        outcome: Outcome::Denied,
                    })?;
                    return Err(Failure::Permission);
                };
                approved.push((tool, action, &c.id));
                functions.push(json!({"id":c.id,"type":"function","function":{"name":c.name,"arguments":c.arguments}}));
            }
            let messages = req["messages"].as_array_mut().ok_or(Failure::InvalidPlan)?;
            messages.push(json!({"role":"assistant","content":reply.text,"tool_calls":functions}));
            for (index, (tool, action, id)) in approved.into_iter().enumerate() {
                let event = |outcome| Data::Tool {
                    turn,
                    index,
                    tool,
                    outcome,
                };
                active(provider)?;
                log.record(event(Outcome::Approved))?;
                let result = action.execute_with(deadline, mcp.as_mut());
                log.record(event(if result.is_ok() {
                    Outcome::Succeeded
                } else {
                    Outcome::Error
                }))?;
                let content = result?;
                messages.push(json!({"role":"tool","tool_call_id":id,"content":content}));
            }
        }
        Err(Failure::Limit)
    }
}
