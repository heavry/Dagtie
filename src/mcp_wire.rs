//! Bounded JSON-RPC over stdio, intentionally limited to our bundled fixture.
use crate::{
    mcp::{CATALOG, Phase, Registry, argument, schema, validate_list},
    workspace::Result,
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const VERSION: &str = "2025-06-18";
const MAX: u64 = 65536;
pub fn line(input: &mut impl BufRead) -> Result<Option<Value>> {
    let mut bytes = Vec::new();
    let n = input
        .take(MAX + 1)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| "read failed")?;
    if n == 0 {
        return Ok(None);
    }
    if n as u64 > MAX {
        return Err("record too large");
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "invalid JSON record")
}
fn send(w: &mut impl Write, msg: &Value) -> Result<()> {
    writeln!(w, "{msg}")
        .and_then(|_| w.flush())
        .map_err(|_| "transport write failed")
}
pub fn serve() -> Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    let mut state = 0;
    while let Some(msg) = line(&mut input)? {
        if msg["jsonrpc"] != "2.0" {
            return Err("bad protocol");
        }
        let id = &msg["id"];
        let params = &msg["params"];
        let result = match (state, msg["method"].as_str()) {
            (0, Some("initialize")) if params["protocolVersion"] == VERSION => {
                state = 1;
                json!({"protocolVersion":VERSION,"capabilities":{"tools":{}},"serverInfo":{"name":"offline-fixture","version":"1"}})
            }
            (1, Some("notifications/initialized")) if msg.get("id").is_none() => {
                state = 2;
                continue;
            }
            (2, Some("tools/list")) => {
                json!({"tools":CATALOG.iter().map(|t|schema(t)).collect::<Result<Vec<_>>>()?})
            }
            (2, Some("tools/call"))
                if params["name"]
                    .as_str()
                    .is_some_and(|t| CATALOG.contains(&t))
                    && argument(&params["arguments"]).is_ok() =>
            {
                let s = argument(&params["arguments"])?;
                let text = if params["name"] == "mcp_count" {
                    s.chars().count().to_string()
                } else {
                    s.to_owned()
                };
                json!({"content":[{"type":"text","text":text}],"isError":false})
            }
            _ => {
                send(
                    &mut output,
                    &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"unsupported or unauthorized operation"}}),
                )?;
                continue;
            }
        };
        send(
            &mut output,
            &json!({"jsonrpc":"2.0","id":id,"result":result}),
        )?;
    }
    Ok(())
}

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    rx: Receiver<Value>,
    next: u64,
}
impl Client {
    fn launch() -> Result<Self> {
        let mut child = Command::new(std::env::current_exe().map_err(|_| "cannot locate fixture")?)
            .arg("--internal-mcp")
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "cannot launch fixture")?;
        let input = child.stdin.take();
        let mut stream = BufReader::new(child.stdout.take().ok_or("missing fixture pipe")?);
        let (tx, rx) = mpsc::sync_channel(1);
        let mut c = Self {
            child,
            input,
            rx,
            next: 0,
        };
        thread::Builder::new()
            .spawn(move || {
                while let Ok(Some(msg)) = line(&mut stream) {
                    if tx.send(msg).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| "cannot monitor fixture")?;
        let init=c.rpc("initialize",json!({"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"offline-agent","version":"1"}}))?;
        if init["protocolVersion"] != VERSION || !init["capabilities"]["tools"].is_object() {
            return Err("incompatible fixture");
        }
        c.write(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(c)
    }
    fn write(&mut self, msg: &Value) -> Result<()> {
        send(self.input.as_mut().ok_or("fixture closed")?, msg)
    }
    fn submit(&mut self, method: &str, params: Value) -> Result<()> {
        self.next += 1;
        self.write(&json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}))
    }
    fn receive(&self) -> Result<Value> {
        let mut response = self
            .rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "fixture timed out or closed")?;
        if response["jsonrpc"] != "2.0"
            || response["id"] != self.next
            || response.get("error").is_some()
            || !response["result"].is_object()
            || response.get("method").is_some()
        {
            return Err("invalid RPC response");
        }
        Ok(response["result"].take())
    }
    fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.submit(method, params)?;
        self.receive()
    }
    fn shutdown(&mut self) -> bool {
        self.input.take();
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            match self.child.try_wait() {
                Ok(Some(s)) => return s.success(),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return false;
                }
            }
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if self.input.is_some() {
            self.shutdown();
        }
    }
}

#[derive(Default)]
pub struct Host {
    pub registry: Registry,
    client: Option<Client>,
    pending: Option<u64>,
}
impl Host {
    pub fn pid(&self) -> Option<u32> {
        self.client.as_ref().map(|c| c.child.id())
    }
    fn close(&mut self) {
        if let Some(mut c) = self.client.take() {
            let ok = c.shutdown();
            self.registry
                .record(if ok { "closed" } else { "forced_close" }, None, None);
        }
    }
    pub fn stop(&mut self) {
        self.registry.stop();
        if self.pending.is_none() {
            self.close();
        }
    }
    pub fn inject(&mut self, task: &str, relevant: &[String]) -> Result<Vec<Value>> {
        let allowed = self.registry.filter(task, relevant);
        if allowed.is_empty() {
            return Ok(vec![]);
        }
        if self.pending.is_some() {
            return Err("finish pending call first");
        }
        if self.client.is_none() {
            let mut c = Client::launch()?;
            let list = c.rpc("tools/list", json!({}))?;
            let names = validate_list(&list["tools"])?;
            if names.len() != CATALOG.len() || list.get("nextCursor").is_some() {
                return Err("invalid catalog");
            }
            self.client = Some(c);
            self.registry.record("initialized_and_listed", None, None);
        }
        allowed.into_iter().map(|name|{
            let tool=schema(&name)?;
            self.registry.record("injected",Some(task),Some(&name));
            Ok(json!({"type":"function","function":{"name":name,"parameters":tool["inputSchema"]}}))
        }).collect()
    }

    pub fn begin(&mut self, task: &str, tool: &str, args: &Value) -> Result<()> {
        if self.pending.is_some() {
            return Err("finish pending call first");
        }
        let id = self.registry.begin(task, tool, args)?;
        let result = self.inject(task, &[tool.into()]).and_then(|_| {
            self.client
                .as_mut()
                .ok_or("missing client")?
                .submit("tools/call", json!({"name":tool,"arguments":args}))
        });
        if let Err(e) = result {
            self.registry.finish(id, false)?;
            self.close();
            return Err(e);
        }
        self.pending = Some(id);
        Ok(())
    }
    pub fn finish(&mut self) -> Result<String> {
        let id = self.pending.take().ok_or("no active call")?;
        let result = self
            .client
            .as_ref()
            .ok_or("missing fixture")?
            .receive()
            .and_then(|v| {
                if v["isError"] != false
                    || v["content"].as_array().is_none_or(|a| a.len() != 1)
                    || v["content"][0]["type"] != "text"
                {
                    return Err("unsupported tool response");
                }
                v["content"][0]["text"]
                    .as_str()
                    .filter(|s| s.len() <= 4096)
                    .map(str::to_owned)
                    .ok_or("invalid text")
            });
        self.registry.finish(id, result.is_ok())?;
        if self.registry.phase() == Phase::Stopped || result.is_err() {
            self.close();
        }
        result
    }
    pub fn drain(&mut self) {
        self.stop();
        if self.pending.is_some() {
            let _ = self.finish();
        }
    }
}
