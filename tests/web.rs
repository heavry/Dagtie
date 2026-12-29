use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct TempWorkspace {
    root: PathBuf,
    prefs: PathBuf,
    project: PathBuf,
    other_dir: PathBuf,
    fake_bin: PathBuf,
}

impl TempWorkspace {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "dagtie-web-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let prefs = root.join("prefs");
        let project = root.join("project");
        let other_dir = root.join("other");
        let fake_bin = root.join("bin");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&other_dir).unwrap();
        fs::create_dir_all(&fake_bin).unwrap();

        let agy = fake_bin.join("agy");
        fs::write(&agy, b"#!/bin/sh\nexit 0\n").unwrap();
        let mut p = fs::metadata(&agy).unwrap().permissions();
        p.set_mode(0o755);
        fs::set_permissions(&agy, p).unwrap();

        let custom = fake_bin.join("custom-acp");
        fs::write(&custom, b"#!/bin/sh\nexit 0\n").unwrap();
        let mut cp = fs::metadata(&custom).unwrap().permissions();
        cp.set_mode(0o755);
        fs::set_permissions(&custom, cp).unwrap();

        // Initialize a real minimal Git repo so planner/budgets work.
        let run_git = |args: &[&str]| {
            let status = Command::new("/usr/bin/git")
                .args(args)
                .current_dir(&project)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "-q"]);
        fs::write(project.join("README.md"), "hello\n").unwrap();
        run_git(&["add", "README.md"]);
        run_git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "init",
        ]);

        Self {
            root,
            prefs,
            project,
            other_dir,
            fake_bin,
        }
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = Command::new("/bin/kill")
            .args(["-TERM", &self.0.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.0.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn pick_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

fn raw_http(
    port: u16,
    method: &str,
    path: &str,
    host: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if method == "POST" {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    if !body.is_empty() {
        stream.write_all(body).unwrap();
    }
    stream.flush().unwrap();

    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).unwrap();
    let split = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response separator");
    let head = String::from_utf8_lossy(&resp[..split]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, head, resp[split + 4..].to_vec())
}

fn wait_ready(port: u16, stdout: std::process::ChildStdout) {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) > 0 && line.contains(&format!(":{port}/")) {
            break;
        }
    }
    for _ in 0..40 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("dagtie web did not become reachable on 127.0.0.1:{port}");
}

fn extract_token(html: &str) -> String {
    let marker = r#"<meta name="dagtie-token" content=""#;
    let start = html.find(marker).expect("dagtie-token meta") + marker.len();
    let end = html[start..].find('"').expect("closing quote");
    html[start..start + end].to_owned()
}

fn json_body(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("JSON response")
}

#[test]
fn dagtie_web_security_flows_and_marketplace_lifecycle() {
    let ws = TempWorkspace::new("full");
    let port = pick_free_port();
    let host = format!("127.0.0.1:{port}");

    let mut child = Command::new(env!("CARGO_BIN_EXE_dagtie"))
        .args(["web", "--port", &port.to_string(), "--no-open"])
        .current_dir(&ws.project)
        .env_clear()
        .env("HOME", &ws.root)
        .env("DAGTIE_HOME", &ws.prefs)
        .env("PATH", format!("{}:/usr/bin:/bin", ws.fake_bin.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn dagtie web");
    let stdout = child.stdout.take().unwrap();
    let _guard = ChildGuard(child);
    wait_ready(port, stdout);

    // 1. GET / serves strict CSP + session token.
    let (st, head, body) = raw_http(port, "GET", "/", &host, &[], b"");
    assert_eq!(st, 200);
    assert!(head.contains("Content-Security-Policy:"));
    assert!(head.contains("X-Frame-Options: DENY"));
    assert!(head.contains("X-Content-Type-Options: nosniff"));
    let html = String::from_utf8(body).unwrap();
    let token = extract_token(&html);
    assert_eq!(token.len(), 32);

    // 2. Security gates: bad Host, missing token, wrong token, cross-origin Origin.
    let (st_host, _, _) = raw_http(
        port,
        "GET",
        "/api/bootstrap",
        &format!("evil.example:{port}"),
        &[],
        b"",
    );
    assert_eq!(st_host, 403);

    let lang_body = br#"{"language":"zh"}"#;
    let (st_notok, _, _) = raw_http(port, "POST", "/api/language", &host, &[], lang_body);
    assert_eq!(st_notok, 403);

    let (st_badtok, _, _) = raw_http(
        port,
        "POST",
        "/api/language",
        &host,
        &[("X-Dagtie-Token", "00000000000000000000000000000000")],
        lang_body,
    );
    assert_eq!(st_badtok, 403);

    let (st_origin, _, _) = raw_http(
        port,
        "POST",
        "/api/language",
        &host,
        &[
            ("X-Dagtie-Token", &token),
            ("Origin", "https://evil.example"),
        ],
        lang_body,
    );
    assert_eq!(st_origin, 403);

    // 3. Bootstrap detects fake `agy` and reports Git repo true.
    let (st_boot, _, boot_bytes) = raw_http(port, "GET", "/api/bootstrap", &host, &[], b"");
    assert_eq!(st_boot, 200);
    let boot = json_body(&boot_bytes);
    assert_eq!(boot["ok"], true);
    assert_eq!(boot["data"]["workspace"]["is_git"], true);
    assert!(
        boot["data"]["agents"]["ready"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == "antigravity")
    );

    // 4. Language switch persists privately (0600).
    let (st_lang, _, _) = raw_http(
        port,
        "POST",
        "/api/language",
        &host,
        &[("X-Dagtie-Token", &token)],
        lang_body,
    );
    assert_eq!(st_lang, 200);
    let prefs_file = ws.prefs.join("preferences.json");
    assert_eq!(
        fs::metadata(&prefs_file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // 5. Save a team profile using custom local agent + preview plan offline.
    let custom_ext = json!({
        "extension": {
            "v": 1,
            "id": "my-custom-acp",
            "version": "1.0.0",
            "name": "My Custom ACP",
            "name_zh": "我的自定义助手",
            "summary": "Local test agent",
            "summary_zh": "本机测试助手",
            "author": "Test",
            "tags": ["local"],
            "permissions": ["local_acp_registry"],
            "kind": "custom_agent",
            "payload": {
                "registry_id": "my-custom-acp",
                "binary": ws.fake_bin.join("custom-acp").to_string_lossy(),
                "args": ["acp"],
                "timeout_ms": 60000
            }
        },
        "source_origin": "remote",
        "confirmed": true
    });
    // Remote origin MUST block custom_agent!
    let (st_rem_blk, _, _) = raw_http(
        port,
        "POST",
        "/api/marketplace/install",
        &host,
        &[("X-Dagtie-Token", &token)],
        &serde_json::to_vec(&custom_ext).unwrap(),
    );
    assert_eq!(st_rem_blk, 400);

    // Local origin succeeds!
    let mut custom_local = custom_ext.clone();
    custom_local["source_origin"] = json!("local");
    let (st_loc_ok, _, _) = raw_http(
        port,
        "POST",
        "/api/marketplace/install",
        &host,
        &[("X-Dagtie-Token", &token)],
        &serde_json::to_vec(&custom_local).unwrap(),
    );
    assert_eq!(st_loc_ok, 200);

    let team_payload = json!({
        "name": "alpha",
        "config": {
            "agents": {
                "coder": {
                    "backend": "acp",
                    "role": "Implement clean changes",
                    "registry_id": "my-custom-acp",
                    "timeout_ms": 60000
                }
            },
            "max_parallel": 1,
            "primary_agent": "coder",
            "http_account": null,
            "acp_registry": ws.prefs.join("acp-agents.json")
        }
    });
    let (st_prof, _, _) = raw_http(
        port,
        "POST",
        "/api/profiles/save",
        &host,
        &[("X-Dagtie-Token", &token)],
        &serde_json::to_vec(&team_payload).unwrap(),
    );
    assert_eq!(st_prof, 200);

    // Offline preview returns approval_id and waves.
    let prev_payload = json!({
        "profile": "alpha",
        "request": { "goal": "Add unit tests cleanly" }
    });
    let (st_prev, _, prev_bytes) = raw_http(
        port,
        "POST",
        "/api/plan/preview",
        &host,
        &[("X-Dagtie-Token", &token)],
        &serde_json::to_vec(&prev_payload).unwrap(),
    );
    assert_eq!(st_prev, 200);
    let prev = json_body(&prev_bytes);
    assert!(!prev["data"]["approval_id"].as_str().unwrap().is_empty());
    assert_eq!(
        prev["data"]["ticket"]["preview"]["summary"]["planner_calls"],
        0
    );

    // Uninstalling referenced custom_agent fails without force, then succeeds with force.
    let (st_un_blk, _, _) = raw_http(
        port,
        "POST",
        "/api/marketplace/uninstall",
        &host,
        &[("X-Dagtie-Token", &token)],
        br#"{"id":"my-custom-acp","force":false}"#,
    );
    assert_eq!(st_un_blk, 400);
    let (st_un_ok, _, _) = raw_http(
        port,
        "POST",
        "/api/marketplace/uninstall",
        &host,
        &[("X-Dagtie-Token", &token)],
        br#"{"id":"my-custom-acp","force":true}"#,
    );
    assert_eq!(st_un_ok, 200);

    // 6. Wallpaper validation: reject SVG, accept tiny PNG, serve via GET, then clear.
    let (st_svg, _, _) = raw_http(
        port,
        "POST",
        "/api/marketplace/wallpaper",
        &host,
        &[("X-Dagtie-Token", &token)],
        br#"{"data_url":"data:image/svg+xml;base64,PHN2Zz48L3N2Zz4="}"#,
    );
    assert_eq!(st_svg, 400);

    let png_payload = json!({
        "data_url": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
    });
    let (st_wp_ok, _, _) = raw_http(
        port,
        "POST",
        "/api/marketplace/wallpaper",
        &host,
        &[("X-Dagtie-Token", &token)],
        &serde_json::to_vec(&png_payload).unwrap(),
    );
    assert_eq!(st_wp_ok, 200);

    let (st_wp_get, wp_head, wp_bytes) =
        raw_http(port, "GET", "/api/marketplace/wallpaper", &host, &[], b"");
    assert_eq!(st_wp_get, 200);
    assert!(wp_head.contains("Content-Type: image/png"));
    assert!(wp_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let (st_wp_clr, _, _) = raw_http(
        port,
        "POST",
        "/api/marketplace/wallpaper",
        &host,
        &[("X-Dagtie-Token", &token)],
        br#"{"data_url":null}"#,
    );
    assert_eq!(st_wp_clr, 200);
    let (st_wp_404, _, _) = raw_http(port, "GET", "/api/marketplace/wallpaper", &host, &[], b"");
    assert_eq!(st_wp_404, 404);

    // 7. Workspace switching rejects nonexistent path and accepts valid non-Git directory.
    let (st_ws_bad, _, _) = raw_http(
        port,
        "POST",
        "/api/workspace/select",
        &host,
        &[("X-Dagtie-Token", &token)],
        br#"{"path":"/nonexistent/dagtie-dir-12345"}"#,
    );
    assert_eq!(st_ws_bad, 400);

    let (st_ws_ok, _, ws_bytes) = raw_http(
        port,
        "POST",
        "/api/workspace/select",
        &host,
        &[("X-Dagtie-Token", &token)],
        &serde_json::to_vec(&json!({ "path": ws.other_dir })).unwrap(),
    );
    assert_eq!(st_ws_ok, 200);
    assert_eq!(json_body(&ws_bytes)["data"]["is_git"], false);

    // Switch back to Git project for budget test under `http` feature.
    let (st_ws_back, _, _) = raw_http(
        port,
        "POST",
        "/api/workspace/select",
        &host,
        &[("X-Dagtie-Token", &token)],
        &serde_json::to_vec(&json!({ "path": ws.project })).unwrap(),
    );
    assert_eq!(st_ws_back, 200);

    #[cfg(feature = "http")]
    {
        let budget_req = json!({
            "name": "web-budget",
            "project_usd": "2.50",
            "rates": [{
                "model": "gpt-4.1-mini",
                "input_per_m": "0.40",
                "output_per_m": "1.60",
                "cached_per_m": "0.10"
            }]
        });
        let (st_bud, _, _) = raw_http(
            port,
            "POST",
            "/api/budgets/create",
            &host,
            &[("X-Dagtie-Token", &token)],
            &serde_json::to_vec(&budget_req).unwrap(),
        );
        assert_eq!(st_bud, 200);

        let (st_list, _, list_bytes) = raw_http(port, "GET", "/api/budgets", &host, &[], b"");
        assert_eq!(st_list, 200);
        let list = json_body(&list_bytes);
        assert_eq!(
            list["data"]["items"][0]["report"]["state"]["policy"]["project_nusd"],
            2_500_000_000u64
        );
    }

    // 8. Direct local agent chat endpoint enforces confirmation & safe input validation.
    let (st_chat_unconf, _, _) = raw_http(
        port,
        "POST",
        "/api/chat/send",
        &host,
        &[("X-Dagtie-Token", &token)],
        br#"{"agent_id":"antigravity","prompt":"hello","confirmed":false}"#,
    );
    assert_eq!(st_chat_unconf, 400);

    let (st_chat_missing, _, _) = raw_http(
        port,
        "POST",
        "/api/chat/send",
        &host,
        &[("X-Dagtie-Token", &token)],
        br#"{"agent_id":"nonexistent-agent","prompt":"hello","confirmed":true}"#,
    );
    assert_eq!(st_chat_missing, 400);

    // 9. Switching appearance injects frame-0 data-mode & validated CSS directly into GET / (zero refresh flash).
    let (st_theme, _, _) = raw_http(
        port,
        "POST",
        "/api/marketplace/appearance",
        &host,
        &[("X-Dagtie-Token", &token)],
        br##"{"active_theme":"warm-paper","accent":"#ff9f0a","glass_opacity":92}"##,
    );
    assert_eq!(st_theme, 200);

    let (st_reload, _, reload_body) = raw_http(port, "GET", "/", &host, &[], b"");
    assert_eq!(st_reload, 200);
    let reload_html = String::from_utf8(reload_body).unwrap();
    assert!(reload_html.contains(r#"data-mode="light""#));
    assert!(reload_html.contains(r#"lang="zh-CN""#));
    assert!(reload_html.contains("--bg:#ffffff;"));
    assert!(reload_html.contains("--accent:#ff9f0a;"));
    assert!(reload_html.contains("--glass-alpha:0.92;"));

    // Silence unused import warning for Path in minimal builds.
    let _ = Path::new(".");
}
