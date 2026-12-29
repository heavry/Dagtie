//! One coordinator per run. Workers own their worktrees and never mutate the plan.
pub mod coordination;
use crate::{
    billing::{Budget, Charge, Entry, Kind, Ledger, UsageSource},
    protocol::{Plan, Usage},
    scheduler::{Graph, Status},
    worker::{
        Fixture, Job, Outcome, Receipt, Retryable, cancelled, label, now, read_private,
        write_private,
    },
    workspace::{Repo, Result, oid},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    sync::mpsc,
    thread,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    pub model: String,
    pub context_k: Option<u32>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub timeout_ms: Option<u64>,
    pub retries: u8,
    pub fallback: Option<Backup>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub file: String,
    #[serde(default)]
    pub recall: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordination: Option<coordination::Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<crate::summary::Shared>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<BTreeMap<String, Artifact>>,
    #[serde(default)]
    pub profiles: BTreeMap<String, crate::context::Profile>,
    #[serde(default)]
    pub disable_pruning: bool,
    #[serde(default)]
    pub policies: BTreeMap<String, Policy>,
    pub plan: Plan,
    #[serde(default)]
    pub mock: BTreeMap<String, Fixture>,
    #[serde(default)]
    pub budget: Budget,
    #[serde(default)]
    pub fixture_usage: BTreeMap<String, Usage>,
}

impl Spec {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let s = if let Ok(plan) = Plan::parse(bytes) {
            Self {
                plan,
                coordination: None,
                account: None,
                http: None,
                shared: None,
                profiles: BTreeMap::new(),
                disable_pruning: false,
                policies: BTreeMap::new(),
                mock: BTreeMap::new(),
                budget: Budget::default(),
                fixture_usage: BTreeMap::new(),
            }
        } else {
            serde_json::from_slice(bytes).map_err(|_| "invalid team plan")?
        };
        s.validate()?;
        for profile in s.profiles.values() {
            profile.tokenizer.check()?;
        }
        Ok(s)
    }
    fn validate(&self) -> Result<()> {
        self.plan.validate()?;
        if let Some(c) = &self.coordination {
            c.validate(self)?;
        }
        if self.account.is_some() && self.http.is_none() {
            return Err("budget account requires HTTP team");
        }
        if let Some(files) = &self.http {
            if self.plan.max_parallel > 2
                || self.profiles.is_empty()
                || !self.mock.is_empty()
                || !self.fixture_usage.is_empty()
                || self
                    .policies
                    .values()
                    .any(|p| p.fallback.is_some() || p.retries != 0)
                || files.len() != self.plan.tasks.len()
            {
                return Err(
                    "HTTP team requires profiles, parallelism <=2, one output per task and no mock, retry or fallback",
                );
            }
            let mut paths = std::collections::HashSet::new();
            for task in &self.plan.tasks {
                let out = files.get(&task.id).ok_or("missing HTTP task output")?;
                if !crate::tools::leaf(&out.file)
                    || !paths.insert(out.file.to_ascii_lowercase())
                    || out.recall.iter().any(|id| !task.depends_on.contains(id))
                {
                    return Err("expected distinct output filenames and direct recall sources");
                }
            }
        }
        for (id, p) in &self.policies {
            let agent = self
                .plan
                .agents
                .iter()
                .find(|a| a.id == *id)
                .ok_or("unknown policy agent")?;
            if p.retries > 8
                || p.timeout_ms.is_some_and(|ms| !(1..=600000).contains(&ms))
                || p.fallback.as_ref().is_some_and(|f| {
                    f.model.trim().is_empty() || f.model == agent.model || f.context_k == Some(0)
                })
            {
                return Err("invalid agent policy");
            }
        }
        if !self.profiles.is_empty() {
            for name in self.plan.agents.iter().map(|a| &a.model).chain(
                self.policies
                    .values()
                    .filter_map(|p| p.fallback.as_ref().map(|f| &f.model)),
            ) {
                let profile = self.profiles.get(name).ok_or("missing model profile")?;
                if &profile.model != name || profile.window_tokens.is_none() {
                    return Err("invalid model profile");
                }
                profile.measure(Default::default())?;
            }
        }
        if self.fixture_usage.iter().any(|(id, u)| {
            !self.plan.tasks.iter().any(|t| &t.id == id)
                || u.cached.is_some_and(|c| c > u.input)
                || u.reasoning.is_some_and(|n| n > u.output)
        }) {
            return Err("invalid mock usage");
        }
        for t in &self.plan.tasks {
            if let Some(f) = self.mock.get(&t.id) {
                for (id, groups) in &f.recall {
                    if !t.depends_on.contains(id) || groups.is_empty() || groups.contains(&0) {
                        return Err("recall requires direct dependency and positive group IDs");
                    }
                }
            }
        }
        if self
            .mock
            .iter()
            .any(|(key, f)| !f.valid() || !self.plan.tasks.iter().any(|t| &t.id == key))
        {
            return Err("invalid task fixture");
        }
        Ok(())
    }
}

// Only CLI-supplied variable names are pinned. The plan cannot select environment variables.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteRef {
    pub summary: bool,
    pub model: String,
    pub url_env: String,
    pub key_env: String,
}

#[derive(Serialize, Deserialize)]
pub struct Run {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub route_refs: Vec<RouteRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    updates: Vec<coordination::Update>,
    pub spec: Spec,
    pub base: String,
    pub states: Vec<Status>,
    pub attempts: Vec<u32>,
    pub results: Vec<Option<Outcome>>,
    pub(crate) peak: usize,
    #[serde(default)]
    pub ledger: Ledger,
    #[serde(default)]
    pub budget_paused: Option<String>,
}

pub fn lock(repo: &Repo) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(repo.storage.join("lock"))
        .map_err(|_| "cannot open run lock")?;
    file.try_lock().map_err(|_| "coordinator is active")?;
    Ok(file)
}

impl Run {
    pub fn start(repo: &Repo, spec: Spec) -> Result<Self> {
        Self::start_with_routes(repo, spec, vec![])
    }
    pub fn start_with_routes(repo: &Repo, spec: Spec, route_refs: Vec<RouteRef>) -> Result<Self> {
        spec.validate()?;
        let source = if spec.http.is_some() {
            UsageSource::Http
        } else {
            UsageSource::Mock
        };
        let n = spec.plan.tasks.len();
        let s = Self {
            route_refs,
            updates: vec![],
            spec,
            base: repo.base()?,
            states: vec![Status::Pending; n],
            attempts: vec![0; n],
            results: vec![None; n],
            peak: 0,
            ledger: Ledger {
                source,
                ..Ledger::default()
            },
            budget_paused: None,
        };
        s.save(repo)?;
        Ok(s)
    }
    fn save(&self, repo: &Repo) -> Result<()> {
        write_private(&repo.storage.join("run.json"), self)
    }
    pub fn load(repo: &Repo) -> Result<Self> {
        let r: Self = read_private(&repo.storage.join("run.json"))?;
        r.spec.validate()?;
        Graph::new(&r.spec.plan)?.check(&r.states)?;
        if (r.ledger.source == UsageSource::Http) != r.spec.http.is_some()
            || !oid(&r.base)
            || r.states.len() != r.attempts.len()
            || r.states.len() != r.results.len()
            || r.states
                .iter()
                .enumerate()
                .any(|(i, s)| match &r.results[i] {
                    Some(o) => o.status != *s || o.handoff.is_some() != (*s == Status::Succeeded),
                    None => matches!(s, Status::Succeeded | Status::Failed | Status::Conflict),
                })
        {
            return Err("invalid run checkpoint");
        }
        r.check_updates()?;
        Ok(r)
    }
    pub fn update_budget(&mut self, patch: Budget) -> Result<()> {
        for (model, price) in &patch.rates {
            if self
                .spec
                .budget
                .rates
                .get(model)
                .is_some_and(|p| p != price)
            {
                return Err("cannot reprice recorded model");
            }
        }
        let b = &mut self.spec.budget;
        b.rates.extend(patch.rates);
        b.model_nusd.extend(patch.model_nusd);
        if patch.project_nusd.is_some() {
            b.project_nusd = patch.project_nusd;
        }
        Ok(())
    }
    pub fn index(&self, id: &str) -> Result<usize> {
        self.spec
            .plan
            .tasks
            .iter()
            .position(|t| t.id == id)
            .ok_or("unknown task")
    }
    pub fn cancel(&self, repo: &Repo, id: &str) -> Result<()> {
        let i = self.index(id)?;
        if !matches!(self.states[i], Status::Pending | Status::Running) {
            return Err("already terminal");
        }
        write_private(&repo.storage.join(format!("cancel-{i}")), &true)
    }

    pub fn receipt(&self, repo: &Repo, i: usize) -> Result<Receipt> {
        let tag = label(i, self.attempts[i]);
        let r: Receipt = read_private(&repo.storage.join(format!("{tag}.json")))?;
        r.history.validate()?;
        let h = &r.handoff;
        if h.source != format!("{tag}.json")
            || h.task != self.spec.plan.tasks[i].id
            || h.branch != repo.tree(&tag)?.branch
            || !oid(&h.commit)
            || !oid(&h.parent)
            || self.results[i]
                .as_ref()
                .is_some_and(|o| o.handoff.as_ref() != Some(h) || o.context != r.context)
        {
            return Err("inconsistent task receipt");
        }
        Ok(r)
    }
    pub fn verify(&self, repo: &Repo, i: usize) -> Result<Receipt> {
        let r = self.receipt(repo, i)?;
        let tree = repo.tree(&label(i, self.attempts[i]))?;
        tree.verify(&r.handoff.commit)?;
        let t = &self.spec.plan.tasks[i];
        let fixture = self.spec.mock.get(&t.id);
        let file = self
            .spec
            .http
            .as_ref()
            .map(|files| files[&t.id].file.clone())
            .or_else(|| fixture.and_then(|f| f.file.clone()))
            .unwrap_or_else(|| format!("result-{i}.txt"));
        let text = self.expected(i, &r)?;
        if file != r.handoff.file || r.handoff.agent != t.agent_id {
            return Err("receipt does not match plan");
        }
        tree.verify_output(&r.handoff.parent, &file, &text)?;
        Ok(r)
    }
    pub(crate) fn expected(&self, i: usize, r: &Receipt) -> Result<String> {
        if self.spec.http.is_some() {
            return r
                .history
                .recall(3)?
                .messages
                .first()
                .filter(|m| m["role"] == "assistant")
                .and_then(|m| m["content"].as_str())
                .map(String::from)
                .ok_or("missing HTTP output");
        }
        Ok(self
            .spec
            .mock
            .get(&self.spec.plan.tasks[i].id)
            .and_then(|f| f.text.clone())
            .unwrap_or_else(|| format!("mock result {i}\n")))
    }
    pub fn report(&self, repo: &Repo) -> Result<Value> {
        let mut tasks = vec![];
        for (i, t) in self.spec.plan.tasks.iter().enumerate() {
            let agent = self
                .spec
                .plan
                .agents
                .iter()
                .find(|a| a.id == t.agent_id)
                .ok_or("missing agent")?;
            let tree = repo.tree(&label(i, self.attempts[i]))?;
            tasks.push(
                json!({"id":t.id,"agent":agent.id,"model":agent.model,"role":agent.role,
                "depends_on":t.depends_on,"state":self.states[i],"attempt":self.attempts[i],
                "branch":(self.attempts[i]>0).then_some(tree.branch),"result":self.results[i],
                "cancel_requested":cancelled(&repo.storage,i)}),
            );
        }
        Ok(
            json!({"base":self.base,"tasks":tasks,"max_parallel":self.spec.plan.max_parallel,"peak":self.peak,
            "summary_updates":self.updates.iter().map(|u|u.report(self)).collect::<Result<Vec<_>>>()?,
            "account":self.spec.account,"budget_paused":self.budget_paused,"usage":self.ledger.report(&self.spec.budget)?,
            "billing_basis":if self.spec.http.is_some(){"http"}else{"fixture"},"entries":self.ledger.entries,
            "complete":self.states.iter().all(|s|*s==Status::Succeeded)}),
        )
    }

    fn failed_attempts(&self, id: &str) -> usize {
        self.ledger
            .entries
            .iter()
            .filter(|e| e.task == id && matches!(e.charge, Charge::Failed | Charge::Timeout))
            .count()
    }
    fn job(&self, repo: &Repo, g: &Graph, i: usize) -> Result<Job> {
        let task = &self.spec.plan.tasks[i];
        let agent = self
            .spec
            .plan
            .agents
            .iter()
            .find(|a| a.id == task.agent_id)
            .ok_or("missing agent")?;
        let mut agent = agent.clone();
        if let Some(policy) = self.spec.policies.get(&agent.id)
            && self.failed_attempts(&task.id) > usize::from(policy.retries)
            && let Some(fallback) = &policy.fallback
        {
            agent.model = fallback.model.clone();
            agent.context_k = fallback.context_k.or(agent.context_k);
        }
        let inputs = g
            .parents(i)
            .iter()
            .map(|&j| self.verify(repo, j).map(|r| r.handoff))
            .collect::<Result<Vec<_>>>()?;
        Ok(Job {
            team_deltas: self.deltas(task),
            shared: self.spec.shared.clone(),
            profile: self.spec.profiles.get(&agent.model).cloned(),
            automatic: !self.spec.disable_pruning,
            index: i,
            attempt: self.attempts[i],
            agent,
            task: task.clone(),
            base: self.base.clone(),
            inputs,
            fixture: if let Some(outputs) = &self.spec.http {
                let out = &outputs[&task.id];
                Fixture {
                    file: Some(out.file.clone()),
                    recall: out.recall.iter().map(|id| (id.clone(), vec![3])).collect(),
                    ..Default::default()
                }
            } else {
                self.spec.mock.get(&task.id).cloned().unwrap_or_default()
            },
        })
    }

    // A missing receipt does not prove that the worker failed to commit.
    fn recover(&mut self, repo: &Repo, g: &Graph) -> Result<()> {
        for i in 0..self.states.len() {
            match self.states[i] {
                Status::Succeeded => {
                    self.verify(repo, i)?;
                }
                Status::Running => {
                    let tag = label(i, self.attempts[i]);
                    let tree = repo.tree(&tag)?;
                    let path = repo.storage.join(format!("{tag}.json"));
                    let intent = repo.storage.join(format!("{tag}.intent"));
                    if !path.try_exists().map_err(|_| "cannot inspect receipt")? {
                        if tree
                            .path
                            .try_exists()
                            .map_err(|_| "cannot inspect worktree")?
                        {
                            let head = tree.head()?;
                            tree.verify(&head)?;
                            if intent.try_exists().map_err(|_| "cannot inspect intent")? {
                                let mut r: Receipt = read_private(&intent)?;
                                if head != r.handoff.parent {
                                    let job = self.job(repo, g, i)?;
                                    let text = job
                                        .fixture
                                        .text
                                        .unwrap_or_else(|| format!("mock result {i}\n"));
                                    tree.verify_output(&r.handoff.parent, &r.handoff.file, &text)?;
                                    r.handoff.commit = head;
                                    write_private(&path, &r)?;
                                }
                            }
                        } else if intent.exists() {
                            return Err("missing worktree after intent");
                        }
                    }
                    if path.exists() {
                        let r = self.verify(repo, i)?;
                        let time = now();
                        self.results[i] = Some(Outcome {
                            session_timing: None,
                            transport_started: false,
                            context: r.context,
                            usage: None,
                            status: Status::Succeeded,
                            retryable: None,
                            started_us: time,
                            finished_us: time,
                            message: "recovered existing commit".into(),
                            handoff: Some(r.handoff),
                        });
                        g.finish(&mut self.states, i, Status::Succeeded)?;
                    } else {
                        self.states[i] = Status::Pending;
                    }
                }
                _ => {}
            }
        }
        for e in &mut self.ledger.entries {
            if e.charge == Charge::Reserved {
                let i = self
                    .spec
                    .plan
                    .tasks
                    .iter()
                    .position(|t| t.id == e.task)
                    .ok_or("unknown reservation")?;
                if self.attempts[i] != e.attempt {
                    return Err("stale reservation");
                }
                e.charge = if self.states[i] == Status::Succeeded {
                    Charge::Success
                } else {
                    Charge::Interrupted
                };
            }
        }
        self.save(repo)
    }

    pub fn drive(&mut self, repo: &Repo, remaining: usize) -> Result<()> {
        self.drive_with(repo, remaining, None)
    }
    pub fn drive_with(
        &mut self,
        repo: &Repo,
        mut remaining: usize,
        remote: Option<&dyn crate::worker::Remote>,
    ) -> Result<()> {
        if remote.is_some() != self.spec.http.is_some() {
            return Err("HTTP team requires explicit --http and matching plan");
        }
        if remote.is_some()
            && (self
                .states
                .iter()
                .any(|s| s.unsuccessful() || *s == Status::Running)
                || self.ledger.entries.iter().any(|e| {
                    e.charge != Charge::Success
                        && !(e.kind == Kind::Summary
                            && e.charge == Charge::Failed
                            && e.usage.is_some())
                }))
        {
            return Err(
                "HTTP interruption or failure: inspect status and billing, no automatic replay",
            );
        }
        for profile in self.spec.profiles.values() {
            profile.tokenizer.check()?;
        }
        let plan = self.spec.plan.clone();
        let g = Graph::new(&plan)?;
        self.recover(repo, &g)?;
        self.budget_paused = None;
        let initial_wall = self.ledger.wall_us;
        let clock = std::time::Instant::now();
        thread::scope(|scope| -> Result<()> {
            let (tx, rx) = mpsc::channel();
            let mut active = 0;
            loop {
                for i in 0..self.states.len() {
                    if self.states[i] == Status::Pending && cancelled(&repo.storage, i) {
                        g.finish(&mut self.states, i, Status::Cancelled)?;
                    }
                }
                if remote.is_some() && self.states.iter().any(|s| s.unsuccessful()) {
                    remaining = 0;
                }
                let indices = if self.spec.coordination.is_some() {
                    if active > 0 {
                        vec![]
                    } else {
                        let mut staged = self.states.clone();
                        let ready = g.admit(&mut staged, remaining)?;
                        let provider = remote.ok_or("coordination requires HTTP")?;
                        let decision = self.coordinate(repo, &g, &ready, provider);
                        self.ledger.wall_us = initial_wall
                            .checked_add(clock.elapsed().as_micros() as u64)
                            .ok_or("clock overflow")?;
                        if !decision? {
                            self.save(repo)?;
                            if self.budget_paused.is_some() {
                                break;
                            }
                            continue;
                        }
                        self.states = staged;
                        ready
                    }
                } else {
                    g.admit(&mut self.states, remaining)?
                };
                let mut jobs = vec![];
                for i in indices {
                    if self.budget_paused.is_some() {
                        self.states[i] = Status::Pending;
                        continue;
                    }
                    self.attempts[i] = self.attempts[i].checked_add(1).ok_or("attempt overflow")?;
                    let job = self.job(repo, &g, i)?;
                    let entry = Entry {
                        task: job.task.id.clone(),
                        agent: job.agent.id.clone(),
                        model: job.agent.model.clone(),
                        attempt: job.attempt,
                        kind: Kind::Worker,
                        usage: self.spec.fixture_usage.get(&job.task.id).copied(),
                        reserved_nusd: if remote.is_some() {
                            self.spec
                                .budget
                                .ceiling(job.profile.as_ref().ok_or("missing profile")?)?
                        } else {
                            None
                        },
                        charge: Charge::Reserved,
                        work_us: 0,
                    };
                    if let Some(index) = self.ledger.reserve(&self.spec.budget, entry)? {
                        let timeout = self
                            .spec
                            .policies
                            .get(&job.agent.id)
                            .and_then(|p| p.timeout_ms)
                            .map(std::time::Duration::from_millis);
                        let provider = match remote {
                            Some(factory) => factory.provider(
                                job.profile.as_ref().ok_or("missing profile")?,
                                std::time::Instant::now()
                                    + timeout.unwrap_or(std::time::Duration::from_secs(30)),
                                repo.storage.join(format!("cancel-{i}")),
                                Kind::Worker,
                            )?,
                            None => None,
                        };
                        if remote.is_none() || provider.is_some() {
                            jobs.push((job, index, timeout, provider));
                            continue;
                        }
                        // The shared cap denied this job before any worker or worktree existed.
                        self.ledger.entries.pop();
                    }
                    self.attempts[i] -= 1;
                    self.budget_paused = Some(job.task.id);
                    self.states[i] = Status::Pending;
                    remaining = 0;
                }
                remaining = remaining.saturating_sub(jobs.len());
                active += jobs.len();
                self.peak = self.peak.max(active);
                self.save(repo)?;
                for (job, index, timeout, provider) in jobs {
                    let sender = tx.clone();
                    thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            let i = job.index;
                            let started = std::time::Instant::now();
                            let result =
                                std::panic::catch_unwind(|| job.run_with(repo, timeout, provider))
                                    .map_err(|_| "worker panicked");
                            let _ = sender.send((
                                i,
                                index,
                                started.elapsed().as_micros() as u64,
                                result,
                            ));
                        })
                        .map_err(|_| "cannot start worker")?;
                }
                if active == 0 {
                    break;
                }
                let (i, index, work_us, result) = rx.recv().map_err(|_| "worker channel closed")?;
                let result = result?;
                self.ledger.wall_us = initial_wall
                    .checked_add(clock.elapsed().as_micros() as u64)
                    .ok_or("clock overflow")?;
                let charge = match result.status {
                    _ if remote.is_some() && !result.transport_started => Charge::NotSent,
                    Status::Succeeded => Charge::Success,
                    Status::Cancelled => Charge::Cancelled,
                    _ if matches!(result.retryable, Some(Retryable::Timeout)) => Charge::Timeout,
                    _ => Charge::Failed,
                };
                if remote.is_some() {
                    self.ledger.entries[index].usage = result.usage;
                    if result.status != Status::Succeeded {
                        self.budget_paused = None;
                        remaining = 0;
                    }
                }
                self.ledger.settle(index, charge, work_us)?;
                let task = &plan.tasks[i];
                let retry = result.retryable.is_some()
                    && self.spec.policies.get(&task.agent_id).is_some_and(|p| {
                        self.failed_attempts(&task.id)
                            <= usize::from(p.retries) + usize::from(p.fallback.is_some())
                    });
                if retry {
                    self.states[i] = Status::Pending;
                } else {
                    g.finish(&mut self.states, i, result.status)?;
                    self.results[i] = Some(result);
                }
                active -= 1;
                self.save(repo)?;
            }
            Ok(())
        })
    }
}
