"""Offline integration test: driver and synthetic ACP v1 stdio subprocess."""
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SCRIPT = str(Path(__file__).resolve())


def fake(scenario):
    def read():
        return json.loads(sys.stdin.readline())

    def send(message):
        print(json.dumps(dict(jsonrpc="2.0", **message)), flush=True)

    def result(id, **data):
        send(dict(id=id, result=data))

    def update(**kwargs):
        send(dict(method="session/update", params=dict(sessionId="s1", update=kwargs)))

    def permission(allow_reject=True, duplicate=False):
        options = [dict(optionId="yes", name="Allow", kind="allow_once")]
        if allow_reject:
            options.append(dict(optionId="yes" if duplicate else "no", name="Deny", kind="reject_once"))
        send(dict(id="perm", method="session/request_permission",
                  params=dict(sessionId="s1", toolCall=dict(toolCallId="1"), options=options)))

    assert "RELAY_SECRET" not in os.environ and "OTHER_API_KEY" not in os.environ
    Path("launched").touch()
    init = read()
    assert init["method"] == "initialize" and init["params"]["protocolVersion"] == 1
    assert init["params"]["clientCapabilities"] == {}
    result(init["id"], protocolVersion=2 if scenario == "version" else 1, agentCapabilities={}, authMethods=[])
    if scenario == "version":
        return
    new = read()
    assert new["method"] == "session/new"
    assert new["params"]["cwd"] == os.getcwd()
    assert new["params"]["mcpServers"] == []
    if scenario == "auth":
        send(dict(id=new["id"], error=dict(code=-32000, message="private auth secret")))
        return
    update(sessionUpdate="available_commands_update", availableCommands=[])
    if scenario in ("options", "wrong-option"):
        options = [
            dict(id="model", type="select", currentValue="slow",
                 options=[dict(value="slow"), dict(value="fast")]),
            dict(id="thought_level", type="select", currentValue="low",
                 options=[dict(name="Effort", options=[dict(value="low"), dict(value="high")])])
        ]
        result(new["id"], sessionId="s1", configOptions=options)
        if scenario == "wrong-option":
            assert sys.stdin.readline() == ""
            return
        for option, val in [("model", "fast"), ("thought_level", "high")]:
            change = read()
            assert change["method"] == "session/set_config_option"
            assert change["params"] == dict(sessionId="s1", configId=option, value=val)
            next(o for o in options if o["id"] == option)["currentValue"] = val
            result(change["id"], configOptions=options)
    else:
        result(new["id"], sessionId="s1")
    if scenario == "no-read":
        time.sleep(60)
        return
    prompt = read()
    assert prompt["method"] == "session/prompt" and prompt["params"]["sessionId"] == "s1"
    assert len(prompt["params"]["prompt"]) == 1
    assert prompt["params"]["prompt"][0]["type"] == "text"
    Path("prompted").touch()
    if scenario in ("timeout", "cancel"):
        grandchild = subprocess.Popen([sys.executable, "-I", "-c", "import time; time.sleep(60)"])
        Path("grandchild").write_text(str(grandchild.pid))
        cancel = read()
        assert cancel["method"] == "session/cancel" and cancel["params"]["sessionId"] == "s1"
        Path("cancelled").touch()
        permission()
        reply = read()
        assert reply["result"]["outcome"]["outcome"] == "cancelled"
        Path("cancelled-permission").touch()
        result(prompt["id"], stopReason="cancelled")
        time.sleep(60)
        return
    if scenario == "unknown":
        send(dict(id=88, method="fs/read_text_file", params=dict(path="/private-secret")))
        reply = read()
        assert reply["error"]["code"] == -32601
        Path("unsupported").touch()
        return
    if scenario == "malformed":
        print("not JSON", flush=True)
        return
    if scenario == "oversize":
        print("x" * (1024 * 1024 + 1), flush=True)
        return
    if scenario == "too-much-text":
        update(sessionUpdate="agent_message_chunk", content=dict(type="text", text="x" * 65537))
        return
    if scenario == "foreign-session":
        send(dict(method="session/update", params=dict(sessionId="wrong", update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text="bad")))))
        return
    if scenario in ("deny", "duplicate-permission"):
        permission(allow_reject=scenario != "deny", duplicate=scenario == "duplicate-permission")
        reply = read()
        assert reply["result"]["outcome"]["outcome"] == "cancelled"
        Path("denied").touch()
        return
    if scenario == "delay":
        Path("start").write_text(str(time.time_ns()))
        time.sleep(.40)
        Path("finish").write_text(str(time.time_ns()))
    if scenario == "ok":
        sys.stderr.write("private-stderr-fixture\n")
        permission()
        reply = read()
        assert reply["id"] == "perm" and reply["result"]["outcome"] == dict(outcome="selected", optionId="no")
        Path("denied").touch()
        update(sessionUpdate="tool_call", toolCallId="1", rawInput="private-tool-fixture")
        update(sessionUpdate="agent_thought_chunk", content=dict(type="text", text="private-thought-fixture"))
        update(sessionUpdate="usage_update", used=53, size=1000, cost=dict(amount=.045, currency="USD"))
    update(sessionUpdate="agent_message_chunk", content=dict(type="text", text="Hello "))
    update(sessionUpdate="agent_message_chunk", content=dict(type="text", text="world."))
    result(prompt["id"], stopReason="refusal" if scenario == "refusal" else "end_turn")
    assert sys.stdin.readline() == ""


def tests(binary):
    with tempfile.TemporaryDirectory(prefix="rust-agent-acp-") as name:
        root = Path(name).resolve()
        cfg = root / "registry.json"
        def config(scenarios, timeout=2000, **fields):
            cfg.write_text(json.dumps(dict(agents={
                agent: dict(binary="/usr/bin/python3", args=["-I", SCRIPT, "--fake", scenario],
                            timeout_ms=timeout, **fields)
                for agent, scenario in scenarios.items()
            })))
        def folder(id):
            p = root / id
            p.mkdir()
            return p
        def run(p, expected=True, allow=True, prompt="Answer test."):
            args = [binary, "acp", "run", str(cfg), "a", str(p)]
            if allow:
                args.append("--allow-external")
            proc = subprocess.run(args, cwd=root, input=prompt.encode(),
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  env={"RELAY_SECRET":"private-relay-fixture", "OTHER_API_KEY":"private-api-fixture"},
                                  timeout=8)
            assert (proc.returncode == 0) == expected, proc.stdout[:1000]
            assert b"private-" not in proc.stdout + proc.stderr
            return json.loads(proc.stdout) if proc.stdout else None
        config({"a":"ok"})
        p = folder("single")
        report = run(p)
        assert report["status"] == "succeeded" and report["stop_reason"] == "end_turn"
        assert report["source"] == "acp_external"
        assert report["text"] == "Hello world."
        assert report["permissions_denied"] == 1 and report["tools_reported"] == 1
        assert report["session_usage"] == dict(used=53, size=1000, cost=dict(amount=.045, currency="USD"))
        assert report["first_text_ms"] is not None and (p/"denied").exists()
        assert not report["forced_close"]
        assert sorted(x.name for x in p.iterdir()) == ["denied", "launched", "prompted"]
        config({"a":"options"}, model="fast", thought_level="high")
        p = folder("options")
        r = run(p)
        assert r["configured_model"] == "fast" and r["configured_thought_level"] == "high"
        config({"a":"wrong-option"}, model="unavailable")
        p = folder("wrong-option")
        r = run(p, expected=False)
        assert r["error"] == "unsupported" and not (p/"prompted").exists()
        config({"a":"ok"})
        p = folder("no-authorization")
        assert run(p, expected=False, allow=False) is None and not (p/"launched").exists()
        config({"a":"ok"}, inherit_env=["RELAY_SECRET"])
        p = folder("credential-env")
        assert run(p, expected=False) is None and not (p/"launched").exists()
        config({"a":"ok"})
        raw = json.loads(cfg.read_text())
        raw["agents"]["a"]["args"].append("--dangerously-skip-permissions")
        cfg.write_text(json.dumps(raw))
        p = folder("unsafe-flag")
        assert run(p, expected=False) is None and not (p/"launched").exists()
        for scenario, error in [
            ("version", "protocol"), ("auth", "auth_required"), ("unknown", "unsupported"),
            ("malformed", "protocol"), ("oversize", "protocol"), ("too-much-text", "limit"),
            ("foreign-session", "protocol"), ("deny", "unsupported"), ("duplicate-permission", "unsupported"),
        ]:
            config({"a":scenario})
            p = folder(scenario)
            r = run(p, expected=False)
            assert r["status"] == "failed" and r["error"] == error, (scenario, r)
            if scenario in ("version", "auth"):
                assert not (p/"prompted").exists()
            if scenario == "unknown":
                assert (p/"unsupported").exists()
            if scenario in ("deny", "duplicate-permission"):
                assert (p/"denied").exists()
        config({"a":"no-read"}, timeout=350)
        p = folder("blocked-stdin")
        r = run(p, expected=False, prompt="x" * 65536)
        assert r["error"] == "timeout" and r["forced_close"]
        config({"a":"timeout"}, timeout=500)
        p = folder("timeout")
        r = run(p, expected=False)
        assert r["status"] == "failed" and r["error"] == "timeout" and r["forced_close"]
        assert (p/"cancelled").exists() and (p/"cancelled-permission").exists()
        def not_running(pid):
            data = subprocess.run(["/bin/ps", "-p", str(pid), "-o", "stat="],
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout.strip()
            return not data or data.startswith(b"Z")
        pid = int((p/"grandchild").read_text())
        for _ in range(50):
            if not_running(pid): break
            time.sleep(.02)
        assert not_running(pid), "process group was not terminated"
        config({"a":"cancel"}, timeout=5000)
        p = folder("cancel")
        proc = subprocess.Popen([binary, "acp", "run", str(cfg), "a", str(p), "--allow-external"],
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=root)
        proc.stdin.write(b"cancel test.")
        proc.stdin.close()
        proc.stdin = None
        for _ in range(100):
            if (p/"grandchild").exists(): break
            time.sleep(.02)
        assert (p/"grandchild").exists()
        proc.send_signal(signal.SIGINT)
        stdout, _ = proc.communicate(timeout=5)
        r = json.loads(stdout)
        assert proc.returncode != 0 and r["status"] == "cancelled" and r["error"] == "cancelled"
        assert (p/"cancelled-permission").exists()
        assert not_running(int((p/"grandchild").read_text()))
        def task(id, agent, deps=(), p=None):
            return dict(id=id, agent_id=agent, goal="Synthetic task.", depends_on=list(deps), cwd=str(p or folder(id)))
        def batch(tasks, expected=True):
            proc = subprocess.run([binary, "acp", "batch", str(cfg), "--allow-external"],
                                  input=json.dumps(dict(max_parallel=2, tasks=tasks)).encode(),
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  cwd=root, timeout=8)
            assert (proc.returncode == 0) == expected, proc.stdout[:1000]
            return json.loads(proc.stdout) if proc.stdout else None
        config({"a":"delay","b":"delay"})
        ts = [task("left","a"), task("right","b"), task("join","a",["left","right"])]
        r = batch(ts)
        assert r["peak"] == 2 and r["status"] == ["succeeded"] * 3
        sides = [Path(t["cwd"]) for t in ts]
        starts = [float((s/"start").read_text()) for s in sides]
        ends = [float((s/"finish").read_text()) for s in sides]
        assert max(starts[:2]) < min(ends[:2]) and starts[2] > max(ends[:2])
        assert all(x["session_usage"] is None for x in r["results"])
        ts = [task("serial1","a"), task("serial2","a")]
        r = batch(ts)
        assert r["peak"] == 1
        config({"a":"refusal","b":"delay"})
        ts = [task("fail","a"), task("dependent","b",["fail"]), task("independent","b")]
        r = batch(ts, expected=False)
        assert r["status"] == ["failed","blocked","succeeded"] and r["results"][1] is None
        assert not (Path(ts[1]["cwd"])/"launched").exists()
        config({"a":"ok","b":"ok"})
        p = folder("overlapping")
        subdir = p/"nested"; subdir.mkdir()
        assert batch([task("outer","a",p=p), task("inner","b",p=subdir)], expected=False) is None
        assert not (p/"launched").exists()
        ts = [task("cycle1","a",["cycle2"]),task("cycle2","b",["cycle1"])]
        assert batch(ts, expected=False) is None
        assert not (Path(ts[0]["cwd"])/"launched").exists()


if __name__ == "__main__":
    if sys.argv[1] == "--fake":
        fake(sys.argv[2])
    else:
        tests(sys.argv[1])
        print("ACP offline scenarios passed")
