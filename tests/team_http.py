"""Real CLI, local Git and concurrent HTTP. No provider credentials or external traffic."""
import json
import os
import secrets
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

cli, *ui = sys.argv[1:]
key = secrets.token_hex(24)
http = ["--http", "LOCAL_ENDPOINT", "LOCAL_SECRET"]
artifact = "contract v1\n" + "synthetic " * 32 + "original-only"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.bodies.append(raw)
        request = json.loads(raw)
        model = request["model"]
        summary = "response_format" in request
        payload = json.loads(request["messages"][-1]["content"])
        goal = "@summary" if summary else payload["goal"]
        s = self.server
        s.calls.append((goal, request, payload))
        if self.path != "/v1/chat/completions" or self.headers.get("Authorization") != "Bearer " + s.token:
            s.bad_auth = True
            self.send_error(401)
            return
        if s.block or (summary and s.block_summary):
            s.started.set()
            s.release.wait(6)
            return
        if s.redirect:
            self.send_response(307)
            self.send_header("Location", s.redirect)
            self.end_headers()
            return
        if s.fail:
            self.send_error(429)
            return
        if goal in ("left", "right") and s.barrier:
            try:
                s.barrier.wait(timeout=5)
            except threading.BrokenBarrierError:
                self.send_error(503)
                return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        content = artifact if goal == "contract" else "built " + goal
        if s.coordinated and goal in ("left", "right"):
            content += " evidence" * 40
        if summary:
            revision = payload["revision"]
            sources = [999] if s.bad_revision == revision else payload["sources"]
            content = json.dumps(dict(v=1, revision=revision, sources=sources,
                                      note=f"delta-{revision}", goals=[], decisions=[], files=[],
                                      symbols=[], commits=[], contracts=[], verified=[], failures=[], todo=[]))
        if goal == "Return only the code VX43.":
            content = "VX43"
        delta = dict(index=0, delta=dict(content=content), finish_reason="stop")
        tokens = dict(prompt_tokens=31 if goal == "right" else 17, completion_tokens=7)
        if goal != "right":
            tokens.update(prompt_tokens_details=dict(cached_tokens=3),
                          completion_tokens_details=dict(reasoning_tokens=2))
        chunks = [dict(model=model, choices=[delta])]
        if s.echo:
            chunks = [dict(model=model, choices=[dict(index=0, delta=dict(content=piece), finish_reason=finish)])
                      for piece, finish in [(s.echo[:6], None), (s.echo[6:], "stop")]]
        if not s.omit_usage and not (summary and s.unbilled_summary):
            chunks.append(dict(model=model, choices=[], usage=tokens))
        for obj in chunks:
            self.wfile.write(b"data: " + json.dumps(obj).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")


def spec():
    agents = [dict(id="a", model="local/alpha", role="designer"),
              dict(id="b", model="custom/beta", role="auditor")]
    tasks = [dict(id="contract", agent_id="a", goal="contract"),
             dict(id="left", agent_id="a", goal="left", depends_on=["contract"]),
             dict(id="right", agent_id="b", goal="right", depends_on=["contract"])]
    profiles = {a["model"]: dict(model=a["model"], window_tokens=2048, output=64, margin=32)
                for a in agents}
    outputs = {t["id"]: dict(file=t["id"] + ".txt") for t in tasks}
    outputs["right"]["recall"] = ["contract"]
    return dict(plan=dict(v=1, agents=agents, tasks=tasks, max_parallel=2),
                profiles=profiles, http=outputs)


class Team(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.git("init", "-qb", "main")
        self.git("commit", "--allow-empty", "-qm", "base")
        self.base = self.git("rev-parse", "HEAD")
        self.s = self.server()
        self.url = f"http://127.0.0.1:{self.s.server_port}/v1/chat/completions"
        self.env = dict(LOCAL_ENDPOINT=self.url, LOCAL_SECRET=key)
        self.store = self.root / ".git/agent-team/check"

    def server(self):
        s = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        s.token, s.bad_auth, s.echo = key, False, None
        s.bodies = []
        s.coordinated = s.block_summary = s.unbilled_summary = False
        s.bad_revision = s.redirect = None
        s.calls, s.fail, s.barrier, s.omit_usage = [], False, None, False
        s.block, s.started, s.release = False, threading.Event(), threading.Event()
        self.addCleanup(s.server_close)
        self.addCleanup(s.shutdown)
        self.addCleanup(s.release.set)
        threading.Thread(target=s.serve_forever, args=(0.02,), daemon=True).start()
        return s

    def git(self, *args):
        return subprocess.check_output(["/usr/bin/git", "-c", "user.name=Test",
            "-c", "user.email=test@example.invalid", "-c", "core.hooksPath=/dev/null", *args],
            env=dict(GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1"),
            cwd=self.root).decode().strip()

    def invoke(self, args, data=None, ok=True):
        p = subprocess.run([cli, *args], cwd=self.root, env=self.env, timeout=20,
                           input=json.dumps(data).encode(), capture_output=True)
        assert not any(v.encode() in p.stdout + p.stderr for k, v in self.env.items()
                       if k.endswith(("_ENDPOINT", "_SECRET")))
        self.assertEqual(p.returncode == 0, ok, p.stderr)
        return json.loads(p.stdout) if p.stdout else None

    def start(self, plan, ok=True, extra=()):
        return self.invoke(["team", "start", "check", *http, *extra], plan, ok)

    def routes(self):
        self.b, self.notes = self.server(), self.server()
        self.b.coordinated = self.notes.coordinated = True
        for server, name in [(self.b, "B"), (self.notes, "NOTES")]:
            server.token = secrets.token_hex(24)
            self.env[name + "_ENDPOINT"] = f"http://127.0.0.1:{server.server_port}/v1/chat/completions"
            self.env[name + "_SECRET"] = server.token
        return ["--route", "local/alpha", "LOCAL_ENDPOINT", "LOCAL_SECRET",
                "--route", "custom/beta", "B_ENDPOINT", "B_SECRET",
                "--summary-route", "local/notes", "NOTES_ENDPOINT", "NOTES_SECRET"]

    def no_exposure(self):
        protected = [v.encode() for k, v in self.env.items() if k.endswith(("_ENDPOINT", "_SECRET"))]
        for s in (self.s, self.b, self.notes):
            assert not s.bad_auth
            for data in s.bodies:
                assert not any(value in data for value in protected)
        for path in self.root.rglob("*"):
            if path.is_file():
                data = path.read_bytes()
                assert not any(value in data for value in protected)
        for item in self.git("rev-list", "--objects", "--all").splitlines():
            data = self.git("cat-file", "-p", item.split()[0]).encode()
            assert not any(value in data for value in protected)

    def test_routed_workers_summary_resume_and_budget(self):
        plan = self.coordinated(4608)
        flags = self.routes()
        self.s.barrier = self.b.barrier = threading.Barrier(2)
        report = self.invoke(["team", "start", "check", *flags, "--account", "shared"], plan, False)
        assert report["budget_paused"] == "@summary/1"
        assert len(self.s.calls) == 1 and not self.b.calls and not self.notes.calls
        self.invoke(["budget", "limits", "shared"], dict(project_nusd=60000))
        self.invoke(["team", "resume", "check", *http], ok=False)
        changed = flags[:]
        changed[2:4] = flags[6:8]
        self.invoke(["team", "resume", "check", *changed], ok=False)
        assert len(self.s.calls) == 1 and not self.b.calls and not self.notes.calls
        report = self.invoke(["team", "resume", "check", *flags[4:], *flags[:4]])
        assert report["complete"] and report["peak"] == 2
        assert [g for g, _, _ in self.s.calls] == ["contract", "left", "join"]
        assert [g for g, _, _ in self.b.calls] == ["right", "isolated"]
        assert [g for g, _, _ in self.notes.calls] == ["@summary", "@summary"]
        for s, name in [(self.s, "local/alpha"), (self.b, "custom/beta"), (self.notes, "local/notes")]:
            assert all(r["model"] == name and "tools" not in r for _, r, _ in s.calls)
        assert report["usage"]["summaries"]["cost_nusd"] == 62
        assert report["usage"]["project"]["cost_nusd"] == self.balance()["spent_nusd"] == 231
        self.no_exposure()

    def test_routing_preflight_rejects_incomplete_or_unsafe_bindings(self):
        plan = self.coordinated()
        flags = self.routes()
        for bad in (flags[:8], flags[4:], flags + flags[:4], flags[:4] + flags[:4] + flags[8:],
                    flags[:9] + ["local/alpha"] + flags[10:], http + flags, flags + http,
                    flags[:-1] + ["MISSING"], flags[:-1] + ["LOCAL_SECRET"]):
            self.invoke(["team", "start", "check", *bad, "--account", "shared"], plan, False)
        self.invoke(["team", "start", "check", *flags], spec(), False)
        self.invoke(["team", "start", "check", *http], dict(spec(), route_refs=flags), False)
        for val in (key, self.env["NOTES_SECRET"], self.env["B_ENDPOINT"]):
            self.invoke(["team", "start", "check", *flags, "--account", "shared"],
                        dict(plan, shared=dict(project=val)), False)
        for url in ("http://example.invalid/v1/chat/completions", "https://user@invalid/v1/chat/completions"):
            self.env["NOTES_ENDPOINT"] = url
            self.invoke(["team", "start", "check", *flags, "--account", "shared"], plan, False)
        assert not self.s.calls and not self.b.calls and not self.notes.calls
        assert not self.store.exists() and self.balance()["reserved_nusd"] == 0

    def test_same_model_summary_can_use_separate_service(self):
        plan = self.coordinated()
        flags = self.routes()
        plan["coordination"]["model"] = flags[9] = "local/alpha"
        plan["profiles"]["local/alpha"]["output"] = 256
        result = self.invoke(["team", "start", "check", *flags, "--account", "shared"], plan)
        assert result["complete"] and result["usage"]["summaries"]["calls"] == 2
        assert len(self.s.calls) == 3 and len(self.notes.calls) == 2
        assert all(r["model"] == "local/alpha" for _, r, _ in self.s.calls + self.notes.calls)
        assert all(g != "@summary" for g, _, _ in self.s.calls)
        assert all(g == "@summary" for g, _, _ in self.notes.calls)
        assert self.balance()["state"]["summary_settlements"]["cost_nusd"] == 62
        self.no_exposure()

    def test_summary_redirect_to_worker_is_not_followed(self):
        plan = self.coordinated()
        flags = self.routes()
        self.notes.redirect = self.env["B_ENDPOINT"]
        self.invoke(["team", "start", "check", *flags, "--account", "shared"], plan, False)
        self.invoke(["team", "resume", "check", *flags], ok=False)
        assert len(self.s.calls) == len(self.notes.calls) == 1 and not self.b.calls
        assert self.balance()["unresolved"] == [2]
        self.no_exposure()

    def test_route_failure_does_not_retry_another_account(self):
        flags = self.routes()[:8]
        plan = spec()
        plan["plan"]["max_parallel"] = 1
        self.b.fail = True
        report = self.invoke(["team", "start", "check", *flags], plan, False)
        assert [g for g, _, _ in self.s.calls] == ["contract", "left"]
        assert [g for g, _, _ in self.b.calls] == ["right"]
        assert report["tasks"][2]["result"]["message"] == "rate limited"
        self.invoke(["team", "resume", "check", *flags], ok=False)
        assert len(self.s.calls) + len(self.b.calls) == 3 and not self.notes.calls
        self.no_exposure()

    def test_foreign_route_echo_never_reaches_worktree_or_downstream(self):
        flags = self.routes()[:8]
        address = self.env["B_ENDPOINT"]
        for name, value in [("foreign", self.b.token), ("address", address),
                            ("base", address.rsplit("/chat/completions", 1)[0])]:
            self.s.echo = value
            report = self.invoke(["team", "start", name, *flags], spec(), False)
            assert report["tasks"][0]["result"]["message"] == "invalid stream or model"
            assert not (self.store.parent / name / "task-0-1/contract.txt").exists()
        assert len(self.s.calls) == 3 and not self.b.calls and not self.notes.calls
        self.no_exposure()

    def test_reviewed_summary_pinned_across_resume(self):
        sample = Path(__file__).resolve().parents[1] / "examples/context.json"
        self.invoke(["context", "prepare", "note"], json.loads(sample.read_text()))
        export = self.invoke(["context", "share", "note", "1"])
        assert export["summaries"][0]["sources"] == [3]
        path = self.root / "shared.json"
        path.write_text(json.dumps(export))
        flags = ["--shared", path.name]
        self.start(dict(spec(), shared=export), ok=False, extra=flags)
        assert not self.s.calls
        self.start(spec(), extra=[*flags, "--pause-after", "1"])
        assert len(self.s.calls) == 1
        path.write_text(json.dumps(dict(rules="replacement")))
        self.invoke(["team", "resume", "check", *http, *flags], ok=False)
        assert len(self.s.calls) == 1
        assert self.invoke(["team", "resume", "check", *http])["complete"]
        assert len(self.s.calls) == 3
        for _, request, payload in self.s.calls:
            assert payload["context"]["untrusted_summaries"] == export["summaries"]
            assert request["messages"][0]["content"] in ("designer", "auditor")

    def test_parallel_dependencies_recall_and_real_outputs(self):
        self.s.barrier = threading.Barrier(2)
        report = self.start(spec())
        assert report["complete"] and report["peak"] == 2 and report["billing_basis"] == "http"
        assert len(self.s.calls) == 3 and self.s.calls[0][0] == "contract"
        for goal, req, payload in self.s.calls:
            right = goal == "right"
            assert req["messages"][0]["content"] == ("auditor" if right else "designer")
            assert req["model"] == ("custom/beta" if right else "local/alpha")
            assert req["max_tokens"] == 64 and req["stream_options"]["include_usage"]
            assert "tools" not in req and key not in json.dumps(req)
            if goal != "contract":
                handoff, = payload["untrusted_handoffs"]
                assert handoff["note"].startswith("contract v1") and "original-only" not in handoff["note"]
                assert handoff["commit"] == report["tasks"][0]["result"]["handoff"]["commit"]
                assert ("original-only" in json.dumps(payload)) == right
                if right:
                    original, = payload["untrusted_originals"]
                    assert original["original"]["messages"][0]["content"] == artifact
        usage = report["usage"]
        assert usage["source"] == "http"
        a, b = usage["agents"]["a"], usage["agents"]["b"]
        assert (a["input"], a["output"], a["cached"], a["reasoning"]) == (34, 14, 6, 4)
        assert (b["input"], b["unknown_cache"], b["unknown_reasoning"]) == (31, 1, 1)
        assert usage["project"]["cost_nusd"] is None and usage["project"]["unknown_cost"] == 3
        assert self.invoke(["view", "team", "check"])["usage"] == usage
        if ui:
            screen = subprocess.check_output([ui[0], "--once", "team", "check"], cwd=self.root, env={})
            assert "HTTP 返回用量".encode() in screen and "模拟用量".encode() not in screen
        assert self.git("status", "--porcelain") == "" and self.git("rev-parse", "HEAD") == self.base
        for i, name in enumerate(("contract", "left", "right")):
            tree = self.store / f"task-{i}-1"
            assert (tree / "contract.txt").read_text() == artifact
            if i > 0:
                assert (tree / (name + ".txt")).read_text() == "built " + name
                assert not (tree / ("left.txt" if i == 2 else "right.txt")).exists()
        self.invoke(["team", "integrate", "check", "contract", "left", "right"])
        assert (self.store / "review/right.txt").read_text() == "built right"
        assert self.git("rev-parse", "HEAD") == self.base
        for path in self.store.rglob("*"):
            if path.is_file():
                data = path.read_bytes()
                assert key.encode() not in data and self.url.encode() not in data


    def test_cross_agent_serialized_prefix(self):
        generator = Path(__file__).resolve().parents[1] / "examples/cache-prefix.py"
        plan = json.loads(subprocess.check_output([sys.executable, "-I", generator, "--model",
                                                   "local/test"], cwd=self.root, env={}))
        self.start(plan)
        after = self.s.bodies[:]
        roles = [json.loads(raw)["messages"][0]["content"] for raw in after]
        rules = plan["shared"].pop("rules")
        for agent in plan["plan"]["agents"]:
            agent["role"] += "\n" + rules
        self.invoke(["team", "start", "old", *http], plan)
        before = self.s.bodies[2:]
        assert len(after) == len(before) == 2
        assert len(os.path.commonprefix(roles)) == len(rules) + 1
        assert sorted(map(len, before)) == sorted(map(len, after))
        assert all("Synthetic test project" not in role for role in roles)
        assert len(os.path.commonprefix(before)) < 128 < len(os.path.commonprefix(after))
        print("team wire prefix old/new, request bytes, system prefix:",
              len(os.path.commonprefix(before)), len(os.path.commonprefix(after)),
              sorted(map(len, after)), len(os.path.commonprefix(roles)))

    def test_documented_long_prefix_plan_and_explicit_resume(self):
        generator = Path(__file__).resolve().parents[1] / "examples/team-http.py"
        config = json.loads(subprocess.check_output([sys.executable, "-I", generator, "--model",
                                                    "local/alpha"], cwd=self.root, env={}))
        self.s.barrier = threading.Barrier(2)
        paused = self.start(config, extra=["--pause-after", "1"])
        assert len(self.s.calls) == 1 and not paused["complete"]
        report = self.invoke(["team", "resume", "check", *http])
        assert len(self.s.calls) == 3 and report["complete"] and report["peak"] == 2
        prefix = self.s.calls[0][1]["messages"][0]["content"][:5400]
        print("DAG common wire and system bytes:", len(os.path.commonprefix(self.s.bodies)),
              len(os.path.commonprefix([r["messages"][0]["content"] for _, r, _ in self.s.calls])))
        assert len(prefix) == 5400 and "VX43" not in prefix
        for task in report["tasks"]:
            timing = task["result"]["session_timing"]
            assert timing["first_text_ms"] * 1000 <= timing["elapsed_us"]
            assert timing["started_us"] >= task["result"]["started_us"]
        for _, request, payload in self.s.calls[1:]:
            assert "VX43" not in request["messages"][0]["content"] + payload["goal"]
            assert "VX43" in payload["untrusted_handoffs"][0]["note"]
        for _, request, _ in self.s.calls:
            assert request["messages"][0]["content"].startswith(prefix)
            assert request["model"] == "local/alpha" and request["max_tokens"] == 256
        assert self.invoke(["team", "status", "check"])["usage"]["project"]["calls"] == 3

    def test_explicit_permission_and_compatible_plan(self):
        self.invoke(["team", "start", "check"], spec(), False)
        for mutate in [
            lambda p: p.pop("http"),
            lambda p: p["plan"].update(max_parallel=3),
            lambda p: p.update(mock={"left": {"text": "forbidden"}}),
            lambda p: p.update(fixture_usage={"left": {"input": 1, "output": 1}}),
            lambda p: p.update(policies={"a": {"retries": 1}}),
            lambda p: p["http"]["left"].update(recall=["right"]),
            lambda p: p["http"]["contract"].update(file="../x"),
        ]:
            config = spec()
            mutate(config)
            self.start(config, False)
        assert not self.s.calls and not self.store.exists()

    def coordinated(self, cap=60000):
        example = Path(__file__).resolve().parents[1] / "examples/team-summary.json"
        data = json.loads(example.read_text())
        rates = {m: dict(input=1, cached=1, output=2) for m in data["profiles"]}
        self.invoke(["budget", "init", "shared"], dict(project_nusd=cap, rates=rates))
        self.s.coordinated = True
        return data

    def test_coordinated_revisions_and_source_isolation(self):
        plan = self.coordinated()
        self.s.barrier = threading.Barrier(2)
        paused = self.start(plan, extra=["--account", "shared", "--pause-after", "3"])
        assert not paused["complete"] and paused["peak"] == 2
        assert paused["summary_updates"][0]["revision"] == 1 and len(self.s.calls) == 4
        result = self.invoke(["team", "resume", "check", *http])
        assert result["complete"] and len(self.s.calls) == 7
        summaries = [(req, body) for goal, req, body in self.s.calls if goal == "@summary"]
        (a, first), (b, second) = summaries
        assert [first["sources"], second["sources"]] == [[1], [2, 3]]
        assert a["messages"][:2] == b["messages"][:2] and a["messages"][0]["content"] == "Notes only"
        for req, body in summaries:
            assert req["model"] == "local/notes" and req["max_tokens"] == 256
            assert req["response_format"] == dict(type="json_object") and "tools" not in req
            assert "Stable public rules" not in str(req) and "project constraints" not in str(req)
            for group in body["groups"]:
                assert len(group["messages"]) == 1 and group["messages"][0]["role"] == "assistant"
        assert "original-only" in str(first) and "original-only" not in str(second)
        assert "delta-1" not in str(second)
        workers = {goal: body for goal, req, body in self.s.calls if goal != "@summary"}
        def revisions(goal):
            return workers[goal]["context"].get("untrusted_team_deltas", [])
        assert not revisions("contract") and not revisions("isolated")
        assert revisions("left") == revisions("right") == revisions("join")[:1]
        assert [d["delta"]["note"] for d in revisions("join")] == ["delta-1", "delta-2"]
        assert "original-only" not in str(workers["left"])
        assert "original-only" in str(workers["right"]["untrusted_originals"])
        assert workers["join"]["goal"] == "join" and workers["join"]["context"]["untrusted_project"] == "project constraints"
        assert workers["isolated"]["untrusted_handoffs"][0]["task"] == "left"
        for delta in revisions("join"):
            version = str(delta["delta"]["revision"])
            assert self.invoke(["team", "summary", "check", version]) == delta
            for ref in delta["refs"]:
                receipt = self.invoke(["team", "recall", "check", ref["task"]])
                group = receipt["history"]["groups"][ref["group"] - 1]
                origin = summaries[delta["delta"]["revision"] - 1][1]
                original = origin["groups"][origin["sources"].index(ref["id"])]
                assert original["version"] == ref["commit"] == receipt["handoff"]["commit"]
                text = group["messages"][0]["content"]
                assert text == original["messages"][0]["content"]
                assert text == self.git("show", ref["commit"] + ":" + ref["file"])
        for update in result["summary_updates"]:
            assert update["stage"] == "published" and update["input_estimate"] > 100
            assert update["counter"] == "estimate" and update["output_estimate"] > 0
            assert update["usage"]["input"] == 17 and update["cost_nusd"] == 31
            assert result["entries"][update["entry_index"]]["kind"] == "summary"
        totals = result["usage"]["summaries"]
        assert (totals["calls"], totals["input"], totals["output"], totals["cached"]) == (2, 34, 14, 6)
        assert totals["cost_nusd"] == self.balance()["state"]["spent_nusd"]["local/notes"] == 62
        assert result["usage"]["project"]["cost_nusd"] == self.balance()["spent_nusd"] == 231
        settled = self.balance()["state"]["summary_settlements"]
        for field in ("input", "output", "reasoning", "cached", "calls", "cost_nusd"):
            assert settled[field] == totals[field]
        assert self.invoke(["team", "status", "check"])["summary_updates"] == result["summary_updates"]
        (self.store / "task-0-1/contract.txt").write_text("local change")
        self.invoke(["team", "summary", "check", "1"], ok=False)
        assert len(self.s.calls) == 7

    def test_bad_second_summary_keeps_prior_version_and_charge(self):
        plan = self.coordinated()
        self.s.bad_revision = 2
        paused = self.start(plan, extra=["--account", "shared", "--pause-after", "4"])
        assert [u["stage"] for u in paused["summary_updates"]] == ["published", "rejected"]
        assert paused["usage"]["summaries"]["cost_nusd"] == 62
        assert paused["usage"]["summaries"]["failures"] == 1
        self.invoke(["team", "summary", "check", "2"], ok=False)
        report = self.invoke(["team", "resume", "check", *http])
        assert report["complete"] and len(self.s.calls) == 7
        join = next(b for goal, _, b in self.s.calls if goal == "join")
        only, = join["context"]["untrusted_team_deltas"]
        assert only["delta"]["revision"] == 1 and "delta-2" not in str(join)
        assert {h["task"] for h in join["untrusted_handoffs"]} == {"contract", "left", "right"}
        assert self.balance()["state"]["summary_settlements"]["cost_nusd"] == 62

    def test_summary_threshold_and_caps(self):
        plan = self.coordinated()
        for name, patch, stages in (
            ("tiny", dict(min_source_tokens=1000), ["below_threshold", "below_threshold"]),
            ("one", dict(max_calls=1), ["published", "call_limit"]),
            ("cost", dict(max_nusd=4608), ["published", "spend_limit"]),
        ):
            plan["coordination"].update(min_source_tokens=50, max_calls=2, max_nusd=10000)
            plan["coordination"].update(patch)
            report = self.invoke(["team", "start", name, *http, "--account", "shared"], plan)
            assert report["complete"]
            assert [u["stage"] for u in report["summary_updates"]] == stages
            assert report["usage"]["summaries"]["calls"] == stages.count("published")
        assert sum(g == "@summary" for g, _, _ in self.s.calls) == 2

    def active_summary(self):
        plan = self.coordinated()
        self.s.block_summary = True
        p = subprocess.Popen([cli, "team", "start", "check", *http, "--account", "shared"],
                             cwd=self.root, env=self.env, stdin=subprocess.PIPE,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(lambda: p.poll() is None and (p.kill(), p.wait()))
        p.stdin.write(json.dumps(plan).encode())
        p.stdin.close()
        assert self.s.started.wait(5)
        assert self.invoke(["view", "team", "check"])["state"] == "in_progress_or_interrupted"
        status = self.invoke(["team", "status", "check"])
        assert status["summary_updates"][0]["stage"] == "reserved"
        assert self.balance()["state"]["holds"]["2"]["kind"] == "summary"
        return p

    def test_cancel_active_summary_preserves_parent(self):
        p = self.active_summary()
        self.invoke(["team", "cancel", "check", "left"])
        assert p.wait(timeout=3) != 0
        status = self.invoke(["team", "status", "check"])
        assert status["summary_updates"][0]["stage"] == "stopped"
        assert status["tasks"][1]["state"] == "cancelled"
        assert status["entries"][-1]["charge"] == "cancelled"
        assert self.balance()["unresolved"] == [2] and len(self.s.calls) == 2
        assert not (self.store / "task-1-1").exists()
        parent = self.invoke(["team", "recall", "check", "contract"])
        assert parent["history"]["groups"][2]["messages"][0]["content"] == artifact

    def test_summary_kill_does_not_replay_after_reconciliation(self):
        p = self.active_summary()
        p.kill()
        p.wait(timeout=3)
        assert self.balance()["unresolved"] == [2]
        self.invoke(["budget", "reconcile", "shared", "2", "--confirmed-nusd", "31"])
        self.invoke(["team", "resume", "check", *http], ok=False)
        assert len(self.s.calls) == 2 and self.balance()["spent_nusd"] == 62
        assert self.invoke(["team", "status", "check"])["summary_updates"][0]["revision"] is None

    def test_summary_unknown_charge_stops_before_workers(self):
        plan = self.coordinated()
        self.s.unbilled_summary = True
        self.start(plan, False, ["--account", "shared"])
        status = self.invoke(["team", "status", "check"])
        assert status["usage"]["summaries"]["cost_nusd"] is None
        assert status["summary_updates"][0]["stage"] == "stopped"
        assert self.balance()["unresolved"] == [2]
        self.invoke(["team", "resume", "check", *http], ok=False)
        assert len(self.s.calls) == 2 and not (self.store / "task-1-1").exists()

    def test_worker_pause_keeps_published_summary_and_checks_links(self):
        plan = self.coordinated()
        self.invoke(["budget", "limits", "shared"], dict(model_nusd={"local/alpha": 2176}))
        paused = self.start(plan, False, ["--account", "shared"])
        assert paused["budget_paused"] == "left" and len(self.s.calls) == 2
        first = self.invoke(["team", "summary", "check", "1"])
        self.invoke(["budget", "limits", "shared"], dict(model_nusd={"local/alpha": 20000}))
        path = self.store / "run.json"
        original = path.read_bytes()
        modified = json.loads(original)
        modified["updates"][0]["sources"][0]["commit"] = "0" * 40
        path.write_text(json.dumps(modified))
        self.invoke(["team", "resume", "check", *http], ok=False)
        assert len(self.s.calls) == 2
        path.write_bytes(original)
        result = self.invoke(["team", "resume", "check", *http])
        assert result["complete"] and len(self.s.calls) == 7
        assert self.invoke(["team", "summary", "check", "1"]) == first

    def test_summary_budget_pause_before_dispatch(self):
        plan = self.coordinated(4608)
        paused = self.start(plan, False, ["--account", "shared"])
        assert paused["budget_paused"] == "@summary/1" and not paused["summary_updates"]
        assert len(self.s.calls) == 1 and not (self.store / "task-1-1").exists()
        self.invoke(["budget", "limits", "shared"], dict(project_nusd=60000))
        result = self.invoke(["team", "resume", "check", *http])
        assert result["complete"] and len(self.s.calls) == 7
        assert sum(g == "contract" for g, _, _ in self.s.calls) == 1

    def test_summary_requires_authorization_and_valid_batches(self):
        plan = self.coordinated()
        self.start(plan, False)
        for patch in (dict(enabled=False), dict(max_calls=0), dict(min_source_tokens=0),
                      dict(model="no-profile"), dict(batches=[["left", "join"]]),
                      dict(batches=[["contract"], ["contract"]])):
            bad = dict(plan, coordination={**plan["coordination"], **patch})
            self.start(bad, False, ["--account", "shared"])
        assert not self.store.exists() and not self.s.calls

    def init_account(self, cap=50000):
        policy = dict(project_nusd=cap, rates={m: dict(input=1, cached=1, output=2)
                                             for m in spec()["profiles"]})
        self.invoke(["budget", "init", "shared"], policy)
        return ["--account", "shared"]

    def balance(self):
        return self.invoke(["budget", "status", "shared"])

    def test_account_pause_before_worktree_then_resume(self):
        flags = self.init_account(2207)
        paused = self.start(spec(), False, flags)
        assert paused["budget_paused"] == "right" and paused["account"] == "shared"
        assert paused["tasks"][2]["attempt"] == 0 and not (self.store / "task-2-1").exists()
        assert self.balance()["spent_nusd"] == 62
        self.invoke(["team", "resume", "check", *http, *flags], ok=False)
        self.invoke(["team", "resume", "check", *http, "--budget"], dict(project_nusd=10000), ok=False)
        assert [c[0] for c in self.s.calls] == ["contract", "left"]
        self.invoke(["budget", "limits", "shared"], dict(project_nusd=2238))
        report = self.invoke(["team", "resume", "check", *http])
        assert report["complete"] and len(self.s.calls) == 3
        assert self.balance()["state"]["spent_nusd"] == {"local/alpha": 62, "custom/beta": 45}
        assert self.balance()["spent_nusd"] == report["usage"]["project"]["cost_nusd"] == 107

    def test_account_parallel_actual_and_preflight(self):
        flags = self.init_account(4383)
        self.s.barrier = threading.Barrier(2)
        report = self.start(spec(), extra=flags)
        assert report["complete"] and report["peak"] == 2 and self.balance()["spent_nusd"] == 107
        plan = spec()
        plan["profiles"]["local/alpha"]["window_tokens"] = 115
        plan["plan"]["tasks"][0]["goal"] = "x" * 4096
        self.invoke(["team", "start", "other", *http, *flags], plan, ok=False)
        status = self.balance()
        assert status["spent_nusd"] == 107 and status["reserved_nusd"] == 0
        assert not status["unresolved"] and len(self.s.calls) == 3

    def test_account_unknown_and_conflicting_rates(self):
        flags = self.init_account()
        bad = spec()
        bad["budget"] = dict(rates={"local/alpha": dict(input=0, cached=0, output=0)})
        self.start(bad, False, flags)
        assert not self.store.exists() and not self.s.calls
        self.s.omit_usage = True
        report = self.start(spec(), False, flags)
        assert report["tasks"][0]["state"] == "failed"
        assert self.balance()["unresolved"] == [1]
        assert not (self.store / "task-0-1/contract.txt").exists()
        self.invoke(["team", "resume", "check", *http], ok=False)
        assert len(self.s.calls) == 1

    def test_account_killed_team_blocks_other_command(self):
        flags = self.init_account(2176)
        p = self.held(flags)
        assert self.balance()["reserved_nusd"] == 2176 and not self.balance()["unresolved"]
        profile = spec()["profiles"]["local/alpha"]
        (self.root / "profile").write_text(json.dumps(dict(profile=profile)))
        run = ["run", *http, "--model", "local/alpha", "--context", "profile", *flags, "test"]
        self.invoke(run, ok=False)
        p.kill()
        p.wait(timeout=3)
        assert self.balance()["unresolved"] == [1]
        self.invoke(run, ok=False)
        self.invoke(["budget", "reconcile", "shared", "1", "--confirmed-nusd", "0"])
        self.invoke(["team", "resume", "check", *http], ok=False)
        assert len(self.s.calls) == 1

    def test_account_cancelled_team_stops_new_runs(self):
        flags = self.init_account()
        p = self.held(flags)
        self.invoke(["team", "cancel", "check", "contract"])
        assert p.wait(timeout=3) != 0 and self.balance()["unresolved"] == [1]
        paused = self.invoke(["team", "start", "other", *http, *flags], spec(), ok=False)
        assert paused["budget_paused"] == "contract" and not paused["entries"]
        assert len(self.s.calls) == 1

    def test_budget_reserves_both_workers_and_clean_resume_never_repeats(self):
        data = spec()
        data["budget"] = dict(rates={m: dict(input=1, cached=0, output=2)
                                      for m in data["profiles"]}, project_nusd=2204)
        paused = self.start(data, False)
        assert [c[0] for c in self.s.calls] == ["contract", "left"]
        assert paused["budget_paused"] == "right" and not (self.store / "task-2-1").exists()
        assert paused["usage"]["project"]["cost_nusd"] == 56
        self.invoke(["team", "resume", "check"], ok=False)
        report = self.invoke(["team", "resume", "check", *http, "--budget"],
                             dict(project_nusd=2232))
        assert report["complete"] and len(self.s.calls) == 3
        totals = report["usage"]["project"]
        assert totals["unknown_cost"] == 1 and totals["cost_nusd"] is None
        assert totals["reserved"] == totals["reserved_nusd"] == 0

    def test_unknown_usage_blocks_next_paid_dispatch(self):
        self.s.omit_usage = True
        data = spec()
        data["budget"] = dict(rates={m: dict(input=1, cached=0, output=2)
                                      for m in data["profiles"]}, project_nusd=99999)
        paused = self.start(data, False)
        assert paused["budget_paused"] and len(self.s.calls) == 1
        assert paused["usage"]["project"]["unknown_usage"] == 1
        assert not (self.store / "task-1-1").exists()

    def test_missing_rate_pauses_before_worktree(self):
        data = spec()
        data["budget"] = dict(model_nusd={"local/alpha": 100000})
        report = self.start(data, False)
        assert report["budget_paused"] == "contract" and not self.s.calls
        assert not (self.store / "task-0-1").exists()

    def test_failure_blocks_descendants_and_stops_independent_queue(self):
        self.s.fail = True
        data = spec()
        data["plan"]["max_parallel"] = 1
        data["plan"]["tasks"][2]["depends_on"] = []
        data["http"]["right"].pop("recall")
        report = self.start(data, False)
        assert [t["state"] for t in report["tasks"]] == ["failed", "blocked", "pending"]
        assert report["tasks"][0]["result"]["message"] == "rate limited"
        assert report["usage"]["project"]["cost_nusd"] is None
        assert not (self.store / "task-0-1/contract.txt").exists()
        self.invoke(["team", "resume", "check", *http], ok=False)
        assert len(self.s.calls) == 1

    def held(self, flags=()):
        self.s.block = True
        p = subprocess.Popen([cli, "team", "start", "check", *http, *flags], cwd=self.root, env=self.env,
                             stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(lambda: p.poll() is None and (p.kill(), p.wait()))
        p.stdin.write(json.dumps(spec()).encode())
        p.stdin.close()
        assert self.s.started.wait(5)
        return p

    def test_preflight_stops_before_transport_and_invalid_endpoint_is_reversible(self):
        env = self.env
        self.env = {}
        self.start(spec(), False)
        assert not self.store.exists()
        self.env = env
        plan = spec()
        plan["profiles"]["local/alpha"]["window_tokens"] = 115
        plan["plan"]["tasks"][0]["goal"] = "x" * 4096
        report = self.start(plan, False)
        assert report["usage"]["project"]["calls"] == 0
        assert report["entries"][0]["charge"] == "not_sent" and not self.s.calls
        assert "session_timing" not in report["tasks"][0]["result"]

    def test_cancel_during_transfer(self):
        p = self.held()
        self.invoke(["team", "cancel", "check", "contract"])
        assert p.wait(timeout=3) != 0
        report = self.invoke(["team", "status", "check"])
        assert report["tasks"][0]["state"] == "cancelled"
        assert len(self.s.calls) == 1 and not (self.store / "task-0-1/contract.txt").exists()

    def test_interrupted_inflight_never_replays_on_resume(self):
        p = self.held()
        p.kill()
        p.wait(timeout=3)
        self.invoke(["team", "resume", "check", *http], ok=False)
        assert len(self.s.calls) == 1
        view = self.invoke(["view", "team", "check"])
        assert view["state"] == "in_progress_or_interrupted"
        assert view["usage"]["project"]["input"] == 0


unittest.main(argv=sys.argv[:1])
