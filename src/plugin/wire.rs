use super::{Capability, Manifest};
use crate::protocol::Failure;
use serde::{Deserialize, Serialize};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) const TEXT: usize = 1024;
const REQUEST: u64 = 8192;
const REPLY: usize = 256;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame<T> {
    abi: u8,
    body: T,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    CountWords { text: String },
    CountChars { text: String },
    RunFinished { success: bool },
}

impl Request {
    pub fn capability(&self) -> Capability {
        match self {
            Self::CountWords { .. } => Capability::CountWords,
            Self::CountChars { .. } => Capability::CountChars,
            Self::RunFinished { .. } => Capability::RunFinished,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Count(u32),
    Ack,
}

pub fn serve() -> super::Result<()> {
    // CoreFoundation can set its own encoding after exec even with env_clear.
    if std::env::vars_os()
        .any(|(k, _)| !(cfg!(target_os = "macos") && k == "__CF_USER_TEXT_ENCODING"))
    {
        return Err("unexpected worker environment");
    }
    let mut buf = vec![];
    io::stdin()
        .take(REQUEST + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "plugin input failed")?;
    let frame: Frame<Request> =
        serde_json::from_slice(&buf).map_err(|_| "invalid plugin request")?;
    if frame.abi != 1 || buf.len() > REQUEST as usize {
        return Err("unsupported plugin frame");
    }
    let body = match frame.body {
        Request::CountWords { text } if text.len() <= TEXT => {
            Reply::Count(text.split_whitespace().count() as u32)
        }
        Request::CountChars { text } if text.len() <= TEXT => {
            Reply::Count(text.chars().count() as u32)
        }
        Request::RunFinished { .. } => Reply::Ack,
        _ => return Err("invalid plugin input"),
    };
    serde_json::to_writer(io::stdout().lock(), &Frame { abi: 1, body })
        .map_err(|_| "plugin output failed")
}

fn exchange(mut cmd: Command, input: &[u8], deadline: Instant) -> io::Result<Vec<u8>> {
    let (mut sock, peer) = UnixStream::pair()?;
    let mut child = cmd
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(peer.try_clone()?)))
        .stdout(Stdio::from(OwnedFd::from(peer)))
        .stderr(Stdio::null())
        .spawn()?;
    // Drop the parent's copies of the child endpoints so EOF is observable.
    drop(cmd);
    let result = (|| {
        sock.set_nonblocking(true)?;
        sock.write_all(input)?;
        sock.shutdown(Shutdown::Write)?;
        let mut buf = [0u8; REPLY + 1];
        let mut size = 0;
        loop {
            if Instant::now() >= deadline {
                return Err(ErrorKind::TimedOut.into());
            }
            match sock.read(&mut buf[size..]) {
                Ok(0) => {
                    if let Some(exit) = child.try_wait()? {
                        return if exit.success() {
                            Ok(buf[..size].to_vec())
                        } else {
                            Err(ErrorKind::InvalidData.into())
                        };
                    }
                }
                Ok(n) => {
                    size += n;
                    if size > REPLY {
                        return Err(ErrorKind::InvalidData.into());
                    }
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => (),
                Err(e) => return Err(e),
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

pub(super) fn invoke(m: &Manifest, body: Request, deadline: Instant) -> Result<String, Failure> {
    if !m.capabilities.contains(&body.capability()) {
        return Err(Failure::Permission);
    }
    let hook = matches!(body, Request::RunFinished { .. });
    let request = serde_json::to_vec(&Frame { abi: 1, body }).map_err(|_| Failure::Tool)?;
    let mut cmd = Command::new(std::env::current_exe().map_err(|_| Failure::Tool)?);
    cmd.arg("--internal-plugin");
    let now = Instant::now();
    if now >= deadline {
        return Err(Failure::Timeout);
    }
    let bytes =
        exchange(cmd, &request, deadline.min(now + Duration::from_secs(1))).map_err(|e| {
            if e.kind() == ErrorKind::TimedOut {
                Failure::Timeout
            } else {
                Failure::Tool
            }
        })?;
    decode(&bytes, hook)
}
fn decode(bytes: &[u8], hook: bool) -> Result<String, Failure> {
    match serde_json::from_slice::<Frame<Reply>>(bytes) {
        Ok(Frame {
            abi: 1,
            body: Reply::Ack,
        }) if hook => Ok(String::new()),
        Ok(Frame {
            abi: 1,
            body: Reply::Count(n),
        }) if !hook && n <= TEXT as u32 => Ok(n.to_string()),
        _ => Err(Failure::Tool),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_result_shape() {
        for bad in [
            r#"{"abi":2,"body":{"count":1}}"#,
            r#"{"abi":1,"body":"ack"}"#,
            r#"{"abi":1,"body":{"count":1},"command":"x"}"#,
            r#"{"abi":1,"body":{"count":1025}}"#,
        ] {
            assert_eq!(decode(bad.as_bytes(), false), Err(Failure::Tool));
        }
        assert_eq!(
            decode(br#"{"abi":1,"body":{"count":1}}"#, true),
            Err(Failure::Tool)
        );
    }
    #[test]
    fn timeout_exit_and_oversize_are_isolated() {
        let start = Instant::now();
        let mut sleep = Command::new("/bin/sleep");
        sleep.arg("5");
        let err = exchange(sleep, b"", start + Duration::from_millis(30)).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
        let deadline = Instant::now() + Duration::from_secs(2);
        assert!(exchange(Command::new("/usr/bin/false"), b"", deadline).is_err());
        assert!(exchange(Command::new("/bin/cat"), &[0; REPLY + 1], deadline).is_err());
        assert_eq!(
            exchange(Command::new("/bin/cat"), b"ok", deadline).unwrap(),
            b"ok"
        );
    }
}
