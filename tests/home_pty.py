import errno, fcntl, json, os, pty, re, select, struct, subprocess, sys, tempfile, termios, time
from pathlib import Path

binary = sys.argv[1]
mode = sys.argv[2]
ui_mode = sys.argv[3] if len(sys.argv) > 3 else ("tui" if mode == "full" else "line")
ANSI_RE = re.compile(rb"\x1b\[[0-9;?]*[ -/]*[@-~]")


def strip_ansi(data: bytes) -> bytes:
    return ANSI_RE.sub(b"", data)


with tempfile.TemporaryDirectory(prefix="dagtie-home-") as td:
    root = Path(td).resolve()
    prefs = root / "preferences"
    project = root / "project"
    project.mkdir()
    fake_bin = root / "bin"
    fake_bin.mkdir()
    for name in ("agy", "claude"):
        stub = fake_bin / name
        stub.write_text("#!/bin/sh\nexit 99\n")
        stub.chmod(0o755)
    fake_npm = fake_bin / "npm"
    fake_npm.write_text(
        "#!/bin/sh\n"
        'prefix=""\n'
        'while [ "$#" -gt 0 ]; do\n'
        '  case "$1" in\n'
        '    --prefix) prefix="$2"; shift 2;;\n'
        '    @agentclientprotocol/claude-agent-acp)\n'
        '      mkdir -p "$prefix/node_modules/.bin"\n'
        '      printf "#!/bin/sh\\nexit 0\\n" > "$prefix/node_modules/.bin/claude-agent-acp"\n'
        '      chmod 0755 "$prefix/node_modules/.bin/claude-agent-acp"\n'
        '      shift;;\n'
        '    @agentclientprotocol/codex-acp)\n'
        '      mkdir -p "$prefix/node_modules/.bin"\n'
        '      printf "#!/bin/sh\\nexit 0\\n" > "$prefix/node_modules/.bin/codex-acp"\n'
        '      chmod 0755 "$prefix/node_modules/.bin/codex-acp"\n'
        '      shift;;\n'
        '    *) shift;;\n'
        '  esac\n'
        'done\n'
        'exit 0\n'
    )
    fake_npm.chmod(0o755)
    env = {
        "PATH": f"{fake_bin}:/usr/bin:/bin",
        "HOME": str(root),
        "DAGTIE_HOME": str(prefs),
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_NOSYSTEM": "1",
    }

    def call(args, **kw):
        return subprocess.run(
            args,
            cwd=project,
            env=env,
            check=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            **kw,
        )

    call(["/usr/bin/git", "init", "-q"])
    (project / "sample.txt").write_text("baseline")
    call(["/usr/bin/git", "add", "sample.txt"])
    call(
        [
            "/usr/bin/git",
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "initial",
        ]
    )

    def cli(*args):
        return call([binary, *args]).stdout

    class Home:
        def __init__(self):
            self.m, s = pty.openpty()
            fcntl.ioctl(s, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 96, 0, 0))
            self.before = termios.tcgetattr(s)
            cfg = termios.tcgetattr(s)
            cfg[3] &= ~termios.ECHO
            termios.tcsetattr(s, termios.TCSANOW, cfg)
            self.s_fd_saved = cfg
            self.p = subprocess.Popen(
                [binary], cwd=project, env=env, stdin=s, stdout=s, stderr=s
            )
            os.close(s)
            self.buf = b""
            self.all = b""

        def expect(self, needle):
            target = needle.encode()
            end = time.monotonic() + 8
            while target not in strip_ansi(self.buf):
                if time.monotonic() > end:
                    raise AssertionError((needle, strip_ansi(self.all)[-3000:]))
                if not select.select([self.m], [], [], 0.2)[0]:
                    continue
                try:
                    chunk = os.read(self.m, 65536)
                except OSError as e:
                    if e.errno == errno.EIO:
                        raise AssertionError(
                            (needle, strip_ansi(self.all)[-3000:])
                        ) from None
                    raise
                if not chunk:
                    raise AssertionError((needle, strip_ansi(self.all)[-3000:]))
                self.buf += chunk
                self.all += chunk
            plain = strip_ansi(self.buf)
            self.buf = plain[plain.index(target) + len(target) :]

        def press(self, prompt, key: bytes):
            self.expect(prompt)
            if ui_mode == "tui":
                os.write(self.m, key)
            else:
                os.write(self.m, key + b"\n")

        def answer(self, prompt, value: str):
            self.expect(prompt)
            os.write(self.m, (value + "\n").encode())

        def close(self):
            try:
                end = time.monotonic() + 5
                while time.monotonic() < end:
                    if not select.select([self.m], [], [], 0.1)[0]:
                        if self.p.poll() is not None:
                            break
                        continue
                    try:
                        chunk = os.read(self.m, 65536)
                    except OSError as e:
                        if e.errno == errno.EIO:
                            break
                        raise
                    if not chunk:
                        break
                    self.all += chunk
                assert self.p.wait(timeout=5) == 0, strip_ansi(self.all)[-3000:]
                if ui_mode == "tui":
                    assert (
                        b"\x1b[?1049h" in self.all
                        and b"\x1b[?1049l" in self.all
                        and b"\x1b[?25h" in self.all
                    )
            finally:
                if self.p.poll() is None:
                    self.p.kill()
                    self.p.wait()
                os.close(self.m)

        def abandon(self):
            if self.p.poll() is None:
                self.p.kill()
                self.p.wait()
            try:
                os.close(self.m)
            except OSError:
                pass

    # Non-TTY still prints help and stays read-only.
    assert b"Dagtie" in cli() and not prefs.exists()

    h = Home()
    try:
        # 1. First-run welcome: choose Simplified Chinese (arrow/shortcut).
        h.press("Choose language / 选择界面语言", b"1")
        # 2. Home dashboard -> Teams & roles (shortcut '2', or arrow down + Enter in TUI).
        if ui_mode == "tui":
            h.expect("团队与角色")
            os.write(h.m, b"\x1b[B\r")
        else:
            h.press("团队与角色", b"2")
        # 3. Create new team "demo" with HTTP "backend" role preset.
        h.press("+ 新建团队", b"n")
        h.answer("团队名称", "demo")
        h.press("+ 添加 / 修改角色", b"1")
        h.press("选择角色", b"2")  # backend preset
        h.press("选择执行后端", b"1")  # HTTP
        h.answer("角色职责说明", "custom operator role")
        h.answer("模型 ID", "demo/model")
        h.answer("接口地址环境变量名", "TEST_URL")
        h.answer("密钥环境变量名", "TEST_KEY")
        h.press("选择模型上下文窗口大小", b"1")  # 8K (8,192)
        h.press("单任务超时时间", b"1")  # 30s
        h.answer("本地上下文预算 K", "2")
        h.answer("单次最大输出 Token 数", "256")
        h.answer("服务端输入上限", "4096")
        # Review & save team (prompts missing budget account & parallel once).
        h.press("确认并保存团队", b"s")
        h.answer("本地 HTTP 预算账户名", "test-budget")
        h.answer("最大并行智能体数量", "1")
        h.press("确认保存到本地", b"y")
        h.expect("已保存团队")
        h.press("返回首页", b"q")

        # 4. New task (single agent) -> offline visual preview -> decline launch.
        h.press("新建任务", b"1")
        h.press("选择团队", b"1")  # demo
        h.answer("Git 项目目录", "")
        h.press("选择执行模式", b"1")  # single
        h.answer("任务总目标", "preview-only goal")
        h.expect("离线预览完成")
        if mode == "full":
            h.press("确认并启动执行", b"r")
            h.answer("本次运行名称", "dry-run")
            h.answer("确认启动以上方案", "no")
            h.expect("已取消启动")
        else:
            h.press("仅预览，不发送请求", b"q")
            h.expect("仅预览方案")
        assert not (project / ".git" / "agent-team" / "dry-run").exists()

        # 5. Create local HTTP budget using human USD inputs (full build).
        if mode == "full":
            h.press("本地预算", b"4")
            h.press("+ 新建本地预算账户", b"n")
            h.press("选择团队", b"1")
            h.answer("预算账户名", "")
            h.answer("Git 项目目录", "")
            h.answer("项目总花费上限", "1.00")
            h.answer("非缓存输入单价", "1.00")
            h.answer("缓存输入单价", "0.10")
            h.answer("输出单价", "2.00")
            h.press("确认创建", b"y")
            h.expect("已创建本地预算")
            h.press("返回首页", b"q")
            status = json.loads(cli("budget", "status", "test-budget"))
            assert status["spent_nusd"] == 0
            assert status["state"]["policy"]["project_nusd"] == 1_000_000_000

        # 6. Project history: open remembered project.
        cli("projects", "remember", str(project))
        h.press("历史项目", b"3")
        h.press("共记录", b"1")
        h.press("切换到此项目目录", b"1")
        h.expect("已切换到项目")

        # 7. Settings: inspect auto-detected local agents, test permission-gated adapter install, check env readiness & switch to English.
        h.press("偏好设置", b"6")
        h.press("本机已识别助手", b"2")
        h.expect("Antigravity")
        h.expect("Claude Code")
        # Decline adapter download first: verify nothing is created!
        h.press("一键安装缺失的官方适配器", b"i")
        if os.path.exists("/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex"):
            h.press("一键全部安装", b"a")
        h.answer("同意联网并下载安装以上官方适配器", "no")
        h.expect("已取消下载")
        assert not (prefs / "adapters").exists()
        # Now explicitly approve adapter download: fake npm populates prefs/adapters/node_modules/.bin!
        h.press("一键安装缺失的官方适配器", b"i")
        if os.path.exists("/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex"):
            h.press("一键全部安装", b"a")
        h.answer("同意联网并下载安装以上官方适配器", "yes")
        h.expect("Claude Code (ACP)")
        assert (prefs / "adapters" / "node_modules" / ".bin" / "claude-agent-acp").is_file()
        os.write(h.m, b"\r" if ui_mode == "tui" else b"\n")
        h.press("环境与外部助手自检", b"3")
        h.expect("TEST_URL")
        os.write(h.m, b"\r" if ui_mode == "tui" else b"\n")
        h.press("切换界面语言", b"1")
        h.press("English", b"2")
        h.expect("Language set to English.")
        h.press("Back", b"q")
        h.press("Quit", b"q")
        h.close()

        info = json.loads(cli("profile", "show", "demo"))["config"]
        a = info["agents"]["backend"]
        assert (
            a["role"] == "custom operator role"
            and a["profile"]["context_k"] == 2
            and a["profile"]["input_limit"] == 4096
            and a["timeout_ms"] == 30000
        )
        assert a["url_env"] == "TEST_URL" and a["key_env"] == "TEST_KEY"
        assert "preview-only goal" not in (prefs / "preferences.json").read_text()
        assert json.loads(cli("language", "show"))["language"] == "en"
        # Discovery must stay read-only until an operator saves an ACP role.
        assert not (prefs / "acp-agents.json").exists()

        # 8. Restart in English, bind auto-detected Antigravity directly to "review", preview 2-task mixed DAG.
        h = Home()
        h.press("Teams & roles", b"2")
        h.press("demo", b"1")
        h.press("Edit roles & settings", b"1")
        h.press("+ Add or edit role", b"1")
        h.press("Pick a role", b"3")  # review preset
        h.press("Choose Backend", b"2")  # ACP
        h.press("Antigravity", b"1")  # auto-detected local agent, zero manual JSON!
        h.answer("Role instructions", "review result")
        h.press("Task Timeout", b"1")  # 30s
        h.press("Team settings", b"3")
        h.answer("HTTP local budget account name", "")
        h.answer("Trusted ACP registry absolute path", "")  # already auto-populated!
        h.answer("Maximum parallel agents", "2")
        h.press("Default Single-Task Role", b"1")
        h.press("Review & save team", b"s")
        h.expect("Approved Local Agents")
        h.press("Save team locally", b"y")
        h.expect('Saved team "demo" locally.')
        h.press("Back", b"q")  # back from detail
        h.press("Back", b"q")  # back to home

        # Verify managed ACP registry was written privately with canonical binary path.
        managed = prefs / "acp-agents.json"
        assert managed.is_file() and (managed.stat().st_mode & 0o777) == 0o600
        reg_data = json.loads(managed.read_text())
        assert reg_data["agents"]["antigravity"]["binary"] == str((fake_bin / "agy").resolve())
        assert reg_data["agents"]["antigravity"]["args"] == ["acp", "--process-per-session"]

        h.press("New task", b"1")
        h.press("Choose a team", b"1")
        h.answer("Git project directory", "")
        h.press("Task Mode", b"2")  # Multi-agent DAG
        h.answer("Overall task goal", "structured preview")
        h.answer("Number of work items", "2")
        h.press("Select Role", b"1")  # backend
        h.answer("Task ID", "one")
        h.answer("Task goal", "first work")
        h.answer("Depends on task IDs", "")
        h.answer("Handoff text", "")
        h.press("Select Role", b"2")  # review
        h.answer("Task ID", "two")
        h.answer("Task goal", "second work")
        h.answer("Depends on task IDs", "")
        h.answer("Handoff text", "")
        h.expect("MIXED")
        h.expect("Wave 1")
        h.expect("0 planner calls")
        h.press("Preview only, return home", b"q")
        h.expect("Preview only; no request sent.")
        h.press("Quit", b"q")
        h.close()

        assert len(json.loads(cli("profile", "show", "demo"))["config"]["agents"]) == 2
        assert (prefs / "preferences.json").stat().st_mode & 0o777 == 0o600
    finally:
        h.abandon()

print(f"home PTY ({mode}/{ui_mode}) onboarding, settings, USD budget, visual preview and restoration passed")
