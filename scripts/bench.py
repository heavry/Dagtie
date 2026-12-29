"""Offline four-way comparison with identical inputs and isolated Git repositories."""
import argparse
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ENV = dict(PATH="/usr/bin:/bin", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
           GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0")
MODEL = "fixture"
OUTPUTS = {"left": "LEFT\n", "right": "RIGHT\n"}


def workload(agents, pruning, encoding):
    prior = []
    for i in range(3):
        tag = f"r{i}"
        call = dict(id=tag, type="function", function=dict(name="read", arguments='{"path":"base"}'))
        prior.append(dict(messages=[
            dict(role="assistant", content="", tool_calls=[call]),
            dict(role="tool", tool_call_id=tag, content=" item" * 700),
        ]))
    people = [dict(id=f"a{i}", role="writer", model=MODEL) for i in range(agents)]
    tasks = [dict(id=k, agent_id=people[i % agents]["id"], goal=f"Write {k} in uppercase")
             for i, k in enumerate(OUTPUTS)]
    fixtures = {k: dict(file=k, text=v, prior=dict(groups=prior), delay_ms=35)
                for k, v in OUTPUTS.items()}
    profile = dict(model=MODEL, tokenizer=encoding, window_tokens=3300, output=256, margin=64)
    return dict(plan=dict(v=1, max_parallel=agents, agents=people, tasks=tasks),
                profiles={MODEL: profile}, mock=fixtures, disable_pruning=not pruning)


def measure(binary, root, spec):
    with tempfile.TemporaryFile() as src, tempfile.TemporaryFile() as dest:
        src.write(json.dumps(spec).encode())
        src.seek(0)
        start = time.perf_counter_ns()
        with subprocess.Popen([binary, "team", "start", "bench"], env=ENV, cwd=root,
                              stdin=src, stdout=dest) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
            if proc.returncode:
                raise RuntimeError("team start failed")
        elapsed = (time.perf_counter_ns() - start) // 1000
        dest.seek(0)
        report = json.load(dest)
    peak = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    return report, elapsed, peak


def trial(binary, agents, pruning, encoding):
    spec = workload(agents, pruning, encoding)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)

        def cmd(*args):
            return subprocess.check_output(args, env=ENV, cwd=root, timeout=30)

        cmd("/usr/bin/git", "init", "-q", "-b", "main")
        (root / "base").write_text(" item" * 700)
        cmd("/usr/bin/git", "add", "base")
        cmd("/usr/bin/git", "-c", "user.name=Benchmark", "-c", "user.email=bench@example.invalid",
            "commit", "-qm", "initial")
        report, elapsed, peak = measure(binary, root, spec)
        integrated = json.loads(cmd(binary, "team", "integrate", "bench", *OUTPUTS))
        review = root / ".git/agent-team/bench/review"
        if not report["complete"] or not integrated["verified"] or report["peak"] != agents:
            raise RuntimeError("unexpected schedule or integration")
        for name, value in OUTPUTS.items():
            if (review / name).read_text() != value or (root / name).exists():
                raise RuntimeError("unexpected output or changed root")
            receipt = json.loads(cmd(binary, "team", "recall", "bench", name))
            if receipt["history"]["groups"][2]["messages"][1]["content"] != " item" * 700:
                raise RuntimeError("original observation lost")
        contexts = [task["result"]["context"] for task in report["tasks"]]
        before = sum(c["before"] for c in contexts)
        after = sum(c["after"]["used"] for c in contexts)
        if (after < before) != pruning or any(c["counter"] != encoding for c in contexts):
            raise RuntimeError("unexpected input measurement")
        return dict(input_before=before, input_after=after, elapsed_us=elapsed,
                    prepare_us=sum(c["prepare_us"] for c in contexts),
                    work_us=report["usage"]["project"]["work_us"], peak_bytes=peak)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoding", choices=["estimate", "cl100k_base", "o200k_base"], default="estimate")
    parser.add_argument("--repeat", type=int, default=3)
    args = parser.parse_args()
    if not 1 <= args.repeat <= 20:
        parser.error("repeat must be 1..20")
    build = ["cargo", "build", "--release", "--offline", "--locked", "--bin", "dagtie"]
    if args.encoding != "estimate":
        build += ["--features", "tokenizers"]
    subprocess.run(build, cwd=ROOT, check=True)
    metadata = subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1",
                                        "--offline", "--locked"], cwd=ROOT)
    binary = Path(json.loads(metadata)["target_directory"]) / "release/dagtie"
    cases = [(n, prune) for n in (1, 2) for prune in (False, True)]
    samples = {k: [] for k in cases}
    for i in range(args.repeat):
        shift = i % len(cases)
        for case in cases[shift:] + cases[:shift]:
            samples[case].append(trial(binary, *case, args.encoding))
    before = {r["input_before"] for group in samples.values() for r in group}
    if len(before) != 1:
        raise RuntimeError("incomparable inputs")
    result = []
    for (agents, pruning), rows in samples.items():
        median = {k: statistics.median(r[k] for r in rows) for k in rows[0]}
        result.append(dict(agents=agents, pruning=pruning, verified=len(rows), median=median))
    print(json.dumps(dict(source="local mock", platform=platform.system(), arch=platform.machine(),
                          encoding=args.encoding, provider_usage=None, cache_hits=None,
                          billed_cost=None, results=result), indent=2))


if __name__ == "__main__":
    main()
