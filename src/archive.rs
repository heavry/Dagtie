//! Local, opt-in raw context snapshots. Never written to the event journal.
use crate::{
    history::LocalCounter,
    summary::{Audit, Config, State},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub v: u8,
    pub name: String,
    pub generation: u64,
    pub restored_from: Option<u64>,
    pub config: Config,
    pub state: State,
    pub tools: Option<Value>,
    pub audit: Option<Audit>,
}

fn path(name: &str, n: u64) -> Result<String, &'static str> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || n == 0
    {
        return Err("invalid archive name or generation");
    }
    Ok(format!(".agent-context-{name}.{n}.json"))
}

/// Stable checksum for detecting accidental damage to local snapshots.
pub fn checksum(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325, |n, b| {
        (n ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    checksum: u64,
    snapshot: Snapshot,
}

impl Snapshot {
    pub fn load(name: &str, n: u64) -> Result<Self, &'static str> {
        let f = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path(name, n)?)
            .map_err(|_| "cannot open snapshot")?;
        let meta = f.metadata().map_err(|_| "cannot inspect snapshot")?;
        if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
            return Err("expected a private regular file");
        }
        let mut bytes = Vec::new();
        f.take((LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "cannot read snapshot")?;
        if bytes.len() > LIMIT {
            return Err("snapshot too large");
        }
        let envelope: Envelope =
            serde_json::from_slice(&bytes).map_err(|_| "malformed snapshot")?;
        let s = envelope.snapshot;
        if s.v != 1
            || s.name != name
            || s.generation != n
            || checksum(&serde_json::to_vec(&s).map_err(|_| "invalid snapshot")?)
                != envelope.checksum
        {
            return Err("snapshot integrity mismatch");
        }
        s.state.history.validate()?;
        if let Some(a) = &s.audit {
            let report = s
                .state
                .render(&s.config, s.tools.as_ref(), &LocalCounter)?
                .1;
            if report != a.after || s.state.revisions.len() != a.revision {
                return Err("snapshot audit mismatch");
            }
        }
        Ok(s)
    }

    pub fn next(name: &str, base: u64) -> Result<u64, &'static str> {
        let n = base.checked_add(1).ok_or("generation overflow")?;
        if fs::symlink_metadata(path(name, n)?).is_ok() {
            return Err("snapshot version conflict");
        }
        if base != 0 && !fs::symlink_metadata(path(name, base)?).is_ok_and(|m| m.is_file()) {
            return Err("missing base snapshot");
        }
        Ok(n)
    }

    /// Hard-link publication prevents partial reads and competing writes to the same generation.
    pub fn publish(&self) -> Result<(), &'static str> {
        let dest = path(&self.name, self.generation)?;
        let hash = checksum(&serde_json::to_vec(self).map_err(|_| "snapshot encoding failed")?);
        #[derive(Serialize)]
        struct Record<'a> {
            checksum: u64,
            snapshot: &'a Snapshot,
        }
        let data = serde_json::to_vec(&Record {
            checksum: hash,
            snapshot: self,
        })
        .map_err(|_| "snapshot encoding failed")?;
        if data.len() > LIMIT {
            return Err("snapshot too large");
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "clock error")?
            .as_nanos();
        let tmp = format!("{dest}.{}.{stamp}.tmp", std::process::id());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|_| "cannot create temporary snapshot")?;
        let result = file
            .write_all(&data)
            .and_then(|_| file.sync_all())
            .map_err(|_| "snapshot write failed")
            .and_then(|_| {
                fs::hard_link(&tmp, &dest)
                    .map_err(|_| "snapshot publish failed or version conflict")
            });
        let _ = fs::remove_file(tmp);
        result
    }
}
