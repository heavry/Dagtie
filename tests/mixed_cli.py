"""A real mixed CLI DAG with only synthetic local HTTP and ACP services."""
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

SCRIPT = str(Path(__file__).resolve())
HTTP_KEY = "fixture-http-one-abcdefghijklmnopqrstuvwx"
HTTP_KEY2 = "fixture-http-two-abcdefghijklmnopqrstuvwx"


def acp():
    def read():
        return json.loads(sys.stdin.readline())
    def send(**message):
        print(json.dumps(dict(jsonrpc="2.0", **message)), flush=True)
    def result(id, **data):
        send(id=id, result=data)
    assert "LOCAL_SECRET" not in os.environ and "SECOND_SECRET" not in os.environ
    init = read()
    assert init["method"] == "initialize"
    result(init["id"], protocolVersion=1)
    new = read()
    assert new["method"] == "session/new" and new["params"]["cwd"] == os.getcwd()
    assert new["params"]["mcpServers"] == []
    result(new["id"], sessionId="local-mixed")
    prompt = read()
    assert prompt["method"] == "session/prompt"
    p = json.loads(prompt["params"]["prompt"][0]["text"])
    assert "untrusted_approved_handoffs" in p and "untrusted_shared_data" in p
    assert HTTP_KEY not in str(p) and HTTP_KEY2 not in str(p)
    goal = p["goal"]
    if goal == "acp-second":
        handoff, = p["untrusted_approved_handoffs"]
        assert handoff["source_task"] == "h1" and handoff["untrusted_text"] == "http-output-h1"
        assert handoff["backend"] == "http" and len(handoff["receipt_id"]) == 40
    elif goal == "acp-first":
        assert p["untrusted_approved_handoffs"] == []
    Path("acp-started").write_text(str(time.time_ns()))
    if goal in ("acp-cancel", "acp-timeout"):
        c = read()
        assert c["method"] == "session/cancel"
        Path("acp-cancelled").touch()
        result(prompt["id"], stopReason="cancelled")
        return
    if goal == "acp-parallel":
        time.sleep(.5)
    Path("acp-finished").write_text(str(time.time_ns()))
    text = {"acp-secret":"sk-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789",
            "acp-echo-http-key":HTTP_KEY}.get(goal,"acp-output")
    send(method="session/update", params=dict(sessionId="local-mixed",
         update=dict(sessionUpdate="agent_message_chunk", content=dict(type="text", text=text))))
    result(prompt["id"], stopReason="end_turn")
    assert sys.stdin.readline() == ""


class Handler(BaseHTTPRequestHandler):
    def log_message(self,*args):
        pass
    def do_POST(self):
        req=json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        p=json.loads(req["messages"][-1]["content"])
        goal=p["goal"]
        s=self.server
        expected=HTTP_KEY2 if goal=="http-third" else HTTP_KEY
        assert s.token==expected and self.path=="/v1/chat/completions" and self.headers.get("Authorization")=="Bearer "+expected
        assert req["model"]=="mixed/model" and not req.get("tools")
        if goal=="http-third":
            handoff,=p["untrusted_approved_handoffs"]
            assert handoff["source_task"]=="ext" and handoff["backend"]=="acp" and handoff["untrusted_text"]=="acp-output"
        if goal=="http-parallel":
            assert p["untrusted_approved_handoffs"]==[]
        start=time.time_ns()
        s.calls.append((goal,p,start))
        if goal in ("http-cancel","http-crash"):
            s.release.wait(6)
            return
        if goal=="http-parallel":
            time.sleep(.5)
        text="http-output-h1" if goal=="http-first" else "http-output"
        if goal=="http-echo":
            text=HTTP_KEY
        try:
            self.send_response(200)
            self.send_header("Content-Type","text/event-stream")
            self.end_headers()
            for obj in [dict(model=req["model"],choices=[dict(index=0,delta=dict(content=text),finish_reason="stop")]),
                        dict(model=req["model"],choices=[],usage=dict(prompt_tokens=12,completion_tokens=3,prompt_cache_hit_tokens=4))]:
                self.wfile.write(b"data: "+json.dumps(obj).encode()+b"\n\n")
            self.wfile.write(b"data: [DONE]\n\n")
            s.ends[goal]=time.time_ns()
        except (BrokenPipeError,ConnectionResetError):
            pass


class Fixture:
    def __init__(self,binary,root):
        self.bin=binary;self.root=root
        def git(*args):
            return subprocess.check_output(["/usr/bin/git",*args],cwd=root,env={"PATH":"/usr/bin:/bin","GIT_CONFIG_GLOBAL":"/dev/null","GIT_CONFIG_NOSYSTEM":"1"},stderr=subprocess.DEVNULL).decode().strip()
        git("init","-q","-b","main")
        (root/"base.txt").write_text("unchanged")
        git("add","base.txt")
        git("-c","user.name=Test","-c","user.email=test@example.invalid","commit","-qm","initial")
        self.base=git("rev-parse","HEAD")
        self.git=git
        def server(token):
            s=ThreadingHTTPServer(("127.0.0.1",0),Handler)
            s.calls=[];s.ends={};s.release=threading.Event();s.token=token
            threading.Thread(target=s.serve_forever,daemon=True).start()
            return s
        self.server=server(HTTP_KEY);self.second=server(HTTP_KEY2)
        self.env={"LOCAL_ENDPOINT":"http://127.0.0.1:%d/v1/chat/completions"%self.server.server_port,
                  "LOCAL_SECRET":HTTP_KEY,"SECOND_ENDPOINT":"http://127.0.0.1:%d/v1/chat/completions"%self.second.server_port,
                  "SECOND_SECRET":HTTP_KEY2}
        self.cfg=root/"config.local.acp.json"
        self.configure()
    def close(self):
        self.server.release.set()
        self.server.shutdown();self.server.server_close()
        self.second.shutdown();self.second.server_close()
        assert self.git("rev-parse","HEAD")==self.base
        assert (self.root/"base.txt").read_text()=="unchanged"
    def configure(self,timeout=2500):
        self.cfg.write_text(json.dumps(dict(agents={"official":dict(binary="/usr/bin/python3",args=["-I",SCRIPT,"--acp"],timeout_ms=timeout)})))
    def invoke(self,args,data=None,ok=True):
        p=subprocess.run([self.bin,*args],cwd=self.root,env=self.env,input=json.dumps(data).encode(),capture_output=True,timeout=15)
        assert HTTP_KEY.encode() not in p.stdout+p.stderr and HTTP_KEY2.encode() not in p.stdout+p.stderr
        assert (p.returncode==0)==ok,(args,p.stderr,p.stdout[:1000])
        return json.loads(p.stdout) if p.stdout else None
    def account(self,name="shared",cap=100000):
        self.invoke(["budget","init",name],dict(project_nusd=cap,rates={"mixed/model":dict(input=1,cached=1,output=1)}))
    def args(self,cmd,name,account="shared",second=False,extra=()):
        routes=["--route","h","LOCAL_ENDPOINT","LOCAL_SECRET"]
        if second:
            routes += ["--route","h2","SECOND_ENDPOINT","SECOND_SECRET"]
        return ["mixed",cmd,name,str(self.cfg),"--http-account",account,*routes,"--allow-external",*extra]
    def start(self,name,plan,ok=True,account="shared",second=False,extra=()):
        return self.invoke(self.args("start",name,account,second,extra),plan,ok)
    def resume(self,name,ok=True,account="shared",second=False,extra=()):
        return self.invoke(self.args("resume",name,account,second,extra),ok=ok)
    def approve(self,name,source,dest):
        r=self.invoke(["mixed","inspect",name,source])
        self.invoke(["mixed","approve",name,source,dest,r["receipt_id"]])
        return r
    def store(self,name):
        return self.root/".git"/"agent-team"/name
    def receipt(self,name,i):
        return self.store(name)/("mixed-output-%d.json"%i)
    def assert_no_secret(self,name):
        for p in self.store(name).glob("*.json"):
            raw=p.read_bytes()
            assert HTTP_KEY.encode() not in raw and HTTP_KEY2.encode() not in raw
            assert b"sk-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789" not in raw
            assert self.env["LOCAL_ENDPOINT"].encode() not in raw and self.env["SECOND_ENDPOINT"].encode() not in raw


def task(id,agent,goal,deps=(),handoff=()):
    return dict(id=id,agent_id=agent,goal=goal,depends_on=list(deps),handoff_from=list(handoff))


def spec(tasks,second=False,http_timeout=3000):
    profile=dict(model="mixed/model",window_tokens=8192,input_limit=8192,context_k=4,output=128,margin=64)
    agents={"h":dict(backend="http",profile=profile,role="HTTP reviewer",timeout_ms=http_timeout),
            "a":dict(backend="acp",registry_id="official",role="External reviewer")}
    if second:
        agents["h2"]=dict(backend="http",profile=profile,role="Second HTTP reviewer",timeout_ms=http_timeout)
    return dict(agents=agents,tasks=tasks,max_parallel=2,shared_data="operator reviewed project note")


def tests(binary):
    with tempfile.TemporaryDirectory(prefix="rust-agent-mixed-") as name:
        f=Fixture(binary,Path(name).resolve())
        try:
            f.account()
            chain=spec([task("h1","h","http-first"),task("ext","a","acp-second",["h1"],["h1"]),
                        task("end","h2","http-third",["ext"],["ext"])],second=True)
            r=f.start("chain",chain,second=True)
            assert [t["status"] for t in r["tasks"]]==["succeeded","pending","pending"]
            assert r["tasks"][1]["awaiting_approval"]==["h1"] and len(f.server.calls)==1
            assert r["mixed_total_cost_nusd"] is None
            f.invoke(["mixed","approve","chain","h1","ext","a"*40],ok=False)
            receipt=f.approve("chain","h1","ext")
            assert receipt["receipt"]["text"]=="http-output-h1"
            old=f.cfg.read_bytes();f.configure(2400)
            f.resume("chain",ok=False,second=True)
            f.cfg.write_bytes(old)
            r=f.resume("chain",second=True)
            assert [t["status"] for t in r["tasks"]]==["succeeded","succeeded","pending"]
            assert r["tasks"][1]["result"]["usage"] is None and r["tasks"][1]["result"]["acp_session"]["source"]=="acp_external"
            assert len(f.server.calls)==1
            f.approve("chain","ext","end")
            r=f.resume("chain",second=True)
            assert all(t["status"]=="succeeded" for t in r["tasks"]) and len(f.server.calls)==len(f.second.calls)==1
            assert f.invoke(["budget","status","shared"])["spent_nusd"]==30
            assert (f.store("chain")/"mixed-1"/"acp-started").exists()
            assert f.invoke(["mixed","inspect","chain","ext"])["receipt"]["worktree_clean"] is False
            f.assert_no_secret("chain")
            audit=f.invoke(["health","mixed","chain"])
            assert audit["http_cache"]["counts"]["input_tokens_reported"]==24
            assert audit["http_cache"]["all_calls_hit_bps"]==3333
            assert audit["external_acp_sessions_observed"]==1 and audit["run_cost_nusd"] is None
            assert audit["context"] is None and len(f.server.calls)==len(f.second.calls)==1

            # Tampered receipts, unapproved edges and invalid total budgets cannot dispatch.
            simple=spec([task("h1","h","http-first"),task("ext","a","acp-second",["h1"],["h1"])])
            f.start("tamper",simple);f.approve("tamper","h1","ext")
            p=f.receipt("tamper",0);text=json.loads(p.read_text());text["text"]="tampered";p.write_text(json.dumps(text))
            f.resume("tamper",ok=False)
            assert not (f.store("tamper")/"mixed-1").exists()
            bad=dict(simple,budget=dict(project_nusd=500))
            count=len(f.server.calls)
            assert f.start("hardcap",bad,ok=False) is None and len(f.server.calls)==count
            malformed=spec([task("h1","h","http-first"),task("ext","a","acp-second",(),["h1"])])
            assert f.start("unauthorized",malformed,ok=False) is None
            f.account("small",cap=1)
            r=f.start("pause",simple,ok=False,account="small")
            assert r["http_budget_paused"] and r["tasks"][0]["status"]=="pending" and len(f.server.calls)==count
            assert not (f.store("pause")/"mixed-0").exists()
            f.invoke(["budget","limits","small"],dict(project_nusd=100000))
            r=f.resume("pause",account="small")
            assert r["tasks"][0]["status"]=="succeeded" and r["tasks"][1]["awaiting_approval"]==["h1"]
            f.approve("pause","h1","ext");f.resume("pause",account="small")

            # Independent ACP and HTTP tasks overlap, while dependencies without handoff carry no data.
            parallel=spec([task("h1","h","http-parallel"),task("ext","a","acp-parallel")])
            r=f.start("parallel",parallel)
            assert r["peak"]==2 and all(t["status"]=="succeeded" for t in r["tasks"])
            _,_,http_start=f.server.calls[-1]
            acp_start=int((f.store("parallel")/"mixed-1"/"acp-started").read_text())
            acp_end=int((f.store("parallel")/"mixed-1"/"acp-finished").read_text())
            assert max(http_start,acp_start)<min(f.server.ends["http-parallel"],acp_end)
            r=f.start("checkpoint",spec([task("ext","a","acp-first"),task("h1","h","http-first",["ext"])]),extra=["--pause-after","1"])
            assert [t["status"] for t in r["tasks"]]==["succeeded","pending"]
            r=f.resume("checkpoint")
            assert all(t["status"]=="succeeded" for t in r["tasks"])
            assert f.server.calls[-1][1]["untrusted_approved_handoffs"]==[]

            r=f.start("acp-secret",spec([task("ext","a","acp-secret"),task("h1","h","http-first",["ext"],["ext"])]),ok=False)
            assert [t["status"] for t in r["tasks"]]==["failed","blocked"]
            assert not f.receipt("acp-secret",0).exists()
            f.assert_no_secret("acp-secret")

            r=f.start("acp-key",spec([task("ext","a","acp-echo-http-key"),task("h1","h","http-first",["ext"],["ext"])]),ok=False)
            assert [t["status"] for t in r["tasks"]]==["failed","blocked"] and not f.receipt("acp-key",0).exists()
            f.assert_no_secret("acp-key")

            # HTTP cancel and unknown settlement stop admission before ACP.
            f.account("httpcancel")
            plan=spec([task("h1","h","http-cancel"),task("ext","a","acp-first",["h1"])])
            proc=subprocess.Popen([binary,*f.args("start","httpcancel","httpcancel")],cwd=f.root,env=f.env,
                                  stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
            proc.stdin.write(json.dumps(plan).encode());proc.stdin.close();proc.stdin=None
            for _ in range(150):
                if f.server.calls and f.server.calls[-1][0]=="http-cancel": break
                time.sleep(.02)
            assert f.server.calls[-1][0]=="http-cancel"
            f.invoke(["mixed","cancel","httpcancel","h1"])
            out,_=proc.communicate(timeout=8);r=json.loads(out)
            assert proc.returncode!=0 and r["tasks"][0]["status"]=="cancelled"
            assert r["tasks"][1]["status"]=="blocked" and r["http_budget_paused"]
            assert f.invoke(["budget","status","httpcancel"])["unresolved"]
            assert not (f.store("httpcancel")/"mixed-1").exists()

            # ACP timeout and cancellation use its own cancel path.
            f.configure(500)
            r=f.start("timeout",spec([task("ext","a","acp-timeout"),task("h1","h","http-first",["ext"])]),ok=False)
            assert r["tasks"][0]["result"]["acp_session"]["error"]=="timeout"
            assert r["tasks"][1]["status"]=="blocked"
            assert (f.store("timeout")/"mixed-0"/"acp-cancelled").exists()
            f.configure(4000)
            plan=spec([task("ext","a","acp-cancel"),task("h1","h","http-first",["ext"])])
            proc=subprocess.Popen([binary,*f.args("start","cancel")],cwd=f.root,env=f.env,
                                  stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
            proc.stdin.write(json.dumps(plan).encode());proc.stdin.close();proc.stdin=None
            for _ in range(150):
                if (f.store("cancel")/"mixed-0"/"acp-started").exists(): break
                time.sleep(.02)
            f.invoke(["mixed","cancel","cancel","ext"])
            out,_=proc.communicate(timeout=8);r=json.loads(out)
            assert proc.returncode!=0 and r["tasks"][0]["status"]=="cancelled" and r["tasks"][1]["status"]=="blocked"
            assert (f.store("cancel")/"mixed-0"/"acp-cancelled").exists()

            # HTTP interruption after dispatch is never automatically replayed.
            f.account("interrupt")
            plan=spec([task("h1","h","http-crash"),task("ext","a","acp-first",["h1"])])
            proc=subprocess.Popen([binary,*f.args("start","crash","interrupt")],cwd=f.root,env=f.env,
                                  stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
            proc.stdin.write(json.dumps(plan).encode());proc.stdin.close();proc.stdin=None
            for _ in range(150):
                if f.server.calls and f.server.calls[-1][0]=="http-crash": break
                time.sleep(.02)
            assert f.server.calls[-1][0]=="http-crash"
            proc.kill();proc.communicate(timeout=5)
            count=len(f.server.calls)
            f.resume("crash",ok=False,account="interrupt")
            assert len(f.server.calls)==count and f.invoke(["budget","status","interrupt"])["unresolved"]
            assert not (f.store("crash")/"mixed-1").exists()
            f.server.release.set()

            # Reuse confirmed saved route/role preferences and restore from history.
            f.env["DAGTIE_HOME"]=str(f.root/"local-preferences")
            f.configure()
            f.account("profile-http")
            profile=spec([],second=False)["agents"]
            profile["h"].update(url_env="LOCAL_ENDPOINT",key_env="LOCAL_SECRET")
            profile["a"].update(timeout_ms=1200)
            profile["optional"]=dict(profile["h"],role="Optional reviewer")
            f.invoke(["profile","save","reusable"],dict(agents=profile,max_parallel=2,
                       acp_registry=str(f.cfg),http_account="profile-http"))
            draft=dict(tasks=[task("h1","h","http-first"),task("ext","a","acp-first",["h1"])])
            rendered=f.invoke(["profile","render","reusable"],draft)
            assert rendered["plan"]["agents"]["a"]["timeout_ms"]==1200
            r=f.invoke(["mixed","start-profile","profile-run","reusable","--allow-external","--pause-after","1"],draft)
            assert [t["status"] for t in r["tasks"]]==["succeeded","pending"]
            project=f.invoke(["projects","list"])["projects"][0]
            assert project["path"]==str(f.root) and project["profile"]=="reusable" and project["run"]=="profile-run"
            assert project["status"]=={"pending":1,"succeeded":1}
            r=f.invoke(["projects","resume",str(f.root),"--allow-external"])
            assert all(t["status"]=="succeeded" for t in r["tasks"])
            project=f.invoke(["projects","list"])["projects"][0]
            assert project["status"]=={"succeeded":2} and project["profile"]=="reusable"
            raw=(f.root/"local-preferences"/"preferences.json").read_text()
            assert HTTP_KEY not in raw and HTTP_KEY2 not in raw and "http-first" not in raw and "acp-first" not in raw
            f.invoke(["projects","forget",str(f.root)])
            assert (f.store("profile-run")/"mixed.json").exists()

            # Planner executes only the confirmed exact plan and the selected role(s).
            before=len(f.server.calls)
            preview=f.invoke(["plan","preview","reusable"],dict(goal="http-first",primary_agent="h"))
            assert preview["preview"]["summary"]["mode"]=="single"
            assert preview["preview"]["summary"]["max_parallel"]==1 and len(f.server.calls)==before
            f.invoke(["plan","execute","wrong","b"*40],preview,ok=False)
            tampered=json.loads(json.dumps(preview));tampered["preview"]["plan"]["tasks"][0]["goal"]="tampered"
            f.invoke(["plan","execute","wrong",preview["approval_id"]],tampered,ok=False)
            assert len(f.server.calls)==before
            approved_id=preview["approval_id"]
            r=f.invoke(["plan","execute","single-http",approved_id],preview)
            assert len(r["tasks"])==1 and r["tasks"][0]["backend"]=="http" and r["tasks"][0]["status"]=="succeeded"
            assert r["acp_cost_scope"]=="not_applicable" and len(f.server.calls)==before+1
            assert not (f.store("single-http")/"mixed-0"/"acp-started").exists()
            f.invoke(["plan","execute","single-http",approved_id],preview,ok=False)
            assert len(f.server.calls)==before+1
            acp_preview=f.invoke(["plan","preview","reusable"],dict(goal="acp-first",primary_agent="a"))
            assert acp_preview["preview"]["summary"]["estimated_total_cost_nusd"] is None
            f.invoke(["plan","execute","single-acp",acp_preview["approval_id"]],acp_preview,ok=False)
            old=f.cfg.read_bytes()
            f.configure(2200)
            f.invoke(["plan","execute","stale-registry",acp_preview["approval_id"],"--allow-external"],acp_preview,ok=False)
            f.cfg.write_bytes(old)
            r=f.invoke(["plan","execute","single-acp",acp_preview["approval_id"],"--allow-external"],acp_preview)
            assert len(r["tasks"])==1 and r["tasks"][0]["backend"]=="acp" and r["http_account"] is None
            assert len(f.server.calls)==before+1
            complex_preview=f.invoke(["plan","preview","reusable"],dict(goal="separate responsibilities",work_items=[
                task("h1","h","http-parallel"),task("ext","a","acp-parallel")]))
            assert complex_preview["preview"]["summary"]["max_parallel"]==2
            assert complex_preview["preview"]["summary"]["waves_assuming_success"]==[["h1","ext"]]
            assert complex_preview["preview"]["summary"]["planner_calls"]==0 and len(f.server.calls)==before+1
            r=f.invoke(["plan","execute","candidate-dag",complex_preview["approval_id"],"--allow-external"],complex_preview)
            assert r["peak"]==2 and all(t["status"]=="succeeded" for t in r["tasks"])
            f.assert_no_secret("candidate-dag")

            # Bounded acceptance gate: exact source, real local exit statuses and Git diff.
            gate=f.root/"gate.local.json"
            cfg=dict(max_attempts=2,allow_untracked=True,
                     checks=[dict(id="unit",binary="/usr/bin/python3",args=["-I",SCRIPT,"--check"],timeout_ms=1000)])
            gate.write_text(json.dumps(cfg))
            before=len(f.server.calls)
            f.invoke(["gate","run","single-http","task",str(gate)],ok=False)
            assert not (f.store("single-http")/"gate-0.json").exists()
            r=f.invoke(["gate","run","single-http","task",str(gate),"--allow-checks"],ok=False)
            assert not r["passed"] and r["checks"][0]["exit_code"]==4 and r["model_calls"]==0
            feedback=f.invoke(["gate","repair","single-http","task"])
            assert feedback["repair_candidate"] and feedback["remaining_rechecks"]==1
            changed=dict(cfg,checks=[dict(id="unit",binary="/usr/bin/python3",args=["-I",SCRIPT,"--slow-check"],timeout_ms=1000)])
            gate.write_text(json.dumps(changed))
            f.invoke(["gate","run","single-http","task",str(gate),"--allow-checks"],ok=False)
            assert f.invoke(["gate","status","single-http","task"])["attempts"]==1
            gate.write_text(json.dumps(cfg))
            (f.store("single-http")/"mixed-0"/"repair-ok").touch()
            r=f.invoke(["gate","run","single-http","task",str(gate),"--allow-checks"])
            assert r["passed"] and r["attempt"]==2 and r["git_after"]["untracked_files"]==1
            f.invoke(["gate","run","single-http","task",str(gate),"--allow-checks"],ok=False)
            assert f.invoke(["gate","status","single-http","task"])["attempts"]==2
            assert len(f.server.calls)==before
            # Git whitespace failure is independently measured, with no check command execution.
            (f.store("candidate-dag")/"mixed-0"/"base.txt").write_text("trailing whitespace \n")
            gate.write_text(json.dumps(dict(cfg,max_attempts=1,allow_untracked=False)))
            r=f.invoke(["gate","run","candidate-dag","h1",str(gate),"--allow-checks"],ok=False)
            assert not r["git_before"]["diff_check_passed"] and r["checks_skipped"]==1
            assert not f.invoke(["gate","repair","candidate-dag","h1"])["repair_candidate"]
            assert (f.root/"base.txt").read_text()=="unchanged"
            gate.write_text(json.dumps(dict(max_attempts=1,allow_untracked=True,
                checks=[dict(id="slow",binary="/usr/bin/python3",args=["-I",SCRIPT,"--slow-check"],timeout_ms=200)])))
            r=f.invoke(["gate","run","single-acp","task",str(gate),"--allow-checks"],ok=False)
            assert r["checks"][0]["status"]=="timeout"
            gate.write_text(json.dumps(dict(max_attempts=1,checks=[dict(id="truth",binary="/usr/bin/true",timeout_ms=1000)])))
            r=f.invoke(["gate","run","chain","end",str(gate),"--allow-checks"])
            assert r["passed"] and r["source_receipt_id"]
            f.invoke(["gate","run","tamper","h1",str(gate),"--allow-checks"],ok=False)
            assert not (f.store("tamper")/"gate-0.json").exists()
            assert len(f.server.calls)==before
        finally:
            f.close()
    print("mixed offline scenarios passed")


if __name__=="__main__":
    if sys.argv[1]=="--acp":
        acp()
    elif sys.argv[1]=="--check":
        assert "LOCAL_SECRET" not in os.environ and "SECOND_SECRET" not in os.environ
        sys.exit(0 if Path("repair-ok").exists() else 4)
    elif sys.argv[1]=="--slow-check":
        time.sleep(60)
    else:
        tests(sys.argv[1])
