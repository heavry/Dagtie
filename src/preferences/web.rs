//! Embedded zero-dependency local HTTP/1.1 workbench server (`dagtie web`).
//! Binds strictly to `127.0.0.1`, protects all mutations with Host/Origin checks
//! and a per-session `/dev/urandom` token, and isolates external runs via
//! `current_exe()` with graceful `SIGTERM` cancellation.
use super::{
    AgentPreference, Language, SavedProfile, TeamProfile, discovery, marketplace, now_ms,
    path_value, planner, project_key, record, state, ui, update, valid_name,
};
use rust_agent_cli_dev::workspace::{Result, project_base};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env, fs,
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const INDEX_HTML: &str = include_str!("web_assets/index.html");
const STYLE_CSS: &str = include_str!("web_assets/style.css");
const APP_JS: &str = include_str!("web_assets/app.js");

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const MAX_WALLPAPER_BODY_BYTES: usize = 3 * 1024 * 1024;
const MAX_ACTIVE_CONNS: usize = 16;
const MAX_PREVIEW_CACHE: usize = 16;
const MAX_LOG_LINES: usize = 500;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const SCAN_CACHE_TTL: Duration = Duration::from_secs(30);

const CSP_HEADER: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";

struct HttpRequest {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    is_html: bool,
}

impl HttpResponse {
    fn json(status: u16, reason: &'static str, val: Value) -> Self {
        let body = serde_json::to_vec(&val).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
        Self {
            status,
            reason,
            content_type: "application/json; charset=utf-8",
            body,
            is_html: false,
        }
    }

    fn ok_json(data: Value) -> Self {
        Self::json(200, "OK", json!({ "ok": true, "data": data }))
    }

    fn err_json(status: u16, reason: &'static str, msg: impl Into<String>) -> Self {
        Self::json(status, reason, json!({ "ok": false, "error": msg.into() }))
    }

    fn html(body: String) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/html; charset=utf-8",
            body: body.into_bytes(),
            is_html: true,
        }
    }

    fn asset(content_type: &'static str, bytes: Vec<u8>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type,
            body: bytes,
            is_html: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(not(feature = "acp"), allow(dead_code))]
#[serde(rename_all = "snake_case")]
enum RunPhase {
    Idle,
    Running,
    Stopping,
    Succeeded,
    Failed,
    Cancelled,
}

struct RunTracker {
    phase: RunPhase,
    kind: &'static str,
    run_name: Option<String>,
    agent_id: Option<String>,
    profile_name: Option<String>,
    started_ms: Option<u64>,
    finished_ms: Option<u64>,
    exit_code: Option<i32>,
    reply_text: Option<String>,
    reply_meta: Option<Value>,
    logs: VecDeque<String>,
    child: Option<Child>,
    stop_requested: bool,
    stop_deadline: Option<Instant>,
}

impl Default for RunTracker {
    fn default() -> Self {
        Self {
            phase: RunPhase::Idle,
            kind: "idle",
            run_name: None,
            agent_id: None,
            profile_name: None,
            started_ms: None,
            finished_ms: None,
            exit_code: None,
            reply_text: None,
            reply_meta: None,
            logs: VecDeque::new(),
            child: None,
            stop_requested: false,
            stop_deadline: None,
        }
    }
}

impl RunTracker {
    fn is_busy(&self) -> bool {
        matches!(self.phase, RunPhase::Running | RunPhase::Stopping)
    }

    fn push_log(&mut self, prefix: &str, line: &str) {
        let clean = ui::safe_text(line.trim_end_matches(['\r', '\n']), 512);
        if clean.is_empty() {
            return;
        }
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(format!("{prefix}{clean}"));
    }

    fn snapshot(&self) -> Value {
        let now = now_ms();
        let elapsed_ms = self
            .started_ms
            .map(|start| self.finished_ms.unwrap_or(now).saturating_sub(start));
        json!({
            "phase": self.phase,
            "kind": self.kind,
            "run_name": self.run_name,
            "agent_id": self.agent_id,
            "profile_name": self.profile_name,
            "started_ms": self.started_ms,
            "finished_ms": self.finished_ms,
            "elapsed_ms": elapsed_ms,
            "exit_code": self.exit_code,
            "reply_text": self.reply_text,
            "reply_meta": self.reply_meta,
            "logs": self.logs.iter().cloned().collect::<Vec<_>>(),
        })
    }
}

struct WebContext {
    port: u16,
    token: String,
    workspace: Mutex<PathBuf>,
    previews: Mutex<VecDeque<(String, planner::Ticket)>>,
    run: Arc<Mutex<RunTracker>>,
    scan_cache: Mutex<Option<(Instant, Value)>>,
}

impl WebContext {
    fn invalidate_scan_cache(&self) {
        if let Ok(mut guard) = self.scan_cache.lock() {
            *guard = None;
        }
    }

    fn scan_snapshot_cached(&self, force_refresh: bool) -> Value {
        if !force_refresh
            && let Ok(guard) = self.scan_cache.lock()
            && let Some((ts, cached)) = guard.as_ref()
            && ts.elapsed() < SCAN_CACHE_TTL
        {
            return cached.clone();
        }
        let fresh = scan_snapshot();
        if let Ok(mut guard) = self.scan_cache.lock() {
            *guard = Some((Instant::now(), fresh.clone()));
        }
        fresh
    }
    fn with_workspace<T>(&self, f: impl FnOnce(&Path) -> T) -> std::result::Result<T, String> {
        let dir = self
            .workspace
            .lock()
            .map_err(|_| "workspace lock poisoned".to_owned())?;
        env::set_current_dir(&*dir)
            .map_err(|_| "cannot access selected workspace directory".to_owned())?;
        Ok(f(&dir))
    }

    fn current_workspace(&self) -> PathBuf {
        self.workspace
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| PathBuf::from("."))
    }

    fn request_graceful_stop(&self) -> std::result::Result<bool, String> {
        let mut guard = self
            .run
            .lock()
            .map_err(|_| "run state lock poisoned".to_owned())?;
        if !guard.is_busy() {
            return Ok(false);
        }
        guard.phase = RunPhase::Stopping;
        guard.stop_requested = true;
        guard.stop_deadline = Some(Instant::now() + GRACEFUL_STOP_TIMEOUT);
        if let Some(child) = guard.child.as_ref() {
            let pid = child.id().to_string();
            let _ = Command::new("/bin/kill")
                .args(["-TERM", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            guard.push_log(
                "[system] ",
                "Sent graceful stop signal (SIGTERM); waiting up to 5s for cleanup...",
            );
        }
        Ok(true)
    }

    fn shutdown_active_run(&self) {
        let _ = self.request_graceful_stop();
        let deadline = Instant::now() + GRACEFUL_STOP_TIMEOUT + Duration::from_millis(500);
        while Instant::now() < deadline {
            let still_busy = self.run.lock().map(|g| g.is_busy()).unwrap_or(false);
            if !still_busy {
                break;
            }
            thread::sleep(Duration::from_millis(80));
        }
    }
}

fn generate_session_token() -> Result<String> {
    let mut f = File::open("/dev/urandom").map_err(|_| "cannot access OS entropy")?;
    let mut raw = [0u8; 16];
    f.read_exact(&mut raw)
        .map_err(|_| "cannot read OS entropy")?;
    let mut hex = String::with_capacity(32);
    for b in raw {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn valid_host(host: &str, port: u16) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}")
}

fn valid_origin(origin: &str, port: u16) -> bool {
    let o = origin.trim().to_ascii_lowercase();
    o == format!("http://127.0.0.1:{port}") || o == format!("http://localhost:{port}")
}

fn parse_web_args(args: &[String]) -> Result<(u16, bool)> {
    let mut port = 0u16;
    let mut open_browser = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--no-open" => {
                open_browser = false;
                i += 1;
            }
            "--port" => {
                let Some(val) = args.get(i + 1) else {
                    return Err("expected port number after --port");
                };
                let parsed: u16 = val.parse().map_err(|_| "invalid port number")?;
                if parsed < 1024 {
                    return Err("port must be in 1024..=65535");
                }
                port = parsed;
                i += 2;
            }
            _ => return Err("usage: dagtie web [--port PORT] [--no-open]"),
        }
    }
    Ok((port, open_browser))
}

fn url_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_target(target: &str) -> (String, BTreeMap<String, String>) {
    let mut query = BTreeMap::new();
    let Some((path, qs)) = target.split_once('?') else {
        return (target.to_owned(), query);
    };
    for pair in qs.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            query.insert(url_decode(k), url_decode(v));
        }
    }
    (path.to_owned(), query)
}

fn read_http_request<R: Read>(
    stream: &mut R,
) -> std::result::Result<HttpRequest, (u16, &'static str, &'static str)> {
    let mut reader = BufReader::new(stream);
    let mut header_bytes = 0usize;
    let mut req_line = String::new();
    let n = reader
        .read_line(&mut req_line)
        .map_err(|_| (400, "Bad Request", "failed to read request"))?;
    if n == 0 {
        return Err((400, "Bad Request", "empty request"));
    }
    header_bytes += n;
    let parts: Vec<&str> = req_line.trim_end_matches(['\r', '\n']).split(' ').collect();
    if parts.len() != 3 || !parts[2].starts_with("HTTP/1.") {
        return Err((400, "Bad Request", "malformed HTTP request line"));
    }
    let method = parts[0].to_owned();
    let (path, query) = parse_target(parts[1]);

    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        let read_n = reader
            .read_line(&mut line)
            .map_err(|_| (400, "Bad Request", "failed to read headers"))?;
        if read_n == 0 {
            return Err((400, "Bad Request", "incomplete headers"));
        }
        header_bytes += read_n;
        if header_bytes > MAX_HEADER_BYTES {
            return Err((
                431,
                "Request Header Fields Too Large",
                "headers exceed 16 KiB",
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), val.trim().to_owned());
        }
    }

    if headers.contains_key("transfer-encoding") {
        return Err((
            400,
            "Bad Request",
            "chunked transfer encoding is not supported",
        ));
    }

    let max_body = if path == "/api/marketplace/wallpaper" {
        MAX_WALLPAPER_BODY_BYTES
    } else {
        MAX_BODY_BYTES
    };
    let content_len = match headers.get("content-length") {
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| (400, "Bad Request", "invalid Content-Length"))?,
        None => {
            if method == "POST" {
                return Err((411, "Length Required", "POST requires Content-Length"));
            }
            0
        }
    };
    if content_len > max_body {
        return Err((413, "Payload Too Large", "request body exceeds limit"));
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|_| (400, "Bad Request", "incomplete request body"))?;
    }
    Ok(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn write_http_response(stream: &mut TcpStream, resp: &HttpResponse) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        resp.body.len()
    );
    if resp.is_html {
        head.push_str("Content-Security-Policy: ");
        head.push_str(CSP_HEADER);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&resp.body);
    let _ = stream.flush();
}

fn discover_local_runs_at(cwd: &Path) -> Vec<Value> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(cwd.join(".git/agent-team")) else {
        return found;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !valid_name(&name) {
            continue;
        }
        let p = entry.path();
        if p.join("mixed.json").is_file() {
            found.push(json!({ "scope": "mixed", "name": name }));
        } else if p.join("run.json").is_file() {
            found.push(json!({ "scope": "team", "name": name }));
        }
    }
    found.sort_by(|a, b| {
        a["name"]
            .as_str()
            .cmp(&b["name"].as_str())
            .then_with(|| a["scope"].as_str().cmp(&b["scope"].as_str()))
    });
    found
}

fn env_readiness_snapshot(profiles: &BTreeMap<String, SavedProfile>) -> Vec<Value> {
    let mut vars = BTreeSet::new();
    for saved in profiles.values() {
        for agent in saved.config.agents.values() {
            if let AgentPreference::Http {
                url_env, key_env, ..
            } = agent
            {
                vars.insert(url_env.clone());
                vars.insert(key_env.clone());
            }
        }
    }
    vars.into_iter()
        .map(|name| {
            let is_set = env::var_os(&name).is_some_and(|v| !v.is_empty());
            json!({ "name": name, "is_set": is_set })
        })
        .collect()
}

fn scan_snapshot() -> Value {
    let scan = discovery::scan();
    let managed = discovery::managed_entries();
    let ready: Vec<Value> = scan
        .ready
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "label": a.label,
                "cmd_name": a.cmd_name,
                "command": a.command_preview(),
                "display_path": ui::short_path(&a.display_path),
                "binary": a.binary,
                "args": a.args,
                "default_timeout_ms": a.default_timeout_ms,
                "is_managed_adapter": a.is_managed_adapter(),
            })
        })
        .collect();
    let needs_adapter: Vec<Value> = scan
        .needs_adapter
        .iter()
        .map(|c| {
            json!({
                "label": c.label,
                "display_path": ui::short_path(&c.binary),
                "adapter_package": c.adapter_package,
                "note_en": c.note_en,
                "note_zh": c.note_zh,
            })
        })
        .collect();
    let custom_managed: Vec<Value> = managed
        .into_iter()
        .map(|(id, entry)| {
            json!({
                "id": id,
                "binary": entry.binary,
                "display_path": ui::short_path(&entry.binary),
                "args": entry.args,
                "timeout_ms": entry.timeout_ms,
            })
        })
        .collect();
    json!({
        "ready": ready,
        "needs_adapter": needs_adapter,
        "managed_registry": custom_managed,
        "managed_registry_path": discovery::managed_registry_path().ok(),
        "npm_available": discovery::find_npm().is_some(),
    })
}

fn budgets_snapshot(ctx: &WebContext) -> Value {
    #[cfg(feature = "http")]
    {
        match ctx.with_workspace(|_| {
            let names = crate::account::list_local();
            let mut items = Vec::new();
            for name in names {
                if let Ok(report) = crate::account::status_report(&name) {
                    items.push(json!({ "name": name, "report": report }));
                }
            }
            items
        }) {
            Ok(items) => json!({ "available": true, "items": items }),
            Err(e) => json!({ "available": true, "items": [], "error": e }),
        }
    }
    #[cfg(not(feature = "http"))]
    {
        let _ = ctx;
        json!({ "available": false, "items": [] })
    }
}

fn mixed_status_snapshot(cwd: &Path, run_name: &str) -> Option<Value> {
    if !valid_name(run_name)
        || !cwd
            .join(".git/agent-team")
            .join(run_name)
            .join("mixed.json")
            .is_file()
    {
        return None;
    }
    #[cfg(all(feature = "acp", feature = "http"))]
    {
        let exe = env::current_exe().ok()?;
        let output = Command::new(exe)
            .args(["mixed", "status", run_name])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        serde_json::from_slice::<Value>(&output.stdout).ok()
    }
    #[cfg(not(all(feature = "acp", feature = "http")))]
    {
        None
    }
}

fn handle_bootstrap(ctx: &WebContext) -> HttpResponse {
    let st = match state() {
        Ok(s) => s,
        Err(e) => return HttpResponse::err_json(500, "Internal Server Error", e),
    };
    let cwd = ctx.current_workspace();
    let is_git = project_base(&cwd).is_ok();
    let mut projects: Vec<_> = st.projects.values().cloned().collect();
    projects.sort_by_key(|p| std::cmp::Reverse(p.last_used_ms));
    let env_readiness = env_readiness_snapshot(&st.profiles);
    let profiles: Vec<Value> = st
        .profiles
        .iter()
        .map(|(name, saved)| {
            json!({
                "name": name,
                "modified_ms": saved.modified_ms,
                "kind": saved.config.kind(),
                "config": saved.config,
            })
        })
        .collect();
    let mkt = ctx
        .with_workspace(|_| marketplace::snapshot())
        .ok()
        .and_then(std::result::Result::ok);
    let active_run = active_run_payload(ctx);
    let local_runs = discover_local_runs_at(&cwd);
    HttpResponse::ok_json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "language": st.language,
        "workspace": {
            "path": cwd,
            "short_path": ui::short_path(&cwd),
            "is_git": is_git,
        },
        "features": {
            "http": cfg!(feature = "http"),
            "acp": cfg!(feature = "acp"),
            "tui": cfg!(feature = "tui"),
            "plugins": cfg!(feature = "plugins"),
            "can_execute": cfg!(all(feature = "acp", feature = "http")),
        },
        "profiles": profiles,
        "projects": projects,
        "env_readiness": env_readiness,
        "agents": ctx.scan_snapshot_cached(false),
        "budgets": budgets_snapshot(ctx),
        "local_runs": local_runs,
        "marketplace": mkt,
        "active_run": active_run,
    }))
}

fn active_run_payload(ctx: &WebContext) -> Value {
    let cwd = ctx.current_workspace();
    let snap = ctx
        .run
        .lock()
        .map(|g| g.snapshot())
        .unwrap_or_else(|_| json!({ "phase": "idle", "logs": [] }));
    let mixed_status = snap["run_name"]
        .as_str()
        .and_then(|n| mixed_status_snapshot(&cwd, n));
    json!({
        "job": snap,
        "mixed_status": mixed_status,
    })
}

fn parse_json_body<T: serde::de::DeserializeOwned>(
    req: &HttpRequest,
) -> std::result::Result<T, HttpResponse> {
    serde_json::from_slice::<T>(&req.body)
        .map_err(|_| HttpResponse::err_json(400, "Bad Request", "invalid JSON request body"))
}

fn handle_request(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    // Enforce loopback Host header strictly on every request (DNS rebinding guard).
    let host_ok = req
        .headers
        .get("host")
        .is_some_and(|h| valid_host(h, ctx.port));
    if !host_ok {
        return HttpResponse::err_json(403, "Forbidden", "invalid Host header");
    }

    // Enforce Origin + constant-time session token on all mutating requests.
    if req.method != "GET" {
        if let Some(origin) = req.headers.get("origin")
            && !valid_origin(origin, ctx.port)
        {
            return HttpResponse::err_json(403, "Forbidden", "cross-origin request denied");
        }
        let token_ok = req
            .headers
            .get("x-dagtie-token")
            .is_some_and(|t| ct_eq(t.as_bytes(), ctx.token.as_bytes()));
        if !token_ok {
            return HttpResponse::err_json(403, "Forbidden", "missing or invalid session token");
        }
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => {
            let lang = if super::language() == Language::En {
                "en"
            } else {
                "zh-CN"
            };
            let (mode, init_css) = marketplace::initial_theme_head();
            let html = INDEX_HTML
                .replace("__DAGTIE_TOKEN__", &ctx.token)
                .replace("__DAGTIE_LANG__", lang)
                .replace("__DAGTIE_MODE__", mode)
                .replace("__DAGTIE_INIT_CSS__", &init_css);
            HttpResponse::html(html)
        }
        ("GET", "/assets/style.css") => {
            HttpResponse::asset("text/css; charset=utf-8", STYLE_CSS.as_bytes().to_vec())
        }
        ("GET", "/assets/app.js") => HttpResponse::asset(
            "application/javascript; charset=utf-8",
            APP_JS.as_bytes().to_vec(),
        ),
        ("GET", "/api/bootstrap") => handle_bootstrap(ctx),
        ("GET", "/api/agents/scan") => HttpResponse::ok_json(ctx.scan_snapshot_cached(true)),
        ("GET", "/api/runs/active") => HttpResponse::ok_json(active_run_payload(ctx)),
        ("GET", "/api/budgets") => HttpResponse::ok_json(budgets_snapshot(ctx)),
        ("GET", "/api/health") => handle_health(ctx, req),
        ("GET", "/api/marketplace") => match ctx.with_workspace(|_| marketplace::snapshot()) {
            Ok(Ok(snap)) => {
                HttpResponse::ok_json(serde_json::to_value(snap).unwrap_or(Value::Null))
            }
            Ok(Err(e)) | Err(e) => HttpResponse::err_json(500, "Internal Server Error", e),
        },
        ("GET", "/api/marketplace/wallpaper") => match marketplace::read_wallpaper() {
            Ok(Some((mime, bytes))) => HttpResponse::asset(mime, bytes),
            Ok(None) => HttpResponse::err_json(404, "Not Found", "no wallpaper configured"),
            Err(e) => HttpResponse::err_json(400, "Bad Request", e),
        },

        ("POST", "/api/workspace/select") => handle_workspace_select(ctx, req),
        ("POST", "/api/language") => handle_language(req),
        ("POST", "/api/agents/install-adapters") => handle_install_adapters(ctx, req),
        ("POST", "/api/agents/register-custom") => handle_register_custom_agent(ctx, req),
        ("POST", "/api/profiles/save") => handle_profile_save(ctx, req),
        ("POST", "/api/profiles/delete") => handle_profile_delete(req),
        ("POST", "/api/chat/send") => handle_chat_send(ctx, req),
        ("POST", "/api/plan/preview") => handle_plan_preview(ctx, req),
        ("POST", "/api/runs/start") => handle_run_start(ctx, req),
        ("POST", "/api/runs/stop") => match ctx.request_graceful_stop() {
            Ok(stopped) => HttpResponse::ok_json(json!({ "stopping": stopped })),
            Err(e) => HttpResponse::err_json(500, "Internal Server Error", e),
        },
        ("POST", "/api/runs/inspect") => handle_run_inspect(ctx, req),
        ("POST", "/api/runs/approve") => handle_run_approve(ctx, req),
        ("POST", "/api/projects/remember") => handle_project_remember(ctx),
        ("POST", "/api/projects/forget") => handle_project_forget(req),
        ("POST", "/api/budgets/create") => handle_budget_create(ctx, req),
        ("POST", "/api/marketplace/install") => handle_marketplace_install(ctx, req),
        ("POST", "/api/marketplace/toggle") => handle_marketplace_toggle(ctx, req),
        ("POST", "/api/marketplace/uninstall") => handle_marketplace_uninstall(ctx, req),
        ("POST", "/api/marketplace/appearance") => handle_marketplace_appearance(req),
        ("POST", "/api/marketplace/wallpaper") => handle_marketplace_wallpaper(req),
        ("POST", "/api/marketplace/sources/add") => handle_source_add(req),
        ("POST", "/api/marketplace/sources/remove") => handle_source_remove(req),
        ("POST", "/api/marketplace/sources/sync") => handle_source_sync(req),
        _ => HttpResponse::err_json(404, "Not Found", "unknown route"),
    }
}

fn handle_workspace_select(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        path: String,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    // Consistent lock order (`workspace` -> `run`) prevents TOCTOU against `handle_run_start`.
    let mut guard = match ctx.workspace.lock() {
        Ok(g) => g,
        Err(_) => {
            return HttpResponse::err_json(500, "Internal Server Error", "workspace lock failed");
        }
    };
    if ctx.run.lock().is_ok_and(|g| g.is_busy()) {
        return HttpResponse::err_json(
            409,
            "Conflict",
            "cannot switch workspace while a run is active or stopping",
        );
    }
    let resolved = match path_value(&body.path) {
        Ok(p) => p,
        Err(e) => return HttpResponse::err_json(400, "Bad Request", e),
    };
    if env::set_current_dir(&resolved).is_err() {
        return HttpResponse::err_json(400, "Bad Request", "cannot open selected directory");
    }
    *guard = resolved.clone();
    let is_git = project_base(&resolved).is_ok();
    HttpResponse::ok_json(json!({
        "path": resolved,
        "short_path": ui::short_path(&resolved),
        "is_git": is_git,
    }))
}

fn handle_language(req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        language: Language,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(e) = update(|s| {
        s.language = body.language;
        Ok(())
    }) {
        return HttpResponse::err_json(500, "Internal Server Error", e);
    }
    HttpResponse::ok_json(json!({ "language": body.language }))
}

fn handle_install_adapters(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        packages: Vec<String>,
        confirmed: bool,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !body.confirmed {
        return HttpResponse::err_json(400, "Bad Request", "explicit confirmation is required");
    }
    let refs: Vec<&str> = body.packages.iter().map(String::as_str).collect();
    match discovery::install_adapters(&refs) {
        Ok(()) => HttpResponse::ok_json(ctx.scan_snapshot_cached(true)),
        Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_register_custom_agent(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        id: String,
        binary: String,
        #[serde(default)]
        args: Vec<String>,
        timeout_ms: u64,
        confirmed: bool,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !body.confirmed {
        return HttpResponse::err_json(400, "Bad Request", "explicit confirmation is required");
    }
    match discovery::register_custom_entry(
        &body.id,
        Path::new(&body.binary),
        body.args,
        body.timeout_ms,
    ) {
        Ok(path) => HttpResponse::ok_json(json!({
            "id": body.id,
            "registry_path": path,
            "agents": ctx.scan_snapshot_cached(true),
        })),
        Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_profile_save(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    ctx.invalidate_scan_cache();
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        name: String,
        config: TeamProfile,
        #[serde(default)]
        managed_agents: BTreeMap<String, discovery::ManagedEntry>,
    }
    let mut body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !valid_name(&body.name) {
        return HttpResponse::err_json(400, "Bad Request", "invalid team name");
    }
    if !body.managed_agents.is_empty() {
        match discovery::save_managed_entries(&body.managed_agents) {
            Ok(reg_path) => {
                if body.config.acp_registry.is_none() && body.config.kind() != "http" {
                    body.config.acp_registry = Some(reg_path);
                }
            }
            Err(e) => return HttpResponse::err_json(400, "Bad Request", e),
        }
    }
    if body.config.kind() != "http"
        && body.config.acp_registry.is_none()
        && let Ok(reg_path) = discovery::managed_registry_path()
    {
        body.config.acp_registry = Some(reg_path);
    }
    if let Err(e) = body.config.validate() {
        return HttpResponse::err_json(400, "Bad Request", e);
    }
    let name = body.name.clone();
    let cfg = body.config;
    if let Err(e) = update(|s| {
        s.profiles.insert(
            name.clone(),
            SavedProfile {
                modified_ms: now_ms(),
                config: cfg,
            },
        );
        Ok(())
    }) {
        return HttpResponse::err_json(400, "Bad Request", e);
    }
    HttpResponse::ok_json(json!({ "name": name, "saved": true }))
}

fn handle_profile_delete(req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        name: String,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(e) = update(|s| {
        s.profiles
            .remove(&body.name)
            .ok_or("unknown team profile")?;
        Ok(())
    }) {
        return HttpResponse::err_json(400, "Bad Request", e);
    }
    HttpResponse::ok_json(json!({ "name": body.name, "removed": true }))
}

fn handle_chat_send(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[cfg(not(feature = "acp"))]
    {
        let _ = (ctx, req);
        HttpResponse::err_json(
            400,
            "Bad Request",
            "direct local agent chat requires a build with the `acp` feature",
        )
    }
    #[cfg(feature = "acp")]
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            agent_id: String,
            prompt: String,
            confirmed: bool,
        }
        let body: Body = match parse_json_body(req) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !body.confirmed {
            return HttpResponse::err_json(
                400,
                "Bad Request",
                "explicit confirmation is required before invoking a local agent",
            );
        }
        let prompt = body.prompt.trim().to_owned();
        if !valid_name(&body.agent_id)
            || prompt.is_empty()
            || prompt.len() > 16_384
            || super::credential_like(&prompt)
        {
            return HttpResponse::err_json(
                400,
                "Bad Request",
                "invalid agent ID or unsafe/empty prompt",
            );
        }
        let reg_path = if discovery::managed_entries().contains_key(&body.agent_id) {
            match discovery::managed_registry_path() {
                Ok(p) => p,
                Err(e) => return HttpResponse::err_json(500, "Internal Server Error", e),
            }
        } else {
            let scan = discovery::scan();
            let Some(found) = scan.ready.iter().find(|a| a.id == body.agent_id) else {
                return HttpResponse::err_json(
                    400,
                    "Bad Request",
                    "local agent not found; scan or register it first",
                );
            };
            let mut map = BTreeMap::new();
            map.insert(
                body.agent_id.clone(),
                found.to_managed_entry(found.default_timeout_ms),
            );
            match discovery::save_managed_entries(&map) {
                Ok(p) => p,
                Err(e) => return HttpResponse::err_json(400, "Bad Request", e),
            }
        };
        let Some(reg_str) = reg_path.to_str() else {
            return HttpResponse::err_json(500, "Internal Server Error", "non UTF-8 registry path");
        };

        let ws_guard = match ctx.workspace.lock() {
            Ok(g) => g,
            Err(_) => {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    "workspace lock poisoned",
                );
            }
        };
        let cwd = ws_guard.clone();
        let Some(cwd_str) = cwd.to_str() else {
            return HttpResponse::err_json(
                500,
                "Internal Server Error",
                "non UTF-8 workspace path",
            );
        };
        let mut guard = match ctx.run.lock() {
            Ok(g) => g,
            Err(_) => {
                return HttpResponse::err_json(500, "Internal Server Error", "run lock poisoned");
            }
        };
        if guard.is_busy() {
            return HttpResponse::err_json(409, "Conflict", "another run is already active");
        }
        let Ok(exe) = env::current_exe() else {
            return HttpResponse::err_json(
                500,
                "Internal Server Error",
                "cannot locate dagtie binary",
            );
        };
        let mut child = match Command::new(exe)
            .args([
                "acp",
                "run",
                reg_str,
                &body.agent_id,
                cwd_str,
                "--allow-external",
            ])
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    "failed to start local agent",
                );
            }
        };
        if let Some(mut stdin) = child.stdin.take() {
            let prompt_bytes = prompt.into_bytes();
            thread::spawn(move || {
                let _ = stdin.write_all(&prompt_bytes);
            });
        }
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        guard.phase = RunPhase::Running;
        guard.kind = "chat";
        guard.run_name = Some(body.agent_id.clone());
        guard.agent_id = Some(body.agent_id.clone());
        guard.profile_name = None;
        guard.started_ms = Some(now_ms());
        guard.finished_ms = None;
        guard.exit_code = None;
        guard.reply_text = None;
        guard.reply_meta = None;
        guard.logs.clear();
        guard.stop_requested = false;
        guard.stop_deadline = None;
        guard.push_log(
            "[system] ",
            &format!("Invoking local agent '{}'…", body.agent_id),
        );
        guard.child = Some(child);
        let snap = guard.snapshot();
        drop(guard);
        drop(ws_guard);

        let stdout_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        if let Some(out) = stdout {
            let buf_ref = Arc::clone(&stdout_buf);
            thread::spawn(move || {
                let mut collected = Vec::new();
                let _ = out.take(512 * 1024).read_to_end(&mut collected);
                if let Ok(mut b) = buf_ref.lock() {
                    *b = collected;
                }
            });
        }
        if let Some(err) = stderr {
            let run_ref = Arc::clone(&ctx.run);
            thread::spawn(move || {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(std::result::Result::ok) {
                    if let Ok(mut g) = run_ref.lock() {
                        g.push_log("", &line);
                    }
                }
            });
        }

        let run_ref = Arc::clone(&ctx.run);
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(80));
                let Ok(mut g) = run_ref.lock() else {
                    return;
                };
                let stop_requested = g.stop_requested;
                let escalate = g.stop_deadline.is_some_and(|d| Instant::now() >= d);
                let Some(child) = g.child.as_mut() else {
                    return;
                };
                match child.try_wait() {
                    Ok(Some(status)) => {
                        g.child = None;
                        g.finished_ms = Some(now_ms());
                        g.exit_code = status.code();
                        drop(g);
                        thread::sleep(Duration::from_millis(40));
                        let raw_out = stdout_buf.lock().map(|b| b.clone()).unwrap_or_default();
                        let Ok(mut g) = run_ref.lock() else {
                            return;
                        };
                        if let Ok(parsed) = serde_json::from_slice::<Value>(&raw_out) {
                            if let Some(text) = parsed.get("text").and_then(Value::as_str) {
                                g.reply_text = Some(text.to_owned());
                            }
                            g.reply_meta = Some(json!({
                                "status": parsed.get("status"),
                                "first_text_ms": parsed.get("first_text_ms"),
                                "elapsed_ms": parsed.get("elapsed_ms"),
                                "session_usage": parsed.get("session_usage"),
                                "error": parsed.get("error"),
                            }));
                        } else if !raw_out.is_empty() {
                            g.reply_text =
                                Some(String::from_utf8_lossy(&raw_out).trim().to_owned());
                        }
                        g.phase = if stop_requested {
                            RunPhase::Cancelled
                        } else if status.success() {
                            RunPhase::Succeeded
                        } else {
                            RunPhase::Failed
                        };
                        return;
                    }
                    Ok(None) => {
                        if escalate {
                            let _ = child.kill();
                            g.stop_deadline = None;
                            g.push_log(
                                "[system] ",
                                "Graceful timeout elapsed; forced termination.",
                            );
                        }
                    }
                    Err(_) => {
                        g.child = None;
                        g.finished_ms = Some(now_ms());
                        g.phase = RunPhase::Failed;
                        return;
                    }
                }
            }
        });

        HttpResponse::ok_json(snap)
    }
}

fn handle_plan_preview(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        profile: String,
        request: planner::Request,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let built = match ctx.with_workspace(|_| planner::build(&body.profile, body.request)) {
        Ok(Ok(ticket)) => ticket,
        Ok(Err(e)) => return HttpResponse::err_json(400, "Bad Request", e),
        Err(e) => return HttpResponse::err_json(500, "Internal Server Error", e),
    };
    let ticket_json = match serde_json::to_value(&built) {
        Ok(v) => v,
        Err(_) => {
            return HttpResponse::err_json(
                500,
                "Internal Server Error",
                "cannot serialize preview",
            );
        }
    };
    let approval_id = built.approval_id.clone();
    if let Ok(mut cache) = ctx.previews.lock() {
        cache.retain(|(id, _)| id != &approval_id);
        if cache.len() >= MAX_PREVIEW_CACHE {
            cache.pop_front();
        }
        cache.push_back((approval_id.clone(), built));
    }
    HttpResponse::ok_json(json!({
        "approval_id": approval_id,
        "ticket": ticket_json,
    }))
}

fn handle_run_start(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[cfg(not(all(feature = "acp", feature = "http")))]
    {
        let _ = (ctx, req);
        HttpResponse::err_json(
            400,
            "Bad Request",
            "external execution requires a build with both acp and http features; offline preview is still available",
        )
    }
    #[cfg(all(feature = "acp", feature = "http"))]
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            run_name: String,
            approval_id: String,
            confirmed: bool,
        }
        let body: Body = match parse_json_body(req) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !body.confirmed {
            return HttpResponse::err_json(
                400,
                "Bad Request",
                "explicit approval confirmation is required",
            );
        }
        if !valid_name(&body.run_name) {
            return HttpResponse::err_json(400, "Bad Request", "invalid run name");
        }
        let (ticket_bytes, profile_name, approved_project) = {
            let Ok(cache) = ctx.previews.lock() else {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    "preview cache unavailable",
                );
            };
            let Some((_, ticket)) = cache.iter().find(|(id, _)| id == &body.approval_id) else {
                return HttpResponse::err_json(
                    400,
                    "Bad Request",
                    "preview approval ID not found or expired; generate a fresh preview first",
                );
            };
            let Ok(bytes) = serde_json::to_vec(ticket) else {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    "cannot encode ticket",
                );
            };
            (
                bytes,
                ticket.profile_name().to_owned(),
                PathBuf::from(ticket.approved_project()),
            )
        };

        // Acquire `workspace` before `run` to match `handle_workspace_select` and pin the active dir.
        let _ws_guard = match ctx.workspace.lock() {
            Ok(g) => g,
            Err(_) => {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    "workspace lock poisoned",
                );
            }
        };
        let mut guard = match ctx.run.lock() {
            Ok(g) => g,
            Err(_) => {
                return HttpResponse::err_json(500, "Internal Server Error", "run lock poisoned");
            }
        };
        if guard.is_busy() {
            return HttpResponse::err_json(409, "Conflict", "another run is already active");
        }
        let Ok(exe) = env::current_exe() else {
            return HttpResponse::err_json(
                500,
                "Internal Server Error",
                "cannot locate dagtie binary",
            );
        };
        let mut child = match Command::new(exe)
            .args([
                "plan",
                "execute",
                &body.run_name,
                &body.approval_id,
                "--allow-external",
            ])
            .current_dir(&approved_project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    "failed to start dagtie run",
                );
            }
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&ticket_bytes);
        }
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        guard.phase = RunPhase::Running;
        guard.kind = "team";
        guard.run_name = Some(body.run_name.clone());
        guard.agent_id = None;
        guard.profile_name = Some(profile_name);
        guard.started_ms = Some(now_ms());
        guard.finished_ms = None;
        guard.exit_code = None;
        guard.reply_text = None;
        guard.reply_meta = None;
        guard.logs.clear();
        guard.stop_requested = false;
        guard.stop_deadline = None;
        guard.push_log(
            "[system] ",
            &format!("Started run '{}' with explicit approval.", body.run_name),
        );
        guard.child = Some(child);
        let snap = guard.snapshot();
        drop(guard);

        if let Some(out) = stdout {
            let run_ref = Arc::clone(&ctx.run);
            thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(std::result::Result::ok) {
                    if let Ok(mut g) = run_ref.lock() {
                        g.push_log("", &line);
                    }
                }
            });
        }
        if let Some(err) = stderr {
            let run_ref = Arc::clone(&ctx.run);
            thread::spawn(move || {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(std::result::Result::ok) {
                    if let Ok(mut g) = run_ref.lock() {
                        g.push_log("[err] ", &line);
                    }
                }
            });
        }

        let run_ref = Arc::clone(&ctx.run);
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(80));
                let Ok(mut g) = run_ref.lock() else {
                    return;
                };
                let stop_requested = g.stop_requested;
                let escalate = g.stop_deadline.is_some_and(|d| Instant::now() >= d);
                let Some(child) = g.child.as_mut() else {
                    return;
                };
                match child.try_wait() {
                    Ok(Some(status)) => {
                        g.child = None;
                        g.finished_ms = Some(now_ms());
                        g.exit_code = status.code();
                        g.phase = if stop_requested {
                            RunPhase::Cancelled
                        } else if status.success() {
                            RunPhase::Succeeded
                        } else {
                            RunPhase::Failed
                        };
                        let summary =
                            format!("Run finished ({:?}, code={:?}).", g.phase, g.exit_code);
                        g.push_log("[system] ", &summary);
                        return;
                    }
                    Ok(None) => {
                        if escalate {
                            let _ = child.kill();
                            g.stop_deadline = None;
                            g.push_log(
                                "[system] ",
                                "Graceful timeout elapsed; forced termination.",
                            );
                        }
                    }
                    Err(_) => {
                        g.child = None;
                        g.finished_ms = Some(now_ms());
                        g.phase = RunPhase::Failed;
                        return;
                    }
                }
            }
        });

        HttpResponse::ok_json(snap)
    }
}

fn handle_run_inspect(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[cfg(not(all(feature = "acp", feature = "http")))]
    {
        let _ = (ctx, req);
        HttpResponse::err_json(
            400,
            "Bad Request",
            "mixed handoff inspect requires acp+http features",
        )
    }
    #[cfg(all(feature = "acp", feature = "http"))]
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            run_name: String,
            source_task: String,
        }
        let body: Body = match parse_json_body(req) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !valid_name(&body.run_name) || !valid_name(&body.source_task) {
            return HttpResponse::err_json(400, "Bad Request", "invalid run or task name");
        }
        let cwd = ctx.current_workspace();
        let Ok(exe) = env::current_exe() else {
            return HttpResponse::err_json(
                500,
                "Internal Server Error",
                "cannot locate dagtie binary",
            );
        };
        let output = match Command::new(exe)
            .args(["mixed", "inspect", &body.run_name, &body.source_task])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .output()
        {
            Ok(o) => o,
            Err(_) => {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    "inspect command failed",
                );
            }
        };
        if !output.status.success() {
            let msg = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return HttpResponse::err_json(
                400,
                "Bad Request",
                if msg.is_empty() {
                    "inspect failed".into()
                } else {
                    msg
                },
            );
        }
        let val = serde_json::from_slice::<Value>(&output.stdout).unwrap_or_else(
            |_| json!({ "raw": String::from_utf8_lossy(&output.stdout).into_owned() }),
        );
        HttpResponse::ok_json(val)
    }
}

fn handle_run_approve(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[cfg(not(all(feature = "acp", feature = "http")))]
    {
        let _ = (ctx, req);
        HttpResponse::err_json(
            400,
            "Bad Request",
            "mixed handoff approval requires acp+http features",
        )
    }
    #[cfg(all(feature = "acp", feature = "http"))]
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            run_name: String,
            source_task: String,
            dest_task: String,
            receipt_id: String,
            confirmed: bool,
        }
        let body: Body = match parse_json_body(req) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !body.confirmed {
            return HttpResponse::err_json(400, "Bad Request", "explicit confirmation is required");
        }
        if !valid_name(&body.run_name)
            || !valid_name(&body.source_task)
            || !valid_name(&body.dest_task)
            || body.receipt_id.trim().is_empty()
            || body.receipt_id.len() > 128
        {
            return HttpResponse::err_json(
                400,
                "Bad Request",
                "invalid handoff approval parameters",
            );
        }
        let cwd = ctx.current_workspace();
        let Ok(exe) = env::current_exe() else {
            return HttpResponse::err_json(
                500,
                "Internal Server Error",
                "cannot locate dagtie binary",
            );
        };
        let output = match Command::new(exe)
            .args([
                "mixed",
                "approve",
                &body.run_name,
                &body.source_task,
                &body.dest_task,
                &body.receipt_id,
            ])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .output()
        {
            Ok(o) => o,
            Err(_) => {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    "approve command failed",
                );
            }
        };
        if !output.status.success() {
            let msg = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return HttpResponse::err_json(
                400,
                "Bad Request",
                if msg.is_empty() {
                    "approve failed".into()
                } else {
                    msg
                },
            );
        }
        HttpResponse::ok_json(json!({
            "approved": true,
            "mixed_status": mixed_status_snapshot(&cwd, &body.run_name),
        }))
    }
}

fn handle_project_remember(ctx: &WebContext) -> HttpResponse {
    let cwd = ctx.current_workspace();
    let Some(s) = cwd.to_str() else {
        return HttpResponse::err_json(400, "Bad Request", "non UTF-8 project path");
    };
    let resolved = match path_value(s) {
        Ok(p) => p,
        Err(e) => return HttpResponse::err_json(400, "Bad Request", e),
    };
    if let Err(e) = record(resolved.clone(), "manual", None, None, &[]) {
        return HttpResponse::err_json(400, "Bad Request", e);
    }
    HttpResponse::ok_json(json!({ "remembered": true, "path": resolved }))
}

fn handle_project_forget(req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        path: String,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(e) = update(|s| {
        let key = project_key(s, &body.path)?;
        s.projects.remove(&key);
        Ok(())
    }) {
        return HttpResponse::err_json(400, "Bad Request", e);
    }
    HttpResponse::ok_json(json!({ "forgotten": true, "project_files_deleted": false }))
}

fn handle_budget_create(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[cfg(not(feature = "http"))]
    {
        let _ = (ctx, req);
        HttpResponse::err_json(
            400,
            "Bad Request",
            "local budgets require the `http` feature",
        )
    }
    #[cfg(feature = "http")]
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RateInput {
            model: String,
            input_per_m: String,
            output_per_m: String,
            cached_per_m: String,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Body {
            name: String,
            project_usd: String,
            rates: Vec<RateInput>,
        }
        let body: Body = match parse_json_body(req) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !valid_name(&body.name) || body.rates.is_empty() || body.rates.len() > 16 {
            return HttpResponse::err_json(
                400,
                "Bad Request",
                "invalid budget name or model rates",
            );
        }
        let project_nusd = match ui::parse_usd_to_nusd(&body.project_usd) {
            Ok(v) if v > 0 => v,
            Ok(_) => return HttpResponse::err_json(400, "Bad Request", "spending cap must be > 0"),
            Err(e) => return HttpResponse::err_json(400, "Bad Request", e),
        };
        let mut rates = BTreeMap::new();
        for r in &body.rates {
            if r.model.trim().is_empty() || r.model.len() > 256 || super::credential_like(&r.model)
            {
                return HttpResponse::err_json(400, "Bad Request", "invalid model identifier");
            }
            let input = match ui::parse_per_million_to_nusd(&r.input_per_m) {
                Ok(v) => v,
                Err(e) => return HttpResponse::err_json(400, "Bad Request", e),
            };
            let output = match ui::parse_per_million_to_nusd(&r.output_per_m) {
                Ok(v) => v,
                Err(e) => return HttpResponse::err_json(400, "Bad Request", e),
            };
            let cached = match ui::parse_per_million_to_nusd(&r.cached_per_m) {
                Ok(v) => v,
                Err(e) => return HttpResponse::err_json(400, "Bad Request", e),
            };
            rates.insert(
                r.model.trim().to_owned(),
                rust_agent_cli_dev::billing::Rate {
                    input,
                    output,
                    cached,
                },
            );
        }
        let policy = rust_agent_cli_dev::billing::Budget {
            rates,
            project_nusd: Some(project_nusd),
            model_nusd: BTreeMap::new(),
        };
        match ctx.with_workspace(|_| crate::account::init_policy(&body.name, policy)) {
            Ok(Ok(())) => HttpResponse::ok_json(json!({ "name": body.name, "created": true })),
            Ok(Err(e)) => HttpResponse::err_json(400, "Bad Request", e),
            Err(e) => HttpResponse::err_json(500, "Internal Server Error", e),
        }
    }
}

fn handle_health(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    let Some(scope) = req.query.get("scope") else {
        return HttpResponse::err_json(400, "Bad Request", "missing scope query param");
    };
    let Some(name) = req.query.get("name") else {
        return HttpResponse::err_json(400, "Bad Request", "missing name query param");
    };
    if !matches!(scope.as_str(), "team" | "mixed") || !valid_name(name) {
        return HttpResponse::err_json(400, "Bad Request", "invalid health scope or run name");
    }
    let args = vec![scope.clone(), name.clone()];
    match ctx.with_workspace(|_| crate::health_report(&args)) {
        Ok(Ok(report)) => HttpResponse::ok_json(report),
        Ok(Err(e)) => HttpResponse::err_json(400, "Bad Request", e),
        Err(e) => HttpResponse::err_json(500, "Internal Server Error", e),
    }
}

fn handle_marketplace_install(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        extension: marketplace::ExtensionManifest,
        source_origin: marketplace::SourceOrigin,
        confirmed: bool,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !body.confirmed {
        return HttpResponse::err_json(400, "Bad Request", "explicit confirmation is required");
    }
    match ctx.with_workspace(|_| marketplace::install(body.extension, body.source_origin)) {
        Ok(Ok(res)) => {
            ctx.invalidate_scan_cache();
            HttpResponse::ok_json(res)
        }
        Ok(Err(e)) | Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_marketplace_toggle(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        id: String,
        enabled: bool,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match ctx.with_workspace(|_| marketplace::toggle(&body.id, body.enabled)) {
        Ok(Ok(res)) => {
            ctx.invalidate_scan_cache();
            HttpResponse::ok_json(res)
        }
        Ok(Err(e)) | Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_marketplace_uninstall(ctx: &WebContext, req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        id: String,
        #[serde(default)]
        force: bool,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match ctx.with_workspace(|_| marketplace::uninstall(&body.id, body.force)) {
        Ok(Ok(res)) => {
            ctx.invalidate_scan_cache();
            HttpResponse::ok_json(res)
        }
        Ok(Err(e)) | Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_marketplace_appearance(req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        #[serde(default)]
        active_theme: Option<Option<String>>,
        #[serde(default)]
        accent: Option<Option<String>>,
        #[serde(default)]
        glass_opacity: Option<u8>,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match marketplace::update_appearance(body.active_theme, body.accent, body.glass_opacity) {
        Ok(app) => HttpResponse::ok_json(app),
        Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_marketplace_wallpaper(req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        data_url: Option<String>,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match marketplace::set_wallpaper(body.data_url.as_deref()) {
        Ok(app) => HttpResponse::ok_json(app),
        Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_source_add(req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        name: String,
        location: String,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match marketplace::add_source(&body.name, &body.location) {
        Ok(src) => HttpResponse::ok_json(serde_json::to_value(src).unwrap_or(Value::Null)),
        Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_source_remove(req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        id: String,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match marketplace::remove_source(&body.id) {
        Ok(()) => HttpResponse::ok_json(json!({ "removed": true })),
        Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn handle_source_sync(req: &HttpRequest) -> HttpResponse {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        id: String,
        confirmed: bool,
    }
    let body: Body = match parse_json_body(req) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !body.confirmed {
        return HttpResponse::err_json(
            400,
            "Bad Request",
            "explicit confirmation is required to sync source",
        );
    }
    match marketplace::sync_source(&body.id) {
        Ok(src) => HttpResponse::ok_json(serde_json::to_value(src).unwrap_or(Value::Null)),
        Err(e) => HttpResponse::err_json(400, "Bad Request", e),
    }
}

fn open_default_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("/usr/bin/open");
        c.arg(url);
        c
    };
    #[cfg(not(target_os = "macos"))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn serve_loop(listener: TcpListener, ctx: Arc<WebContext>, stop: Arc<AtomicBool>) -> Result<()> {
    listener
        .set_nonblocking(true)
        .map_err(|_| "cannot configure local listener")?;
    let active_conns = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let current = active_conns.fetch_add(1, Ordering::AcqRel);
                if current >= MAX_ACTIVE_CONNS {
                    active_conns.fetch_sub(1, Ordering::AcqRel);
                    let resp = HttpResponse::err_json(
                        503,
                        "Service Unavailable",
                        "too many concurrent local requests",
                    );
                    write_http_response(&mut stream, &resp);
                    continue;
                }
                let ctx_clone = Arc::clone(&ctx);
                let conns_clone = Arc::clone(&active_conns);
                thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
                    let resp = match read_http_request(&mut stream) {
                        Ok(req) => handle_request(&ctx_clone, &req),
                        Err((status, reason, msg)) => HttpResponse::err_json(status, reason, msg),
                    };
                    write_http_response(&mut stream, &resp);
                    conns_clone.fetch_sub(1, Ordering::AcqRel);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    ctx.shutdown_active_run();
    Ok(())
}

pub fn web_entry(args: &[String]) -> Result<()> {
    let (port, open_browser) = parse_web_args(args)?;
    let cwd = env::current_dir().map_err(|_| "current directory unavailable")?;
    let listener =
        TcpListener::bind(("127.0.0.1", port)).map_err(|_| "cannot bind local 127.0.0.1 port")?;
    let addr: SocketAddr = listener
        .local_addr()
        .map_err(|_| "cannot determine local address")?;
    let token = generate_session_token()?;
    let stop = Arc::new(AtomicBool::new(false));

    #[cfg(any(feature = "acp", feature = "http", feature = "tui"))]
    {
        for &sig in signal_hook::consts::TERM_SIGNALS
            .iter()
            .chain([&libc::SIGHUP])
        {
            let _ = signal_hook::flag::register(sig, Arc::clone(&stop));
        }
    }

    let url = format!("http://127.0.0.1:{}/", addr.port());
    let zh = super::language() == Language::Zh;
    if zh {
        println!("Dagtie 本地网页工作台已启动（仅限本机访问）");
        println!("访问地址: {url}");
        println!("按 Ctrl+C 即可安全停止并退出。");
    } else {
        println!("Dagtie local web workbench started (loopback only)");
        println!("Open: {url}");
        println!("Press Ctrl+C to stop cleanly.");
    }
    let _ = std::io::stdout().flush();

    if open_browser {
        open_default_browser(&url);
    }

    let ctx = Arc::new(WebContext {
        port: addr.port(),
        token,
        workspace: Mutex::new(cwd),
        previews: Mutex::new(VecDeque::new()),
        run: Arc::new(Mutex::new(RunTracker::default())),
        scan_cache: Mutex::new(None),
    });
    serve_loop(listener, ctx, stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_flags_validates_port_range() {
        assert_eq!(parse_web_args(&[]).unwrap(), (0, true));
        assert_eq!(parse_web_args(&["--no-open".into()]).unwrap(), (0, false));
        assert_eq!(
            parse_web_args(&["--port".into(), "8765".into(), "--no-open".into()]).unwrap(),
            (8765, false)
        );
        assert!(parse_web_args(&["--port".into(), "80".into()]).is_err());
        assert!(parse_web_args(&["--port".into(), "abc".into()]).is_err());
        assert!(parse_web_args(&["--unknown".into()]).is_err());
    }

    #[test]
    fn security_checks_block_bad_host_origin_and_token() {
        assert!(valid_host("127.0.0.1:8080", 8080));
        assert!(valid_host("localhost:8080", 8080));
        assert!(valid_host("LOCALHOST:8080", 8080));
        assert!(!valid_host("evil.com:8080", 8080));
        assert!(!valid_host("127.0.0.1:9999", 8080));

        assert!(valid_origin("http://127.0.0.1:8080", 8080));
        assert!(valid_origin("http://localhost:8080", 8080));
        assert!(!valid_origin("https://evil.example", 8080));

        assert!(ct_eq(b"abcdef0123456789", b"abcdef0123456789"));
        assert!(!ct_eq(b"abcdef0123456789", b"abcdef0123456780"));
        assert!(!ct_eq(b"short", b"longer"));
    }

    #[test]
    fn parse_http_request_enforces_header_and_body_caps() {
        let ok_req = b"POST /api/language HTTP/1.1\r\nHost: 127.0.0.1:9000\r\nContent-Length: 17\r\n\r\n{\"language\":\"zh\"}";
        let parsed = read_http_request(&mut &ok_req[..]).unwrap();
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.path, "/api/language");
        assert_eq!(parsed.body, br#"{"language":"zh"}"#);

        let chunked = b"POST /api/language HTTP/1.1\r\nHost: 127.0.0.1:9000\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        assert!(read_http_request(&mut &chunked[..]).is_err());

        let huge_default = format!(
            "POST /api/language HTTP/1.1\r\nHost: 127.0.0.1:9000\r\nContent-Length: {}\r\n\r\n",
            300 * 1024
        );
        assert!(read_http_request(&mut huge_default.as_bytes()).is_err());

        let wall_req = b"POST /api/marketplace/wallpaper HTTP/1.1\r\nHost: 127.0.0.1:9000\r\nContent-Length: 17\r\n\r\n{\"data_url\":null}";
        assert!(read_http_request(&mut &wall_req[..]).is_ok());
    }
}
