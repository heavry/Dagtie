//! Only the host can grant access to bundled MCP tools.
use crate::workspace::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const CATALOG: [&str; 2] = ["mcp_echo", "mcp_count"];
pub fn schema(name: &str) -> Result<Value> {
    if !CATALOG.contains(&name) {
        return Err("unknown tool");
    }
    Ok(
        json!({"name":name,"inputSchema":{"type":"object","properties":{"text":{"type":"string","maxLength":1024}},"required":["text"],"additionalProperties":false}}),
    )
}
pub fn argument(args: &Value) -> Result<&str> {
    let s = args["text"].as_str().ok_or("expected text")?;
    if s.len() > 1024 || args.as_object().is_none_or(|m| m.len() != 1) {
        return Err("invalid arguments");
    }
    Ok(s)
}

pub fn validate_list(tools: &Value) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for remote in tools.as_array().ok_or("invalid tool list")? {
        let name = remote["name"].as_str().ok_or("invalid name")?;
        if remote != &schema(name)? || !found.insert(name.to_owned()) {
            return Err("unexpected tool schema");
        }
    }
    Ok(found)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Stopped,
    Enabled,
    Draining,
}

#[derive(Debug, Serialize, Clone)]
pub struct Decision {
    pub seq: usize,
    pub action: &'static str,
    pub task: Option<String>,
    pub tool: Option<String>,
}

pub struct Registry {
    phase: Phase,
    grants: BTreeMap<(Option<String>, String), bool>,
    used: BTreeSet<String>,
    active: BTreeMap<u64, (String, String)>,
    next: u64,
    pub audit: Vec<Decision>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            phase: Phase::Stopped,
            grants: BTreeMap::new(),
            used: BTreeSet::new(),
            active: BTreeMap::new(),
            next: 1,
            audit: vec![],
        }
    }
}

impl Registry {
    pub fn phase(&self) -> Phase {
        self.phase.clone()
    }
    pub fn record(&mut self, action: &'static str, task: Option<&str>, tool: Option<&str>) {
        self.audit.push(Decision {
            seq: self.audit.len() + 1,
            action,
            task: task.map(str::to_owned),
            tool: tool.map(str::to_owned),
        });
    }
    pub fn enable(&mut self) -> Result<()> {
        if self.phase == Phase::Draining {
            return Err("waiting for active calls");
        }
        self.phase = Phase::Enabled;
        self.record("enabled", None, None);
        Ok(())
    }
    pub fn stop(&mut self) {
        self.phase = if self.active.is_empty() {
            Phase::Stopped
        } else {
            Phase::Draining
        };
        self.record("stop_requested", None, None);
    }
    pub fn decide(&mut self, task: Option<&str>, tool: &str, allow: bool) -> Result<()> {
        if task.is_some_and(|t| !crate::workspace::valid_name(t)) {
            return Err("invalid task");
        }
        schema(tool)?;
        self.grants
            .insert((task.map(str::to_owned), tool.to_owned()), allow);
        self.record(if allow { "granted" } else { "denied" }, task, Some(tool));
        Ok(())
    }
    pub fn request(&mut self, task: &str, tool: &str) -> Result<()> {
        if !crate::workspace::valid_name(task) {
            return Err("invalid task");
        }
        schema(tool)?;
        self.record("requested", Some(task), Some(tool));
        Ok(())
    }
    pub fn allowed(&self, task: &str, tool: &str) -> bool {
        if !crate::workspace::valid_name(task) || self.phase != Phase::Enabled {
            return false;
        }
        let project = self.grants.get(&(None, tool.to_owned())).copied();
        let local = self.grants.get(&(Some(task.into()), tool.into())).copied();
        project != Some(false)
            && local != Some(false)
            && (local == Some(true) || project == Some(true))
    }
    pub fn filter(&self, task: &str, relevant: &[String]) -> BTreeSet<String> {
        relevant
            .iter()
            .filter(|n| self.allowed(task, n))
            .cloned()
            .collect()
    }
    pub fn unused(&self) -> Vec<String> {
        CATALOG
            .into_iter()
            .filter(|&n| {
                !self.used.contains(n)
                    && self.grants.get(&(None, n.to_owned())) != Some(&false)
                    && self
                        .grants
                        .iter()
                        .any(|((_, tool), allow)| tool == n && *allow)
            })
            .map(str::to_owned)
            .collect()
    }
    pub fn begin(&mut self, task: &str, tool: &str, args: &Value) -> Result<u64> {
        if !self.allowed(task, tool) || argument(args).is_err() {
            self.record("rejected", None, None);
            return Err("call not authorized or malformed");
        }
        let id = self.next;
        self.next = self.next.checked_add(1).ok_or("call ID overflow")?;
        self.active.insert(id, (task.into(), tool.into()));
        self.used.insert(tool.into());
        self.record("calling", Some(task), Some(tool));
        Ok(id)
    }
    pub fn finish(&mut self, id: u64, ok: bool) -> Result<()> {
        let (task, tool) = self.active.remove(&id).ok_or("unknown call")?;
        self.record(
            if ok { "returned" } else { "failed" },
            Some(&task),
            Some(&tool),
        );
        if self.active.is_empty() && self.phase == Phase::Draining {
            self.phase = Phase::Stopped;
            self.record("drained", None, None);
        }
        Ok(())
    }
}
