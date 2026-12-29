//! Candidate DAG preview is deterministic and offline; the operator confirms exact content.
use super::{AgentPreference, Draft, DraftTask, TeamProfile, credential_like, profile};
use rust_agent_cli_dev::{
    protocol::Task,
    scheduler::{Graph, Status},
    workspace::{Result, content_id, project_base},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap, fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, path::Path,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub(super) goal: String,
    #[serde(default)]
    pub(super) primary_agent: Option<String>,
    #[serde(default)]
    pub(super) work_items: Vec<DraftTask>,
    #[serde(default)]
    pub(super) shared_data: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    v: u8,
    profile: String,
    profile_id: String,
    registry_id: Option<String>,
    approved_project: String,
    base: String,
    request: Request,
    plan: Value,
    summary: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ticket {
    pub(super) approval_id: String,
    preview: Preview,
}
impl Ticket {
    pub(super) fn summary(&self) -> &Value {
        &self.preview.summary
    }
    pub(super) fn profile_name(&self) -> &str {
        &self.preview.profile
    }
    pub(super) fn approved_project(&self) -> &str {
        &self.preview.approved_project
    }
}
fn id(value: &impl Serialize) -> Result<String> {
    content_id(
        Path::new("."),
        &serde_json::to_vec(value).map_err(|_| "invalid plan preview")?,
    )
}

fn registry_id(p: &TeamProfile) -> Result<Option<String>> {
    if p.kind() == "http" {
        return Ok(None);
    }
    let Some(path) = p.acp_registry.as_deref() else {
        return Err("missing registry reference");
    };
    let f = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot inspect selected ACP registry"),
    };
    if !f.metadata().is_ok_and(|m| m.is_file() && m.len() <= 65536) {
        return Err("ACP registry must be bounded regular file");
    }
    let mut bytes = vec![];
    f.take(65537)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot inspect ACP registry")?;
    if bytes.len() > 65536
        || credential_like(std::str::from_utf8(&bytes).map_err(|_| "invalid registry encoding")?)
    {
        return Err("invalid or credential-like ACP registry");
    }
    Ok(Some(content_id(Path::new("."), &bytes)?))
}

pub(super) fn build(name: &str, r: Request) -> Result<Ticket> {
    let full = profile(name)?;
    if r.goal.trim().is_empty()
        || r.goal.len() > 16384
        || r.work_items.len() > 32
        || r.shared_data.len() > 16384
        || credential_like(&r.goal)
        || credential_like(&r.shared_data)
    {
        return Err("invalid planning request");
    }
    let (work, mut shared, choice) = if r.work_items.is_empty() {
        let (role, choice) = if let Some(id) = r.primary_agent.as_ref() {
            (id, "operator_selected")
        } else if let Some(id) = full.primary_agent.as_ref() {
            (id, "saved_primary")
        } else {
            (
                full.agents.keys().next().ok_or("profile empty")?,
                "candidate_first_role",
            )
        };
        (
            vec![DraftTask {
                id: "task".into(),
                agent_id: role.clone(),
                goal: r.goal.clone(),
                depends_on: vec![],
                handoff_from: vec![],
            }],
            r.shared_data.clone(),
            choice,
        )
    } else {
        (
            r.work_items.clone(),
            format!("Overall operator goal: {}\n{}", r.goal, r.shared_data),
            "operator_structured",
        )
    };
    if shared.len() > 16384 {
        return Err("planning context too large");
    }
    // Reuse the same topology validation used by the execution scheduler.
    let mut selected = full.selected(work.iter().map(|t| &t.agent_id))?;
    let tasks: Vec<_> = work
        .iter()
        .map(|w| Task {
            id: w.id.clone(),
            agent_id: w.agent_id.clone(),
            goal: w.goal.clone(),
            depends_on: w.depends_on.clone(),
        })
        .collect();
    let graph = Graph::external(
        &tasks,
        selected.agents.keys().collect(),
        selected.max_parallel,
    )?;
    let mut states = vec![Status::Pending; tasks.len()];
    let mut waves = vec![];
    let mut peak = 1;
    while states.contains(&Status::Pending) {
        let jobs = graph.admit(&mut states, usize::MAX)?;
        if jobs.is_empty() {
            return Err("unrunnable candidate DAG");
        }
        peak = peak.max(jobs.len());
        waves.push(
            jobs.iter()
                .map(|i| tasks[*i].id.clone())
                .collect::<Vec<_>>(),
        );
        for i in jobs {
            graph.finish(&mut states, i, Status::Succeeded)?;
        }
    }
    selected.max_parallel = peak;
    let plan = selected.plan(Draft {
        tasks: work,
        shared_data: std::mem::take(&mut shared),
    })?;
    let shared = plan["shared_data"].as_str().unwrap_or("");
    #[cfg(feature = "http")]
    let account = selected
        .http_account
        .as_deref()
        .and_then(|n| crate::account::Account::open(n).ok());
    let mut estimates = vec![];
    let mut timeouts = BTreeMap::new();
    for task in plan["tasks"].as_array().ok_or("invalid task draft")? {
        let tid = task["id"].as_str().ok_or("invalid task")?;
        let agent = task["agent_id"].as_str().ok_or("invalid task")?;
        match &selected.agents[agent] {
            AgentPreference::Http {
                role,
                profile,
                timeout_ms,
                ..
            } => {
                let goal = task["goal"].as_str().unwrap_or("");
                let known = profile
                    .tokenizer
                    .count(&format!("{role}\n{goal}\n{shared}"))
                    .ok();
                let handoffs = task["handoff_from"]
                    .as_array()
                    .is_some_and(|x| !x.is_empty());
                #[cfg(feature = "http")]
                let ceiling = account
                    .as_ref()
                    .and_then(|a| a.policy.ceiling(profile).ok().flatten());
                #[cfg(not(feature = "http"))]
                let ceiling: Option<u64> = None;
                #[cfg(feature = "http")]
                let estimate = if handoffs {
                    None
                } else {
                    known.and_then(|input| {
                        let rate = account.as_ref()?.policy.rates.get(&profile.model)?;
                        input
                            .checked_mul(rate.input.max(rate.cached))?
                            .checked_add(profile.output.checked_mul(rate.output)?)
                    })
                };
                #[cfg(not(feature = "http"))]
                let estimate: Option<u64> = None;
                timeouts.insert(tid.to_owned(), Some(*timeout_ms));
                estimates.push(json!({"task":tid,"agent":agent,"backend":"http","model":profile.model,
                    "tokenizer":profile.tokenizer,"known_text_tokens_estimate":known,"future_handoff_tokens":if handoffs{Value::Null}else{json!(0)},
                    "output_cap":profile.output,"estimated_cost_nusd":estimate,"configured_http_ceiling_nusd":ceiling,
                    "estimated_duration_ms":null,"timeout_ms":timeout_ms,
                    "estimate_scope":"known text only, not provider serialization or actual billing"}));
            }
            AgentPreference::Acp {
                registry_id,
                timeout_ms,
                ..
            } => {
                timeouts.insert(tid.to_owned(), *timeout_ms);
                estimates.push(json!({"task":tid,"agent":agent,"backend":"acp","registry_id":registry_id,
                    "known_text_tokens_estimate":null,"estimated_cost_nusd":null,"estimated_duration_ms":null,"timeout_ms":timeout_ms,
                    "estimate_scope":"external agent state, tools and billing unknown"}));
            }
        }
    }
    let configured_wave_time = waves.iter().try_fold(0u64, |sum, w| {
        let max = w
            .iter()
            .map(|id| timeouts.get(id).copied().flatten())
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .max()?;
        sum.checked_add(max)
    });
    let total_estimate = estimates.iter().try_fold(0u64, |sum, e| {
        sum.checked_add(e["estimated_cost_nusd"].as_u64()?)
    });
    let summary = json!({"mode":if tasks.len()==1{"single"}else{"candidate_dag"},"selection":choice,
        "max_parallel":peak,"waves_assuming_success":waves,"backend_kind":selected.kind(),"tasks":estimates,
        "estimated_total_cost_nusd":total_estimate,"estimated_total_time_ms":null,
        "configured_wave_timeout_sum_ms":configured_wave_time,
        "execution":"requires exact plan approval; no permission changes, no automatic account selection; handoffs still require approval",
        "planner_calls":0});
    let (root, base) = project_base(Path::new("."))?;
    // Pin the saved preferences separately from the derived graph concurrency.
    let fingerprint = full.selected(tasks.iter().map(|t| &t.agent_id))?;
    let preview = Preview {
        v: 1,
        profile: name.into(),
        profile_id: id(&fingerprint)?,
        registry_id: registry_id(&fingerprint)?,
        approved_project: root.to_str().ok_or("non UTF-8 project root")?.into(),
        base,
        request: r,
        plan,
        summary,
    };
    Ok(Ticket {
        approval_id: id(&preview)?,
        preview,
    })
}

pub fn plan_entry(args: &[String]) -> Result<()> {
    match args {
        [cmd, name] if cmd == "preview" => {
            let r: Request =
                serde_json::from_slice(&crate::input()?).map_err(|_| "invalid planning request")?;
            let t = build(name, r)?;
            println!(
                "{}",
                serde_json::to_string(&t).map_err(|_| "invalid plan preview")?
            );
            Ok(())
        }
        #[cfg(all(feature = "http", feature = "acp"))]
        [cmd, name, approval, tail @ ..] if cmd == "execute" => {
            let ticket: Ticket =
                serde_json::from_slice(&crate::input()?).map_err(|_| "invalid approved plan")?;
            execute(name, approval, ticket, tail)
        }
        _ => {
            Err("expected plan preview PROFILE or plan execute RUN APPROVAL_ID [--allow-external]")
        }
    }
}

#[cfg(all(feature = "http", feature = "acp"))]
pub(super) fn execute(name: &str, approval: &str, ticket: Ticket, tail: &[String]) -> Result<()> {
    if ticket.preview.v != 1 || approval != ticket.approval_id || id(&ticket.preview)? != approval {
        return Err("execute requires exact preview approval ID");
    }
    let fresh = build(&ticket.preview.profile, ticket.preview.request.clone())?;
    // Revalidate project, selected route preferences and the approved candidate graph.
    // Account estimates are advisory; the underlying persistent account enforces admission.
    if fresh.preview.profile_id != ticket.preview.profile_id
        || fresh.preview.registry_id != ticket.preview.registry_id
        || fresh.preview.approved_project != ticket.preview.approved_project
        || fresh.preview.base != ticket.preview.base
        || fresh.preview.plan != ticket.preview.plan
        || fresh.preview.summary != ticket.preview.summary
    {
        return Err("profile, project or DAG changed; preview again");
    }
    let full = profile(&ticket.preview.profile)?;
    let ids = ticket.preview.plan["agents"]
        .as_object()
        .ok_or("invalid candidate")?
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    let selected = full.selected(ids.iter())?;
    if selected.kind() != "http" && ticket.preview.registry_id.is_none() {
        return Err("review installed ACP registry and preview again");
    }
    let flags = selected.launch_args(tail)?;
    crate::mixed::launch(
        "start",
        name,
        &flags,
        Some(serde_json::to_vec(&ticket.preview.plan).map_err(|_| "invalid plan")?),
        Some(&ticket.preview.profile),
    )
}
