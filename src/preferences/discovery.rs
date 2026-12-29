//! Read-only detection of locally installed AI coding agents and private
//! management of approved ACP v1 registry entries under `~/.dagtie/`.
//! Never executes detected binaries or reads their login/OAuth state.
use super::{credential_like, private_dir, private_file, root};
use rust_agent_cli_dev::{
    worker::write_private,
    workspace::{Result, valid_name},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const MAX_REGISTRY_BYTES: u64 = 65_536;
const MANAGED_FILE: &str = "acp-agents.json";
const ADAPTERS_DIR: &str = "adapters";
const ALLOWED_ADAPTER_PACKAGES: [&str; 2] = [
    "@agentclientprotocol/codex-acp",
    "@agentclientprotocol/claude-agent-acp",
];
const NPM_SAFE_ENV: [&str; 16] = [
    "HOME",
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "SSL_CERT_FILE",
    "NODE_EXTRA_CA_CERTS",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];
const SAFE_INHERIT_ENV: [&str; 10] = [
    "HOME",
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
];

#[derive(Clone, Debug)]
pub(super) struct ReadyAgent {
    pub id: &'static str,
    pub label: &'static str,
    pub cmd_name: &'static str,
    pub binary: PathBuf,
    pub display_path: PathBuf,
    pub args: Vec<String>,
    pub default_timeout_ms: u64,
}

#[derive(Clone, Debug)]
pub(super) struct DetectedCli {
    pub label: &'static str,
    pub binary: PathBuf,
    pub adapter_package: Option<&'static str>,
    pub note_en: &'static str,
    pub note_zh: &'static str,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ScanResult {
    pub ready: Vec<ReadyAgent>,
    pub needs_adapter: Vec<DetectedCli>,
}

impl ScanResult {
    pub fn installable(&self) -> Vec<&DetectedCli> {
        self.needs_adapter
            .iter()
            .filter(|c| c.adapter_package.is_some())
            .collect()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ManagedEntry {
    pub binary: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub inherit_env: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_level: Option<String>,
    pub timeout_ms: u64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManagedRegistry {
    agents: BTreeMap<String, ManagedEntry>,
}

struct AcpSpec {
    id: &'static str,
    label: &'static str,
    bins: &'static [&'static str],
    extra_paths: &'static [&'static str],
    args: &'static [&'static str],
    timeout_ms: u64,
}

struct CliSpec {
    label: &'static str,
    superseded_by: Option<&'static str>,
    adapter_package: Option<&'static str>,
    bins: &'static [&'static str],
    extra_paths: &'static [&'static str],
    note_en: &'static str,
    note_zh: &'static str,
}

const ACP_SPECS: &[AcpSpec] = &[
    AcpSpec {
        id: "antigravity",
        label: "Antigravity",
        bins: &["agy"],
        extra_paths: &[
            "/Applications/Antigravity.app/Contents/Resources/app/bin/agy",
            "~/.gemini/antigravity/bin/agy",
        ],
        args: &["acp", "--process-per-session"],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "opencode",
        label: "OpenCode",
        bins: &["opencode"],
        extra_paths: &[],
        args: &["acp"],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "hermes",
        label: "Hermes Agent",
        bins: &["hermes"],
        extra_paths: &[],
        args: &["acp"],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "gemini",
        label: "Gemini CLI",
        bins: &["gemini"],
        extra_paths: &[],
        args: &["--experimental-acp"],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "claude-acp",
        label: "Claude Code (ACP)",
        bins: &["claude-agent-acp", "claude-code-acp"],
        extra_paths: &[],
        args: &[],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "codex-acp",
        label: "Codex (ACP)",
        bins: &["codex-acp"],
        extra_paths: &[],
        args: &[],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "goose",
        label: "Goose",
        bins: &["goose"],
        extra_paths: &[],
        args: &["acp"],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "kiro",
        label: "Kiro CLI",
        bins: &["kiro-cli"],
        extra_paths: &[],
        args: &["acp"],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "auggie",
        label: "Auggie",
        bins: &["auggie"],
        extra_paths: &[],
        args: &["--acp"],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "kimi",
        label: "Kimi CLI",
        bins: &["kimi"],
        extra_paths: &[],
        args: &["acp"],
        timeout_ms: 120_000,
    },
    AcpSpec {
        id: "qwen",
        label: "Qwen Code",
        bins: &["qwen"],
        extra_paths: &[],
        args: &["--acp"],
        timeout_ms: 120_000,
    },
];

const CLI_SPECS: &[CliSpec] = &[
    CliSpec {
        label: "Codex CLI",
        superseded_by: Some("codex-acp"),
        adapter_package: Some("@agentclientprotocol/codex-acp"),
        bins: &["codex"],
        extra_paths: &[
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
        ],
        note_en: "Install @agentclientprotocol/codex-acp",
        note_zh: "安装 @agentclientprotocol/codex-acp 后直连",
    },
    CliSpec {
        label: "Claude Code",
        superseded_by: Some("claude-acp"),
        adapter_package: Some("@agentclientprotocol/claude-agent-acp"),
        bins: &["claude"],
        extra_paths: &["~/.local/bin/claude"],
        note_en: "Install @agentclientprotocol/claude-agent-acp",
        note_zh: "安装 @agentclientprotocol/claude-agent-acp 后直连",
    },
    CliSpec {
        label: "Grok Build",
        superseded_by: None,
        adapter_package: None,
        bins: &[],
        extra_paths: &["~/.grok/bin/agent"],
        note_en: "No ACP v1 mode yet",
        note_zh: "暂未提供 ACP 接口",
    },
    CliSpec {
        label: "Aider",
        superseded_by: None,
        adapter_package: None,
        bins: &["aider"],
        extra_paths: &[],
        note_en: "No ACP v1 mode yet",
        note_zh: "暂未提供 ACP 接口",
    },
];

pub(super) fn managed_registry_path() -> Result<PathBuf> {
    Ok(root()?.join(MANAGED_FILE))
}

pub(super) fn adapters_dir() -> Result<PathBuf> {
    Ok(root()?.join(ADAPTERS_DIR))
}

pub(super) fn find_npm() -> Option<PathBuf> {
    let dirs = search_dirs();
    for dir in &dirs {
        let candidate = dir.join("npm");
        if verify_executable(&candidate).is_some() {
            return Some(candidate);
        }
    }
    None
}

/// Installs operator-approved official `@agentclientprotocol/*` adapters into
/// private `~/.dagtie/adapters` (never requires sudo, never alters global npm).
pub(super) fn install_adapters(packages: &[&str]) -> Result<()> {
    if packages.is_empty()
        || packages
            .iter()
            .any(|p| !ALLOWED_ADAPTER_PACKAGES.contains(p))
    {
        return Err("only verified official ACP adapter packages are allowed");
    }
    let npm = find_npm().ok_or("npm not found; please install Node.js/npm first")?;
    let base = root()?;
    private_dir(&base, true)?;
    let prefix = base.join(ADAPTERS_DIR);
    private_dir(&prefix, true)?;
    let prefix_str = prefix.to_str().ok_or("non UTF-8 adapter directory")?;

    let mut cmd = Command::new(&npm);
    cmd.args(["--prefix", prefix_str, "install", "--no-audit", "--no-fund"])
        .args(packages)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in NPM_SAFE_ENV {
        if let Some(val) = env::var_os(name) {
            cmd.env(name, val);
        }
    }
    let mut child = cmd.spawn().map_err(|_| "cannot launch npm installer")?;
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err("npm adapter install failed; check network or npm setup")
                };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("adapter install timed out");
                }
                thread::sleep(Duration::from_millis(80));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("adapter install interrupted");
            }
        }
    }
}

pub(super) fn scan() -> ScanResult {
    let dirs = search_dirs();
    let home = env::var_os("HOME").map(PathBuf::from);
    scan_with(&dirs, home.as_deref(), true)
}

fn scan_with(dirs: &[PathBuf], home: Option<&Path>, probe_global: bool) -> ScanResult {
    let mut result = ScanResult::default();
    let mut ready_ids = HashSet::new();

    for spec in ACP_SPECS {
        if let Some((display_path, bin)) =
            find_executable(spec.bins, spec.extra_paths, dirs, home, probe_global)
        {
            ready_ids.insert(spec.id);
            result.ready.push(ReadyAgent {
                id: spec.id,
                label: spec.label,
                cmd_name: spec.bins.first().copied().unwrap_or(spec.id),
                binary: bin,
                display_path,
                args: spec.args.iter().map(|s| (*s).to_owned()).collect(),
                default_timeout_ms: spec.timeout_ms,
            });
        }
    }

    for spec in CLI_SPECS {
        if spec.superseded_by.is_some_and(|id| ready_ids.contains(id)) {
            continue;
        }
        if let Some((display_path, _)) =
            find_executable(spec.bins, spec.extra_paths, dirs, home, probe_global)
        {
            result.needs_adapter.push(DetectedCli {
                label: spec.label,
                binary: display_path,
                adapter_package: spec.adapter_package,
                note_en: spec.note_en,
                note_zh: spec.note_zh,
            });
        }
    }
    result
}

fn search_dirs() -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut dirs = Vec::new();
    let mut push = |p: PathBuf| {
        if p.is_absolute() && seen.insert(p.clone()) {
            dirs.push(p);
        }
    };
    if let Ok(dir) = adapters_dir() {
        push(dir.join("node_modules/.bin"));
    }
    if let Some(path_var) = env::var_os("PATH") {
        for p in env::split_paths(&path_var) {
            push(p);
        }
    }
    if let Some(home) = env::var_os("HOME") {
        let h = PathBuf::from(home);
        for rel in [
            ".local/bin",
            ".npm-global/bin",
            ".opencode/bin",
            ".cargo/bin",
            ".bun/bin",
            ".volta/bin",
            ".asdf/shims",
            ".mise/shims",
            "Library/pnpm",
            ".local/share/pnpm",
            "bin",
            ".grok/bin",
        ] {
            push(h.join(rel));
        }
    }
    for sys in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/home/linuxbrew/.linuxbrew/bin",
        "/snap/bin",
    ] {
        push(PathBuf::from(sys));
    }
    dirs
}

fn find_executable(
    bins: &[&str],
    extra_paths: &[&str],
    dirs: &[PathBuf],
    home: Option<&Path>,
    probe_global: bool,
) -> Option<(PathBuf, PathBuf)> {
    // Check explicit priority paths first (e.g. macOS app-bundled newer binary).
    for raw in extra_paths {
        let candidate = if let Some(rest) = raw.strip_prefix("~/") {
            let Some(h) = home else { continue };
            h.join(rest)
        } else {
            if !probe_global {
                continue;
            }
            PathBuf::from(raw)
        };
        if let Some(valid) = verify_executable(&candidate) {
            return Some((candidate, valid));
        }
    }
    for name in bins {
        for dir in dirs {
            let candidate = dir.join(name);
            if let Some(valid) = verify_executable(&candidate) {
                return Some((candidate, valid));
            }
        }
    }
    None
}

fn verify_executable(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let resolved = path.canonicalize().ok()?;
    let meta = fs::metadata(&resolved).ok()?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return None;
    }
    let text = resolved.to_str()?;
    if text.len() > 1024 || credential_like(text) {
        return None;
    }
    Some(resolved)
}

impl ReadyAgent {
    pub fn to_managed_entry(&self, timeout_ms: u64) -> ManagedEntry {
        ManagedEntry {
            binary: self.binary.clone(),
            args: self.args.clone(),
            inherit_env: SAFE_INHERIT_ENV.iter().map(|s| (*s).to_owned()).collect(),
            model: None,
            thought_level: None,
            timeout_ms: timeout_ms.clamp(100, 600_000),
        }
    }

    pub fn command_preview(&self) -> String {
        if self.args.is_empty() {
            self.cmd_name.to_owned()
        } else {
            format!("{} {}", self.cmd_name, self.args.join(" "))
        }
    }

    pub fn is_managed_adapter(&self) -> bool {
        adapters_dir().is_ok_and(|dir| self.display_path.starts_with(dir))
    }
}

/// Picks a unique valid registry ID for `base_id` that does not collide with
/// other roles in the same team.
pub(super) fn unique_registry_id(
    base_id: &str,
    role_id: &str,
    used_by_other_roles: &HashSet<String>,
) -> String {
    if !used_by_other_roles.contains(base_id) && valid_name(base_id) {
        return base_id.to_owned();
    }
    let with_role = format!("{base_id}-{role_id}");
    if valid_name(&with_role) && !used_by_other_roles.contains(&with_role) {
        return with_role;
    }
    for n in 2..=32 {
        let candidate = format!("{base_id}-{n}");
        if valid_name(&candidate) && !used_by_other_roles.contains(&candidate) {
            return candidate;
        }
    }
    base_id.to_owned()
}

/// Reads existing agent IDs from any valid ACP registry file (read-only).
pub(super) fn list_registry_ids(path: &Path) -> Vec<(String, PathBuf)> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    if bytes.len() as u64 > MAX_REGISTRY_BYTES {
        return Vec::new();
    }
    let Ok(reg) = serde_json::from_slice::<ManagedRegistry>(&bytes) else {
        return Vec::new();
    };
    reg.agents
        .into_iter()
        .map(|(id, entry)| (id, entry.binary))
        .collect()
}

/// Atomically merges operator-approved entries into `~/.dagtie/acp-agents.json` (0600).
pub(super) fn save_managed_entries(entries: &BTreeMap<String, ManagedEntry>) -> Result<PathBuf> {
    let dir = root()?;
    save_managed_entries_at(&dir, entries)
}

pub(super) fn save_managed_entries_at(
    dir: &Path,
    entries: &BTreeMap<String, ManagedEntry>,
) -> Result<PathBuf> {
    if entries.is_empty() {
        return Ok(dir.join(MANAGED_FILE));
    }
    private_dir(dir, true)?;
    let path = dir.join(MANAGED_FILE);
    let mut reg = load_managed_registry(&path)?;

    for (id, entry) in entries {
        validate_managed_entry(id, entry)?;
        reg.agents.insert(id.clone(), entry.clone());
    }
    write_managed_registry(&path, &reg)?;
    Ok(path)
}

pub(super) fn managed_entries() -> BTreeMap<String, ManagedEntry> {
    root().map_or_else(|_| BTreeMap::new(), |dir| managed_entries_at(&dir))
}

pub(super) fn managed_entries_at(dir: &Path) -> BTreeMap<String, ManagedEntry> {
    let path = dir.join(MANAGED_FILE);
    load_managed_registry(&path)
        .map(|reg| reg.agents)
        .unwrap_or_default()
}

pub(super) fn register_custom_entry(
    id: &str,
    binary: &Path,
    args: Vec<String>,
    timeout_ms: u64,
) -> Result<PathBuf> {
    let dir = root()?;
    register_custom_entry_at(&dir, id, binary, args, timeout_ms)
}

pub(super) fn register_custom_entry_at(
    dir: &Path,
    id: &str,
    binary: &Path,
    args: Vec<String>,
    timeout_ms: u64,
) -> Result<PathBuf> {
    if !valid_name(id) {
        return Err("invalid custom agent registry ID");
    }
    let resolved =
        verify_executable(binary).ok_or("custom agent binary must be an absolute executable")?;
    let entry = ManagedEntry {
        binary: resolved,
        args,
        inherit_env: SAFE_INHERIT_ENV.iter().map(|s| (*s).to_owned()).collect(),
        model: None,
        thought_level: None,
        timeout_ms,
    };
    validate_managed_entry(id, &entry)?;
    let mut map = BTreeMap::new();
    map.insert(id.to_owned(), entry);
    save_managed_entries_at(dir, &map)
}

pub(super) fn remove_managed_entry_at(dir: &Path, id: &str) -> Result<bool> {
    if !valid_name(id) {
        return Err("invalid agent registry ID");
    }
    if !private_dir(dir, false)? {
        return Ok(false);
    }
    let path = dir.join(MANAGED_FILE);
    let mut reg = load_managed_registry(&path)?;
    if reg.agents.remove(id).is_none() {
        return Ok(false);
    }
    write_managed_registry(&path, &reg)?;
    Ok(true)
}

fn load_managed_registry(path: &Path) -> Result<ManagedRegistry> {
    if let Some(f) = private_file(path, false)? {
        let mut bytes = Vec::new();
        f.take(MAX_REGISTRY_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "cannot read managed ACP registry")?;
        if bytes.len() as u64 > MAX_REGISTRY_BYTES {
            return Err("managed ACP registry too large");
        }
        Ok(serde_json::from_slice::<ManagedRegistry>(&bytes).unwrap_or_default())
    } else {
        Ok(ManagedRegistry::default())
    }
}

fn validate_managed_entry(id: &str, entry: &ManagedEntry) -> Result<()> {
    if !valid_name(id)
        || !entry.binary.is_absolute()
        || !(100..=600_000).contains(&entry.timeout_ms)
        || entry.args.len() > 16
        || entry.args.iter().any(|a| {
            a.len() > 256
                || a.chars().any(char::is_control)
                || credential_like(a)
                || a.starts_with("--dangerously-skip-permissions")
                || a == "--yolo"
        })
    {
        return Err("invalid managed ACP agent entry");
    }
    Ok(())
}

fn write_managed_registry(path: &Path, reg: &ManagedRegistry) -> Result<()> {
    let encoded = serde_json::to_vec(reg).map_err(|_| "cannot encode managed ACP registry")?;
    if encoded.len() as u64 > MAX_REGISTRY_BYTES
        || credential_like(std::str::from_utf8(&encoded).map_err(|_| "invalid UTF-8")?)
    {
        return Err("managed ACP registry invalid or too large");
    }
    write_private(path, reg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_id_avoids_duplicate_registry_ids_in_team() {
        let mut used = HashSet::new();
        assert_eq!(
            unique_registry_id("antigravity", "frontend", &used),
            "antigravity"
        );
        used.insert("antigravity".into());
        assert_eq!(
            unique_registry_id("antigravity", "review", &used),
            "antigravity-review"
        );
        used.insert("antigravity-review".into());
        assert_eq!(
            unique_registry_id("antigravity", "review", &used),
            "antigravity-2"
        );
    }

    #[test]
    fn scan_detects_acp_ready_and_cli_agents_without_executing_them() {
        let base = std::env::temp_dir().join(format!("dagtie-disc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let bin_dir = base.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        for name in ["agy", "opencode", "claude"] {
            let p = bin_dir.join(name);
            fs::write(&p, b"#!/bin/sh\nexit 1\n").unwrap();
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).unwrap();
        }
        let scan = scan_with(std::slice::from_ref(&bin_dir), Some(&base), false);
        let ready_ids: Vec<&str> = scan.ready.iter().map(|a| a.id).collect();
        assert!(ready_ids.contains(&"antigravity"));
        assert!(ready_ids.contains(&"opencode"));
        assert!(scan.needs_adapter.iter().any(|c| c.label == "Claude Code"));
        #[cfg(feature = "acp")]
        {
            let entry = scan.ready[0].to_managed_entry(90_000);
            let mut reg = ManagedRegistry::default();
            reg.agents.insert(scan.ready[0].id.to_owned(), entry);
            let bytes = serde_json::to_vec(&reg).unwrap();
            let parsed: rust_agent_cli_dev::acp::Registry = serde_json::from_slice(&bytes).unwrap();
            assert!(parsed.prepare().is_ok());
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn install_adapters_rejects_unapproved_or_empty_packages() {
        assert!(install_adapters(&[]).is_err());
        assert!(install_adapters(&["evil-random-package"]).is_err());
        assert!(install_adapters(&["@agentclientprotocol/codex-acp", "other"]).is_err());
    }

    #[test]
    fn register_custom_rejects_relative_path_and_dangerous_flags() {
        let base = std::env::temp_dir().join(format!("dagtie-custom-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let bin = base.join("good-agent");
        fs::write(&bin, b"#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin, perms).unwrap();
        let non_exec = base.join("not-exec");
        fs::write(&non_exec, b"text").unwrap();

        assert!(register_custom_entry_at(&base, "bad id", &bin, vec![], 30_000).is_err());
        assert!(
            register_custom_entry_at(&base, "ok-id", Path::new("relative/bin"), vec![], 30_000)
                .is_err()
        );
        assert!(register_custom_entry_at(&base, "ok-id", &non_exec, vec![], 30_000).is_err());
        assert!(
            register_custom_entry_at(&base, "ok-id", &bin, vec!["--yolo".into()], 30_000).is_err()
        );
        assert!(
            register_custom_entry_at(
                &base,
                "ok-id",
                &bin,
                vec!["--dangerously-skip-permissions".into()],
                30_000
            )
            .is_err()
        );
        assert!(
            register_custom_entry_at(
                &base,
                "ok-id",
                &bin,
                vec!["sk-123456789012345678901234567890".into()],
                30_000
            )
            .is_err()
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn register_and_remove_custom_entry_roundtrip() {
        let base = std::env::temp_dir().join(format!("dagtie-custom-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let mut base_perms = fs::metadata(&base).unwrap().permissions();
        base_perms.set_mode(0o700);
        fs::set_permissions(&base, base_perms).unwrap();

        let bin = base.join("my-acp");
        fs::write(&bin, b"#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin, perms).unwrap();

        let path =
            register_custom_entry_at(&base, "my-agent", &bin, vec!["acp".into()], 90_000).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let all = managed_entries_at(&base);
        let entry = all.get("my-agent").expect("registered custom agent");
        assert_eq!(entry.binary, bin.canonicalize().unwrap());
        assert_eq!(entry.args, vec!["acp"]);
        assert_eq!(entry.timeout_ms, 90_000);

        assert!(remove_managed_entry_at(&base, "my-agent").unwrap());
        assert!(!remove_managed_entry_at(&base, "my-agent").unwrap());
        assert!(!managed_entries_at(&base).contains_key("my-agent"));
        let _ = fs::remove_dir_all(&base);
    }
}
