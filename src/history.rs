//! Immutable source groups. IDs are one-based and stable across appends.
use crate::context::{Counts, Pressure, Profile, Report};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub messages: Vec<Value>,
    #[serde(default)]
    pub pinned: bool,
    pub version: Option<String>,
}

impl Group {
    pub fn protected(&self) -> bool {
        self.pinned
            || self
                .messages
                .first()
                .is_none_or(|m| m["role"] != "assistant")
            || self.messages.iter().any(|m| {
                m.get("error").is_some() || m["status"] == "failed" || m["protected"] == true
            })
    }
    fn read_key(&self) -> Option<String> {
        if self.messages.len() != 2
            || self.messages[0]["content"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        {
            return None;
        }
        let f = &self.messages[0]["tool_calls"][0]["function"];
        if f["name"] != "read" {
            return None;
        }
        let args: Value = serde_json::from_str(f["arguments"].as_str()?).ok()?;
        let path = args["path"].as_str()?;
        if path.is_empty() {
            return None;
        }
        Some(json!([self.version, args, self.messages[1]["content"]]).to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub groups: Vec<Group>,
}

impl History {
    pub fn from_messages(messages: &[Value]) -> Result<Self, &'static str> {
        let mut groups = Vec::new();
        let mut rest = messages;
        while !rest.is_empty() {
            let n = 1 + rest[0]["tool_calls"].as_array().map_or(0, Vec::len);
            if rest.len() < n {
                return Err("incomplete tool group");
            }
            let (group, tail) = rest.split_at(n);
            groups.push(Group {
                messages: group.to_vec(),
                pinned: false,
                version: None,
            });
            rest = tail;
        }
        let h = Self { groups };
        h.validate()?;
        Ok(h)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        let mut seen = HashSet::new();
        for g in &self.groups {
            let (head, results) = g.messages.split_first().ok_or("empty group")?;
            let role = head["role"].as_str().ok_or("missing role")?;
            if !matches!(role, "user" | "system" | "developer" | "assistant")
                || !(head["content"].is_string()
                    || (role == "assistant" && head["content"].is_null() && !results.is_empty()))
            {
                return Err("invalid message");
            }
            if g.version.as_ref().is_some_and(|s| s.trim().is_empty()) {
                return Err("empty version");
            }
            if head.get("tool_calls").is_none() && results.is_empty() {
                continue;
            }
            let calls = head["tool_calls"].as_array().ok_or("missing calls")?;
            if role != "assistant" || calls.is_empty() || calls.len() != results.len() {
                return Err("unpaired tool calls");
            }
            for (c, r) in calls.iter().zip(results) {
                let id = c["id"].as_str().ok_or("invalid call id")?;
                if id.is_empty()
                    || !seen.insert(id)
                    || c["type"] != "function"
                    || !c["function"]["name"].is_string()
                    || !c["function"]["arguments"].is_string()
                    || r["role"] != "tool"
                    || r["tool_call_id"] != id
                    || !r["content"].is_string()
                    || r.get("tool_calls").is_some()
                {
                    return Err("invalid call/result pair");
                }
            }
        }
        Ok(())
    }

    pub fn recall(&self, id: usize) -> Result<&Group, &'static str> {
        id.checked_sub(1)
            .and_then(|i| self.groups.get(i))
            .ok_or("unknown source id")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Duplicate { kept: usize },
    LongOutput,
    Summarized { revision: usize },
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct View {
    pub changes: BTreeMap<usize, Change>,
    pub inserts: BTreeMap<usize, String>,
}

pub trait Counter {
    fn count(&self, profile: &Profile, serialized: &str) -> Result<u64, &'static str>;
}

pub struct LocalCounter;
impl Counter for LocalCounter {
    fn count(&self, profile: &Profile, s: &str) -> Result<u64, &'static str> {
        profile.tokenizer.count(s)
    }
}

pub struct Input<'a> {
    pub profile: &'a Profile,
    pub history: &'a History,
    pub tools: Option<&'a Value>,
    pub counter: &'a dyn Counter,
}

impl Input<'_> {
    fn cost(&self, v: &Value) -> Result<u64, &'static str> {
        self.counter.count(self.profile, &v.to_string())
    }
    pub fn render(&self, view: &View) -> Result<(Vec<Value>, Report), &'static str> {
        self.history.validate()?;
        let mut counts = Counts {
            tools: self.tools.map_or(Ok(0), |v| self.cost(v))?,
            ..Counts::default()
        };
        let mut messages = Vec::new();
        let mut add = |bucket: &mut u64, m: &Value| -> Result<(), &'static str> {
            *bucket = bucket
                .checked_add(self.cost(m)?)
                .ok_or("message count overflow")?;
            messages.push(m.clone());
            Ok(())
        };
        for (i, g) in self.history.groups.iter().enumerate() {
            let id = i + 1;
            if let Some(reason) = view.changes.get(&id) {
                if g.protected() || id == self.history.groups.len() {
                    return Err("protected source");
                }
                match reason {
                    Change::Summarized { .. } => {
                        if let Some(text) = view.inserts.get(&id) {
                            add(
                                &mut counts.summary,
                                &json!({"role":"assistant","content":text}),
                            )?;
                        }
                    }
                    _ => add(&mut counts.history, &marker(id))?,
                }
                continue;
            }
            for m in &g.messages {
                let bucket = match m["role"].as_str() {
                    Some("system" | "developer") => &mut counts.system,
                    Some("user") => &mut counts.user,
                    Some("tool") => &mut counts.observations,
                    _ => &mut counts.history,
                };
                add(bucket, m)?;
            }
        }
        Ok((messages, self.profile.measure(counts)?))
    }

    pub fn prune(&self, view: &mut View) -> Result<Report, &'static str> {
        let (_, before) = self.render(view)?;
        if matches!(before.pressure, Pressure::Normal | Pressure::Unknown) {
            return Ok(before);
        }
        let mut latest = HashMap::new();
        let mut candidates = Vec::new();
        for (i, g) in self.history.groups.iter().enumerate().rev() {
            let id = i + 1;
            if view.changes.contains_key(&id) {
                continue;
            }
            let same = g.read_key().and_then(|key| {
                let kept = *latest.entry(key).or_insert(id);
                (kept != id).then_some(kept)
            });
            if id == self.history.groups.len()
                || g.protected()
                || g.messages.len() < 2
                || g.messages[0]["content"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            {
                continue;
            }
            let cost = g.messages.iter().try_fold(0u64, |sum, m| {
                sum.checked_add(self.cost(m)?).ok_or("cost overflow")
            })?;
            let Some(saved) = cost.checked_sub(self.cost(&marker(id))?).filter(|&n| n > 0) else {
                continue;
            };
            let change = match same {
                Some(kept) => Change::Duplicate { kept },
                None if cost >= 512 => Change::LongOutput,
                None => continue,
            };
            candidates.push((id, change, saved));
        }
        candidates.sort_by_key(|(id, c, _)| (matches!(c, Change::LongOutput), *id));
        let mut used = before.used;
        for (id, change, saved) in candidates {
            if used <= before.target.unwrap_or(0) {
                break;
            }
            view.changes.insert(id, change);
            used -= saved;
        }
        Ok(self.render(view)?.1)
    }
}

fn marker(id: usize) -> Value {
    json!({"role":"assistant","content":format!("[tool output omitted; source #{id}]")})
}
