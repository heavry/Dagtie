//! Deterministic admission for a validated plan. Only the coordinator mutates it.
use crate::protocol::{Plan, Task};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Pending,
    Running,
    Succeeded,
    Failed,
    Conflict,
    Cancelled,
    Blocked,
}

impl Status {
    pub fn unsuccessful(self) -> bool {
        matches!(
            self,
            Self::Failed | Self::Conflict | Self::Cancelled | Self::Blocked
        )
    }
}

pub struct Graph<'a> {
    tasks: &'a [Task],
    max_parallel: usize,
    parents: Vec<Vec<usize>>,
    children: Vec<Vec<usize>>,
}

impl<'a> Graph<'a> {
    pub fn new(plan: &'a Plan) -> Result<Self, &'static str> {
        plan.validate()?;
        Self::build(&plan.tasks, plan.max_parallel)
    }

    #[cfg(feature = "acp")]
    pub fn external(
        tasks: &'a [Task],
        agents: HashSet<&String>,
        max_parallel: usize,
    ) -> Result<Self, &'static str> {
        if tasks.is_empty() || max_parallel == 0 {
            return Err("empty external plan or invalid concurrency");
        }
        crate::protocol::validate_tasks(tasks, &agents)?;
        Self::build(tasks, max_parallel)
    }

    fn build(tasks: &'a [Task], max_parallel: usize) -> Result<Self, &'static str> {
        let index: HashMap<_, _> = tasks.iter().enumerate().map(|(i, t)| (&t.id, i)).collect();
        let mut parents = vec![vec![]; tasks.len()];
        let mut children = parents.clone();
        for (i, t) in tasks.iter().enumerate() {
            for d in &t.depends_on {
                let j = index[d];
                parents[i].push(j);
                children[j].push(i);
            }
        }
        Ok(Self {
            tasks,
            max_parallel,
            parents,
            children,
        })
    }

    pub fn parents(&self, i: usize) -> &[usize] {
        &self.parents[i]
    }

    pub fn check(&self, states: &[Status]) -> Result<(), &'static str> {
        if states.len() != self.parents.len() {
            return Err("wrong number of task states");
        }
        let mut busy = HashSet::new();
        for (i, &s) in states.iter().enumerate() {
            if s == Status::Running && !busy.insert(&self.tasks[i].agent_id) {
                return Err("agent already busy");
            }
            let deps = &self.parents[i];
            if matches!(
                s,
                Status::Running | Status::Succeeded | Status::Failed | Status::Conflict
            ) && deps.iter().any(|&p| states[p] != Status::Succeeded)
            {
                return Err("unsatisfied dependency");
            }
            if s == Status::Blocked && !deps.iter().any(|&p| states[p].unsuccessful()) {
                return Err("spurious blocked state");
            }
        }
        if busy.len() > self.max_parallel {
            return Err("parallelism exceeded");
        }
        Ok(())
    }

    pub fn admit(&self, states: &mut [Status], limit: usize) -> Result<Vec<usize>, &'static str> {
        self.admit_where(states, limit, |_| true)
    }

    pub fn admit_where(
        &self,
        states: &mut [Status],
        limit: usize,
        allowed: impl Fn(usize) -> bool,
    ) -> Result<Vec<usize>, &'static str> {
        self.check(states)?;
        let mut busy: HashSet<_> = states
            .iter()
            .enumerate()
            .filter(|(_, s)| **s == Status::Running)
            .map(|(i, _)| &self.tasks[i].agent_id)
            .collect();
        let mut jobs = Vec::new();
        for (i, t) in self.tasks.iter().enumerate() {
            if busy.len() >= self.max_parallel || jobs.len() >= limit {
                break;
            }
            if states[i] == Status::Pending
                && allowed(i)
                && self.parents[i]
                    .iter()
                    .all(|&j| states[j] == Status::Succeeded)
                && busy.insert(&t.agent_id)
            {
                states[i] = Status::Running;
                jobs.push(i);
            }
        }
        Ok(jobs)
    }

    pub fn finish(
        &self,
        states: &mut [Status],
        i: usize,
        outcome: Status,
    ) -> Result<(), &'static str> {
        if states.len() != self.parents.len()
            || i >= states.len()
            || !(states[i] == Status::Running
                || (states[i] == Status::Pending && outcome == Status::Cancelled))
            || !matches!(
                outcome,
                Status::Succeeded | Status::Failed | Status::Cancelled | Status::Conflict
            )
        {
            return Err("invalid task transition");
        }
        states[i] = outcome;
        if outcome.unsuccessful() {
            let mut queue = VecDeque::from([i]);
            while let Some(parent) = queue.pop_front() {
                for &child in &self.children[parent] {
                    if states[child] == Status::Pending {
                        states[child] = Status::Blocked;
                        queue.push_back(child);
                    }
                }
            }
        }
        Ok(())
    }
}
