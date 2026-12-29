//! ACP sessions are external agents, not billable HTTP model invocations.
mod wire;

use crate::{
    protocol::Task,
    scheduler::{Graph, Status},
    workspace::valid_name,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use wire::Wire;

type Result<T> = std::result::Result<T, Error>;
const MAX_TEXT: usize = 64 * 1024;
const MAX_TASKS: usize = 32;
const MAX_PARALLEL: usize = 4;
const PROMPT_ID: u32 = 10;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    Config,
    Launch,
    Transport,
    Protocol,
    Limit,
    AuthRequired,
    Remote,
    Timeout,
    Cancelled,
    Unsupported,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    binary: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    inherit_env: Vec<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    thought_level: Option<String>,
    timeout_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    agents: BTreeMap<String, AgentConfig>,
}

fn cwd(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(Error::Config);
    }
    let p = path.canonicalize().map_err(|_| Error::Config)?;
    if !p.is_dir() || p.parent().is_none() || p.to_str().is_none() {
        return Err(Error::Config);
    }
    Ok(p)
}

pub struct PreparedRegistry {
    agents: BTreeMap<String, AgentConfig>,
}

impl Registry {
    pub fn prepare(mut self) -> Result<PreparedRegistry> {
        if self.agents.is_empty() || self.agents.len() > MAX_TASKS {
            return Err(Error::Config);
        }
        for (id, agent) in &mut self.agents {
            if !valid_name(id)
                || !agent.binary.is_absolute()
                || agent.args.len() > 32
                || agent.args.iter().any(|a| {
                    a.len() > 4096
                        || a.contains('\0')
                        || a.starts_with("--dangerously-skip-permissions")
                        || a == "--yolo"
                })
                || [&agent.model, &agent.thought_level]
                    .into_iter()
                    .flatten()
                    .any(|s| {
                        s.trim().is_empty() || s.len() > 256 || s.chars().any(char::is_control)
                    })
                || !(100..=600_000).contains(&agent.timeout_ms)
                || agent.inherit_env.len() > 12
                || agent.inherit_env.iter().any(|n| {
                    !matches!(
                        n.as_str(),
                        "HOME"
                            | "PATH"
                            | "LANG"
                            | "LC_ALL"
                            | "LC_CTYPE"
                            | "TERM"
                            | "TMPDIR"
                            | "XDG_CONFIG_HOME"
                            | "XDG_CACHE_HOME"
                            | "XDG_DATA_HOME"
                    )
                })
            {
                return Err(Error::Config);
            }
            agent.binary = agent.binary.canonicalize().map_err(|_| Error::Config)?;
            let m = fs::metadata(&agent.binary).map_err(|_| Error::Config)?;
            if !m.is_file() || m.permissions().mode() & 0o111 == 0 {
                return Err(Error::Config);
            }
        }
        Ok(PreparedRegistry {
            agents: self.agents,
        })
    }
}

impl PreparedRegistry {
    pub fn contains(&self, id: &str) -> bool {
        self.agents.contains_key(id)
    }

    pub fn run(
        &self,
        id: &str,
        workdir: &Path,
        prompt: &str,
        cancel: &AtomicBool,
    ) -> Result<Report> {
        self.run_with_limit(id, workdir, prompt, cancel, None)
    }

    pub fn run_with_limit(
        &self,
        id: &str,
        workdir: &Path,
        prompt: &str,
        cancel: &AtomicBool,
        limit_ms: Option<u64>,
    ) -> Result<Report> {
        let agent = self.agents.get(id).ok_or(Error::Config)?;
        let workdir = cwd(workdir)?;
        validate_prompt(prompt)?;
        if limit_ms.is_some_and(|n| !(100..=600000).contains(&n)) {
            return Err(Error::Config);
        }
        Ok(agent.run(&workdir, prompt, cancel, limit_ms))
    }
}

fn validate_prompt(prompt: &str) -> Result<()> {
    if prompt.trim().is_empty() || prompt.len() > MAX_TEXT {
        Err(Error::Config)
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize)]
struct SessionUsage {
    used: u64,
    size: u64,
    cost: Option<Cost>,
}

#[derive(Clone, Debug, Serialize)]
struct Cost {
    amount: f64,
    currency: String,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "snake_case")]
enum UsageSource {
    #[default]
    AcpExternal,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    source: UsageSource,
    pub status: Status,
    error: Option<Error>,
    stop_reason: Option<String>,
    configured_model: Option<String>,
    configured_thought_level: Option<String>,
    text: String,
    updates: usize,
    tools_reported: usize,
    permissions_denied: usize,
    session_usage: Option<SessionUsage>,
    first_text_ms: Option<u64>,
    elapsed_ms: u64,
    forced_close: bool,
}

impl Report {
    pub fn take_text(&mut self) -> String {
        std::mem::take(&mut self.text)
    }

    fn failed(error: Error) -> Self {
        Self {
            status: if error == Error::Cancelled {
                Status::Cancelled
            } else {
                Status::Failed
            },
            error: Some(error),
            ..Self::default()
        }
    }
}

struct Session<'a> {
    wire: &'a Wire,
    id: Option<String>,
    deadline: Instant,
    cancel: &'a AtomicBool,
    report: &'a mut Report,
    prompt_started: Option<Instant>,
}

fn config_option<'a>(options: &'a Value, name: &str) -> Result<&'a Value> {
    let mut matches = options
        .as_array()
        .ok_or(Error::Unsupported)?
        .iter()
        .filter(|o| o["id"] == name);
    let entry = matches.next().ok_or(Error::Unsupported)?;
    if matches.next().is_some() {
        return Err(Error::Protocol);
    }
    Ok(entry)
}

impl Session<'_> {
    fn validate_session(&self, params: &Value) -> Result<()> {
        if params["sessionId"].as_str() != self.id.as_deref() || self.id.is_none() {
            return Err(Error::Protocol);
        }
        Ok(())
    }

    fn update(&mut self, params: &Value) -> Result<()> {
        let update = &params["update"];
        if self.id.is_none() {
            // session/new may publish configuration metadata before returning its id.
            return if self.prompt_started.is_none()
                && matches!(
                    update["sessionUpdate"].as_str(),
                    Some(
                        "available_commands_update"
                            | "current_mode_update"
                            | "config_option_update"
                            | "session_info_update"
                    )
                ) {
                Ok(())
            } else {
                Err(Error::Protocol)
            };
        }
        self.validate_session(params)?;
        self.report.updates += 1;
        if self.report.updates > 16_384 {
            return Err(Error::Limit);
        }
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let started = self.prompt_started.ok_or(Error::Protocol)?;
                let content = &update["content"];
                if content["type"] != "text" {
                    return Err(Error::Unsupported);
                }
                let text = content["text"].as_str().ok_or(Error::Protocol)?;
                if self.report.text.len() + text.len() > MAX_TEXT {
                    return Err(Error::Limit);
                }
                if !text.is_empty() && self.report.first_text_ms.is_none() {
                    self.report.first_text_ms = Some(started.elapsed().as_millis() as u64);
                }
                self.report.text.push_str(text);
            }
            Some("tool_call" | "tool_call_update") => {
                self.report.tools_reported += 1;
            }
            Some("usage_update") => {
                let used = update["used"].as_u64().ok_or(Error::Protocol)?;
                let size = update["size"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or(Error::Protocol)?;
                let cost = if update["cost"].is_null() {
                    None
                } else {
                    let c = &update["cost"];
                    let amount = c["amount"]
                        .as_f64()
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .ok_or(Error::Protocol)?;
                    let currency = c["currency"]
                        .as_str()
                        .filter(|s| {
                            !s.is_empty()
                                && s.len() <= 24
                                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        })
                        .ok_or(Error::Protocol)?;
                    Some(Cost {
                        amount,
                        currency: currency.to_owned(),
                    })
                };
                self.report.session_usage = Some(SessionUsage { used, size, cost });
            }
            Some(_) => (), // Opaque updates cannot execute client tools.
            None => return Err(Error::Protocol),
        }
        Ok(())
    }

    fn reply_permission(&mut self, msg: &Value, cancelled: bool, deadline: Instant) -> Result<()> {
        self.validate_session(&msg["params"])?;
        let outcome = if cancelled {
            json!({"outcome":"cancelled"})
        } else {
            let reject = msg["params"]["options"].as_array().and_then(|options| {
                let mut ids = HashSet::new();
                if options.is_empty()
                    || options.len() > 32
                    || !options.iter().all(|option| {
                        option["optionId"]
                            .as_str()
                            .is_some_and(|id| !id.is_empty() && id.len() <= 256 && ids.insert(id))
                            && matches!(
                                option["kind"].as_str(),
                                Some(
                                    "allow_once" | "allow_always" | "reject_once" | "reject_always"
                                )
                            )
                    })
                {
                    return None;
                }
                options
                    .iter()
                    .find(|x| x["kind"] == "reject_once")
                    .and_then(|x| x["optionId"].as_str())
            });
            let Some(reject) = reject else {
                self.wire.send(
                    &json!({"jsonrpc":"2.0","id":msg["id"],"result":{"outcome":{"outcome":"cancelled"}}}),
                    deadline, None,
                )?;
                return Err(Error::Unsupported);
            };
            self.report.permissions_denied += 1;
            json!({"outcome":"selected","optionId":reject})
        };
        self.wire.send(
            &json!({"jsonrpc":"2.0","id":msg["id"],"result":{"outcome":outcome}}),
            deadline,
            None,
        )
    }

    fn rpc(&mut self, id: u32, method: &str, params: Value) -> Result<Value> {
        self.wire
            .request(id, method, params, self.deadline, Some(self.cancel))?;
        loop {
            let mut msg = self.wire.recv(self.deadline, Some(self.cancel))?;
            if !msg.is_object() || msg["jsonrpc"] != "2.0" {
                return Err(Error::Protocol);
            }
            if let Some(method) = msg["method"].as_str() {
                if msg.get("id").is_some() {
                    if !(msg["id"].is_i64() || msg["id"].as_str().is_some_and(|s| s.len() <= 256)) {
                        return Err(Error::Protocol);
                    }
                    if method == "session/request_permission" && self.prompt_started.is_some() {
                        let cancelled = self.cancel.load(Ordering::Relaxed);
                        self.reply_permission(&msg, cancelled, self.deadline)?;
                        if cancelled {
                            return Err(Error::Cancelled);
                        }
                    } else {
                        self.wire.send(
                            &json!({"jsonrpc":"2.0","id":msg["id"],"error":{"code":-32601,"message":"Client method unavailable"}}),
                            self.deadline,
                            Some(self.cancel),
                        )?;
                        return Err(Error::Unsupported);
                    }
                } else if method == "session/update" {
                    self.update(&msg["params"])?;
                }
                continue;
            }
            if msg["id"] != id {
                return Err(Error::Protocol);
            }
            if let Some(error) = msg.get("error") {
                return Err(if error["code"] == -32000 {
                    Error::AuthRequired
                } else {
                    Error::Remote
                });
            }
            if !msg["result"].is_object() {
                return Err(Error::Protocol);
            }
            return Ok(msg["result"].take());
        }
    }

    fn select(&mut self, id: u32, options: Value, name: &str, value: &str) -> Result<Value> {
        let opt = config_option(&options, name)?;
        if opt["type"] != "select"
            || !opt["options"].as_array().is_some_and(|choices| {
                choices.iter().any(|c| {
                    c["value"] == value
                        || c["options"]
                            .as_array()
                            .is_some_and(|group| group.iter().any(|x| x["value"] == value))
                })
            })
        {
            return Err(Error::Unsupported);
        }
        if opt["currentValue"] == value {
            return Ok(options);
        }
        let result = self.rpc(
            id,
            "session/set_config_option",
            json!({
                "sessionId":self.id,"configId":name,"value":value
            }),
        )?;
        let configured = result["configOptions"].clone();
        if config_option(&configured, name)?["currentValue"] != value {
            return Err(Error::Protocol);
        }
        Ok(configured)
    }

    fn turn(&mut self, cwd: &Path, prompt: &str, config: &AgentConfig) -> Result<()> {
        let init = self.rpc(
            0,
            "initialize",
            json!({
                "protocolVersion":1,
                "clientCapabilities":{},
                "clientInfo":{"name":"dagtie","version":env!("CARGO_PKG_VERSION")}
            }),
        )?;
        if init["protocolVersion"] != 1 {
            return Err(Error::Protocol);
        }
        let new = self.rpc(1, "session/new", json!({"cwd":cwd,"mcpServers":[]}))?;
        self.id = Some(
            new["sessionId"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or(Error::Protocol)?
                .to_owned(),
        );
        let mut options = new["configOptions"].clone();
        if let Some(model) = &config.model {
            options = self.select(2, options, "model", model)?;
        }
        if let Some(level) = &config.thought_level {
            options = self.select(3, options, "thought_level", level)?;
        }
        for (name, requested) in [
            ("model", &config.model),
            ("thought_level", &config.thought_level),
        ] {
            if let Some(value) = requested
                && config_option(&options, name)?["currentValue"] != value.as_str()
            {
                return Err(Error::Protocol);
            }
        }
        self.report.configured_model = config.model.clone();
        self.report.configured_thought_level = config.thought_level.clone();
        self.prompt_started = Some(Instant::now());
        let result = self.rpc(
            PROMPT_ID,
            "session/prompt",
            json!({
                "sessionId":self.id,"prompt":[{"type":"text","text":prompt}]
            }),
        )?;
        let reason = result["stopReason"].as_str().ok_or(Error::Protocol)?;
        if !matches!(
            reason,
            "end_turn" | "max_tokens" | "max_turn_requests" | "refusal" | "cancelled"
        ) {
            return Err(Error::Protocol);
        }
        self.report.stop_reason = Some(reason.to_owned());
        self.report.status = match reason {
            "end_turn" => Status::Succeeded,
            "cancelled" => Status::Cancelled,
            _ => Status::Failed,
        };
        Ok(())
    }

    fn cancel_turn(&mut self) {
        if self.prompt_started.is_none() || self.id.is_none() {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        let _ = self.wire.send(
            &json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":self.id}}),
            deadline,
            None,
        );
        while let Ok(msg) = self.wire.recv(deadline, None) {
            if msg["jsonrpc"] != "2.0" {
                break;
            }
            if msg["method"] == "session/request_permission" && msg.get("id").is_some() {
                let _ = self.reply_permission(&msg, true, deadline);
            } else if msg["id"] == PROMPT_ID && msg.get("method").is_none() {
                break;
            }
        }
    }
}

impl AgentConfig {
    fn run(&self, cwd: &Path, prompt: &str, cancel: &AtomicBool, limit_ms: Option<u64>) -> Report {
        if cancel.load(Ordering::Relaxed) {
            return Report::failed(Error::Cancelled);
        }
        let started = Instant::now();
        let mut command = Command::new(&self.binary);
        command.args(&self.args).current_dir(cwd).env_clear();
        for name in &self.inherit_env {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
        let mut wire = match Wire::launch(&mut command) {
            Ok(wire) => wire,
            Err(e) => return Report::failed(e),
        };
        let mut report = Report::default();
        let mut session = Session {
            wire: &wire,
            id: None,
            deadline: started
                + Duration::from_millis(self.timeout_ms.min(limit_ms.unwrap_or(self.timeout_ms))),
            cancel,
            report: &mut report,
            prompt_started: None,
        };
        let result = session.turn(cwd, prompt, self);
        if result.is_err() {
            session.cancel_turn();
        }
        if let Err(error) = result {
            report.error = Some(error);
            report.status = Report::failed(error).status;
        }
        report.forced_close = wire.close(result.is_ok());
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        report
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    max_parallel: usize,
    tasks: Vec<ExternalTask>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalTask {
    id: String,
    agent_id: String,
    goal: String,
    cwd: PathBuf,
    #[serde(default)]
    depends_on: Vec<String>,
}

#[derive(Serialize)]
pub struct BatchReport {
    pub status: Vec<Status>,
    tasks: Vec<String>,
    results: Vec<Option<Report>>,
    peak: usize,
}

impl PreparedRegistry {
    pub fn batch(&self, batch: Batch, cancel: &AtomicBool) -> Result<BatchReport> {
        if batch.tasks.is_empty()
            || batch.tasks.len() > MAX_TASKS
            || !(1..=MAX_PARALLEL).contains(&batch.max_parallel)
        {
            return Err(Error::Config);
        }
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut ancestry: Vec<Vec<(u64, u64)>> = Vec::new();
        let mut tasks = Vec::new();
        for t in batch.tasks {
            let path = cwd(&t.cwd)?;
            validate_prompt(&t.goal)?;
            let ancestors = path
                .ancestors()
                .map(|p| {
                    let m = fs::metadata(p).map_err(|_| Error::Config)?;
                    Ok((m.dev(), m.ino()))
                })
                .collect::<Result<Vec<_>>>()?;
            if !valid_name(&t.id)
                || ancestry
                    .iter()
                    .any(|a| a.contains(&ancestors[0]) || ancestors.contains(&a[0]))
            {
                return Err(Error::Config);
            }
            ancestry.push(ancestors);
            paths.push(path);
            tasks.push(Task {
                id: t.id,
                agent_id: t.agent_id,
                goal: t.goal,
                depends_on: t.depends_on,
            });
        }
        let graph = Graph::external(&tasks, self.agents.keys().collect(), batch.max_parallel)
            .map_err(|_| Error::Config)?;
        let mut out = BatchReport {
            status: vec![Status::Pending; tasks.len()],
            tasks: tasks.iter().map(|t| t.id.clone()).collect(),
            results: std::iter::repeat_with(|| None).take(tasks.len()).collect(),
            peak: 0,
        };
        thread::scope(|scope| -> Result<()> {
            let (tx, rx) = mpsc::channel();
            let mut active = 0;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    for i in 0..tasks.len() {
                        if out.status[i] == Status::Pending {
                            graph
                                .finish(&mut out.status, i, Status::Cancelled)
                                .map_err(|_| Error::Protocol)?;
                        }
                    }
                } else {
                    for i in graph
                        .admit(&mut out.status, usize::MAX)
                        .map_err(|_| Error::Protocol)?
                    {
                        let (task, path) = (&tasks[i], &paths[i]);
                        let agent = &self.agents[&task.agent_id];
                        let tx = tx.clone();
                        if thread::Builder::new()
                            .spawn_scoped(scope, move || {
                                let result = std::panic::catch_unwind(|| {
                                    agent.run(path, &task.goal, cancel, None)
                                })
                                .unwrap_or_else(|_| Report::failed(Error::Remote));
                                let _ = tx.send((i, result));
                            })
                            .is_ok()
                        {
                            active += 1;
                        } else {
                            graph
                                .finish(&mut out.status, i, Status::Failed)
                                .map_err(|_| Error::Protocol)?;
                            out.results[i] = Some(Report::failed(Error::Launch));
                        }
                    }
                    out.peak = out.peak.max(active);
                }
                if active == 0 {
                    if out.status.contains(&Status::Pending) && !cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    break;
                }
                let (i, report) = rx.recv().map_err(|_| Error::Transport)?;
                active -= 1;
                graph
                    .finish(&mut out.status, i, report.status)
                    .map_err(|_| Error::Protocol)?;
                out.results[i] = Some(report);
            }
            Ok(())
        })?;
        Ok(out)
    }
}
