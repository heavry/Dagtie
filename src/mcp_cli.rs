//! Trusted operator commands are read only from stdin. Tool output is always data.
use rust_agent_cli_dev::{
    mcp::{CATALOG, schema},
    mcp_wire::{Host, line},
    protocol::Failure,
    runner::Provider,
    stream::Reply,
    workspace::Result,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Project,
    Task(String),
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Start,
    Stop,
    Suggest,
    Finish,
    Decide {
        scope: Scope,
        tool: String,
        allow: bool,
    },
    Request {
        task: String,
        tool: String,
    },
    Inject {
        task: String,
        tools: Vec<String>,
    },
    Call {
        task: String,
        tool: String,
        arguments: Value,
        #[serde(default)]
        defer: bool,
    },
}

struct LocalScan;
impl Provider for LocalScan {
    fn complete(
        &mut self,
        r: &Value,
        _: &mut dyn FnMut(&str) -> std::result::Result<(), Failure>,
    ) -> std::result::Result<Reply, Failure> {
        let markers = &r["markers"];
        let names = if markers["rust"] == true || markers["javascript"] == true {
            vec!["mcp_count"]
        } else {
            vec!["mcp_echo"]
        };
        Ok(Reply {
            text: json!(names).to_string(),
            calls: vec![],
            usage: None,
        })
    }
}

fn scan(model: &str, provider: &mut dyn Provider) -> Result<Value> {
    if model.trim().is_empty() || model.len() > 256 {
        return Err("invalid scan model");
    }
    let present = |file: &str| fs::symlink_metadata(file).is_ok_and(|m| m.is_file());
    let request = json!({"model":model,"markers":{"rust":present("Cargo.toml"),"javascript":present("package.json"),"docs":present("README.md")}});
    let reply = provider
        .complete(&request, &mut |_| Ok(()))
        .map_err(|_| "scan failed")?;
    if !reply.calls.is_empty() {
        return Err("scan cannot call tools");
    }
    let names: Vec<String> =
        serde_json::from_str(&reply.text).map_err(|_| "invalid recommendations")?;
    if names.len() > CATALOG.len() {
        return Err("too many recommendations");
    }
    let tools=names.iter().map(|name|{
        let cost=schema(name)?.to_string().chars().count().div_ceil(4);
        Ok(json!({"name":name,"purpose":if name=="mcp_count"{"count characters in supplied text"}else{"echo supplied text"},"mock_schema_tokens":cost}))
    }).collect::<Result<Vec<_>>>()?;
    Ok(json!({"scan_model":model,"mock":true,"recommendations":tools,"authorized":false}))
}

fn execute(h: &mut Host, input: Value) -> Result<Value> {
    match serde_json::from_value::<Action>(input).map_err(|_| "invalid operator command")? {
        Action::Start => h.registry.enable()?,
        Action::Stop => h.stop(),
        Action::Decide { scope, tool, allow } => {
            let task = match &scope {
                Scope::Project => None,
                Scope::Task(t) => Some(t.as_str()),
            };
            h.registry.decide(task, &tool, allow)?;
        }
        Action::Request { task, tool } => h.registry.request(&task, &tool)?,
        Action::Suggest => return Ok(json!({"unused":h.registry.unused()})),
        Action::Inject { task, tools } => return Ok(json!({"tools":h.inject(&task,&tools)?})),
        Action::Call {
            task,
            tool,
            arguments,
            defer,
        } => {
            h.begin(&task, &tool, &arguments)?;
            if !defer {
                return Ok(json!({"untrusted_text":h.finish()?}));
            }
        }
        Action::Finish => return Ok(json!({"untrusted_text":h.finish()?})),
    }
    Ok(Value::Null)
}

pub fn entry(args: &[String]) -> Result<()> {
    let [flag, model] = args else {
        return Err("expected mcp --model MODEL");
    };
    if flag != "--model" {
        return Err("expected mcp --model MODEL");
    }
    let recommendation = scan(model, &mut LocalScan)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "clock error")?
        .as_nanos();
    let path = format!(".agent-mcp-{}-{stamp}.jsonl", std::process::id());
    let mut log = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| "cannot open audit file")?;
    let mut h = Host::default();
    let mut saved = 0;
    let mut persist = |h: &Host| -> Result<()> {
        for d in &h.registry.audit[saved..] {
            writeln!(log, "{}", json!(d)).map_err(|_| "cannot write audit")?;
        }
        saved = h.registry.audit.len();
        log.flush().map_err(|_| "cannot flush audit")
    };
    h.registry.record("recommended", None, None);
    persist(&h)?;
    println!(
        "{}",
        json!({"scan":recommendation,"audit":path,"pid":h.pid()})
    );
    let mut input = io::stdin().lock();
    let mut failed = false;
    loop {
        let msg = match line(&mut input) {
            Ok(Some(m)) => m,
            Ok(None) => break,
            Err(_) => {
                failed = true;
                h.registry.record("invalid_input", None, None);
                break;
            }
        };
        let result = execute(&mut h, msg);
        if result.is_err() {
            failed = true;
            h.registry.record("operator_error", None, None);
        }
        persist(&h)?;
        println!(
            "{}",
            json!({"result":result.as_ref().ok(),"error":result.as_ref().err(),"phase":h.registry.phase(),"pid":h.pid()})
        );
    }
    h.drain();
    persist(&h)?;
    if failed {
        return Err("one or more operator commands rejected");
    }
    Ok(())
}
