//! A worker owns its branch and receives only completed direct dependencies.
use crate::{
    context::{Profile, Thresholds},
    history::History,
    preflight::{Measurement, Preflight},
    protocol::{Agent, Failure, Plan, Task, Usage, VERSION},
    runner::{Journal, Provider, Session},
    scheduler::Status,
    stream::Reply,
    summary::Config,
    tools::{Grants, leaf},
    workspace::{Repo, Result, Tree},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fixture {
    pub prior: History,
    pub file: Option<String>,
    pub text: Option<String>,
    pub note: Option<String>,
    pub expect: BTreeMap<String, String>,
    pub recall: BTreeMap<String, Vec<usize>>,
    pub delay_ms: u64,
    pub fail: bool,
    pub fail_first: u32,
}

impl Fixture {
    pub fn valid(&self) -> bool {
        self.prior.validate().is_ok()
            && self
                .prior
                .groups
                .iter()
                .all(|g| g.messages[0]["role"] == "assistant")
            && self.file.as_ref().is_none_or(|p| leaf(p))
            && self.text.as_ref().is_none_or(|s| s.len() <= 65536)
            && self.expect.iter().all(|(p, s)| leaf(p) && s.len() <= 65536)
            && self.note.as_ref().is_none_or(|s| s.len() <= 1024)
            && self.delay_ms <= 60000
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Handoff {
    pub task: String,
    pub agent: String,
    pub model: String,
    pub branch: String,
    pub parent: String,
    pub commit: String,
    pub file: String,
    pub note: String,
    pub dependencies: Vec<String>,
    pub source: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Receipt {
    #[serde(default)]
    pub context: Option<Measurement>,
    pub handoff: Handoff,
    pub history: History,
}

pub struct Job {
    pub team_deltas: Vec<Value>,
    pub shared: Option<crate::summary::Shared>,
    pub profile: Option<Profile>,
    pub automatic: bool,
    pub index: usize,
    pub attempt: u32,
    pub task: Task,
    pub agent: Agent,
    pub fixture: Fixture,
    pub inputs: Vec<Handoff>,
    pub base: String,
}

pub fn label(index: usize, attempt: u32) -> String {
    format!("task-{index}-{attempt}")
}
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Retryable {
    Timeout,
    Provider,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTiming {
    pub started_us: u64,
    pub first_text_ms: Option<u64>,
    pub elapsed_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_timing: Option<SessionTiming>,
    #[serde(skip)]
    pub(crate) transport_started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default)]
    pub context: Option<Measurement>,
    #[serde(default)]
    pub retryable: Option<Retryable>,
    pub status: Status,
    pub message: String,
    pub handoff: Option<Handoff>,
    pub started_us: u64,
    pub finished_us: u64,
}

struct MockWorker {
    model: String,
    role: String,
    response: String,
}

impl Provider for MockWorker {
    fn complete(
        &mut self,
        request: &Value,
        emit: &mut dyn FnMut(&str) -> std::result::Result<(), Failure>,
    ) -> std::result::Result<Reply, Failure> {
        if request["model"] != self.model
            || request["messages"][0]["content"] != self.role
            || request.get("tools").is_some()
        {
            return Err(Failure::InvalidPlan);
        }
        emit(&self.response)?;
        Ok(Reply {
            text: self.response.clone(),
            calls: vec![],
            usage: None,
        })
    }
}

fn verify_files(tree: &Tree, fixture: &Fixture) -> Result<()> {
    for (file, expected) in &fixture.expect {
        let f = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(tree.path.join(file))
            .map_err(|_| "missing dependency file")?;
        if !f.metadata().is_ok_and(|m| m.is_file()) {
            return Err("expected regular file");
        }
        let mut text = String::new();
        f.take(65537)
            .read_to_string(&mut text)
            .map_err(|_| "cannot read dependency file")?;
        if text != *expected {
            return Err("dependency content mismatch");
        }
    }
    Ok(())
}

pub fn cancelled(dir: &Path, i: usize) -> bool {
    dir.join(format!("cancel-{i}")).exists()
}

pub type RemoteProvider = Box<dyn Provider + Send + std::panic::UnwindSafe>;

pub trait Remote: Sync + std::panic::RefUnwindSafe {
    fn sensitive(&self, text: &str) -> bool;
    fn provider(
        &self,
        profile: &Profile,
        deadline: Instant,
        cancel: std::path::PathBuf,
        kind: crate::billing::Kind,
    ) -> Result<Option<RemoteProvider>>;
}

impl Job {
    pub fn run(self, repo: &Repo) -> Outcome {
        self.run_timed(repo, None)
    }
    pub fn run_timed(self, repo: &Repo, timeout: Option<Duration>) -> Outcome {
        self.run_with(repo, timeout, None)
    }
    pub(crate) fn run_with(
        self,
        repo: &Repo,
        timeout: Option<Duration>,
        remote: Option<RemoteProvider>,
    ) -> Outcome {
        let deadline = timeout
            .or_else(|| remote.as_ref().map(|_| Duration::from_secs(30)))
            .and_then(|t| Instant::now().checked_add(t));
        let mut result = Outcome {
            session_timing: None,
            transport_started: false,
            context: None,
            usage: None,
            retryable: None,
            status: Status::Failed,
            message: String::new(),
            handoff: None,
            started_us: now(),
            finished_us: 0,
        };
        match self.execute(repo, &mut result, deadline, remote) {
            Ok(h) => {
                result.status = Status::Succeeded;
                result.message = "completed".into();
                result.handoff = Some(h);
            }
            Err(msg) => result.message = msg.into(),
        }
        result.finished_us = now();
        result
    }

    fn execute(
        &self,
        repo: &Repo,
        result: &mut Outcome,
        deadline: Option<Instant>,
        remote: Option<RemoteProvider>,
    ) -> Result<Handoff> {
        if !self.fixture.valid() {
            return Err("invalid fixture");
        }
        let check = |s: &mut Outcome| {
            if cancelled(&repo.storage, self.index) {
                s.status = Status::Cancelled;
                Err("cancelled")
            } else if deadline.is_some_and(|d| Instant::now() >= d) {
                s.retryable = Some(Retryable::Timeout);
                Err("agent timeout before output")
            } else {
                Ok(())
            }
        };
        check(result)?;
        let tag = label(self.index, self.attempt);
        let tree = repo.add(&tag, &self.base)?;
        for h in &self.inputs {
            check(result)?;
            if !tree.merge(&h.commit)? {
                result.status = Status::Conflict;
                return Err("dependency merge conflict");
            }
        }
        let parent = tree.head()?;
        verify_files(&tree, &self.fixture)?;
        let until = Instant::now() + Duration::from_millis(self.fixture.delay_ms);
        while Instant::now() < until {
            check(result)?;
            thread::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(10)),
            );
        }
        check(result)?;
        let file = self
            .fixture
            .file
            .clone()
            .unwrap_or_else(|| format!("result-{}.txt", self.index));
        let prompt_note = self
            .fixture
            .note
            .clone()
            .unwrap_or_else(|| format!("Produced {file}"));
        let is_http = remote.is_some();
        let (history, reply) = self.generate(repo, &prompt_note, result, deadline, remote)?;
        let (text, note) = if is_http {
            if reply.trim().is_empty() || reply.len() > 65536 || reply.contains('\0') {
                return Err("invalid HTTP output");
            }
            let note = reply
                .chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect();
            (reply, note)
        } else {
            (
                self.fixture
                    .text
                    .clone()
                    .unwrap_or_else(|| format!("mock result {}\n", self.index)),
                prompt_note,
            )
        };
        check(result)?;
        if self.fixture.fail || self.attempt <= self.fixture.fail_first {
            result.retryable = Some(Retryable::Provider);
            return Err("mock provider failed");
        }
        let source = format!("{tag}.json");
        let mut receipt = Receipt {
            context: result.context.clone(),
            history,
            handoff: Handoff {
                task: self.task.id.clone(),
                agent: self.agent.id.clone(),
                model: self.agent.model.clone(),
                branch: tree.branch.clone(),
                parent,
                commit: String::new(),
                file: file.clone(),
                note,
                dependencies: self.inputs.iter().map(|h| h.commit.clone()).collect(),
                source: source.clone(),
            },
        };
        // Persist intent before the commit so recovery can verify an unacknowledged write.
        write_private(&repo.storage.join(format!("{tag}.intent")), &receipt)?;
        check(result)?;
        receipt.handoff.commit = tree.create(&file, &text)?;
        write_private(&repo.storage.join(source), &receipt)?;
        Ok(receipt.handoff)
    }

    fn generate(
        &self,
        repo: &Repo,
        note: &str,
        result: &mut Outcome,
        deadline: Option<Instant>,
        remote: Option<RemoteProvider>,
    ) -> Result<(History, String)> {
        let mut originals = Vec::new();
        let mut size = 0usize;
        for (id, groups) in &self.fixture.recall {
            let h = self
                .inputs
                .iter()
                .find(|h| &h.task == id)
                .ok_or("recall requires direct dependency")?;
            if !leaf(&h.source) {
                return Err("invalid recall path");
            }
            let r: Receipt = read_private(&repo.storage.join(&h.source))?;
            if r.handoff != *h {
                return Err("dependency changed before recall");
            }
            r.history.validate()?;
            for &group in groups {
                let entry = json!({"task":id,"group":group,"commit":h.commit,"original":r.history.recall(group)?});
                size = size
                    .checked_add(entry.to_string().len())
                    .ok_or("recall overflow")?;
                if size > 1024 * 1024 {
                    return Err("recall exceeds local limit");
                }
                originals.push(entry);
            }
        }
        let mut task = self.task.clone();
        task.depends_on.clear();
        let mut agent = self.agent.clone();
        let mut payload = json!({"goal":self.task.goal,"untrusted_handoffs":self.inputs,"untrusted_originals":originals});
        if let Some(shared) = &self.shared {
            shared.apply(&mut agent.role, &mut payload);
        }
        if !self.team_deltas.is_empty() {
            payload["context"]["untrusted_team_deltas"] = json!(self.team_deltas);
        }
        task.goal = payload.to_string();
        let plan = Plan {
            v: VERSION,
            max_parallel: 1,
            agents: vec![agent],
            tasks: vec![task],
        };
        let mut profile = self.profile.clone().unwrap_or_else(|| Profile {
            tokenizer: Default::default(),
            model: self.agent.model.clone(),
            context_k: self.agent.context_k,
            window_tokens: Some(262144),
            input_limit: None,
            output: 512,
            margin: 64,
            thresholds: Thresholds::default(),
        });
        if let Some(k) = self.agent.context_k {
            profile.context_k = Some(profile.context_k.map_or(k, |cap| cap.min(k)));
        }
        let cfg = Config {
            profile,
            automatic: self.automatic,
            summary: None,
        };
        let deadline = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(30));
        let mut provider = match remote {
            Some(provider) => provider,
            None => Box::new(MockWorker {
                model: self.agent.model.clone(),
                role: plan.agents[0].role.clone(),
                response: note.into(),
            }),
        };
        let mut ctx = Preflight::new(cfg, None)?;
        ctx.prior = self.fixture.prior.clone();
        let mut reply = String::new();
        let mut journal = Journal::new("worker".into(), std::io::sink());
        let session = Session {
            plan: &plan,
            grants: &Grants::default(),
            max_turns: 1,
            timeout: deadline.saturating_duration_since(Instant::now()),
        };
        let started_us = now();
        let timer = Instant::now();
        let mut first_text_ms = None;
        let run =
            session.run_with_context(provider.as_mut(), &mut journal, Some(&mut ctx), |part| {
                if !part.is_empty() && first_text_ms.is_none() {
                    first_text_ms = Some(timer.elapsed().as_millis() as u64);
                }
                if reply.len() + part.len() > 65536 {
                    return Err(Failure::Limit);
                }
                reply.push_str(part);
                Ok(())
            });
        result.transport_started = provider.transport_started();
        if result.transport_started {
            result.session_timing = Some(SessionTiming {
                started_us,
                first_text_ms,
                elapsed_us: timer.elapsed().as_micros() as u64,
            });
        }
        result.context = ctx.last.take();
        result.usage = journal.last_usage;
        if let Err(code) = run {
            return Err(match code {
                Failure::Timeout => {
                    result.retryable = Some(Retryable::Timeout);
                    "agent timeout before output"
                }
                Failure::Cancelled => {
                    result.status = Status::Cancelled;
                    "cancelled"
                }
                Failure::Limit | Failure::Context => "request or response limit exceeded",
                Failure::Authentication => "authentication failed",
                Failure::RateLimited => "rate limited",
                Failure::Stream => "invalid stream or model",
                Failure::Transport => "transport failure",
                Failure::Server => "provider error",
                Failure::Budget => "budget blocked, check account status",
                Failure::HttpStatus => "HTTP status error",
                _ => "worker request failed",
            });
        }
        if let (Some(u), Some(p)) = (result.usage, &self.profile)
            && (u.input > p.service_input_limit()? || u.output > p.output)
        {
            return Err("provider usage exceeded profile");
        }
        let mut source = ctx.into_source();
        source
            .groups
            .extend(History::from_messages(&[json!({"role":"assistant","content":reply})])?.groups);
        Ok((source, reply))
    }
}

pub fn write_private(path: &Path, data: &impl Serialize) -> Result<()> {
    let tmp = path.with_added_extension(format!("{}.{}.tmp", std::process::id(), now()));
    let mut f = OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|_| "cannot create checkpoint")?;
    serde_json::to_writer(&mut f, data).map_err(|_| "cannot write checkpoint")?;
    f.sync_all().map_err(|_| "checkpoint flush failed")?;
    fs::rename(tmp, path).map_err(|_| "cannot publish checkpoint")
}

pub fn read_private<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "cannot open checkpoint")?;
    if !f
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 64 * 1024 * 1024)
    {
        return Err("invalid checkpoint file");
    }
    serde_json::from_reader(std::io::BufReader::new(f)).map_err(|_| "malformed checkpoint")
}
