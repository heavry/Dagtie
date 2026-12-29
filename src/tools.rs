//! File tools accept only leaf names in the caller's current directory.
use crate::{
    protocol::{Failure, Tool},
    stream::Call,
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs::OpenOptions,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const MAX_FILE: u64 = 64 * 1024;

#[derive(Default)]
pub struct Grants {
    pub read: HashSet<String>,
    pub recall: HashSet<usize>,
    pub create: HashSet<String>,
    pub commands: HashSet<String>,
    #[cfg(feature = "plugins")]
    pub plugins: std::collections::BTreeMap<String, crate::plugin::Binding>,
    pub mcp: std::collections::BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallArgs {
    source: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    path: String,
    content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandArgs {
    program: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextArgs {
    text: String,
}
pub struct Approved(Action);

enum Action {
    Read(String),
    Recall(String),
    Create(String, String),
    Command(String),
    Mcp(String, String),
    #[cfg(feature = "plugins")]
    Plugin(crate::plugin::Binding, String),
}

pub fn tool_name(name: &str) -> Tool {
    match name {
        "read" => Tool::Read,
        "recall" => Tool::Recall,
        "create" => Tool::Create,
        "command" => Tool::Command,
        "mcp_echo" => Tool::McpEcho,
        "mcp_count" => Tool::McpCount,
        #[cfg(feature = "plugins")]
        s if s.starts_with("plugin_") => Tool::Plugin,
        _ => Tool::Unknown,
    }
}

pub fn leaf(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && !path.starts_with('.')
        && !path.contains(['/', '\\'])
        && !path.chars().any(char::is_control)
}

fn executable(name: &str) -> Option<&'static str> {
    match name {
        "pwd" => Some("/bin/pwd"),
        "uname" => Some("/usr/bin/uname"),
        _ => None,
    }
}

impl Grants {
    pub fn valid(&self) -> bool {
        !self.recall.contains(&0)
            && self.read.iter().chain(self.create.iter()).all(|s| leaf(s))
            && self
                .mcp
                .iter()
                .all(|name| crate::mcp::CATALOG.contains(&name.as_str()))
            && self.commands.iter().all(|s| executable(s).is_some())
    }
    pub fn authorize(&self, c: &Call) -> Option<Approved> {
        self.authorize_with(c, None)
    }
    pub(crate) fn authorize_with(
        &self,
        c: &Call,
        engine: Option<&crate::preflight::Preflight>,
    ) -> Option<Approved> {
        match tool_name(&c.name) {
            Tool::Recall => {
                let args: RecallArgs = serde_json::from_str(&c.arguments).ok()?;
                let id = args.source.parse().ok()?;
                if !self.recall.contains(&id) {
                    return None;
                }
                let text = engine?.recall_read(id)?;
                (text.len() <= MAX_FILE as usize).then(|| Action::Recall(text.into()))
            }
            Tool::Read => {
                let a: ReadArgs = serde_json::from_str(&c.arguments).ok()?;
                (leaf(&a.path) && self.read.contains(&a.path)).then_some(Action::Read(a.path))
            }
            Tool::Create => {
                let a: CreateArgs = serde_json::from_str(&c.arguments).ok()?;
                (leaf(&a.path)
                    && self.create.contains(&a.path)
                    && a.content.len() as u64 <= MAX_FILE)
                    .then_some(Action::Create(a.path, a.content))
            }
            Tool::Command => {
                let a: CommandArgs = serde_json::from_str(&c.arguments).ok()?;
                (executable(&a.program).is_some() && self.commands.contains(&a.program))
                    .then_some(Action::Command(a.program))
            }
            Tool::McpEcho | Tool::McpCount => {
                let a: TextArgs = serde_json::from_str(&c.arguments).ok()?;
                (self.mcp.contains(&c.name) && a.text.len() <= 1024)
                    .then_some(Action::Mcp(c.name.clone(), a.text))
            }
            #[cfg(feature = "plugins")]
            Tool::Plugin => {
                let a: TextArgs = serde_json::from_str(&c.arguments).ok()?;
                let binding = self.plugins.get(&c.name)?;
                binding.tool()?;
                (a.text.len() <= crate::plugin::TEXT)
                    .then(|| Action::Plugin(binding.clone(), a.text))
            }
            #[cfg(not(feature = "plugins"))]
            Tool::Plugin => None,
            Tool::Unknown => None,
        }
        .map(Approved)
    }
}

fn read_file(path: &str) -> Result<String, Failure> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Failure::Tool)?;
    let meta = f.metadata().map_err(|_| Failure::Tool)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(Failure::Permission);
    }
    let mut s = String::new();
    f.take(MAX_FILE + 1)
        .read_to_string(&mut s)
        .map_err(|_| Failure::Tool)?;
    if s.len() as u64 > MAX_FILE {
        return Err(Failure::Limit);
    }
    Ok(s)
}

fn create_file(path: &str, content: &str) -> Result<String, Failure> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| Failure::Tool)?;
    f.write_all(content.as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(|_| Failure::Tool)?;
    Ok(format!("created {} bytes", content.len()))
}

// Only fixed, small-output commands are allowed. No shell, environment,
// user-supplied flags, or stdin. Always reap a timed-out child.
fn run(mut cmd: Command, deadline: Instant) -> Result<String, Failure> {
    let mut child = cmd
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Failure::Tool)?;
    loop {
        let failure = match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Err(Failure::Tool);
                }
                let mut s = String::new();
                child
                    .stdout
                    .take()
                    .ok_or(Failure::Tool)?
                    .take(MAX_FILE + 1)
                    .read_to_string(&mut s)
                    .map_err(|_| Failure::Tool)?;
                if s.len() as u64 > MAX_FILE {
                    return Err(Failure::Limit);
                }
                return Ok(s);
            }
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(2));
                continue;
            }
            Ok(None) => Failure::Timeout,
            Err(_) => Failure::Tool,
        };
        let _ = child.kill();
        let _ = child.wait();
        return Err(failure);
    }
}

impl Approved {
    pub fn execute(self, deadline: Instant) -> Result<String, Failure> {
        self.execute_with(deadline, None)
    }
    pub fn execute_with(
        self,
        deadline: Instant,
        host: Option<&mut crate::mcp_wire::Host>,
    ) -> Result<String, Failure> {
        if Instant::now() >= deadline {
            return Err(Failure::Timeout);
        }
        match self.0 {
            #[cfg(feature = "plugins")]
            Action::Plugin(binding, text) => binding.call(text, deadline),
            Action::Mcp(name, text) => {
                let h = host.ok_or(Failure::Permission)?;
                h.begin("session", &name, &serde_json::json!({"text":text}))
                    .map_err(|_| Failure::Tool)?;
                h.finish().map_err(|_| Failure::Tool)
            }
            Action::Read(path) => read_file(&path),
            Action::Recall(text) => Ok(text),
            Action::Create(path, content) => create_file(&path, &content),
            Action::Command(name) => run(
                Command::new(executable(&name).ok_or(Failure::Permission)?),
                deadline,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denial_and_malformed_calls() {
        let mut grants = Grants::default();
        for path in ["..", "/tmp/x", "sub/file", "..\\x", ".env", "a\nb", ""] {
            assert!(!leaf(path));
        }
        let mut c = Call {
            id: "1".into(),
            name: "command".into(),
            arguments: r#"{"program":"uname"}"#.into(),
        };
        assert!(grants.authorize(&c).is_none());
        grants.commands.insert("uname".into());
        let act = grants.authorize(&c).unwrap();
        assert!(
            !act.execute(Instant::now() + Duration::from_secs(3))
                .unwrap()
                .is_empty()
        );
        for args in [
            r#"{"program":"uname","args":["-a"]}"#,
            r#"{"program":"uname;pwd"}"#,
            r#"{"program":"uname","program":"uname"}"#,
        ] {
            c.arguments = args.into();
            assert!(grants.authorize(&c).is_none());
        }
    }

    #[test]
    fn child_timeout() {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("3");
        let start = Instant::now();
        assert_eq!(
            run(cmd, start + Duration::from_millis(20)),
            Err(Failure::Timeout)
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn file_boundaries() {
        use std::{fs, os::unix::fs::symlink};
        let root = std::env::temp_dir().join(format!("agent-test-files-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let target = root.join("original");
        let path = target.to_str().unwrap();
        create_file(path, "hello").unwrap();
        assert_eq!(create_file(path, "bad"), Err(Failure::Tool));
        assert_eq!(read_file(path).unwrap(), "hello");
        let link = root.join("link");
        symlink(&target, &link).unwrap();
        assert!(read_file(link.to_str().unwrap()).is_err());
        assert!(create_file(link.to_str().unwrap(), "bad").is_err());
        fs::write(path, vec![b'x'; MAX_FILE as usize + 1]).unwrap();
        assert_eq!(read_file(path), Err(Failure::Limit));
        fs::hard_link(&target, root.join("hard")).unwrap();
        assert_eq!(read_file(path), Err(Failure::Permission));
        fs::remove_dir_all(root).unwrap();
    }
}
