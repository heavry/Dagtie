"""Local persistence only: no network or model provider."""
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

BIN = sys.argv[1]
with tempfile.TemporaryDirectory(prefix="dagtie-prefs-") as d:
    root = Path(d).resolve()
    prefs = root / "private-prefs"
    env = {"DAGTIE_HOME":str(prefs), "TEST_API_KEY":"sk-SYNTHETIC1234567890123456789"}
    def invoke(args, data=None, ok=True, cwd=root, text=False):
        p=subprocess.run([BIN,*args],cwd=cwd,env=env,input=json.dumps(data).encode(),capture_output=True,timeout=8)
        assert (p.returncode==0)==ok,(args,p.stderr,p.stdout[:500])
        assert env["TEST_API_KEY"].encode() not in p.stdout+p.stderr
        return p.stdout.decode() if text else json.loads(p.stdout) if p.stdout else None

    assert "offline by default" in invoke(["--help"],text=True)
    assert not prefs.exists()
    assert invoke(["language","show"])["language"]=="en" and not prefs.exists()
    invoke(["language","set","zh-CN"])
    assert invoke(["language","show"])["language"]=="zh"
    assert "查看/设置语言" in invoke([],text=True)
    assert invoke(["profile","presets"])["roles"][0]==dict(id="frontend",label="前端",backend=None)
    invoke(["language","set","en"])
    assert "offline by default" in invoke([],text=True)
    assert invoke(["profile","presets"])["roles"][0]["label"]=="Frontend"

    model=dict(model="custom/model",window_tokens=8192,input_limit=4096,context_k=2,output=256,margin=64)
    profile=dict(max_parallel=2,http_account="http-only",acp_registry=str(root/"official.json"),
            agents={"arbitrary_role":dict(backend="http",role="Front end or any user chosen role",profile=model,
                           timeout_ms=18000,url_env="TEST_API_URL",key_env="TEST_API_KEY"),
                    "other_role":dict(backend="acp",role="Any freeform role",registry_id="official",timeout_ms=25000)})
    invoke(["profile","save","personal"],profile)
    assert invoke(["profile","show","personal"])["config"]=={
        **profile,"agents":{**profile["agents"],"arbitrary_role":{
            **profile["agents"]["arbitrary_role"],"profile":{**model,"thresholds":dict(prune=70,summarize=85,target=55)}}}}
    assert invoke(["profile","list"])["profiles"][0]["kind"]=="mixed"
    assert (prefs.stat().st_mode&0o777)==0o700
    state=prefs/"preferences.json"
    assert (state.stat().st_mode&0o777)==0o600
    bad=json.loads(json.dumps(profile));bad["agents"]["arbitrary_role"]["key_env"]="https://not-an-env-ref"
    invoke(["profile","save","personal"],bad,ok=False)
    bad=json.loads(json.dumps(profile));bad["agents"]["arbitrary_role"]["api_key"]=env["TEST_API_KEY"]
    invoke(["profile","save","personal"],bad,ok=False)
    bad=json.loads(json.dumps(profile));bad["agents"]["arbitrary_role"]["role"]=env["TEST_API_KEY"]
    invoke(["profile","save","personal"],bad,ok=False)
    profile["agents"]["arbitrary_role"]["role"]="Reassigned freely"
    invoke(["profile","save","personal"],profile)
    assert invoke(["profile","show","personal"])["config"]["agents"]["arbitrary_role"]["role"]=="Reassigned freely"
    draft=dict(tasks=[dict(id="first",agent_id="arbitrary_role",goal="draft-private-goal"),dict(id="second",agent_id="other_role",goal="review-private-goal",depends_on=["first"],handoff_from=["first"])])
    rendered=invoke(["profile","render","personal"],draft)
    assert rendered["plan"]["tasks"][1]["handoff_from"]==["first"]
    assert rendered["plan"]["agents"]["other_role"]["timeout_ms"]==25000
    assert rendered["http_routes"]==[dict(agent="arbitrary_role",url_env="TEST_API_URL",key_env="TEST_API_KEY")]
    one=invoke(["profile","render","personal"],dict(tasks=[dict(id="only",agent_id="arbitrary_role",goal="single task")]))
    assert one["kind"]=="http" and list(one["plan"]["agents"])==["arbitrary_role"]
    assert "draft-private-goal" not in state.read_text()
    assert env["TEST_API_KEY"] not in state.read_text()
    invalid=dict(tasks=[dict(id="first",agent_id="arbitrary_role",goal="x"),dict(id="second",agent_id="other_role",goal="x",handoff_from=["first"])])
    invoke(["profile","render","personal"],invalid,ok=False)
    project=root/"project";project.mkdir()
    unvisited=root/"unvisited";unvisited.mkdir()
    (project/"keep.txt").write_text("do not delete")
    subprocess.run(["/usr/bin/git","init","-q"],cwd=project,env={"PATH":"/usr/bin:/bin","GIT_CONFIG_GLOBAL":"/dev/null"},check=True)
    subprocess.run(["/usr/bin/git","add","keep.txt"],cwd=project,check=True)
    subprocess.run(["/usr/bin/git","-c","user.name=Test","-c","user.email=test@example.invalid","commit","-qm","initial"],cwd=project,check=True)
    # Deterministic candidate planner has no model calls; only explicit items suggest parallel tasks.
    single=invoke(["plan","preview","personal"],dict(goal="simple plan",primary_agent="arbitrary_role"),cwd=project)
    assert single["preview"]["summary"]["mode"]=="single" and single["preview"]["summary"]["max_parallel"]==1
    assert single["preview"]["summary"]["planner_calls"]==0
    assert list(single["preview"]["plan"]["agents"])==["arbitrary_role"]
    parallel=invoke(["plan","preview","personal"],dict(goal="complex",work_items=[
        dict(id="one",agent_id="arbitrary_role",goal="backend"),
        dict(id="two",agent_id="other_role",goal="review")]),cwd=project)
    assert parallel["preview"]["summary"]["waves_assuming_success"]==[["one","two"]]
    assert parallel["preview"]["summary"]["estimated_total_cost_nusd"] is None
    assert parallel["preview"]["registry_id"] is None
    assert "simple plan" not in state.read_text()
    # Explicit execution records only this project's metadata, not goal content.
    assert "[mock] private-single-goal" in invoke(["run","private-single-goal"],cwd=project,text=True)
    rows=invoke(["projects","list"])["projects"]
    assert len(rows)==1 and rows[0]["path"]==str(project) and rows[0]["status"]=={"succeeded":1}
    assert rows[0]["kind"]=="single"
    assert "private-single-goal" not in state.read_text() and str(unvisited) not in state.read_text()
    invoke(["projects","remember",str(project)])
    assert invoke(["projects","list"])["projects"][0]["kind"]=="single"
    invoke(["projects","forget",str(project)])
    assert invoke(["projects","list"])["projects"]==[] and (project/"keep.txt").exists()
    invoke(["profile","remove","personal"])
    assert invoke(["profile","list"])["profiles"]==[]
    os.chmod(state,0o644)
    invoke(["language","show"],ok=False)
    os.chmod(state,0o600)
print("preferences offline scenarios passed")
