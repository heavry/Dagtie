use crate::workspace::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    time::{SystemTime, UNIX_EPOCH},
};

pub const FILE: &str = ".agent-plugins.json";
const LIMIT: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    CountWords,
    CountChars,
    RunFinished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub abi: u8,
    pub id: String,
    pub version: String,
    pub capabilities: Vec<Capability>,
}

fn identifier(s: &str) -> bool {
    s.len() <= 32
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Manifest {
    fn pin(&self) -> String {
        format!("{}@{}", self.id, self.version)
    }
    fn validate(&self) -> Result<()> {
        let mut parts = self.version.split('.');
        if self.abi != 1
            || !identifier(&self.id)
            || !(0..3).all(|_| {
                parts
                    .next()
                    .is_some_and(|s| s.parse::<u16>().is_ok_and(|n| n.to_string() == s))
            })
            || parts.next().is_some()
            || self.capabilities.is_empty()
            || self.capabilities.len() > 2
            || self.capabilities.len() == 2
                && self
                    .capabilities
                    .iter()
                    .filter(|&&c| c == Capability::RunFinished)
                    .count()
                    != 1
        {
            return Err("unsupported plugin manifest, ABI or capabilities");
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub manifest: Manifest,
    pub project: bool,
    pub agents: BTreeMap<String, bool>,
}
impl Entry {
    pub fn enabled(&self, agent: &str) -> bool {
        self.agents.get(agent).copied().unwrap_or(self.project)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Enable,
    Disable,
    Select,
    Tool,
    Hook,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Started,
    Ok,
    Denied,
    Timeout,
    Error,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Audit {
    pub at_ms: u64,
    pub pin: String,
    pub agent: Option<String>,
    pub action: Action,
    pub status: Status,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub entries: BTreeMap<String, Entry>,
    pub recent: Vec<Audit>,
}

fn read(path: &str, private: bool) -> Result<Option<Vec<u8>>> {
    let f = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if private && e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot open plugin file"),
    };
    let meta = f.metadata().map_err(|_| "plugin metadata unavailable")?;
    let limit = if private { LIMIT } else { 4096 };
    if !meta.is_file() || private && (meta.mode() & 0o077 != 0 || meta.nlink() != 1) {
        return Err("unsafe plugin file");
    }
    let mut data = vec![];
    f.take(limit as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| "plugin read failed")?;
    if data.len() > limit {
        return Err("plugin file too large");
    }
    Ok(Some(data))
}

fn inspect(path: &str) -> Result<Manifest> {
    let m: Manifest = serde_json::from_slice(&read(path, false)?.ok_or("missing manifest")?)
        .map_err(|_| "invalid manifest")?;
    m.validate()?;
    Ok(m)
}

pub fn load() -> Result<Registry> {
    let Some(bytes) = read(FILE, true)? else {
        return Ok(Registry::default());
    };
    let r: Registry = serde_json::from_slice(&bytes).map_err(|_| "invalid plugin state")?;
    if r.entries.len() > 64
        || r.recent.len() > 128
        || r.entries.iter().any(|(k, e)| {
            e.manifest.validate().is_err()
                || e.manifest.pin() != *k
                || e.agents.len() > 64
                || !e.agents.keys().all(|s| identifier(s))
        })
        || r.recent.iter().any(|a| {
            !r.entries.contains_key(&a.pin) || a.agent.as_ref().is_some_and(|s| !identifier(s))
        })
    {
        return Err("invalid plugin state");
    }
    Ok(r)
}

fn update(
    pin: &str,
    agent: Option<&str>,
    action: Action,
    change: impl FnOnce(&mut Registry) -> Result<Status>,
) -> Result<()> {
    if agent.is_some_and(|s| !identifier(s)) {
        return Err("invalid plugin agent");
    }
    // Keep the lock on a separate inode while replacing the snapshot.
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(".agent-plugins.lock")
        .map_err(|_| "cannot open plugin lock")?;
    if !lock
        .metadata()
        .is_ok_and(|m| m.is_file() && m.nlink() == 1 && m.mode() & 0o077 == 0)
    {
        return Err("unsafe plugin lock");
    }
    lock.try_lock().map_err(|_| "plugin registry busy")?;
    let mut r = load()?;
    let status = change(&mut r)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "clock error")?;
    if r.recent.len() == 128 {
        r.recent.remove(0);
    }
    r.recent.push(Audit {
        at_ms: stamp.as_millis() as u64,
        pin: pin.into(),
        agent: agent.map(String::from),
        action,
        status,
    });
    let bytes = serde_json::to_vec(&r).map_err(|_| "cannot encode plugin state")?;
    if bytes.len() > LIMIT
        || r.entries.len() > 64
        || r.entries.values().any(|e| e.agents.len() > 64)
    {
        return Err("plugin registry full");
    }
    let tmp = format!("{FILE}.{}.{}", std::process::id(), stamp.as_nanos());
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|_| "cannot stage plugin state")?;
    if file
        .write_all(&bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&tmp, FILE))
        .is_err()
    {
        let _ = fs::remove_file(tmp);
        return Err("cannot publish plugin state");
    }
    if matches!(status, Status::Denied) {
        return Err("plugin disabled or changed");
    }
    Ok(())
}

fn configure(pin: &str, agent: Option<&str>, manifest: Option<Manifest>) -> Result<()> {
    let on = manifest.is_some();
    update(
        pin,
        agent,
        if on { Action::Enable } else { Action::Disable },
        |r| {
            if let Some(m) = manifest {
                if m.pin() != pin {
                    return Err("explicit pin must match manifest");
                }
                let entry = r.entries.entry(pin.into()).or_insert_with(|| Entry {
                    manifest: m.clone(),
                    project: false,
                    agents: BTreeMap::new(),
                });
                if entry.manifest != m {
                    return Err("pin already bound to a different manifest");
                }
            }
            let e = r.entries.get_mut(pin).ok_or("unknown plugin pin")?;
            if let Some(id) = agent {
                e.agents.insert(id.into(), on);
            } else {
                e.project = on;
                if !on {
                    e.agents.retain(|_, enabled| !*enabled);
                }
            }
            Ok(Status::Ok)
        },
    )
}

pub fn cli(args: &[String]) -> Result<()> {
    let print = |s: serde_json::Result<String>| {
        println!("{}", s.map_err(|_| "plugin display failed")?);
        Ok(())
    };
    let (args, agent) = match args {
        [rest @ .., flag, id] if flag == "--agent" => (rest, Some(id.as_str())),
        _ => (args, None),
    };
    match args {
        [cmd] if cmd == "list" && agent.is_none() => print(serde_json::to_string(&load()?)),
        [cmd, file] if cmd == "inspect" && agent.is_none() => {
            print(serde_json::to_string(&inspect(file)?))
        }
        [cmd, file, flag, pin] if cmd == "enable" && flag == "--pin" => {
            configure(pin, agent, Some(inspect(file)?))
        }
        [cmd, pin] if cmd == "call" => {
            let binding = Binding::open(pin, agent.unwrap_or("a"))?;
            let mut text = String::new();
            std::io::stdin()
                .take(wire::TEXT as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|_| "invalid plugin text")?;
            let result = binding
                .call(text, Instant::now() + Duration::from_secs(1))
                .map_err(|_| "plugin call failed")?;
            println!("{result}");
            Ok(())
        }
        [cmd, pin] if cmd == "disable" => configure(pin, agent, None),
        _ => Err("invalid plugin command, see --help"),
    }
}

mod wire;
use crate::protocol::Failure;
use std::time::{Duration, Instant};
use wire::Request;
pub(crate) use wire::TEXT;
pub use wire::serve;

#[derive(Clone)]
pub struct Binding {
    pub(crate) manifest: Manifest,
    pub(crate) agent: String,
}
impl Binding {
    pub fn open(pin: &str, agent: &str) -> Result<Self> {
        if !identifier(agent) {
            return Err("invalid plugin agent");
        }
        let entry = load()?.entries.remove(pin).ok_or("unknown plugin pin")?;
        if !entry.enabled(agent) {
            update(pin, Some(agent), Action::Select, |r| {
                r.entries.get(pin).ok_or("unknown plugin pin")?;
                Ok(Status::Denied)
            })?;
            return Err("plugin disabled");
        }
        Ok(Self {
            manifest: entry.manifest,
            agent: agent.into(),
        })
    }

    pub fn name(&self) -> String {
        format!("plugin_{}", self.manifest.id)
    }
    pub(crate) fn description(&self) -> Option<&'static str> {
        match self.tool()? {
            Capability::CountWords => {
                Some("Count whitespace-separated words in up to 1024 UTF-8 bytes.")
            }
            Capability::CountChars => {
                Some("Count Unicode scalar values in up to 1024 UTF-8 bytes.")
            }
            Capability::RunFinished => None,
        }
    }
    pub(crate) fn tool(&self) -> Option<Capability> {
        self.manifest
            .capabilities
            .iter()
            .copied()
            .find(|c| *c != Capability::RunFinished)
    }

    pub fn call(&self, text: String, deadline: Instant) -> std::result::Result<String, Failure> {
        if text.len() > wire::TEXT {
            return Err(Failure::Limit);
        }
        let body = match self.tool() {
            Some(Capability::CountWords) => Request::CountWords { text },
            Some(Capability::CountChars) => Request::CountChars { text },
            _ => return Err(Failure::Permission),
        };
        self.invoke(body, deadline)
    }

    pub fn finished(&self, success: bool) -> std::result::Result<(), Failure> {
        if self
            .manifest
            .capabilities
            .contains(&Capability::RunFinished)
        {
            self.invoke(
                Request::RunFinished { success },
                Instant::now() + Duration::from_secs(1),
            )?;
        }
        Ok(())
    }

    fn invoke(&self, body: Request, deadline: Instant) -> std::result::Result<String, Failure> {
        let pin = self.manifest.pin();
        let action = if matches!(body, Request::RunFinished { .. }) {
            Action::Hook
        } else {
            Action::Tool
        };
        let record = |status| {
            update(&pin, Some(&self.agent), action, |r| {
                let entry = r.entries.get(&pin).ok_or("missing pin")?;
                if matches!(status, Status::Started)
                    && (!entry.enabled(&self.agent) || entry.manifest != self.manifest)
                {
                    return Ok(Status::Denied);
                }
                Ok(status)
            })
        };
        record(Status::Started).map_err(|_| Failure::Permission)?;
        let result = wire::invoke(&self.manifest, body, deadline);
        record(match result {
            Ok(_) => Status::Ok,
            Err(Failure::Timeout) => Status::Timeout,
            Err(_) => Status::Error,
        })
        .map_err(|_| Failure::Io)?;
        result
    }
}
