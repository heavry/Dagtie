//! Private operator preferences only. Projects are indexed when explicitly used.
use rust_agent_cli_dev::{
    context::Profile,
    protocol::Task,
    scheduler::{Graph, Status},
    worker::write_private,
    workspace::{Result, valid_name},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    fs::{DirBuilder, File, OpenOptions},
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod discovery;
mod interactive;
mod marketplace;
mod planner;
mod ui;
mod web;
pub use interactive::entry as interactive_entry;
pub use planner::plan_entry;
pub use web::web_entry;

const MAX_STATE: u64 = 1024 * 1024;
const VERSION: u8 = 1;

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Zh,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case", deny_unknown_fields)]
enum AgentPreference {
    Http {
        role: String,
        profile: Profile,
        timeout_ms: u64,
        url_env: String,
        key_env: String,
    },
    Acp {
        role: String,
        registry_id: String,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamProfile {
    agents: BTreeMap<String, AgentPreference>,
    max_parallel: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    primary_agent: Option<String>,
    #[serde(default)]
    http_account: Option<String>,
    #[serde(default)]
    acp_registry: Option<PathBuf>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedProfile {
    modified_ms: u64,
    config: TeamProfile,
}

#[derive(Clone, Serialize, Deserialize)]
struct Project {
    path: PathBuf,
    last_used_ms: u64,
    kind: String,
    run: Option<String>,
    profile: Option<String>,
    status: BTreeMap<String, usize>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    v: u8,
    language: Language,
    profiles: BTreeMap<String, SavedProfile>,
    projects: BTreeMap<PathBuf, Project>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            v: VERSION,
            language: Language::En,
            profiles: BTreeMap::new(),
            projects: BTreeMap::new(),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(crate) fn credential_like(s: &str) -> bool {
    if s.contains("PRIVATE KEY-----") {
        return true;
    }
    for word in s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-') {
        if [
            ("sk-", 24),
            ("ghp_", 24),
            ("github_pat_", 24),
            ("xoxb-", 24),
            ("xoxp-", 24),
            ("AKIA", 20),
        ]
        .iter()
        .any(|(p, n)| word.starts_with(p) && word.len() >= *n)
        {
            return true;
        }
    }
    s.split_whitespace()
        .zip(s.split_whitespace().skip(1))
        .any(|(a, b)| a.eq_ignore_ascii_case("bearer") && b.len() >= 24)
}

fn env_ref(s: &str) -> bool {
    let mut b = s.bytes();
    s.len() <= 64
        && !credential_like(s)
        && matches!(b.next(), Some(b'A'..=b'Z' | b'_'))
        && b.all(|x| x.is_ascii_uppercase() || x.is_ascii_digit() || x == b'_')
}

impl TeamProfile {
    fn kind(&self) -> &'static str {
        match (
            self.agents
                .values()
                .any(|a| matches!(a, AgentPreference::Http { .. })),
            self.agents
                .values()
                .any(|a| matches!(a, AgentPreference::Acp { .. })),
        ) {
            (true, true) => "mixed",
            (true, false) => "http",
            (false, true) => "acp",
            _ => "empty",
        }
    }
    fn validate(&self) -> Result<()> {
        let kind = self.kind();
        if self.agents.is_empty()
            || self.agents.len() > 16
            || self
                .primary_agent
                .as_ref()
                .is_some_and(|id| !self.agents.contains_key(id))
            || !(1..=if kind == "acp" { 4 } else { 2 }).contains(&self.max_parallel)
            || self.http_account.as_ref().is_some_and(|s| !valid_name(s))
            || self.acp_registry.as_ref().is_some_and(|p| {
                !p.is_absolute()
                    || p.to_str()
                        .is_none_or(|s| s.len() > 1024 || credential_like(s))
            })
            || (kind == "mixed" && self.http_account.is_none())
            || (kind != "http" && self.acp_registry.is_none())
        {
            return Err("profile requires supported concurrency and explicit backend references");
        }
        if credential_like(&serde_json::to_string(self).map_err(|_| "invalid profile")?) {
            return Err("profile must not contain credentials");
        }
        let mut acp_ids = std::collections::HashSet::new();
        for (id, agent) in &self.agents {
            if !valid_name(id) {
                return Err("invalid role ID");
            }
            let role = match agent {
                AgentPreference::Http {
                    role,
                    profile,
                    timeout_ms,
                    url_env,
                    key_env,
                } => {
                    if !env_ref(url_env)
                        || !env_ref(key_env)
                        || url_env == key_env
                        || !(100..=600000).contains(timeout_ms)
                        || profile.model.is_empty()
                        || profile.model.len() > 256
                        || !profile
                            .model
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-._/:@+".contains(&b))
                        || credential_like(&profile.model)
                    {
                        return Err("invalid HTTP profile or environment reference");
                    }
                    profile.measure(Default::default())?;
                    profile.service_input_limit()?;
                    role
                }
                AgentPreference::Acp {
                    role,
                    registry_id,
                    timeout_ms,
                } => {
                    if !valid_name(registry_id)
                        || !acp_ids.insert(registry_id)
                        || timeout_ms.is_some_and(|n| !(100..=600000).contains(&n))
                    {
                        return Err("invalid or duplicate ACP registry ID");
                    }
                    role
                }
            };
            if role.trim().is_empty()
                || role.len() > 1024
                || credential_like(role)
                || role.contains('\0')
            {
                return Err("invalid or credential-like role description");
            }
        }
        Ok(())
    }

    fn selected<'a>(&self, ids: impl Iterator<Item = &'a String>) -> Result<Self> {
        let ids: std::collections::HashSet<_> = ids.collect();
        if ids.is_empty() || ids.iter().any(|id| !self.agents.contains_key(*id)) {
            return Err("unknown or empty selected roles");
        }
        let mut profile = self.clone();
        profile.agents.retain(|id, _| ids.contains(id));
        if profile
            .primary_agent
            .as_ref()
            .is_some_and(|id| !ids.contains(id))
        {
            profile.primary_agent = None;
        }
        Ok(profile)
    }

    fn plan(&self, draft: Draft) -> Result<Value> {
        if draft.tasks.is_empty() || draft.tasks.len() > 32 || draft.shared_data.len() > 16384 {
            return Err("invalid task draft");
        }
        let tasks: Vec<_> = draft
            .tasks
            .iter()
            .map(|t| Task {
                id: t.id.clone(),
                agent_id: t.agent_id.clone(),
                goal: t.goal.clone(),
                depends_on: t.depends_on.clone(),
            })
            .collect();
        Graph::external(&tasks, self.agents.keys().collect(), self.max_parallel)?;
        if draft.tasks.iter().any(|t| {
            !valid_name(&t.id)
                || t.goal.len() > 16384
                || credential_like(&t.goal)
                || t.handoff_from.iter().any(|s| !t.depends_on.contains(s))
                || t.handoff_from
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != t.handoff_from.len()
        }) || credential_like(&draft.shared_data)
        {
            return Err("unsafe or invalid task draft");
        }
        let agents:BTreeMap<_,_>=self.agents.iter().map(|(id,a)|(id,match a{
            AgentPreference::Http{role,profile,timeout_ms,..}=>json!({"backend":"http","role":role,"profile":profile,"timeout_ms":timeout_ms}),
            AgentPreference::Acp{role,registry_id,timeout_ms}=>json!({"backend":"acp","role":role,"registry_id":registry_id,"timeout_ms":timeout_ms}),
        })).collect();
        Ok(
            json!({"agents":agents,"max_parallel":self.max_parallel,"tasks":draft.tasks,"shared_data":draft.shared_data}),
        )
    }

    fn refs(&self) -> Vec<Value> {
        self.agents
            .iter()
            .filter_map(|(id, a)| match a {
                AgentPreference::Http {
                    url_env, key_env, ..
                } => Some(json!({"agent":id,"url_env":url_env,"key_env":key_env})),
                _ => None,
            })
            .collect()
    }
    #[cfg(all(feature = "acp", feature = "http"))]
    fn launch_args(&self, tail: &[String]) -> Result<Vec<String>> {
        let registry = if self.kind() == "http" {
            "-"
        } else {
            self.acp_registry
                .as_ref()
                .and_then(|p| p.to_str())
                .ok_or("missing ACP registry reference")?
        };
        let account = if self.kind() == "acp" {
            "-"
        } else {
            self.http_account
                .as_deref()
                .ok_or("missing HTTP account reference")?
        };
        let mut args = vec![registry.into(), "--http-account".into(), account.into()];
        for (id, a) in &self.agents {
            if let AgentPreference::Http {
                url_env, key_env, ..
            } = a
            {
                args.extend([
                    "--route".into(),
                    id.clone(),
                    url_env.clone(),
                    key_env.clone(),
                ]);
            }
        }
        args.extend_from_slice(tail);
        Ok(args)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftTask {
    id: String,
    agent_id: String,
    goal: String,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    handoff_from: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    tasks: Vec<DraftTask>,
    #[serde(default)]
    shared_data: String,
}

fn root() -> Result<PathBuf> {
    let p = if let Some(p) = env::var_os("DAGTIE_HOME") {
        PathBuf::from(p)
    } else {
        PathBuf::from(env::var_os("HOME").ok_or("local preferences directory unavailable")?)
            .join(".dagtie")
    };
    if !p.is_absolute() || p.parent().is_none() {
        return Err("preferences directory must be absolute");
    }
    Ok(p)
}

fn private_dir(p: &Path, create: bool) -> Result<bool> {
    match fs::symlink_metadata(p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !create {
                return Ok(false);
            }
            match DirBuilder::new().mode(0o700).create(p) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err("cannot create local preferences directory"),
            }
        }
        Err(_) => return Err("cannot inspect local preferences directory"),
        Ok(_) => (),
    }
    if !fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.mode() & 0o077 == 0) {
        return Err("preferences directory must be a private real directory");
    }
    Ok(true)
}

fn private_file(path: &Path, lock: bool) -> Result<Option<File>> {
    let result = OpenOptions::new()
        .read(true)
        .write(lock)
        .create(lock)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path);
    let f = match result {
        Ok(f) => f,
        Err(e) if !lock && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot open local preferences"),
    };
    if !f.metadata().is_ok_and(|m| {
        m.is_file() && m.nlink() == 1 && m.mode() & 0o077 == 0 && m.len() <= MAX_STATE
    }) {
        return Err("preferences file must be private and bounded");
    }
    Ok(Some(f))
}

fn read(p: &Path) -> Result<State> {
    if !private_dir(p, false)? {
        return Ok(State::default());
    }
    let Some(f) = private_file(&p.join("preferences.json"), false)? else {
        return Ok(State::default());
    };
    let mut data = vec![];
    f.take(MAX_STATE + 1)
        .read_to_end(&mut data)
        .map_err(|_| "cannot read preferences")?;
    if data.len() as u64 > MAX_STATE {
        return Err("preferences too large");
    }
    let state: State = serde_json::from_slice(&data).map_err(|_| "invalid preferences")?;
    if state.v != VERSION || state.profiles.len() > 32 || state.projects.len() > 128 {
        return Err("invalid preferences version or size");
    }
    for (id, s) in &state.profiles {
        if !valid_name(id) {
            return Err("invalid profile ID");
        }
        s.config.validate()?;
    }
    if state.projects.iter().any(|(p, row)| {
        p != &row.path
            || !p.is_absolute()
            || !matches!(
                row.kind.as_str(),
                "manual" | "single" | "team" | "mixed" | "acp"
            )
            || row.run.as_ref().is_some_and(|n| !valid_name(n))
            || row.profile.as_ref().is_some_and(|n| !valid_name(n))
    }) {
        return Err("invalid project index");
    }
    Ok(state)
}

fn update(f: impl FnOnce(&mut State) -> Result<()>) -> Result<()> {
    let p = root()?;
    private_dir(&p, true)?;
    let lock = private_file(&p.join("lock"), true)?.ok_or("cannot lock preferences")?;
    let mut acquired = false;
    for _ in 0..20 {
        if lock.try_lock().is_ok() {
            acquired = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if !acquired {
        return Err("local preferences are busy");
    }
    let mut state = read(&p)?;
    f(&mut state)?;
    if state.profiles.len() > 32
        || state.projects.len() > 128
        || serde_json::to_vec(&state)
            .map_err(|_| "invalid preferences")?
            .len() as u64
            > MAX_STATE
    {
        return Err("local preferences limit reached");
    }
    write_private(&p.join("preferences.json"), &state)?;
    File::open(&p)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| "cannot sync local preferences")
}

pub fn language() -> Language {
    root()
        .and_then(|p| read(&p))
        .map_or(Language::En, |s| s.language)
}

fn state() -> Result<State> {
    read(&root()?)
}

fn profile(name: &str) -> Result<TeamProfile> {
    state()?
        .profiles
        .remove(name)
        .map(|s| s.config)
        .ok_or("unknown saved team profile")
}

fn path_value(value: &str) -> Result<PathBuf> {
    let p = Path::new(value)
        .canonicalize()
        .map_err(|_| "project path unavailable")?;
    if !p.is_dir()
        || p.parent().is_none()
        || p.to_str()
            .is_none_or(|s| s.len() > 4096 || credential_like(s))
    {
        return Err("invalid project directory");
    }
    Ok(p)
}
fn project_key(s: &State, value: &str) -> Result<PathBuf> {
    let literal = PathBuf::from(value);
    if s.projects.contains_key(&literal) {
        return Ok(literal);
    }
    let p = path_value(value)?;
    if !s.projects.contains_key(&p) {
        return Err("project not in local index");
    }
    Ok(p)
}

fn record(
    path: PathBuf,
    kind: &str,
    run: Option<&str>,
    profile: Option<&str>,
    states: &[Status],
) -> Result<()> {
    let mut counts = BTreeMap::new();
    for state in states {
        let label = match state {
            Status::Pending => "pending",
            Status::Running => "running",
            Status::Succeeded => "succeeded",
            Status::Failed => "failed",
            Status::Conflict => "conflict",
            Status::Cancelled => "cancelled",
            Status::Blocked => "blocked",
        };
        *counts.entry(label.to_owned()).or_insert(0) += 1;
    }
    update(|s| {
        if profile.is_some_and(|n| !s.profiles.contains_key(n)) {
            return Err("unknown profile");
        }
        if kind == "manual"
            && profile.is_none()
            && let Some(existing) = s.projects.get_mut(&path)
        {
            existing.last_used_ms = now_ms();
            return Ok(());
        }
        let previous = s.projects.get(&path);
        let profile = profile.map(str::to_owned).or_else(|| {
            previous
                .filter(|p| p.kind == kind && p.run.as_deref() == run)
                .and_then(|p| p.profile.clone())
        });
        s.projects.insert(
            path.clone(),
            Project {
                path,
                last_used_ms: now_ms(),
                kind: kind.into(),
                run: run.map(str::to_owned),
                profile,
                status: counts,
            },
        );
        Ok(())
    })
}

pub fn record_current(kind: &str, run: Option<&str>, profile: Option<&str>, states: &[Status]) {
    if let Ok(path) = env::current_dir() {
        record_project_path(&path, kind, run, profile, states);
    }
}
pub fn record_project_path(
    path: &Path,
    kind: &str,
    run: Option<&str>,
    profile: Option<&str>,
    states: &[Status],
) {
    // Only the explicitly used Git project, never a parent directory or a scan.
    if !fs::symlink_metadata(path.join(".git")).is_ok_and(|m| m.is_dir() || m.is_file())
        || root().is_err()
    {
        return;
    }
    let result = path
        .to_str()
        .ok_or("non UTF-8 project path")
        .and_then(path_value)
        .and_then(|p| record(p, kind, run, profile, states));
    if result.is_err() {
        eprintln!("warning: local project index not saved");
    }
}

fn output(v: &Value) {
    println!("{v}");
}

pub fn entry(kind: &str, args: &[String]) -> Result<()> {
    match (kind, args) {
        ("language", [cmd]) if cmd == "show" => output(&json!({"language":state()?.language})),
        ("language", [cmd, value]) if cmd == "set" => {
            let language = match value.as_str() {
                "en" | "en-US" => Language::En,
                "zh" | "zh-CN" => Language::Zh,
                _ => return Err("select zh or en"),
            };
            update(|s| {
                s.language = language;
                Ok(())
            })?;
            output(&json!({"language":language,"saved":true}));
        }
        ("profile", [cmd, name]) if cmd == "save" => {
            if !valid_name(name) {
                return Err("invalid profile name");
            }
            let config:TeamProfile=serde_json::from_slice(&super::input()?).map_err(|_|"invalid profile; use only environment references and approved ACP registry path")?;
            config.validate()?;
            update(|s| {
                s.profiles.insert(
                    name.clone(),
                    SavedProfile {
                        modified_ms: now_ms(),
                        config,
                    },
                );
                Ok(())
            })?;
            output(&json!({"profile":name,"saved":true}));
        }
        ("profile", [cmd]) if cmd == "presets" => {
            let zh = language() == Language::Zh;
            let roles = [
                ("frontend", if zh { "前端" } else { "Frontend" }),
                ("backend", if zh { "后端" } else { "Backend" }),
                ("assistant", if zh { "辅助" } else { "Assistant" }),
                ("review", if zh { "审查" } else { "Review" }),
            ];
            output(
                &json!({"roles":roles.into_iter().map(|(id,label)|json!({"id":id,"label":label,"backend":null})).collect::<Vec<_>>(),
                "custom_roles_allowed":true}),
            );
        }
        ("profile", [cmd]) if cmd == "list" => {
            let profiles:Vec<_>=state()?.profiles.into_iter().map(|(name,p)|json!({"name":name,"agents":p.config.agents.len(),"kind":p.config.kind(),"max_parallel":p.config.max_parallel,"modified_ms":p.modified_ms})).collect();
            output(&json!({"profiles":profiles}));
        }
        ("profile", [cmd, name]) if cmd == "show" => {
            output(&json!({"profile":name,"config":profile(name)?}))
        }
        ("profile", [cmd, name]) if cmd == "remove" => {
            update(|s| {
                s.profiles.remove(name).ok_or("unknown profile")?;
                Ok(())
            })?;
            output(&json!({"profile":name,"removed":true}));
        }
        ("profile", [cmd, name]) if cmd == "render" => {
            let p = profile(name)?;
            let draft: Draft =
                serde_json::from_slice(&super::input()?).map_err(|_| "invalid task draft")?;
            let p = p.selected(draft.tasks.iter().map(|t| &t.agent_id))?;
            output(
                &json!({"profile":name,"kind":p.kind(),"plan":p.plan(draft)?,"http_account":p.http_account,
                "acp_registry":p.acp_registry,"http_routes":p.refs()}),
            );
        }
        ("projects", [cmd]) if cmd == "list" => {
            let mut entries: Vec<_> = state()?.projects.into_values().collect();
            entries.sort_by_key(|p| std::cmp::Reverse(p.last_used_ms));
            output(&json!({"projects":entries}));
        }
        ("projects", [cmd, path]) if cmd == "remember" => {
            record(path_value(path)?, "manual", None, None, &[])?;
            output(&json!({"remembered":true}));
        }
        ("projects", [cmd, path]) if cmd == "forget" => {
            update(|s| {
                let p = project_key(s, path)?;
                s.projects.remove(&p);
                Ok(())
            })?;
            output(&json!({"forgotten":true,"project_files_deleted":false}));
        }
        #[cfg(all(feature = "acp", feature = "http"))]
        ("projects", [cmd, path, tail @ ..]) if cmd == "resume" => {
            let s = state()?;
            let p = project_key(&s, path)?;
            let row = &s.projects[&p];
            let (Some(run), Some(profile)) = (&row.run, &row.profile) else {
                return Err("project has no saved-profile run; use its original resume command");
            };
            if row.kind != "mixed" || path_value(p.to_str().ok_or("invalid project path")?)? != p {
                return Err("project not eligible for saved-profile resume");
            }
            let mut args = vec!["resume-profile".into(), run.clone(), profile.clone()];
            args.extend_from_slice(tail);
            env::set_current_dir(&p).map_err(|_| "cannot open indexed project")?;
            return crate::mixed::entry(&args);
        }
        _ => {
            return Err(
                "expected language show/set, profile save/list/show/remove/render, or projects list/remember/forget/resume",
            );
        }
    }
    Ok(())
}

#[cfg(all(feature = "acp", feature = "http"))]
pub fn mixed_profile(
    name: &str,
    tail: &[String],
    selected: Option<Vec<String>>,
) -> Result<(Vec<String>, Option<Vec<u8>>)> {
    let full = profile(name)?;
    if let Some(ids) = selected {
        let p = full.selected(ids.iter())?;
        return Ok((p.launch_args(tail)?, None));
    }
    let draft: Draft =
        serde_json::from_slice(&super::input()?).map_err(|_| "invalid task draft")?;
    let p = full.selected(draft.tasks.iter().map(|t| &t.agent_id))?;
    let args = p.launch_args(tail)?;
    let plan = serde_json::to_vec(&p.plan(draft)?).map_err(|_| "cannot render mixed profile")?;
    Ok((args, Some(plan)))
}
