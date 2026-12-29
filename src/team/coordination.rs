//! An opt-in summary is published only to consumers of every source in its batch.
use super::{Run, Spec};
use crate::{
    billing::{Charge, Entry, Kind},
    context::Tokenizer,
    history::{Group, LocalCounter},
    protocol::{Failure, Task},
    scheduler::{Graph, Status},
    stream::Reply,
    summary::{self, Delta},
    worker::{Remote, cancelled},
    workspace::{Repo, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    enabled: bool,
    pub model: String,
    role: String,
    batches: Vec<Vec<String>>,
    min_source_tokens: u64,
    max_calls: usize,
    max_nusd: u64,
}

fn consumes(task: &Task, batch: &[String]) -> bool {
    batch.iter().all(|s| task.depends_on.contains(s))
}

impl Policy {
    pub(super) fn validate(&self, spec: &Spec) -> Result<()> {
        let p = spec
            .profiles
            .get(&self.model)
            .ok_or("missing coordination profile")?;
        if !self.enabled
            || spec.http.is_none()
            || self.role.trim().is_empty()
            || self.model != p.model
            || p.window_tokens.is_none()
            || self.max_calls == 0
            || self.max_nusd == 0
            || self.min_source_tokens == 0
            || self.batches.is_empty()
            || self.batches.len() > 64
            || spec.plan.agents.iter().any(|a| a.id == "@summary")
            || spec
                .plan
                .tasks
                .iter()
                .any(|t| t.id.starts_with("@summary/"))
        {
            return Err("invalid team summary policy");
        }
        p.measure(Default::default())?;
        let mut seen = HashSet::new();
        for batch in &self.batches {
            if batch.is_empty()
                || batch.len() > 16
                || batch.iter().any(|s| !seen.insert(s))
                || !spec.plan.tasks.iter().any(|t| consumes(t, batch))
            {
                return Err("expected disjoint source batches with a direct consumer");
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Source {
    id: usize,
    task: String,
    commit: String,
    file: String,
    group: usize,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Stage {
    BelowThreshold,
    WindowLimit,
    CallLimit,
    SpendLimit,
    Reserved,
    Rejected,
    Published,
    Stopped,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Update {
    batch: usize,
    consumer: String,
    sources: Vec<Source>,
    stage: Stage,
    counter: Tokenizer,
    source_tokens: u64,
    input_estimate: Option<u64>,
    output_estimate: Option<u64>,
    entry: Option<usize>,
    delta: Option<Delta>,
}

impl Update {
    fn accept(
        &mut self,
        reply: &Reply,
        revision: usize,
        source_ids: &[usize],
        limit: u64,
        remote: &dyn Remote,
    ) -> Result<Charge> {
        let output = self.counter.count(&reply.text)?;
        self.output_estimate = Some(output);
        let delta = summary::parse_delta(reply, revision, source_ids, output, limit)
            .ok()
            .filter(|d| {
                output < self.source_tokens
                    && d.commits
                        .iter()
                        .all(|c| self.sources.iter().any(|s| &s.commit == c))
                    && !remote.sensitive(&json!(d).to_string())
            });
        if let Some(d) = delta {
            self.stage = Stage::Published;
            self.delta = Some(d);
            Ok(Charge::Success)
        } else {
            self.stage = Stage::Rejected;
            Ok(Charge::Failed)
        }
    }

    pub(super) fn report(&self, run: &Run) -> Result<Value> {
        let entry = self.entry.and_then(|i| run.ledger.entries.get(i));
        let cost = entry
            .map(|e| e.price(&run.spec.budget))
            .transpose()?
            .flatten();
        Ok(
            json!({"batch":self.batch,"trigger":self.consumer,"sources":self.sources,"stage":self.stage,
            "counter":self.counter,"source_estimate":self.source_tokens,
            "input_estimate":self.input_estimate,"output_estimate":self.output_estimate,
            "usage":entry.and_then(|e|e.usage),"cost_nusd":cost,
            "entry_index":self.entry,"revision":self.delta.as_ref().map(|d|d.revision)}),
        )
    }
}

impl Run {
    pub fn summary(&self, repo: &Repo, revision: usize) -> Result<Value> {
        let u = self
            .updates
            .iter()
            .find(|u| u.delta.as_ref().is_some_and(|d| d.revision == revision))
            .ok_or("no such published team summary")?;
        for source in &u.sources {
            let receipt = self.verify(repo, self.index(&source.task)?)?;
            if source.commit != receipt.handoff.commit {
                return Err("source commit mismatch");
            }
        }
        Ok(json!({"delta":u.delta,"refs":u.sources}))
    }

    pub(super) fn deltas(&self, task: &Task) -> Vec<Value> {
        self.updates
            .iter()
            .filter_map(|u| {
                let d = u.delta.as_ref()?;
                u.sources
                    .iter()
                    .all(|s| task.depends_on.contains(&s.task))
                    .then(|| json!({"delta":d,"refs":u.sources}))
            })
            .collect()
    }

    pub(super) fn check_updates(&self) -> Result<()> {
        let mut seen = HashSet::new();
        let mut revision = 0;
        let mut entries = self
            .ledger
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Summary);
        for u in &self.updates {
            let policy = self
                .spec
                .coordination
                .as_ref()
                .ok_or("unexpected summary")?;
            let batch = policy
                .batches
                .get(u.batch.checked_sub(1).ok_or("invalid batch number")?)
                .ok_or("unknown batch")?;
            if !seen.insert(u.batch)
                || !consumes(&self.spec.plan.tasks[self.index(&u.consumer)?], batch)
                || u.sources.len() != batch.len()
                || u.delta.is_some() != (u.stage == Stage::Published)
            {
                return Err("inconsistent summary checkpoint");
            }
            for (s, task) in u.sources.iter().zip(batch) {
                let i = self.index(task)?;
                let h = self.results[i]
                    .as_ref()
                    .and_then(|r| r.handoff.as_ref())
                    .ok_or("missing summary source")?;
                if s.id != i + 1
                    || &s.task != task
                    || s.group != 3
                    || s.commit != h.commit
                    || s.file != h.file
                {
                    return Err("summary source changed");
                }
            }
            if let Some(d) = &u.delta {
                revision += 1;
                if d.v != 1
                    || d.revision != revision
                    || !d.sources.iter().copied().eq(u.sources.iter().map(|s| s.id))
                {
                    return Err("invalid summary revision");
                }
            }
            if let Some(index) = u.entry {
                let (j, e) = entries.next().ok_or("missing summary charge")?;
                if j != index
                    || e.task != format!("@summary/{}", u.batch)
                    || e.model != policy.model
                    || !matches!(
                        (&u.stage, e.charge),
                        (Stage::Reserved, Charge::Reserved)
                            | (Stage::Published, Charge::Success)
                            | (Stage::Rejected, Charge::Failed)
                            | (
                                Stage::Stopped,
                                Charge::Interrupted | Charge::Cancelled | Charge::NotSent
                            )
                    )
                {
                    return Err("inconsistent summary charge");
                }
            } else if matches!(
                u.stage,
                Stage::Reserved | Stage::Published | Stage::Rejected | Stage::Stopped
            ) {
                return Err("missing summary reservation");
            }
        }
        if entries.next().is_some() {
            return Err("unlinked summary charge");
        }
        Ok(())
    }

    fn summary_inputs(
        &self,
        repo: &Repo,
        batch: usize,
        ids: &[String],
        consumer: &Task,
        counter: Tokenizer,
    ) -> Result<(Update, Vec<Group>)> {
        let mut sources = Vec::new();
        let mut groups = Vec::new();
        let mut source_tokens = 0;
        for task in ids {
            let j = self.index(task)?;
            let r = self.verify(repo, j)?;
            let group = r.history.recall(3)?;
            if group.protected() || group.messages.len() != 1 {
                return Err("invalid team summary source");
            }
            let text = self.expected(j, &r)?;
            source_tokens += counter.count(&text)?;
            groups.push(Group {
                messages: vec![json!({"role":"assistant","content":text})],
                version: Some(r.handoff.commit.clone()),
                pinned: false,
            });
            sources.push(Source {
                id: j + 1,
                task: task.clone(),
                commit: r.handoff.commit,
                file: r.handoff.file,
                group: 3,
            });
        }
        let update = Update {
            batch,
            consumer: consumer.id.clone(),
            sources,
            stage: Stage::BelowThreshold,
            counter,
            source_tokens,
            input_estimate: None,
            output_estimate: None,
            entry: None,
            delta: None,
        };
        Ok((update, groups))
    }

    // Advance at most one batch while all consumers are still pending. Recheck
    // cancellation and eligibility before admitting workers with a frozen view.
    pub(super) fn coordinate(
        &mut self,
        repo: &Repo,
        g: &Graph,
        ready: &[usize],
        remote: &dyn Remote,
    ) -> Result<bool> {
        let policy = self.spec.coordination.as_ref().ok_or("missing policy")?;
        let tasks = &self.spec.plan.tasks;
        let Some((batch, ids, i)) = policy.batches.iter().enumerate().find_map(|(n, ids)| {
            if self.updates.iter().any(|u| u.batch == n + 1) {
                return None;
            }
            ready
                .iter()
                .find(|&&i| consumes(&tasks[i], ids))
                .map(|&i| (n + 1, ids, i))
        }) else {
            return Ok(true);
        };
        let profile = &self.spec.profiles[&policy.model];
        let counter = profile.tokenizer;
        let (mut update, groups) = self.summary_inputs(repo, batch, ids, &tasks[i], counter)?;
        let totals = self.ledger.report(&self.spec.budget)?.summaries;
        let ceiling = self
            .spec
            .budget
            .ceiling(profile)?
            .ok_or("missing summary rate")?;
        let skip = if update.source_tokens < policy.min_source_tokens {
            Some(Stage::BelowThreshold)
        } else if totals.calls >= policy.max_calls as u64 {
            Some(Stage::CallLimit)
        } else if totals.unknown_cost != 0
            || totals
                .known_nusd
                .checked_add(ceiling)
                .is_none_or(|n| n > policy.max_nusd)
        {
            Some(Stage::SpendLimit)
        } else {
            None
        };
        if let Some(stage) = skip {
            update.stage = stage;
            self.updates.push(update);
            return Ok(false);
        }
        let revision = self.updates.iter().filter(|u| u.delta.is_some()).count() + 1;
        let source_ids: Vec<_> = update.sources.iter().map(|s| s.id).collect();
        let refs: Vec<_> = groups.iter().collect();
        let Ok((mut request, estimate)) = summary::request(
            profile,
            &policy.role,
            revision,
            &source_ids,
            &refs,
            &LocalCounter,
        ) else {
            update.stage = Stage::WindowLimit;
            self.updates.push(update);
            return Ok(false);
        };
        request["stream"] = json!(true);
        request["stream_options"] = json!({"include_usage":true});
        let label = format!("@summary/{batch}");
        let entry = Entry {
            task: label.clone(),
            agent: "@summary".into(),
            model: policy.model.clone(),
            attempt: 1,
            kind: Kind::Summary,
            usage: None,
            reserved_nusd: Some(ceiling),
            charge: Charge::Reserved,
            work_us: 0,
        };
        let Some(index) = self.ledger.reserve(&self.spec.budget, entry)? else {
            self.budget_paused = Some(label);
            return Ok(false);
        };
        let Some(mut provider) = remote.provider(
            profile,
            Instant::now() + Duration::from_secs(30),
            repo.storage.join(format!("cancel-{i}")),
            Kind::Summary,
        )?
        else {
            self.ledger.entries.pop();
            self.budget_paused = Some(label);
            return Ok(false);
        };
        update.input_estimate = Some(estimate);
        update.stage = Stage::Reserved;
        update.entry = Some(index);
        self.updates.push(update);
        self.save(repo)?;
        let start = Instant::now();
        let response = provider.complete(&request, &mut |_| Ok(()));
        let elapsed = start.elapsed().as_micros() as u64;
        let usage = response.as_ref().ok().and_then(|r| r.usage);
        self.ledger.entries[index].usage = usage;
        let cancelled = provider.cancelled()
            || cancelled(&repo.storage, i)
            || matches!(response, Err(Failure::Cancelled));
        let settled = response.is_ok() && provider.settle(usage, false).is_ok();
        let update = self.updates.last_mut().ok_or("missing batch")?;
        let charge = if !settled || cancelled {
            update.stage = Stage::Stopped;
            if !provider.transport_started() {
                Charge::NotSent
            } else if cancelled {
                Charge::Cancelled
            } else {
                Charge::Interrupted
            }
        } else {
            let reply = response.map_err(|_| "summary failed")?;
            update.accept(&reply, revision, &source_ids, profile.output, remote)?
        };
        self.ledger.settle(index, charge, elapsed)?;
        if cancelled {
            g.finish(&mut self.states, i, Status::Cancelled)?;
        }
        if cancelled || !settled {
            self.save(repo)?;
            return Err("team summary stopped, inspect status and account before continuing");
        }
        Ok(false)
    }
}
