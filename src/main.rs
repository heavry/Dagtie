#[cfg(feature = "http")]
mod account;
#[cfg(feature = "acp")]
mod acp_cli;
mod context_cli;
#[cfg(feature = "http")]
mod context_http;
#[cfg(all(feature = "acp", feature = "http"))]
mod gate;
#[cfg(feature = "http")]
mod http;
mod mcp_cli;
#[cfg(all(feature = "acp", feature = "http"))]
mod mixed;
mod mock;
mod preferences;
mod team_cli;

use mock::Offline;
use rust_agent_cli_dev::{
    preflight::Preflight,
    protocol::{Agent, Plan, Task, VERSION},
    runner::{Journal, Provider, Session},
    summary::Config,
    tools::Grants,
};
use std::{
    env,
    fs::OpenOptions,
    io::{self, BufReader, IsTerminal, Read, Write},
    os::unix::fs::OpenOptionsExt,
    process::ExitCode,
    time::Duration,
};

const HELP:&str="Dagtie · offline by default / 默认离线模拟
  dagtie                         interactive home in a terminal
  dagtie web [--port N] [--no-open] local web workbench & plugin marketplace
  dagtie language show | set en|zh
  dagtie profile save NAME < profile.json | show NAME | list | remove NAME | presets
  dagtie profile render NAME < task-draft.json
  dagtie plan preview PROFILE < request.json
  dagtie plan execute RUN APPROVAL_ID [--allow-external] < preview.json (features acp,http)
  dagtie gate run RUN TASK CONFIG --allow-checks
  dagtie gate status|repair RUN TASK
  dagtie projects list | remember PATH | forget PATH
  dagtie projects resume PATH --allow-external (saved mixed profile)
  dagtie run [OPTIONS] GOAL
  dagtie acp run CONFIG AGENT CWD --allow-external < prompt.txt (feature acp)
  dagtie acp batch CONFIG --allow-external < acp-plan.json (feature acp)
  dagtie mixed start|resume NAME REGISTRY --http-account NAME --route AGENT URL_ENV KEY_ENV ... --allow-external [--pause-after N] (features acp,http)
  dagtie mixed start-profile|resume-profile NAME PROFILE --allow-external [--pause-after N]
  dagtie mixed status NAME
  dagtie mixed inspect NAME SOURCE_TASK
  dagtie mixed approve NAME SOURCE_TASK DEST_TASK RECEIPT_ID
  dagtie mixed cancel NAME TASK
  dagtie plugin inspect FILE | list (feature plugins)
  dagtie plugin enable FILE --pin ID@VERSION [--agent ID]
  dagtie plugin call ID@VERSION [--agent ID] < text
  dagtie plugin disable ID@VERSION [--agent ID]
  dagtie check < plan.json
  dagtie budget init NAME < budget.json
  dagtie budget status NAME
  dagtie budget limits NAME < limits.json
  dagtie budget reconcile NAME ID --confirmed-nusd AMOUNT
  dagtie view team NAME
  dagtie view journal MODEL SUMMARY_MODEL BUDGET_FILE < events.jsonl
  dagtie health journal MODEL SUMMARY_MODEL BUDGET_FILE < events.jsonl
  dagtie health team NAME | mixed NAME
  dagtie usage MODEL SUMMARY_MODEL BUDGET_FILE < events.jsonl
  dagtie mcp --model ID < commands.ndjson
  dagtie team start NAME [HTTP [--account NAME] [--shared FILE]] [--pause-after N] < team.json
  dagtie team resume NAME [HTTP] [--pause-after N]
  dagtie team resume NAME [HTTP] --budget < updated-budget.json
  HTTP: --http URL_ENV KEY_ENV
     or --route MODEL URL_ENV KEY_ENV (repeat per model) [--summary-route MODEL URL_ENV KEY_ENV]
  dagtie team status NAME
  dagtie team cancel NAME TASK
  dagtie team summary NAME REVISION
  dagtie team recall NAME TASK
  dagtie team review NAME [TASK]
  dagtie team integrate NAME TASK...    (explicit order, separate branch)
  dagtie team restore NAME SHA          (new worktree only)
  dagtie context count estimate|cl100k_base|o200k_base < text
  dagtie context budget < budget.json
  dagtie context prepare NAME < update.json   (stores private raw data locally)
  dagtie context summary-plan NAME GENERATION
  dagtie context summarize NAME GENERATION --http URL_ENV KEY_ENV --model ID --sources 3,4 (--http-budget FILE | --account NAME)
  dagtie context share NAME GENERATION    (review before sharing)
  dagtie context inspect NAME GENERATION
  dagtie context recall NAME GENERATION SOURCE_ID
  dagtie context restore NAME BASE OLD_GENERATION

  --model ID          explicit model identifier
  --http URL_ENV KEY_ENV   send to exact Chat Completions endpoint (feature http)
  --account NAME      persistent HTTP budget (requires --context, no retries)
  --http-budget FILE  per-run fee limits (requires --context, no retries)
  --max-output N      HTTP max_tokens, default 512
  --retries N         HTTP 429 and transient 5xx only, 0..2, default 0
  --context FILE      per-turn offline window and optional summary profile
  --context-k N       override user input budget in K (requires --context)
  --save-context NAME save private raw request snapshots (requires --context)
  --plugin ID@VERSION   select enabled local plugin (feature plugins, repeatable)
  --agent ID            scope for local plugins (default a)
  --shared FILE       trusted rules and untrusted project data (HTTP only)
  --role ROLE         custom system role
  --demo              request create + read demo.txt + uname
  --replay FILE       local single-choice SSE responses instead of echo/demo
  --allow-read NAME   allow one leaf filename (repeatable)
  --allow-recall ID   one omitted read group in this session (requires --context)
  --allow-create NAME allow a new leaf file only (repeatable)
  --allow-mcp NAME    allow mcp_echo or mcp_count for this run (repeatable)
  --allow-command CMD allow pwd or uname without arguments (repeatable)
  --max-turns N       1..32, default 8
  --timeout-ms N      1..600000, default 30000
  --                  end options

Default is a mock echo. Tools are denied by default. Logs are local .agent-*.jsonl.
Demo in an empty directory:
  dagtie run --demo --allow-create demo.txt --allow-read demo.txt --allow-command uname hello";

const HELP_ZH: &str = "Dagtie · 默认离线，不自动启动真实模型
  dagtie                                         终端交互首页
  dagtie web [--port N] [--no-open]             打开本地网页工作台与插件市场
  dagtie language show | set en|zh             查看/设置语言
  dagtie profile save NAME < profile.json     保存自由角色及模型/外部 Agent 配置
  dagtie profile list | show NAME | remove NAME | presets
  dagtie profile render NAME < task-draft.json
  dagtie plan preview PROFILE < request.json
  dagtie plan execute RUN APPROVAL_ID [--allow-external] < preview.json (features acp,http)     预览保存配置与任务图
  dagtie projects list | remember PATH | forget PATH
  dagtie projects resume PATH --allow-external    继续有保存 profile 的混合项目
  dagtie run [OPTIONS] GOAL                    单 Agent
    --model ID --role ROLE                    自由设置模型/角色
    --http URL_ENV KEY_ENV                    自带 API 端点与密钥环境变量引用
    --account NAME --context FILE             HTTP 持久账户与上下文配置
    --context-k N --max-output N --timeout-ms N --max-turns N
    --retries N                              HTTP 显式重试次数（预算模式禁止）
  dagtie team start|resume NAME [HTTP]        HTTP/离线团队
  dagtie team status|cancel|summary|recall|review|integrate|restore NAME [参数]
  dagtie acp run CONFIG AGENT CWD --allow-external < prompt.txt
  dagtie acp batch CONFIG --allow-external < acp-plan.json
  dagtie mixed start-profile|resume-profile NAME PROFILE --allow-external [--pause-after N]
  dagtie mixed start|resume NAME REGISTRY --http-account NAME --route AGENT URL_ENV KEY_ENV ... --allow-external [--pause-after N]
  dagtie mixed status NAME | inspect NAME SOURCE_TASK
  dagtie mixed approve NAME SOURCE_TASK DEST_TASK RECEIPT_ID
  dagtie mixed cancel NAME TASK
  dagtie budget init|status|limits|reconcile NAME [参数]
  dagtie context count|budget|prepare|summary-plan|summarize|share|inspect|recall|restore [参数]
  dagtie mcp --model ID < commands.ndjson
  dagtie plugin inspect|list|enable|call|disable [参数]
  dagtie view team NAME | view journal MODEL SUMMARY_MODEL BUDGET_FILE < events.jsonl
  dagtie health journal MODEL SUMMARY_MODEL BUDGET_FILE < events.jsonl
  dagtie health team NAME | mixed NAME                 上下文/缓存用量体检
  dagtie check < plan.json
  dagtie --version
终端无参数进入首页；重定向时显示帮助。JSON 字段和原始协议不随语言变化；细节用 dagtie language set en 查看英文帮助。";

fn replay(path: String) -> Result<Offline, &'static str> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "cannot open replay")?;
    if !f
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 32 * 1024 * 1024)
    {
        return Err("expected a regular replay file up to 32 MiB");
    }
    Ok(Offline::Replay(BufReader::new(f)))
}

fn read_config<T: serde::de::DeserializeOwned>(path: String) -> Result<T, &'static str> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "cannot open config")?;
    if !f.metadata().is_ok_and(|m| m.is_file() && m.len() <= 65536) {
        return Err("expected regular config file up to 64 KiB");
    }
    serde_json::from_reader(BufReader::new(f.take(65537))).map_err(|_| "invalid config")
}

fn run(mut args: impl Iterator<Item = String>) -> Result<(), &'static str> {
    let mut model = None;
    let mut cfg = None;
    let mut archive = None;
    let mut context_k = None;
    #[cfg(feature = "plugins")]
    let mut pins = Vec::new();
    #[cfg(feature = "plugins")]
    let mut agent = None;
    let mut role = "assistant".to_owned();
    let mut max_turns = 8;
    let mut timeout_ms = 30000;
    let mut source: Option<Box<dyn Provider>> = None;
    #[cfg(feature = "http")]
    let mut remote = http::Options::default();
    #[cfg(feature = "http")]
    let mut shared = None;
    #[cfg(feature = "http")]
    let mut account = None;
    let mut grants = Grants::default();
    let goal = loop {
        let arg = args.next().ok_or("missing goal")?;
        let mut value = || args.next().ok_or("missing option value");
        match arg.as_str() {
            "--model" if model.is_none() => model = Some(value()?),
            #[cfg(feature = "http")]
            "--http" if remote.vars.is_none() => remote.vars = Some((value()?, value()?)),
            #[cfg(feature = "http")]
            "--account" if remote.budget.is_none() => {
                let a = account::Account::open(&value()?)?;
                remote.budget = Some(a.policy.clone());
                account = Some(a);
            }
            #[cfg(feature = "http")]
            "--http-budget" if remote.budget.is_none() => {
                remote.budget = Some(read_config(value()?)?)
            }
            #[cfg(feature = "http")]
            "--max-output" if remote.output.is_none() => {
                remote.output = Some(value()?.parse().map_err(|_| "invalid output limit")?)
            }
            #[cfg(feature = "http")]
            "--retries" if remote.retries.is_none() => {
                remote.retries = Some(value()?.parse().map_err(|_| "invalid retry limit")?)
            }
            "--context" if cfg.is_none() => cfg = Some(read_config::<Config>(value()?)?),
            "--context-k" if context_k.is_none() => {
                context_k = Some(value()?.parse().map_err(|_| "invalid context K")?)
            }
            "--save-context" if archive.is_none() => archive = Some(value()?),
            #[cfg(feature = "plugins")]
            "--plugin" if pins.len() < 8 => pins.push(value()?),
            #[cfg(feature = "plugins")]
            "--agent" if agent.is_none() => agent = Some(value()?),
            #[cfg(feature = "http")]
            "--shared" if shared.is_none() => {
                shared = Some(read_config::<rust_agent_cli_dev::summary::Shared>(value()?)?)
            }
            "--role" => role = value()?,
            "--demo" if source.is_none() => source = Some(Box::new(Offline::Demo)),
            "--replay" if source.is_none() => source = Some(Box::new(replay(value()?)?)),
            "--max-turns" => max_turns = value()?.parse().map_err(|_| "invalid max-turns")?,
            "--timeout-ms" => timeout_ms = value()?.parse().map_err(|_| "invalid timeout-ms")?,
            "--allow-read" => {
                grants.read.insert(value()?);
            }
            "--allow-recall" => {
                grants
                    .recall
                    .insert(value()?.parse().map_err(|_| "invalid source group")?);
            }
            "--allow-create" => {
                grants.create.insert(value()?);
            }
            "--allow-mcp" => {
                grants.mcp.insert(value()?);
            }
            "--allow-command" => {
                grants.commands.insert(value()?);
            }
            "--" => break value()?,
            _ if arg.starts_with('-') => return Err("unknown or conflicting option"),
            _ => break arg,
        }
    };
    if args.next().is_some()
        || !(1..=32).contains(&max_turns)
        || !(1..=600000).contains(&timeout_ms)
        || !grants.valid()
    {
        return Err("invalid limits, permissions or extra arguments");
    }
    let timeout = Duration::from_millis(timeout_ms);
    #[cfg(feature = "http")]
    if remote.vars.is_some()
        || remote.output.is_some()
        || remote.retries.is_some()
        || remote.budget.is_some()
    {
        #[cfg(feature = "plugins")]
        if !pins.is_empty() {
            return Err("plugins are local only");
        }
        if source.is_some() || archive.is_some() || !grants.mcp.is_empty() {
            return Err("HTTP conflicts with replay, demo, raw snapshots or mock MCP");
        }
        if let Some(profile) = &cfg {
            if profile.summary.is_some()
                || remote.output.is_some_and(|n| n != profile.profile.output)
            {
                return Err("HTTP requires a matching output limit and no mock summary");
            }
            remote.output = Some(profile.profile.output);
        }
        let id = model.as_deref().ok_or("HTTP requires --model")?;
        let profile = cfg.as_ref().map(|c| &c.profile);
        let mut http = remote.open(id, timeout, profile)?;
        if let Some(a) = account {
            http.bind(
                a,
                profile.ok_or("account requires --context")?,
                rust_agent_cli_dev::billing::Kind::Worker,
            );
        }
        source = Some(Box::new(http));
    }
    #[cfg(feature = "http")]
    let goal = if let Some(shared) = shared {
        if !source.as_ref().is_some_and(|p| p.is_http()) {
            return Err("--shared requires HTTP");
        }
        let mut payload = serde_json::json!({"goal":goal});
        shared.apply(&mut role, &mut payload);
        if payload.get("context").is_none() {
            goal
        } else {
            payload.to_string()
        }
    } else {
        goal
    };
    let mut engine = if let Some(mut cfg) = cfg {
        if model.as_ref().is_some_and(|m| m != &cfg.profile.model) {
            return Err("model does not match context profile");
        }
        model = Some(cfg.profile.model.clone());
        context_k = context_k.or(cfg.profile.context_k);
        cfg.profile.context_k = context_k;
        Some(Preflight::new(cfg, archive)?)
    } else {
        if archive.is_some() || context_k.is_some() || !grants.recall.is_empty() {
            return Err("--context is required");
        }
        None
    };
    #[cfg(feature = "plugins")]
    let agent = agent.unwrap_or_else(|| "a".into());
    #[cfg(not(feature = "plugins"))]
    let agent = String::from("a");
    #[cfg(feature = "plugins")]
    for pin in pins {
        let binding = rust_agent_cli_dev::plugin::Binding::open(&pin, &agent)?;
        if grants.plugins.insert(binding.name(), binding).is_some() {
            return Err("select one version per plugin");
        }
    }
    let plan = Plan {
        v: VERSION,
        max_parallel: 1,
        agents: vec![Agent {
            id: agent.clone(),
            role,
            model: model.unwrap_or_else(|| "offline".to_owned()),
            reasoning: None,
            context_k,
        }],
        tasks: vec![Task {
            id: "t".into(),
            agent_id: agent,
            goal,
            depends_on: vec![],
        }],
    };
    plan.validate()?;
    let session = Session {
        plan: &plan,
        grants: &grants,
        max_turns,
        timeout,
    };
    let (mut log, path) = Journal::local().map_err(|_| "cannot create local journal")?;
    let mut provider = source.unwrap_or_else(|| Box::new(Offline::Echo));
    let (mode, label) = if provider.is_http() {
        ("HTTP provider", "HTTP")
    } else {
        ("offline mock", "mock")
    };
    eprintln!("{mode} | events={path}");
    let mut out = io::stdout().lock();
    let result = session.run_with_context(provider.as_mut(), &mut log, engine.as_mut(), |part| {
        // Never forward escape sequences from untrusted output to a terminal.
        let safe: String = part
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        out.write_all(safe.as_bytes())
            .and_then(|_| out.flush())
            .map_err(|_| rust_agent_cli_dev::protocol::Failure::Io)
    });
    #[cfg(feature = "plugins")]
    for binding in grants.plugins.values() {
        if binding.finished(result.is_ok()).is_err() {
            eprintln!("warning: plugin hook failed; inspect plugin list");
        }
    }
    match result {
        Ok(t) => {
            writeln!(out).map_err(|_| "stdout unavailable")?;
            eprintln!(
                "{label} turns={} known_input={} known_output={} unknown_turns={}",
                t.turns, t.known_input, t.known_output, t.unknown_turns
            );
            Ok(())
        }
        Err(code) => {
            eprintln!("failed={code:?}");
            Err("run stopped, inspect local journal")
        }
    }
}

fn input() -> Result<Vec<u8>, &'static str> {
    let mut buf = Vec::new();
    io::stdin()
        .take(1024 * 1024 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "input failed")?;
    if buf.len() > 1024 * 1024 {
        return Err("input too large");
    }
    Ok(buf)
}

fn usage(args: &[String]) -> Result<(), &'static str> {
    use rust_agent_cli_dev::billing::{Budget, Ledger};
    let [model, summary, file] = args else {
        return Err("expected usage MODEL SUMMARY_MODEL BUDGET_FILE");
    };
    let budget: Budget = read_config(file.clone())?;
    let data = input()?;
    let events = data
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(serde_json::from_slice)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "invalid journal")?;
    let ledger = Ledger::from_events(events, model, summary)?;
    println!(
        "{}",
        serde_json::to_string(&ledger.report(&budget)?).map_err(|_| "report failed")?
    );
    Ok(())
}

fn view(args: &[String]) -> Result<(), &'static str> {
    match args {
        [cmd, name] if cmd == "team" => {
            let repo =
                rust_agent_cli_dev::workspace::Repo::open(std::path::Path::new("."), name, false)?;
            let run = rust_agent_cli_dev::team::Run::load(&repo)?;
            let report = rust_agent_cli_dev::view::team(&run)?;
            println!(
                "{}",
                serde_json::to_string(&report).map_err(|_| "report failed")?
            );
            Ok(())
        }
        [cmd, model, summary, file] if cmd == "journal" => {
            let budget = read_config(file.clone())?;
            let report = rust_agent_cli_dev::view::journal(&input()?, model, summary, &budget)?;
            println!(
                "{}",
                serde_json::to_string(&report).map_err(|_| "report failed")?
            );
            Ok(())
        }
        _ => Err("invalid view arguments, see --help"),
    }
}

pub(crate) fn health_report(args: &[String]) -> Result<serde_json::Value, &'static str> {
    use rust_agent_cli_dev::{health, team::Run, workspace::Repo};
    match args {
        [cmd, model, summary, file] if cmd == "journal" => {
            health::journal(&input()?, model, summary, &read_config(file.clone())?)
        }
        [cmd, name] if cmd == "team" => health::team(&Run::load(&Repo::open(
            std::path::Path::new("."),
            name,
            false,
        )?)?),
        #[cfg(all(feature = "acp", feature = "http"))]
        [cmd, name] if cmd == "mixed" => mixed::health(name),
        _ => Err("invalid health arguments, see --help"),
    }
}

fn health(args: &[String]) -> Result<(), &'static str> {
    let report = health_report(args)?;
    println!("{report}");
    Ok(())
}

fn entry() -> Result<(), &'static str> {
    let mut args = env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "expected UTF-8 arguments"))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter();
    match args.next().as_deref() {
        #[cfg(feature = "plugins")]
        Some("--internal-plugin") => rust_agent_cli_dev::plugin::serve(),
        Some("--internal-mcp") => rust_agent_cli_dev::mcp_wire::serve(),
        #[cfg(feature = "plugins")]
        Some("plugin") => rust_agent_cli_dev::plugin::cli(args.as_slice()),
        #[cfg(feature = "acp")]
        Some("acp") => acp_cli::entry(args.as_slice()),
        #[cfg(all(feature = "acp", feature = "http"))]
        Some("mixed") => mixed::entry(args.as_slice()),
        #[cfg(all(feature = "acp", feature = "http"))]
        Some("gate") => gate::entry(args.as_slice()),
        Some("plan") => preferences::plan_entry(args.as_slice()),
        Some("web") => preferences::web_entry(args.as_slice()),
        Some(kind @ ("language" | "profile" | "projects")) => {
            preferences::entry(kind, args.as_slice())
        }
        Some("mcp") => mcp_cli::entry(args.as_slice()),
        Some("view") => view(args.as_slice()),
        Some("health") => health(args.as_slice()),
        #[cfg(feature = "http")]
        Some("budget") => account::entry(args.as_slice()),
        Some("usage") => usage(args.as_slice()),
        Some("team") => team_cli::entry(args.as_slice()),
        Some("run") => {
            let result = run(args);
            if result.is_ok() {
                preferences::record_current(
                    "single",
                    None,
                    None,
                    &[rust_agent_cli_dev::scheduler::Status::Succeeded],
                );
            }
            result
        }
        Some("context") => context_cli::entry(args.as_slice()),
        Some("check") if args.next().is_none() => {
            let buf = input()?;
            let plan = Plan::parse(&buf)?;
            println!(
                "valid agents={} tasks={} max_parallel={} (validation only)",
                plan.agents.len(),
                plan.tasks.len(),
                plan.max_parallel
            );
            Ok(())
        }
        Some("--version" | "-V") if args.next().is_none() => {
            println!("Dagtie {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        None if io::stdin().is_terminal() && io::stdout().is_terminal() => {
            preferences::interactive_entry()
        }
        Some("--help" | "-h") | None => {
            println!(
                "{}",
                if preferences::language() == preferences::Language::Zh {
                    HELP_ZH
                } else {
                    HELP
                }
            );
            Ok(())
        }
        _ => Err("expected run, team, context or check, see --help"),
    }
}

fn main() -> ExitCode {
    match entry() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}
