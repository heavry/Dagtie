"""Exercise the real CLI over loopback. No external endpoints or inherited credentials."""
import json
import os
import secrets
import select
import signal
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

cli, *ui = sys.argv[1:]
model = "test/stream"
key = secrets.token_hex(24)
done = b"data: [DONE]\r\n\r\n"


def event(delta, finish=None):
    choice = dict(index=0, delta=delta, finish_reason=finish)
    data = json.dumps(dict(model=model, choices=[choice]), ensure_ascii=False)
    return f"data: {data}\r\n\r\n".encode()


final = event({"content": "好"}, "stop")
usage = (b'data: {"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,'
         b'"prompt_tokens_details":{"cached_tokens":3},'
         b'"completion_tokens_details":{"reasoning_tokens":2}}}\r\n\r\n')


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.bodies.append(raw)
        request = json.loads(raw)
        self.server.calls.append((self.path, self.headers.get("Authorization") == "Bearer " + key,
                                  request))
        if len(self.server.calls) == 3 and self.server.change_file:
            self.server.change_file.write_text("different-version")
        self.server.started.set()
        if not self.server.replies:
            self.send_error(400)
            return
        code, parts, extra = self.server.replies.pop(0)
        self.send_response(code)
        self.send_header("Content-Type", extra.pop("type", "text/event-stream; charset=utf-8"))
        for name, value in extra.items():
            self.send_header(name, value)
        self.end_headers()
        for part in parts:
            if part is None:
                self.server.release.wait(4)
            else:
                try:
                    self.wfile.write(part)
                    self.wfile.flush()
                except OSError:
                    return


class Contract(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.server = server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.bodies = []
        server.calls, server.replies = [], []
        server.change_file = None
        server.started, server.release = threading.Event(), threading.Event()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.addCleanup(server.release.set)
        threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True).start()
        self.url = f"http://127.0.0.1:{server.server_port}/v1/chat/completions"
        self.env = dict(TEST_ENDPOINT=self.url, TEST_SECRET=key, http_proxy="http://127.0.0.1:1")
        self.args = [cli, "run", "--http", "TEST_ENDPOINT", "TEST_SECRET", "--model", model]
        self.goal = "synthetic-private-goal"

    def reply(self, *parts, status=200, **headers):
        self.server.replies.append((status, parts, headers))

    def launch(self, *options):
        p = subprocess.Popen([*self.args, *options, self.goal], env=self.env,
                             cwd=self.root, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(lambda: p.poll() is None and (p.kill(), p.wait()))
        return p

    def finish(self, p, failure=None, calls=None):
        out, err = p.communicate(timeout=6)
        name = err.splitlines()[0].split(b"events=")[1].decode()
        data = (self.root / name).read_bytes()
        for value in [key, self.url, self.goal]:
            self.assertTrue(value.encode() not in out + err + data)
        self.assertEqual(p.returncode == 0, failure is None)
        self.assertFalse(self.server.replies)
        for path, auth, req in self.server.calls:
            assert path == "/v1/chat/completions" and auth and req["model"] == model
            assert req["stream"] and req["stream_options"]["include_usage"]
            assert key not in json.dumps(req)
        (self.root / "rates").write_text('{"rates":{"test/stream":{"input":2,"cached":1,"output":3}}}')
        view = subprocess.run([cli, "view", "journal", model, "other", "rates"], cwd=self.root,
                              env={}, input=data, capture_output=True, check=True)
        v = json.loads(view.stdout)
        assert v["usage"]["source"] == "http"
        self.assertEqual(v["failure"], failure)
        self.assertEqual(v["usage"]["project"]["calls"], len(self.server.calls) if calls is None else calls)
        if ui:
            screen = subprocess.check_output([ui[0], "--once", "journal", model, "other", "rates", name],
                                             cwd=self.root, env={}).decode()
            expected = "HTTP 返回用量" if v["usage"]["project"]["calls"] else "尚无调用记录"
            assert expected in screen and "模拟用量" not in screen
        return out, v

    def test_stream_before_done(self):
        first = event({"content": "你"})
        cut = first.index("你".encode()) + 1
        self.reply(b": ping\r\n\r\n", first[:cut], first[cut:], None, final, usage, done)
        p = self.launch("--max-output", "64")
        assert select.select([p.stdout], [], [], 2)[0]
        self.assertEqual(os.read(p.stdout.fileno(), 3), "你".encode())
        self.server.release.set()
        out, v = self.finish(p)
        self.assertEqual(out, "好\n".encode())
        req = self.server.calls[0][2]
        assert req["max_tokens"] == 64 and "tools" not in req
        self.assertEqual(v["turns"][0]["tokens"], dict(input=12, output=5, cached=3, reasoning=2))
        assert v["usage"]["project"]["cost_nusd"] == 36
        assert v["turns"][0]["first_text_ms"] is not None

    def test_tool_fragments(self):
        (self.root / "note").write_text("synthetic-tool-output")
        self.reply(event({"tool_calls": [dict(index=0, id="n", type="function",
                         function=dict(name="read", arguments='{"pa'))]}),
                   event({"tool_calls": [dict(index=0, function=dict(arguments='th":"note"}'))]},
                         "tool_calls"), done)
        self.reply(final, done)
        out, v = self.finish(self.launch("--allow-read", "note"))
        assert len(self.server.calls) == 2 and out.strip() == "好".encode()
        req = self.server.calls[1][2]
        assert [t["function"]["name"] for t in req["tools"]] == ["read"]
        assert req["messages"][-1] == dict(role="tool", tool_call_id="n", content="synthetic-tool-output")
        assert v["usage"]["project"]["unknown_usage"] == 2
        assert v["usage"]["project"]["cost_nusd"] is None
        assert "synthetic-tool-output" not in json.dumps(v)

    def test_status_retry(self):
        self.reply(key.encode(), status=429)
        self.reply(key.encode(), status=503)
        self.reply(final, usage, done)
        out, v = self.finish(self.launch("--retries", "2"))
        assert out.strip() == "好".encode()
        assert v["turns"][0]["retries"] == ["rate_limited", "server"]
        p = v["usage"]["project"]
        assert p["retries"] == 2 and p["failures"] == 2 and p["cost_nusd"] is None
        assert p["known_nusd"] == 36 and p["unknown_cost"] == 2

    def test_no_implicit_retry(self):
        self.reply(key.encode(), status=500)
        self.finish(self.launch(), "server")

    def test_no_redirect(self):
        self.reply(key.encode(), status=307, Location=self.url)
        self.finish(self.launch("--retries", "2"), "http_status")

    def test_long_retry_after(self):
        self.reply(key.encode(), status=429, **{"Retry-After": "3600"})
        self.finish(self.launch("--retries", "2"), "rate_limited")

    def test_auth_error(self):
        self.reply(key.encode(), status=401)
        self.finish(self.launch("--retries", "2"), "authentication")

    def test_timeout(self):
        self.reply(None)
        self.finish(self.launch("--timeout-ms", "350"), "timeout")

    def test_cancel(self):
        self.reply(None)
        p = self.launch()
        assert self.server.started.wait(2)
        p.send_signal(signal.SIGINT)
        self.finish(p, "cancelled")

    def test_malformed(self):
        self.reply(event(dict(content="first")), b"data: invalid\n\n", done)
        self.finish(self.launch("--retries", "2"), "stream")

    def test_truncated_tool(self):
        self.reply(event({"tool_calls": [dict(index=0, id="w", type="function",
                         function=dict(name="create", arguments='{"path":"x","content":"bad"}'))]},
                         "tool_calls"))
        self.finish(self.launch("--allow-create", "x"), "stream")
        assert not (self.root / "x").exists()

    def test_wrong_content_type(self):
        self.reply(final, done, type="application/json")
        self.finish(self.launch(), "stream")

    def test_credential_reflection(self):
        self.reply(event(dict(content=key[:9])), event(dict(content=key[9:]), "stop"), done)
        out, _ = self.finish(self.launch(), "stream")
        assert out == b""

    def test_reject_model_switch(self):
        self.reply(final.replace(model.encode(), b"other"), done)
        out, _ = self.finish(self.launch(), "stream")
        assert not out

    def test_error_event_cannot_authorize_tools(self):
        self.reply(b"event: error\r\n", final, done)
        self.finish(self.launch(), "stream")

    def test_response_limit(self):
        self.reply(b":" + b"x" * (1024 * 1024), final, done)
        self.finish(self.launch(), "limit")

    def test_credential_in_granted_read_stops_followup(self):
        (self.root / "note").write_text("synthetic fixture " + key)
        call = dict(index=0, id="r", type="function",
                    function=dict(name="read", arguments='{"path":"note"}'))
        self.reply(event({"tool_calls": [call]}, "tool_calls"), done)
        p = self.launch("--allow-read", "note")
        out, err = p.communicate(timeout=4)
        assert len(self.server.calls) == 1 and p.returncode
        journal, = self.root.glob(".agent-*.jsonl")
        data = journal.read_bytes()
        assert journal.stat().st_mode & 0o077 == 0
        assert b"permission" in data and key.encode() not in data + out + err

    def test_tool_without_grant(self):
        self.reply(event({"tool_calls": [dict(index=0, id="r", type="function",
                         function=dict(name="read", arguments='{"path":"note"}'))]},
                         "tool_calls"), done)
        _, v = self.finish(self.launch(), "permission")
        assert v["turns"][0]["tools"][0]["outcome"] == "denied"

    def test_estimated_context_missing_usage_details(self):
        profile = dict(model=model, window_tokens=8192, output=256, margin=32)
        (self.root / "profile").write_text(json.dumps(dict(profile=profile)))
        self.reply(final, b'data: {"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":2}}\n\n', done)
        _, v = self.finish(self.launch("--context", "profile"))
        assert self.server.calls[0][2]["max_tokens"] == 256
        assert v["turns"][0]["context"]["after"]["available"] == 7904
        assert v["turns"][0]["tokens"] == dict(input=7, output=2, cached=None, reasoning=None)
        p = v["usage"]["project"]
        assert p["cost_nusd"] is None and p["unknown_cache"] == p["unknown_reasoning"] == 1

    def test_explicit_zero_details(self):
        self.reply(final, usage.replace(b'":3', b'":0').replace(b'":2', b'":0'), done)
        _, v = self.finish(self.launch())
        p = v["usage"]["project"]
        assert p["cost_nusd"] == 39 and p["unknown_cache"] == p["unknown_reasoning"] == 0

    def test_exact_wire_control_and_suffix_changes(self):
        generator = Path(__file__).resolve().parents[1] / "examples/cache-prefix.py"
        shared = subprocess.check_output([sys.executable, "-I", generator], cwd=self.root, env={})
        (self.root / "shared").write_bytes(shared)
        for goal, extra in [("Reply OK.", []), ("Reply OK.", []), ("Reply NO.", []),
                            ("Reply OK.", ["--allow-read", "note"])]:
            self.reply(final, usage, done)
            self.goal = goal
            p = self.launch("--shared", "shared", "--role", "designer", "--max-output", "256",
                            "--max-turns", "1", *extra)
            out, err = p.communicate(timeout=5)
            assert p.returncode == 0 and key.encode() not in out + err
        first, repeat, suffix, tools = self.server.bodies
        assert first == repeat and key.encode() not in first
        assert len(os.path.commonprefix([first, suffix])) > 4700
        assert json.loads(first)["messages"] == json.loads(tools)["messages"]
        assert "tools" not in json.loads(first) and len(json.loads(tools)["tools"]) == 1
        print("single wire exact, suffix, tools:", len(first),
              len(os.path.commonprefix([first, suffix])), len(os.path.commonprefix([first, tools])))

    def test_stable_prefix_and_session_recall(self):
        profile = dict(model=model, window_tokens=1550, output=100, margin=40)
        (self.root / "profile").write_text(json.dumps(dict(profile=profile)))
        original = "abc" * 1000
        self.server.change_file = self.root / "note"
        self.server.change_file.write_text(original)
        for i, name in enumerate(("read", "read", "recall")):
            args = dict(path="note") if name == "read" else dict(source="3")
            call = dict(index=0, id=f"call-{i}", type="function",
                        function=dict(name=name, arguments=json.dumps(args)))
            self.reply(event({"tool_calls": [call]}, "tool_calls"), done)
        self.reply(final, done)
        _, v = self.finish(self.launch("--context", "profile", "--allow-read", "note",
                                       "--allow-recall", "3"))
        requests = [r for _, _, r in self.server.calls]
        first = requests[0]
        print("tool loop common wire bytes:", len(os.path.commonprefix(self.server.bodies)))
        assert all(r["messages"][:2] == first["messages"] and
                   r["tools"] == first["tools"] for r in requests)
        assert requests[2]["messages"][2]["content"].endswith("source #3]")
        assert requests[3]["messages"][-1] == dict(role="tool", tool_call_id="call-2",
                                                  content=original)
        assert self.server.change_file.read_text() != original
        assert original not in json.dumps(v)
        assert v["turns"][2]["sources"] == [3]
        assert v["turns"][2]["context"]["before"]["used"] > v["turns"][2]["context"]["after"]["used"]
        assert v["turns"][2]["tools"][0]["tool"] == "recall"

    def test_recall_excludes_protected_sources(self):
        profile = dict(model=model, window_tokens=2048, output=100, margin=40)
        (self.root / "profile").write_text(json.dumps(dict(profile=profile)))
        call = dict(index=0, id="x", type="function",
                    function=dict(name="recall", arguments=json.dumps(dict(source="1"))))
        self.reply(event({"tool_calls": [call]}, "tool_calls"), done)
        self.finish(self.launch("--context", "profile", "--allow-recall", "1"), "permission")
        assert len(self.server.calls) == 1

    @unittest.skipUnless(os.environ.get("TEST_TOKENIZERS"), "optional local BPE")
    def test_bpe_stops_oversize_request_before_transport(self):
        profile = dict(model=model, tokenizer="cl100k_base", window_tokens=8192,
                       input_limit=512, output=100, margin=32)
        (self.root / "profile").write_text(json.dumps(dict(profile=profile)))
        self.goal = "中" * 800
        _, v = self.finish(self.launch("--context", "profile", "--context-k", "1"), "limit")
        t = v["turns"][0]
        assert not self.server.calls and t["counter"] == "cl100k_base"
        assert t["context"]["after"]["available"] == 480 and t["context"]["after"]["used"] >= 800

    def budget_args(self, project, per_model):
        profile = dict(model=model, window_tokens=1024, output=100, margin=50)
        budget = dict(rates={model: dict(input=2, cached=1, output=3)},
                      project_nusd=project, model_nusd={model: per_model})
        (self.root / "profile").write_text(json.dumps(dict(profile=profile)))
        (self.root / "budget").write_text(json.dumps(budget))
        return ["--context", "profile", "--http-budget", "budget", "--allow-create", "out"]

    def account(self, cmd="status", *args, body=None, ok=True):
        p = subprocess.run([cli, "budget", cmd, "trial", *args], cwd=self.root, env={},
                           input=json.dumps(body).encode(), capture_output=True, timeout=4)
        self.assertEqual(p.returncode == 0, ok, p.stderr)
        return json.loads(p.stdout) if p.stdout else None

    def metered(self, cap=50000, per_model=50000):
        self.budget_args(cap, per_model)
        self.account("init", body=json.loads((self.root / "budget").read_text()))
        return ["--context", "profile", "--account", "trial", "--allow-create", "out"]

    def test_account_limits_across_commands_and_before_tools(self):
        args = self.metered(2384, 2384)
        self.reply(final, usage, done)
        self.finish(self.launch(*args), calls=1)
        self.write_request(True)
        self.finish(self.launch(*args), "budget", calls=1)
        assert not (self.root / "out").exists()
        self.account("limits", body=dict(project_nusd=50000))
        self.finish(self.launch(*args), "budget", calls=0)
        assert len(self.server.calls) == 2
        self.account("limits", body=dict(model_nusd={model: 2456}))
        self.write_request(True)
        self.reply(final, usage, done)
        self.finish(self.launch(*args), calls=2)
        assert (self.root / "out").read_text() == "ok"
        status = self.account()
        assert status["spent_nusd"] == 144 and status["reserved_nusd"] == 0
        assert status["state"]["spent_nusd"] == {model: 144}
        folder = self.root / ".agent-budget-trial"
        assert folder.stat().st_mode & 0o777 == 0o700
        for path in folder.iterdir():
            assert path.stat().st_mode & 0o777 == 0o600
            assert all(s.encode() not in path.read_bytes() for s in (key, self.url, self.goal))

    def test_account_concurrent_single_slot(self):
        args = self.metered(2348)
        self.reply(None, final, usage, done)
        procs = [self.launch(*args) for _ in range(5)]
        assert self.server.started.wait(3)
        try:
            for _ in range(100):
                if sum(p.poll() is None for p in procs) == 1:
                    break
                threading.Event().wait(0.02)
            assert sum(p.poll() is None for p in procs) == 1
            status = self.account()
            assert status["reserved_nusd"] == 2348 and status["unresolved"] == []
            assert status["available_nusd"] == 0
            self.account("reconcile", "1", "--confirmed-nusd", "0", ok=False)
            self.account("limits", body=dict(project_nusd=9999), ok=False)
            assert len(self.server.calls) == 1
        finally:
            self.server.release.set()
        for p in procs:
            p.communicate(timeout=4)
        assert sum(p.returncode == 0 for p in procs) == 1
        assert self.account()["spent_nusd"] == 36

    def test_account_kill_and_explicit_reconciliation(self):
        args = self.metered()
        self.reply(None)
        p = self.launch(*args)
        assert self.server.started.wait(3)
        p.kill()
        p.communicate(timeout=3)
        self.finish(self.launch(*args), "budget", calls=0)
        status = self.account()
        assert status["unresolved"] == [1] and status["reserved_nusd"] == 2348
        assert status["available_nusd"] is None
        assert len(self.server.calls) == 1
        self.account("init", body=status["state"]["policy"], ok=False)
        self.account("reconcile", "1", "--confirmed-nusd", "19")
        self.account("reconcile", "1", "--confirmed-nusd", "0", ok=False)
        self.reply(final, usage, done)
        self.finish(self.launch(*args), calls=1)
        assert len(self.server.calls) == 2 and self.account()["spent_nusd"] == 55

    def test_account_cancel_failure_and_missing_price_block(self):
        args = self.metered()
        self.reply(None)
        p = self.launch(*args)
        assert self.server.started.wait(2)
        p.send_signal(signal.SIGINT)
        self.finish(p, "cancelled")
        self.finish(self.launch(*args), "budget", calls=0)
        assert self.account()["unresolved"] == [1]
        self.account("reconcile", "1", "--confirmed-nusd", "0")
        self.reply(status=503)
        self.finish(self.launch(*args), "server", calls=1)
        self.finish(self.launch(*args), "budget", calls=0)
        assert self.account()["unresolved"] == [2]
        self.account("reconcile", "2", "--confirmed-nusd", "0")
        self.reply(final, done)
        self.finish(self.launch(*args), "budget", calls=1)
        assert self.account()["unresolved"] == [3]
        self.finish(self.launch(*args), "budget", calls=0)
        assert len(self.server.calls) == 3

    def test_account_does_not_assume_missing_cache_is_zero(self):
        args = self.metered()
        self.reply(final, usage.replace(b'"cached_tokens"', b'"absent"'), done)
        _, v = self.finish(self.launch(*args), "budget")
        assert v["turns"][0]["tokens"]["cached"] is None
        assert self.account()["unresolved"] == [1]
        self.finish(self.launch(*args), "budget", calls=0)
        assert len(self.server.calls) == 1

    def test_account_unused_followup_released_on_tool_denial(self):
        args = self.metered()
        self.write_request(True)
        self.finish(self.launch(*args[:-2]), "permission")
        status = self.account()
        assert status["spent_nusd"] == 36 and status["reserved_nusd"] == 0
        assert not status["unresolved"] and not (self.root / "out").exists()

    def test_account_shared_with_independent_summary(self):
        self.prepare_summary()
        args = self.metered(9392)
        self.reply(final, usage, done)
        self.finish(self.launch(*args), calls=1)
        opts = self.summary_args()[:-2] + ["--account", "trial"]
        self.context(*opts, ok=False)
        assert len(self.server.calls) == 1
        assert not (self.root / ".agent-context-sample.1.summary.jsonl").exists()
        self.account("limits", body=dict(project_nusd=9428))
        self.delta()
        assert self.context(*opts)["generation"] == 2
        assert self.account()["spent_nusd"] == 72
        summaries = self.account()["state"]["summary_settlements"]
        assert summaries["calls"] == 1 and summaries["cost_nusd"] == 36
        assert len(self.server.calls) == 2

    def test_account_killed_summary_cannot_replay_or_publish(self):
        self.prepare_summary()
        args = self.metered()
        opts = self.summary_args()[:-2] + ["--account", "trial"]
        self.reply(None)
        p = subprocess.Popen([cli, "context", *opts], cwd=self.root, env=self.env,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(lambda: p.poll() is None and (p.kill(), p.wait()))
        assert self.server.started.wait(3)
        p.kill()
        p.wait(timeout=3)
        status = self.account()
        assert status["unresolved"] == [1] and status["reserved_nusd"] == 9392
        assert status["state"]["holds"]["1"]["kind"] == "summary"
        self.finish(self.launch(*args), "budget", calls=0)
        self.account("reconcile", "1", "--confirmed-nusd", "36")
        self.context(*opts, ok=False)
        assert not (self.root / ".agent-context-sample.2.json").exists()
        assert "Synthetic test" in str(self.context("recall", "sample", "1", "3"))
        assert len(self.server.calls) == 1 and self.account()["reserved_nusd"] == 0
        assert self.account()["spent_nusd"] == 36
        assert self.account()["state"]["summary_settlements"]["unknown_usage"] == 1

    def test_account_missing_or_corrupt_cannot_reset(self):
        args = self.metered()
        state = self.root / ".agent-budget-trial/state.json"
        record=json.loads(state.read_text())
        record["state"]["policy"]["project_nusd"] += 1
        state.write_text(json.dumps(record))
        self.account(ok=False)
        state.write_text("{")
        p = self.launch(*args)
        p.communicate(timeout=3)
        assert p.returncode != 0
        state.unlink()
        p = self.launch(*args)
        p.communicate(timeout=3)
        assert p.returncode != 0 and not self.server.calls
        self.account("init", body=json.loads((self.root / "budget").read_text()), ok=False)

    def test_fee_admission(self):
        for project, cap, opts in [(5000, 2347, []), (2347, 5000, []),
                                   (5000, 5000, ["--retries", "1"])]:
            p = self.launch(*self.budget_args(project, cap), *opts)
            _, err = p.communicate(timeout=3)
            assert p.returncode and b"budget" in err
        assert not self.server.calls and not list(self.root.glob("*.jsonl"))

    def write_request(self, billed):
        call = dict(index=0, id="write", type="function",
                    function=dict(name="create", arguments=json.dumps(dict(path="out", content="ok"))))
        self.reply(event({"tool_calls": [call]}, "tool_calls"), usage if billed else b"", done)

    def test_no_side_effect_when_next_request_exceeds_cap(self):
        self.write_request(True)
        _, v = self.finish(self.launch(*self.budget_args(5000, 2348)), "budget")
        assert v["usage"]["project"]["cost_nusd"] == 36
        assert len(self.server.calls) == 1 and not (self.root / "out").exists()

    def test_no_side_effect_after_unknown_usage(self):
        self.write_request(False)
        _, v = self.finish(self.launch(*self.budget_args(5000, 5000)), "budget")
        assert v["usage"]["project"]["cost_nusd"] is None
        assert len(self.server.calls) == 1 and not (self.root / "out").exists()

    def test_exact_remaining_cap_allows_next_turn(self):
        self.write_request(True)
        self.reply(final, usage, done)
        _, v = self.finish(self.launch(*self.budget_args(2384, 5000)))
        assert v["usage"]["project"]["cost_nusd"] == 72
        assert len(self.server.calls) == 2 and (self.root / "out").read_text() == "ok"


    def context(self, *args, body=None, ok=True):
        p = subprocess.run([cli, "context", *args], env=self.env, cwd=self.root,
                           input=json.dumps(body).encode(), capture_output=True, timeout=5)
        assert key.encode() not in p.stdout + p.stderr and self.url.encode() not in p.stdout + p.stderr
        self.assertEqual(p.returncode == 0, ok, p.stderr)
        return json.loads(p.stdout) if p.stdout else None

    def prepare_summary(self, name="sample"):
        generator = Path(__file__).resolve().parents[1] / "examples/summary-http.py"
        data = json.loads(subprocess.check_output([sys.executable, "-I", generator, "--model", model]))
        data["groups"][1]["messages"][0]["content"] = "protected-goal"
        self.context("prepare", name, body=data)
        assert not self.server.calls
        self.budget = dict(rates={model: dict(input=2, cached=1, output=3)},
                           project_nusd=9392, model_nusd={model: 9392})
        (self.root / "summary-budget").write_text(json.dumps(self.budget))
        return data

    def summary_args(self, generation="1", ids="3", name="sample"):
        return ["summarize", name, generation, "--http", "TEST_ENDPOINT", "TEST_SECRET",
                "--model", model, "--sources", ids, "--http-budget", "summary-budget"]

    def delta(self, revision=1, sources=(3,), note="checked", billed=True):
        data = dict(v=1, revision=revision, sources=sources, note=note, goals=[], decisions=[],
                    files=[], symbols=[], commits=[], contracts=[], verified=[], failures=[], todo=[])
        self.reply(event({"content": json.dumps(data)}, "stop"), usage if billed else b"", done)

    def test_incremental_http_summary_then_share_and_restore(self):
        data = self.prepare_summary()
        preview = self.context("summary-plan", "sample", "1")
        assert preview["sources"] == [3] and preview["model"] == model
        self.delta()
        first = self.context(*self.summary_args())
        assert first["generation"] == 2 and first["cost_nusd"] == 36 and first["reserved_nusd"] == 9392
        assert first["usage"] == dict(input=12, cached=3, output=5, reasoning=2)
        shared = self.context("share", "sample", "2")
        assert shared["summaries"][0]["sources"] == [3] and "Synthetic test" not in str(shared)
        assert self.context("recall", "sample", "2", "3")["messages"] == data["groups"][2]["messages"]
        data.update(base=2, groups=[
            dict(messages=[dict(role="assistant", content="next segment " * 100)]),
            dict(messages=[dict(role="assistant", content="pinned-example")], pinned=True),
            dict(messages=[dict(role="assistant", content="never-send-latest")])])
        self.context("prepare", "sample", body=data)
        assert self.context("summary-plan", "sample", "3")["sources"] == [4, 5]
        self.delta(2, [4, 5])
        self.context(*self.summary_args("3", "4,5"))
        prior, second = (r for _, _, r in self.server.calls)
        assert prior["messages"][:2] == second["messages"][:2]
        assert prior["model"] == second["model"] == model != data["config"]["profile"]["model"]
        for req in (prior, second):
            assert "tools" not in req and req["max_tokens"] == 400 and req["stream_options"]["include_usage"]
            assert req["response_format"] == {"type": "json_object"}
            assert all(s not in str(req) for s in ("protected-goal", "pinned-example", "never-send-latest", key))
        assert "Synthetic test" in str(prior) and "Synthetic test" not in str(second)
        updated = self.context("share", "sample", "4")
        assert len(updated["summaries"]) == 2 and updated["summaries"][:1] == shared["summaries"]
        (self.root / "shared").write_text(json.dumps(updated))
        self.reply(final, usage, done)
        proc = self.launch("--shared", "shared")
        proc.communicate(timeout=5)
        assert proc.returncode == 0
        messages = self.server.calls[-1][2]["messages"]
        assert messages[0]["content"] == "assistant"
        assert json.loads(messages[1]["content"])["context"]["untrusted_summaries"] == updated["summaries"]
        self.context("restore", "sample", "4", "2")
        assert self.context("share", "sample", "5") == shared
        assert self.context("recall", "sample", "4", "5")["messages"] == data["groups"][0]["messages"]

    def test_summary_requires_exact_sources_model_and_budget_before_network(self):
        self.prepare_summary()
        for ids in ["1,2", "3,4", "2", ""]:
            self.context(*self.summary_args(ids=ids), ok=False)
        args = self.summary_args()
        args[7] = "wrong"
        self.context(*args, ok=False)
        for field, cap in [("project_nusd", 9391), ("model_nusd", {model: 9391})]:
            (self.root / "summary-budget").write_text(json.dumps({**self.budget, field: cap}))
            self.context(*self.summary_args(), ok=False)
        assert not self.server.calls and not list(self.root.glob("*.jsonl"))

    def test_summary_bad_citation_and_unknown_fees_leave_original(self):
        self.prepare_summary()
        self.delta(sources=[2])
        self.context(*self.summary_args(), ok=False)
        self.context(*self.summary_args(), ok=False)
        assert len(self.server.calls) == 1
        assert not (self.root / ".agent-context-sample.2.json").exists()
        receipt = self.root / ".agent-context-sample.1.summary.jsonl"
        assert receipt.stat().st_mode & 0o777 == 0o600
        rows = [json.loads(line) for line in receipt.read_text().splitlines()]
        assert rows[-1]["cost_nusd"] == 36 and rows[0]["phase"] == "reserved"
        self.context("restore", "sample", "1", "1")
        self.delta(billed=False)
        self.context(*self.summary_args("2"), ok=False)
        assert not (self.root / ".agent-context-sample.3.json").exists()
        assert self.context("share", "sample", "2") == {"summaries": []}
        assert len(self.server.calls) == 2

    def test_killed_summary_keeps_source_and_never_replays(self):
        self.prepare_summary()
        self.reply(None)
        p = subprocess.Popen([cli, "context", *self.summary_args()], cwd=self.root,
                             env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(lambda: p.poll() is None and (p.kill(), p.wait()))
        assert self.server.started.wait(3)
        p.kill()
        p.wait(timeout=3)
        self.context(*self.summary_args(), ok=False)
        assert len(self.server.calls) == 1
        assert "Synthetic test" in str(self.context("recall", "sample", "1", "3"))
        assert not (self.root / ".agent-context-sample.2.json").exists()
    def test_config_rejected_before_network(self):
        for env, opts in [
            ({"TEST_ENDPOINT": self.url + "?unsafe"}, []),
            ({"TEST_ENDPOINT": self.url.replace("//", "//user@")}, []),
            ({"TEST_ENDPOINT": self.url.replace("/v1/", "/../")}, []),
            ({"TEST_SECRET": "invalid\nheader"}, []), ({"TEST_SECRET": ""}, []),
            ({}, ["--demo"]), ({}, ["--retries", "3"]), ({}, ["--max-output", "0"]),
            ({}, ["--model", "other"]), ({}, ["--allow-mcp", "mcp_echo"]),
        ]:
            result = subprocess.run([*self.args, *opts, self.goal], env={**self.env, **env},
                                    cwd=self.root, capture_output=True, timeout=3)
            assert result.returncode and key.encode() not in result.stderr
        assert not self.server.calls and not list(self.root.iterdir())


unittest.main(argv=sys.argv[:1])
