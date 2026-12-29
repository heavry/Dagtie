use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

pub const VERSION: u8 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub id: String,
    pub role: String,
    pub model: String,
    pub reasoning: Option<String>,
    pub context_k: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub agent_id: String,
    pub goal: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub v: u8,
    pub agents: Vec<Agent>,
    pub tasks: Vec<Task>,
    pub max_parallel: usize,
}

impl Plan {
    pub fn parse(json: &[u8]) -> Result<Self, &'static str> {
        let plan: Self = serde_json::from_slice(json).map_err(|_| "invalid plan JSON")?;
        plan.validate()?;
        Ok(plan)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.v != VERSION || self.max_parallel == 0 || self.tasks.is_empty() {
            return Err("invalid version, concurrency or empty plan");
        }
        let mut agents = HashSet::new();
        for a in &self.agents {
            if [&a.id, &a.role, &a.model]
                .iter()
                .any(|s| s.trim().is_empty())
                || !agents.insert(&a.id)
                || a.reasoning.as_ref().is_some_and(|r| r.trim().is_empty())
                || a.context_k == Some(0)
            {
                return Err("invalid or duplicate agent");
            }
        }
        validate_tasks(&self.tasks, &agents)
    }
}

pub(crate) fn validate_tasks(
    tasks: &[Task],
    agents: &HashSet<&String>,
) -> Result<(), &'static str> {
    let mut index = HashMap::new();
    for (i, t) in tasks.iter().enumerate() {
        if t.id.trim().is_empty()
            || t.goal.trim().is_empty()
            || !agents.contains(&t.agent_id)
            || index.insert(&t.id, i).is_some()
        {
            return Err("invalid task, duplicate id or unknown agent");
        }
    }
    let mut children = vec![Vec::new(); tasks.len()];
    let mut pending = Vec::new();
    let mut ready = VecDeque::new();
    for (i, t) in tasks.iter().enumerate() {
        let mut seen = HashSet::new();
        for d in &t.depends_on {
            let parent = *index.get(d).ok_or("unknown dependency")?;
            if !seen.insert(parent) {
                return Err("duplicate dependency");
            }
            children[parent].push(i);
        }
        pending.push(seen.len());
        if seen.is_empty() {
            ready.push_back(i);
        }
    }
    let mut count = 0;
    while let Some(i) = ready.pop_front() {
        count += 1;
        for &j in &children[i] {
            pending[j] -= 1;
            if pending[j] == 0 {
                ready.push_back(j);
            }
        }
    }
    if count != tasks.len() {
        return Err("dependency cycle");
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Capabilities {
    pub streaming: bool,
    pub tools: bool,
    pub usage: bool,
    pub window_tokens: Option<u64>,
    pub input_limit: Option<u64>,
}

impl Capabilities {
    pub fn input_budget(
        &self,
        context_k: Option<u32>,
        output: u64,
        tools_and_margin: u64,
    ) -> Option<u64> {
        let capacity = self.window_tokens?.checked_sub(output)?;
        let requested = context_k.map_or(u64::MAX, |k| u64::from(k) * 1024);
        capacity
            .min(requested)
            .min(self.input_limit.unwrap_or(u64::MAX))
            .checked_sub(tools_and_margin)
            .filter(|n| *n > 0)
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: Option<u64>,
    pub reasoning: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub v: u8,
    pub run: String,
    pub seq: u64,
    pub elapsed_ms: u64,
    #[serde(flatten)]
    pub data: Data,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Data {
    Started,
    HttpStarted,
    Retry {
        turn: u32,
        code: Failure,
    },
    Turn {
        turn: u32,
    },
    Context {
        #[serde(default)]
        counter: crate::context::Tokenizer,
        turn: u32,
        audit: Box<crate::summary::Audit>,
        sources: Vec<usize>,
        generation: Option<u64>,
    },
    SummaryFailed {
        turn: u32,
        attempts: Vec<Option<Usage>>,
    },
    FirstText {
        turn: u32,
    },
    Usage {
        turn: u32,
        tokens: Option<Usage>,
    },
    Tool {
        turn: u32,
        index: usize,
        tool: Tool,
        outcome: Outcome,
    },
    Completed,
    Failed {
        code: Failure,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Read,
    Recall,
    Create,
    Command,
    McpEcho,
    McpCount,
    Plugin,
    Unknown,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Approved,
    Denied,
    Succeeded,
    Error,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Budget,
    Cancelled,
    Transport,
    Authentication,
    RateLimited,
    Server,
    HttpStatus,
    Stream,
    Permission,
    Tool,
    Timeout,
    Limit,
    Io,
    InvalidPlan,
    Context,
}
