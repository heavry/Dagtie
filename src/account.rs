//! Project-local HTTP spending. A lease is held across transport, never the state lock.
use rust_agent_cli_dev::{
    archive::checksum,
    billing::{Budget, Kind, Totals},
    context::Profile,
    protocol::Usage,
    workspace::{Result, valid_name},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const IO: &str = "budget storage unavailable, check budget status";
const INVALID: &str = "invalid budget state";
const MAX: usize = 4 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hold {
    model: String,
    kind: Kind,
    ceiling_nusd: u64,
    pid: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    v: u8,
    policy: Budget,
    spent_nusd: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary_settlements: Option<Totals>,
    next_id: u64,
    holds: BTreeMap<u64, Hold>,
    reconciled_nusd: BTreeMap<u64, (String, u64)>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record<T> {
    checksum: u64,
    state: T,
}

fn add(x: u64, y: u64) -> Result<u64> {
    x.checked_add(y).ok_or("budget overflow")
}

impl State {
    fn checksum(&self) -> Result<u64> {
        Ok(checksum(&serde_json::to_vec(self).map_err(|_| INVALID)?))
    }

    fn totals(&self) -> Result<(u64, u64)> {
        let spent = self.spent_nusd.values().copied().try_fold(0, add)?;
        let held = self
            .holds
            .values()
            .map(|h| h.ceiling_nusd)
            .try_fold(0, add)?;
        Ok((spent, held))
    }

    fn fits(&self, model: &str, ceiling: u64) -> Result<bool> {
        let (spent, held) = self.totals()?;
        if add(add(spent, held)?, ceiling)? > self.policy.project_nusd.ok_or(INVALID)? {
            return Ok(false);
        }
        if let Some(limit) = self.policy.model_nusd.get(model) {
            let used = self.spent_nusd.get(model).copied().unwrap_or_default();
            let held = self
                .holds
                .values()
                .filter(|h| h.model == model)
                .map(|h| h.ceiling_nusd)
                .try_fold(0, add)?;
            return Ok(add(add(used, held)?, ceiling)? <= *limit);
        }
        Ok(true)
    }

    fn finish(&mut self, id: u64, cost: u64, usage: Option<Usage>, manual: bool) -> Result<()> {
        let hold = self.holds.remove(&id).ok_or("no such open reservation")?;
        let spent = self.spent_nusd.entry(hold.model.clone()).or_default();
        *spent = add(*spent, cost)?;
        self.totals()?;
        if hold.kind == Kind::Summary && (manual || usage.is_some()) {
            self.summary_settlements
                .get_or_insert_default()
                .record_usage(usage, Some(cost))?;
        }
        if manual {
            self.reconciled_nusd.insert(id, (hold.model, cost));
        }
        Ok(())
    }
}

fn private(path: &Path, create: bool) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(create)
        .mode(0o600)
        .create_new(create)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| IO)?;
    let m = f.metadata().map_err(|_| IO)?;
    if !m.is_file() || m.nlink() != 1 || m.mode() & 0o077 != 0 {
        return Err(IO);
    }
    Ok(f)
}

fn directory(name: &str) -> Result<PathBuf> {
    if !valid_name(name) {
        return Err("invalid budget name");
    }
    Ok(PathBuf::from(format!(".agent-budget-{name}")))
}

fn save(dir: &Path, state: &State) -> Result<()> {
    let bytes = serde_json::to_vec(&Record {
        checksum: state.checksum()?,
        state,
    })
    .map_err(|_| INVALID)?;
    if bytes.len() > MAX {
        return Err("budget state too large");
    }
    let tmp = dir.join("state.tmp");
    if let Err(e) = fs::remove_file(&tmp)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(IO);
    }
    let mut f = private(&tmp, true)?;
    f.write_all(&bytes)
        .and_then(|_| f.sync_all())
        .and_then(|_| fs::rename(tmp, dir.join("state.json")))
        .and_then(|_| File::open(dir)?.sync_all())
        .map_err(|_| IO)
}

fn load(dir: &Path) -> Result<(File, State)> {
    let m = dir.symlink_metadata().map_err(|_| IO)?;
    if !m.is_dir() || m.mode() & 0o077 != 0 {
        return Err(IO);
    }
    let lock = private(&dir.join("lock"), false)?;
    lock.lock().map_err(|_| IO)?;
    let mut data = vec![];
    private(&dir.join("state.json"), false)?
        .take(MAX as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| IO)?;
    let Record { checksum, state }: Record<State> =
        serde_json::from_slice(&data).map_err(|_| INVALID)?;
    if data.len() > MAX
        || state.v != 1
        || state.policy.project_nusd.is_none()
        || checksum != state.checksum()?
    {
        return Err(INVALID);
    }
    Ok((lock, state))
}

fn lease(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("lease-{id}"))
}

// A closed lease proves only that its owner stopped, never that a request was free.
fn orphaned(dir: &Path, state: &State) -> Result<Vec<u64>> {
    let mut ids = vec![];
    for &id in state.holds.keys() {
        match private(&lease(dir, id), false)?.try_lock() {
            Ok(()) => ids.push(id),
            Err(TryLockError::WouldBlock) => (),
            Err(_) => return Err(IO),
        }
    }
    Ok(ids)
}

#[derive(Clone)]
pub struct Account {
    dir: PathBuf,
    pub policy: Budget,
}

impl Account {
    pub fn open(name: &str) -> Result<Self> {
        let dir = directory(name)?;
        let (_, state) = load(&dir)?;
        Ok(Self {
            dir,
            policy: state.policy,
        })
    }

    #[cfg(feature = "acp")]
    pub fn ready(&self) -> Result<bool> {
        let (_lock, state) = load(&self.dir)?;
        Ok(orphaned(&self.dir, &state)?.is_empty() && self.policy.rates == state.policy.rates)
    }

    pub fn reserve(&self, p: &Profile, kind: Kind) -> Result<Option<Ticket>> {
        let dir = &self.dir;
        let (_lock, mut state) = load(dir)?;
        let ceiling = self.policy.ceiling(p)?.ok_or("missing budget rate")?;
        if self.policy.rates != state.policy.rates {
            return Err("budget rates changed");
        }
        if !orphaned(dir, &state)?.is_empty() || !state.fits(&p.model, ceiling)? {
            return Ok(None);
        }
        let id = state.next_id;
        state.next_id = add(id, 1)?;
        if state
            .holds
            .insert(
                id,
                Hold {
                    model: p.model.clone(),
                    kind,
                    ceiling_nusd: ceiling,
                    pid: std::process::id(),
                },
            )
            .is_some()
        {
            return Err(INVALID);
        }
        let path = lease(dir, id);
        // A crash before state publication can leave an unused lease at next_id.
        if path.try_exists().map_err(|_| IO)? {
            private(&path, false)?.try_lock().map_err(|_| IO)?;
            fs::remove_file(&path).map_err(|_| IO)?;
        }
        let file = private(&path, true)?;
        file.try_lock().map_err(|_| IO)?;
        save(dir, &state)?;
        Ok(Some(Ticket {
            dir: dir.clone(),
            id,
            _lease: file,
            started: false,
        }))
    }
}

pub struct Ticket {
    dir: PathBuf,
    id: u64,
    _lease: File,
    started: bool,
}

impl Ticket {
    pub fn start(&mut self) -> Result<()> {
        let (_lock, state) = load(&self.dir)?;
        if !state.holds.contains_key(&self.id) || !orphaned(&self.dir, &state)?.is_empty() {
            return Err("unresolved HTTP spending");
        }
        self.started = true;
        Ok(())
    }

    pub fn settle(self, usage: Option<Usage>) -> Result<()> {
        let (_lock, mut state) = load(&self.dir)?;
        let hold = state.holds.get(&self.id).ok_or(INVALID)?;
        let cost = state
            .policy
            .price(&hold.model, usage)?
            .filter(|n| *n <= hold.ceiling_nusd)
            .ok_or("unknown or excessive HTTP charge")?;
        self.finish(&mut state, cost, usage)
    }

    fn finish(&self, state: &mut State, cost: u64, usage: Option<Usage>) -> Result<()> {
        state.finish(self.id, cost, usage, false)?;
        save(&self.dir, state)?;
        let _ = fs::remove_file(lease(&self.dir, self.id));
        Ok(())
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.started
            && let Ok((_lock, mut state)) = load(&self.dir)
        {
            let _ = self.finish(&mut state, 0, None);
        }
    }
}

pub(crate) fn init_policy(name: &str, policy: Budget) -> Result<()> {
    init_policy_at(&directory(name)?, policy)
}

pub(crate) fn list_local() -> Vec<String> {
    let Ok(entries) = fs::read_dir(".") else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|n| n.strip_prefix(".agent-budget-").map(str::to_owned))
        .filter(|n| valid_name(n))
        .collect();
    names.sort();
    names
}

pub(crate) fn status_report(name: &str) -> Result<serde_json::Value> {
    let dir = directory(name)?;
    let (_lock, state) = load(&dir)?;
    let unresolved = orphaned(&dir, &state)?;
    drop(_lock);
    let (spent, held) = state.totals()?;
    let available = state
        .policy
        .project_nusd
        .filter(|_| unresolved.is_empty())
        .map(|n| n.saturating_sub(spent).saturating_sub(held));
    Ok(json!({
        "account": name,
        "spent_nusd": spent,
        "reserved_nusd": held,
        "available_nusd": available,
        "unresolved": unresolved,
        "state": state
    }))
}

fn init_policy_at(dir: &Path, policy: Budget) -> Result<()> {
    if policy.project_nusd.is_none()
        || policy.rates.is_empty()
        || policy
            .model_nusd
            .keys()
            .any(|m| !policy.rates.contains_key(m))
        || policy
            .rates
            .iter()
            .any(|(m, r)| !super::http::valid_model(m, 1) || r.input == 0 || r.output == 0)
    {
        return Err("expected project cap and positive input/output rates for each model");
    }
    DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .map_err(|_| "budget exists or cannot be created")?;
    let lock = private(&dir.join("lock"), true)?;
    lock.lock().map_err(|_| IO)?;
    save(
        dir,
        &State {
            v: 1,
            policy,
            spent_nusd: BTreeMap::new(),
            summary_settlements: None,
            next_id: 1,
            holds: BTreeMap::new(),
            reconciled_nusd: BTreeMap::new(),
        },
    )?;
    Ok(())
}

pub fn entry(args: &[String]) -> Result<()> {
    let [cmd, name, rest @ ..] = args else {
        return Err("expected budget command and name");
    };
    let dir = directory(name)?;
    if cmd == "init" && rest.is_empty() {
        let policy: Budget =
            serde_json::from_slice(&super::input()?).map_err(|_| "invalid budget")?;
        init_policy(name, policy)?;
    }
    let patch = if cmd == "limits" && rest.is_empty() {
        Some(serde_json::from_slice::<Budget>(&super::input()?).map_err(|_| "invalid limits")?)
    } else {
        None
    };
    let (_lock, mut state) = load(&dir)?;
    let mut unresolved = orphaned(&dir, &state)?;
    match (cmd.as_str(), rest) {
        ("init" | "status", []) => (),
        ("reconcile", [id, flag, value]) if flag == "--confirmed-nusd" => {
            let id = id.parse().map_err(|_| "invalid reservation")?;
            if !unresolved.contains(&id) {
                return Err("expected an inactive unresolved reservation");
            }
            state.finish(id, value.parse().map_err(|_| "invalid amount")?, None, true)?;
            save(&dir, &state)?;
            let _ = fs::remove_file(lease(&dir, id));
            unresolved.retain(|&n| n != id);
        }
        ("limits", []) => {
            let patch = patch.ok_or("missing limits")?;
            if !patch.rates.is_empty()
                || !state.holds.is_empty()
                || patch
                    .model_nusd
                    .keys()
                    .any(|m| !state.policy.rates.contains_key(m))
            {
                return Err("limits require idle account and unchanged rates");
            }
            state.policy.model_nusd.extend(patch.model_nusd);
            if patch.project_nusd.is_some() {
                state.policy.project_nusd = patch.project_nusd;
            }
            save(&dir, &state)?;
        }
        _ => return Err("invalid budget command, see --help"),
    }
    drop(_lock);
    let (spent, held) = state.totals()?;
    let available = state
        .policy
        .project_nusd
        .filter(|_| unresolved.is_empty())
        .map(|n| n.saturating_sub(spent).saturating_sub(held));
    println!(
        "{}",
        json!({
            "account":name, "spent_nusd":spent, "reserved_nusd":held, "available_nusd":available,
            "unresolved":unresolved,"state":state
        })
    );
    Ok(())
}
