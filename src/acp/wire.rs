use super::{Error, Result};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

const MAX_FRAME: usize = 1024 * 1024;
const MAX_STREAM: usize = 16 * MAX_FRAME;
const POLL: Duration = Duration::from_millis(25);
type WriteJob = (Vec<u8>, SyncSender<Result<()>>);

pub(super) struct Wire {
    child: Option<Child>,
    writer: Option<SyncSender<WriteJob>>,
    reader: Receiver<Result<Value>>,
}

fn receive_line<R: BufRead>(input: &mut R) -> Result<Option<(Value, usize)>> {
    let mut bytes = Vec::new();
    let n = input
        .take((MAX_FRAME + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| Error::Transport)?;
    if n == 0 {
        return Ok(None);
    }
    if n > MAX_FRAME || bytes.last() != Some(&b'\n') {
        return Err(Error::Protocol);
    }
    let value = serde_json::from_slice(&bytes).map_err(|_| Error::Protocol)?;
    Ok(Some((value, n)))
}

impl Wire {
    pub(super) fn launch(command: &mut Command) -> Result<Self> {
        let mut child = command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Error::Launch)?;
        let stdout = child.stdout.take();
        let stdin = child.stdin.take();
        let (tx, reader) = mpsc::sync_channel(2);
        let (writer, rx) = mpsc::sync_channel::<WriteJob>(1);
        let wire = Self {
            child: Some(child),
            writer: Some(writer),
            reader,
        };
        let mut input = BufReader::new(stdout.ok_or(Error::Transport)?);
        thread::Builder::new()
            .spawn(move || {
                let mut total = 0;
                loop {
                    match receive_line(&mut input) {
                        Ok(Some((msg, n))) if total + n <= MAX_STREAM => {
                            total += n;
                            if tx.send(Ok(msg)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        other => {
                            let error = other.err().unwrap_or(Error::Limit);
                            let _ = tx.send(Err(error));
                            break;
                        }
                    }
                }
            })
            .map_err(|_| Error::Launch)?;
        let mut output = stdin.ok_or(Error::Transport)?;
        thread::Builder::new()
            .spawn(move || {
                while let Ok((bytes, reply)) = rx.recv() {
                    let result = output
                        .write_all(&bytes)
                        .and_then(|_| output.flush())
                        .map_err(|_| Error::Transport);
                    let ok = result.is_ok();
                    let _ = reply.send(result);
                    if !ok {
                        break;
                    }
                }
            })
            .map_err(|_| Error::Launch)?;
        Ok(wire)
    }

    pub(super) fn send(
        &self,
        msg: &Value,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<()> {
        let mut bytes = serde_json::to_vec(msg).map_err(|_| Error::Protocol)?;
        if bytes.len() >= MAX_FRAME {
            return Err(Error::Limit);
        }
        bytes.push(b'\n');
        let (ack, rx) = mpsc::sync_channel(1);
        check_deadline(deadline, cancel)?;
        self.writer
            .as_ref()
            .ok_or(Error::Transport)?
            .try_send((bytes, ack))
            .map_err(|_| Error::Transport)?;
        wait(&rx, deadline, cancel)?
    }

    pub(super) fn recv(&self, deadline: Instant, cancel: Option<&AtomicBool>) -> Result<Value> {
        wait(&self.reader, deadline, cancel)?
    }

    pub(super) fn request(
        &self,
        id: u32,
        method: &str,
        params: Value,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<()> {
        self.send(
            &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            deadline,
            cancel,
        )
    }

    pub(super) fn close(&mut self, graceful: bool) -> bool {
        self.writer.take();
        let Some(mut child) = self.child.take() else {
            return false;
        };
        if graceful {
            let deadline = Instant::now() + Duration::from_millis(300);
            while Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(_)) => return false,
                    Ok(None) => thread::sleep(POLL),
                    Err(_) => break,
                }
            }
        }
        // The process group is private. Kill it before reaping the leader.
        let _ = Command::new("/bin/kill")
            .env_clear()
            .args(["-KILL", &format!("-{}", child.id())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = child.kill();
        let _ = child.wait();
        true
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.close(false);
    }
}

fn check_deadline(deadline: Instant, cancel: Option<&AtomicBool>) -> Result<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        Err(Error::Cancelled)
    } else if Instant::now() >= deadline {
        Err(Error::Timeout)
    } else {
        Ok(())
    }
}

fn wait<T>(rx: &Receiver<T>, deadline: Instant, cancel: Option<&AtomicBool>) -> Result<T> {
    loop {
        check_deadline(deadline, cancel)?;
        match rx.recv_timeout(POLL.min(deadline.saturating_duration_since(Instant::now()))) {
            Ok(v) => return Ok(v),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::Transport),
        }
    }
}
