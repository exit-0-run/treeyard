#!/usr/bin/env python3
"""The gate of the task planner: three Claude Code agents on git-bonsai, the same three tasks,
once on git worktrees with a merge at the end (arm `git`) and once on TreeYard with the saved plan
(arm `treeyard`). Rules and reading: README.md here. Standard library only.

  PLAN_GATE_REPO=URL python3 bench/plan_gate/gate.py setup --scratch S   # clone at the pin, warm cargo target
  python3 bench/plan_gate/gate.py checks --scratch S            # every check must fail on the pin
  python3 bench/plan_gate/gate.py run    --scratch S --set s01 --arm git|treeyard [--treeyard BIN]
  python3 bench/plan_gate/gate.py series --scratch S [--budget USD] [--sets s01,s02]
  python3 bench/plan_gate/gate.py report
"""
import argparse
import hashlib
import json
import os
import random
import re
import shutil
import socket
import statistics
import subprocess
import time
from pathlib import Path

import sets

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RESULTS = HERE / "results"
BLOCK = (ROOT / "bench/t2/block-bn.md").read_text().strip()
MODEL = "sonnet"
AGENT_TIMEOUT_S = 1500
SEED = 20261226
TOOLS = "Bash,Edit,Write,Read,Glob,Grep,MultiEdit"

PREAMBLE = f"""You are one of three coding agents that work at the same time on this Rust repository (git-bonsai), \
each on its own task. Do only your task: the code change and at least one test for it. Run `{sets.TEST}`; your task \
is finished only when it passes. Do not edit the golden files under tests/ unless your task changes what they hold. \
Never push."""
GIT_BLOCK = """You work in this directory: your own git worktree on branch `{branch}`. When your task is finished, \
commit it on this branch (`git add -A && git commit -m ...`). Do not merge, rebase or switch branches."""
TY_TASK = """Your task is `{tid}` of the saved plan: call `start` with `task: "{tid}"` (no intent needed). When the \
reply has `status: wait`, call `start` again with the same task."""
RESOLVE = """A person merges the branches of three agents into main, in this directory. `git merge agent-{k}` stopped \
with conflicts in: {files}. The task of agent-{k} was: {task}

Resolve the conflicts so that the work already on main and the work of agent-{k} both hold, run `{test}`, and finish \
the merge with `git commit --no-edit`. Do not start another merge."""
FIX = """main of this repository holds the merged work of three agents and `{test}` fails. Their tasks were:
{tasks}

Make the tests pass without removing any of that work, then commit (`git add -A && git commit -m ...`)."""
GIT_ID = {"GIT_AUTHOR_NAME": "gate", "GIT_AUTHOR_EMAIL": "gate@example.com", "GIT_COMMITTER_NAME": "gate",
          "GIT_COMMITTER_EMAIL": "gate@example.com"}


def sh(cmd, cwd=None, env=None, check=True, timeout=None):
    p = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout)
    if check and p.returncode != 0:
        raise RuntimeError(f"{cmd!r} failed ({p.returncode}): {p.stderr[-2000:]}")
    return p


def env_with(**kw):
    e = dict(os.environ)
    e.update(GIT_ID)
    e.update({k: str(v) for k, v in kw.items()})
    return e


def setup(scratch):
    """scratch/base: the pin on branch main without CLAUDE.md (both arms then read the same instructions:
    the prompt); scratch/warm: a cargo target built at the pin, copied per agent."""
    base, warm = scratch / "base", scratch / "warm"
    if not (base / ".git").is_dir():
        if not sets.REPO:
            raise SystemExit("setup: set PLAN_GATE_REPO to a clone URL or path of git-bonsai")
        sh(["git", "clone", "-q", sets.REPO, str(base)])
        sh(["git", "checkout", "-q", "-B", "main", sets.PIN], cwd=base)
        sh(["git", "rm", "-q", "CLAUDE.md"], cwd=base)
        fixed = {"GIT_AUTHOR_DATE": "2026-12-26T00:00:00Z", "GIT_COMMITTER_DATE": "2026-12-26T00:00:00Z"}
        sh(["git", "commit", "-q", "-m", "gate: no CLAUDE.md"], cwd=base, env=env_with(**fixed))
    if not (warm / "debug" / "git-bonsai").is_file():
        e = env_with(CARGO_TARGET_DIR=warm)
        sh(["cargo", "test", "--all-features", "--no-run"], cwd=base, env=e)
        sh(["cargo", "build", "--all-features"], cwd=base, env=e)
    return base, warm


def cargo_test(tree, target, log):
    p = sh(sets.TEST.split(), cwd=tree, env=env_with(CARGO_TARGET_DIR=target), check=False, timeout=1800)
    log.write_text(p.stdout[-20000:] + p.stderr[-20000:])
    return p.returncode == 0


def run_checks(tree, target, tasks, work):
    """Builds the binary of `tree` and runs each task's check; {key: bool}."""
    p = sh(["cargo", "build", "--all-features"], cwd=tree, env=env_with(CARGO_TARGET_DIR=target), check=False, timeout=1800)
    out = {}
    for t in tasks:
        w = work / f"check-{t['key']}"
        shutil.rmtree(w, ignore_errors=True)
        w.mkdir(parents=True)
        if p.returncode != 0:
            out[t["key"]] = False
            continue
        e = env_with(BIN=target / "debug" / "git-bonsai", FIX=tree / "tests" / "fixtures", SRC=tree, W=w)
        for k in ("GITHUB_TOKEN", "GH_TOKEN"):
            e.pop(k, None)
        try:
            c = subprocess.run(["bash", "-c", sets.CHECK_HEAD + t["check"]], cwd=w, env=e, capture_output=True, timeout=120)
            out[t["key"]] = c.returncode == 0
        except subprocess.TimeoutExpired:
            out[t["key"]] = False
    return out


class Agent:
    """One headless Claude Code session."""

    def __init__(self, name, prompt, cwd, target, log, mcp=None):
        self.name, self.log, self.t0 = name, log, time.time()
        cfg = log.with_suffix(".mcp.json")
        cfg.write_text(json.dumps({"mcpServers": mcp or {}}))
        tools = TOOLS + (",mcp__treeyard" if mcp else "")
        cmd = ["claude", "-p", prompt, "--model", MODEL, "--output-format", "stream-json", "--verbose", "--max-turns", "150",
               "--allowedTools", tools, "--strict-mcp-config", "--mcp-config", str(cfg)]
        e = env_with(CARGO_TARGET_DIR=target, MCP_TOOL_TIMEOUT=1200000, MCP_TIMEOUT=60000)
        self.out = open(log, "w")
        self.p = subprocess.Popen(cmd, cwd=cwd, env=e, stdout=self.out, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
        self.timed_out = False

    def wait(self, deadline):
        try:
            self.p.wait(timeout=max(1, deadline - time.time()))
        except subprocess.TimeoutExpired:
            self.timed_out = True
            self.p.kill()
            self.p.wait()
        self.seconds = round(time.time() - self.t0, 1)
        self.out.close()
        return self.record()

    def record(self):
        res = {}
        text = self.log.read_text(errors="replace")
        for line in text.splitlines():
            if line.startswith("{") and '"type":"result"' in line:
                try:
                    res = json.loads(line)
                except ValueError:
                    pass
        u = res.get("usage") or {}
        tokens = sum(u.get(k) or 0 for k in ("input_tokens", "output_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"))
        # `seconds`: the session's own duration (the runner waits for the agents one after another).
        own = round(res["duration_ms"] / 1000, 1) if res.get("duration_ms") else self.seconds
        return {"name": self.name, "seconds": own, "timed_out": self.timed_out, "exit": self.p.returncode,
                "cost_usd": res.get("total_cost_usd") or 0.0, "tokens": tokens, "turns": res.get("num_turns"),
                "is_error": bool(res.get("is_error", not res)),
                "land_conflicts": text.count('\\"status\\":\\"conflict\\"'), "start_waits": text.count('\\"status\\":\\"wait\\"'),
                "land_rounds": max([int(x) for x in re.findall(r'land_test\\":\{[^}]*?\\"rounds\\":(\d+)', text)] or [0]),
                "retest_skipped": '\\"retest_skipped\\"' in text}


def solo(name, prompt, cwd, target, log):
    return Agent(name, prompt, cwd, target, log).wait(time.time() + AGENT_TIMEOUT_S)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def arm_git(R, repo, tasks, r):
    agents = []
    for k, t in enumerate(tasks, 1):
        wt = R / f"wt-{k}"
        sh(["git", "worktree", "add", "-q", "-b", f"agent-{k}", str(wt), "main"], cwd=repo)
        prompt = "\n\n".join([GIT_BLOCK.format(branch=f"agent-{k}"), PREAMBLE, t["text"]])
        agents.append(Agent(f"agent-{k}", prompt, wt, R / f"target-{k}", R / f"agent-{k}.jsonl"))
    deadline = time.time() + AGENT_TIMEOUT_S
    r["agents"] = [a.wait(deadline) for a in agents]
    r["agents_seconds"] = round(time.time() - r["t0"], 1)
    for k, t in enumerate(tasks, 1):
        wt = R / f"wt-{k}"
        if sh(["git", "status", "--porcelain"], cwd=wt).stdout.strip():
            sh(["git", "add", "-A"], cwd=wt)
            sh(["git", "commit", "-q", "-m", f"agent-{k}: left uncommitted"], cwd=wt, env=env_with())
            r["notes"].append(f"agent-{k} left uncommitted work; the runner committed it")
        if not sh(["git", "rev-list", "main..agent-" + str(k)], cwd=repo).stdout.strip():
            r["interventions"] += 1
            r["lost"].append(t["key"])
            r["notes"].append(f"agent-{k} delivered no commit")
            continue
        m = sh(["git", "merge", "--no-ff", "--no-edit", f"agent-{k}"], cwd=repo, env=env_with(), check=False)
        if m.returncode == 0:
            continue
        files = sh(["git", "diff", "--name-only", "--diff-filter=U"], cwd=repo).stdout.split()
        r["conflicts"] += 1
        r["interventions"] += 1
        r["conflict_files"].append({"agent": k, "files": files})
        prompt = RESOLVE.format(k=k, files=", ".join(files), task=t["text"], test=sets.TEST)
        r["extra"].append(solo(f"resolve-{k}", prompt, repo, R / "target-main", R / f"resolve-{k}.jsonl"))
        merging = sh(["git", "rev-parse", "-q", "--verify", "MERGE_HEAD"], cwd=repo, check=False).returncode == 0
        marked = sh(["git", "grep", "-l", "-E", "^(<<<<<<<|>>>>>>>) "], cwd=repo, check=False).stdout.strip()
        if merging and not marked and not sh(["git", "diff", "--name-only", "--diff-filter=U"], cwd=repo).stdout.strip():
            sh(["git", "commit", "-q", "--no-edit", "-a"], cwd=repo, env=env_with(), check=False)
            merging = sh(["git", "rev-parse", "-q", "--verify", "MERGE_HEAD"], cwd=repo, check=False).returncode == 0
        if merging or marked:
            sh(["git", "merge", "--abort"], cwd=repo, check=False)
            sh(["git", "reset", "-q", "--hard"], cwd=repo, check=False)
            r["lost"].append(t["key"])
            r["notes"].append(f"merge of agent-{k} was not resolved; aborted")
    r["green"] = cargo_test(repo, R / "target-main", R / "final-test.log")
    if not r["green"]:
        r["interventions"] += 1
        prompt = FIX.format(test=sets.TEST, tasks="\n".join(f"- {t['text']}" for t in tasks))
        r["extra"].append(solo("fix-main", prompt, repo, R / "target-main", R / "fix-main.jsonl"))
        if sh(["git", "status", "--porcelain"], cwd=repo).stdout.strip():
            sh(["git", "add", "-A"], cwd=repo)
            sh(["git", "commit", "-q", "-m", "fix main"], cwd=repo, env=env_with(), check=False)
        r["green"] = cargo_test(repo, R / "target-main", R / "final-test-2.log")
    return repo


def arm_treeyard(R, repo, tasks, r, ty, planned=True, keep=False, optimistic=False):
    """`planned` False = arm `native` (not in the rules): the same server and tools, no plan; every agent starts
    at once with an intent."""
    data, port = R / "data", free_port()
    url = f"http://127.0.0.1:{port}"
    sh([ty, "init", "--data", str(data), "--from", str(repo)])
    with open(data / "treeyard.toml", "a") as f:
        if optimistic:  # stage 1a: no test per land; the server tests main after the lands and reverts what breaks it
            f.write(f'\n[landing]\nmode = "optimistic"\ntest = "{sets.TEST}"\nwarm = true\ntimeout_s = 900\n')
        else:
            f.write(f'\n[coordination]\nland_test = "{sets.TEST}"\nland_test_timeout_s = 900\n')
        if keep:  # stage 1a: a passed land test stands when main moved only in other files
            f.write("land_retest_disjoint = false\n")
    sh(["cp", "-a", str(R / "target-main"), str(R / "target-srv")])
    server = subprocess.Popen([ty, "serve", "--data", str(data), "--addr", f"127.0.0.1:{port}"],
                              stdout=open(R / "serve.log", "w"), stderr=subprocess.STDOUT, env=env_with(CARGO_TARGET_DIR=R / "target-srv"))
    try:
        for _ in range(100):
            if sh([ty, "call", "status", "--url", url], check=False).returncode == 0:
                break
            time.sleep(0.1)
        r["t0"] = time.time()  # the plan is part of the workflow; init and serve are one-time setup
        if planned:
            (R / "tasks.md").write_text("".join(f"- {t['id']}: {t['text']}\n" for t in tasks))
            plan = json.loads(sh([ty, "plan", str(R / "tasks.md"), "--save", "--json", "--url", url]).stdout)
            (R / "plan.json").write_text(json.dumps(plan, indent=1))
            r["plan"] = {"after": plan["after_json"]["after"], "waves": plan["waves"],
                         "files": {t["id"]: [f["path"] for f in t["files"] if f["kind"] == "source"] for t in plan["tasks"]}}
        agents = []
        for k, t in enumerate(tasks, 1):
            cwd = R / f"agent-{k}"
            (R / f"tmp-{k}").mkdir()
            cwd.mkdir()
            mcp = {"treeyard": {"command": str(ty), "args": ["mcp", "--url", url, "--agent", f"agent-{k}", "--tools", "native"],
                                "env": {"TMPDIR": str(R / f"tmp-{k}"), "CARGO_TARGET_DIR": str(R / f"target-{k}"),
                                        "TREEYARD_START_WAIT_S": "900", **GIT_ID}}}
            parts = [BLOCK, TY_TASK.format(tid=t["id"]), PREAMBLE, t["text"]] if planned else [BLOCK, PREAMBLE, t["text"]]
            prompt = "\n\n".join(parts)
            agents.append(Agent(f"agent-{k}", prompt, cwd, R / f"target-{k}", R / f"agent-{k}.jsonl", mcp))
        deadline = time.time() + AGENT_TIMEOUT_S
        r["agents"] = [a.wait(deadline) for a in agents]
        r["agents_seconds"] = round(time.time() - r["t0"], 1)
        r["conflicts"] = sum(a["land_conflicts"] for a in r["agents"])
        if planned:
            status = json.loads(sh([ty, "call", "plan_status", "{}", "--url", url]).stdout)
            states = [st["state"] for st in status["tasks"]]
        else:
            landed = json.loads(sh([ty, "call", "changes", '{"state": "landed"}', "--url", url]).stdout)["changes"]
            who = {c["agent"] for c in landed}
            states = ["landed" if f"agent-{k}" in who else "not landed" for k in range(1, len(tasks) + 1)]
        r["task_states"] = {t["id"]: s for t, s in zip(tasks, states)}
        for t, s in zip(tasks, states):
            if s != "landed":
                r["interventions"] += 1
                r["lost"].append(t["key"])
                r["notes"].append(f"{t['id']} is {s}, not landed")
        if optimistic:
            # Main is known green when the server's own test has passed every landed change: the clock stops
            # there (`t_end`); the runner's test of the clone below only checks it.
            verdicts, until = {}, time.time() + 900
            while time.time() < until:
                landed = json.loads(sh([ty, "call", "changes", '{"state": "landed"}', "--url", url]).stdout)["changes"]
                verdicts = {c["id"]: json.loads(sh([ty, "call", "land_status", json.dumps({"change": c["id"]}), "--url", url]).stdout).get("verdict")
                            for c in landed}
                if all(v not in ("pending", "not_tested", None) for v in verdicts.values()):
                    break
                time.sleep(0.5)
            r["t_end"] = time.time()
            r["server_verdicts"] = sorted(verdicts.values())
            if any(v != "passed" for v in verdicts.values()):
                r["interventions"] += 1
                r["notes"].append(f"server verdicts: {sorted(verdicts.values())}")
        final = R / "final"
        sh(["git", "clone", "-q", f"{url}/git", str(final)])
        r["green"] = cargo_test(final, R / "target-main", R / "final-test.log")
        if not r["green"]:
            r["interventions"] += 1
        return final
    finally:
        server.terminate()
        server.wait()


def run(scratch, name, arm, ty, results):
    base, warm = setup(scratch)
    R = scratch / "runs" / f"{name}-{arm}"
    shutil.rmtree(R, ignore_errors=True)
    R.mkdir(parents=True)
    repo = R / "repo"
    sh(["git", "clone", "-q", str(base), str(repo)])
    tasks = sets.tasks_of(name)
    for k in ["main"] + [str(i) for i in range(1, len(tasks) + 1)]:
        sh(["cp", "-a", str(warm), str(R / f"target-{k}")])
    r = {"set": name, "arm": arm, "model": MODEL, "pin": sets.PIN, "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
         "tasks": [t["key"] for t in tasks], "interventions": 0, "conflicts": 0, "conflict_files": [], "lost": [], "notes": [],
         "extra": [], "treeyard_sha256": hashlib.sha256(Path(ty).read_bytes()).hexdigest()[:16], "t0": time.time()}
    if arm == "git":
        tree = arm_git(R, repo, tasks, r)
    else:
        tree = arm_treeyard(R, repo, tasks, r, ty, planned=arm.startswith("treeyard"), keep=arm.endswith("-keep"),
                            optimistic=arm.endswith("-opt"))
    r["land_test_rounds"] = [a.get("land_rounds") for a in r["agents"]]
    r["seconds"] = round(r.pop("t_end", time.time()) - r.pop("t0"), 1)
    r["delivered"] = run_checks(tree, R / "target-main", tasks, R)
    sessions = r["agents"] + r["extra"]
    r["cost_usd"] = round(sum(a["cost_usd"] for a in sessions), 4)
    r["tokens"] = sum(a["tokens"] for a in sessions)
    r["timeouts"] = sum(a["timed_out"] for a in sessions)
    r["interventions"] += sum(a["timed_out"] for a in r["agents"])
    r["complete"] = bool(r["green"]) and all(r["delivered"].values())
    results.mkdir(parents=True, exist_ok=True)
    (results / f"{name}-{arm}.json").write_text(json.dumps(r, indent=1) + "\n")
    logs = results / "logs" / f"{name}-{arm}"
    shutil.rmtree(logs, ignore_errors=True)
    logs.mkdir(parents=True)
    # The agents' transcripts (R/*.jsonl) stay in the scratch directory: their first lines list the
    # account's plugins and ids.
    for f in list(R.glob("final-test*.log")) + list(R.glob("plan.json")):
        shutil.copy(f, logs / f.name)
    for d in R.glob("target-*"):
        shutil.rmtree(d, ignore_errors=True)
    print(f"{name} {arm}: {r['seconds']} s, interventions {r['interventions']}, conflicts {r['conflicts']}, "
          f"delivered {sum(r['delivered'].values())}/{len(tasks)}, green {r['green']}, {r['cost_usd']} USD", flush=True)
    return r


def load(results):
    out = {}
    for f in sorted(results.glob("s*-*.json")):
        r = json.loads(f.read_text())
        out[(r["set"], r["arm"])] = r
    return out


def report(results):
    got = load(results)
    rows = [s for s in sets.COUNTED if (s, "git") in got and (s, "treeyard") in got]
    print("| Set | git s | TreeYard s | git interv. | TY interv. | git delivered | TY delivered | git USD | TY USD | after |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    for s in rows:
        g, t = got[(s, "git")], got[(s, "treeyard")]
        d = lambda r: f"{sum(r['delivered'].values())}/{len(r['delivered'])}" + ("" if r["green"] else " red")
        after = "; ".join(f"{k} after {','.join(v)}" for k, v in t.get("plan", {}).get("after", {}).items()) or "none"
        print(f"| {s} | {g['seconds']:.0f} | {t['seconds']:.0f} | {g['interventions']} | {t['interventions']} | {d(g)} | {d(t)} "
              f"| {g['cost_usd']:.2f} | {t['cost_usd']:.2f} | {after} |")
    if not rows:
        return
    mg = statistics.median(got[(s, "git")]["seconds"] for s in rows)
    mt = statistics.median(got[(s, "treeyard")]["seconds"] for s in rows)
    ig = sum(got[(s, "git")]["interventions"] for s in rows)
    it = sum(got[(s, "treeyard")]["interventions"] for s in rows)
    dg = sum(sum(got[(s, "git")]["delivered"].values()) for s in rows)
    dt = sum(sum(got[(s, "treeyard")]["delivered"].values()) for s in rows)
    cg = sum(got[(s, "git")]["cost_usd"] for s in rows)
    ct = sum(got[(s, "treeyard")]["cost_usd"] for s in rows)
    faster = sum(got[(s, "treeyard")]["seconds"] < got[(s, "git")]["seconds"] for s in rows)
    print(f"\nsets {len(rows)}; median seconds git {mg:.0f}, treeyard {mt:.0f} (ratio {mt / mg:.2f}); treeyard faster in {faster} sets")
    print(f"interventions git {ig}, treeyard {it}; delivered git {dg}, treeyard {dt} of {3 * len(rows)}; USD git {cg:.2f}, treeyard {ct:.2f}")
    ok = len(rows) >= 10 and mt <= 0.75 * mg and it < ig
    print(f"gate (>= 10 sets, median time at most 75% of git, fewer interventions): {'PASSED' if ok else 'NOT PASSED'}")
    # Not in the rules: what the verdict on time would be if a conflicted merge took a person H seconds
    # instead of the resolve session's time.
    def git_at(s, h):
        g = got[(s, "git")]
        return g["seconds"] - sum(x["seconds"] for x in g["extra"] if x["name"].startswith("resolve")) + h * g["conflicts"]
    took = [x["seconds"] for s in rows for x in got[(s, "git")]["extra"] if x["name"].startswith("resolve")]
    if took:
        print(f"\nresolve sessions: {len(took)}, mean {statistics.mean(took):.0f} s. If a conflicted merge took a person H seconds:")
        for h in (30, 60, 120, 300):
            m = statistics.median(git_at(s, h) for s in rows)
            print(f"  H = {h}: git median {m:.0f} s, ratio {mt / m:.2f}")
    extra = [s for s in rows if (s, "native") in got]
    if extra:
        n = [got[(s, "native")] for s in extra]
        print(f"\narm native (TreeYard without a plan, not in the rules), {len(extra)} sets: median {statistics.median(r['seconds'] for r in n):.0f} s, "
              f"interventions {sum(r['interventions'] for r in n)}, delivered {sum(sum(r['delivered'].values()) for r in n)}, "
              f"USD {sum(r['cost_usd'] for r in n):.2f}, land conflicts in transcripts {sum(r['conflicts'] for r in n)} "
              f"(treeyard with the plan: {sum(got[(s, 'treeyard')]['conflicts'] for s in extra)})")
        print("per set seconds: " + ", ".join(f"{s} {got[(s, 'native')]['seconds']:.0f}" for s in extra))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["setup", "checks", "run", "series", "report"])
    ap.add_argument("--scratch", type=Path)
    ap.add_argument("--set", default="pilot")
    ap.add_argument("--arm", choices=["git", "treeyard", "native", "treeyard-keep", "native-keep", "native-opt"])
    ap.add_argument("--sets", help="series: only these sets, comma-separated")
    ap.add_argument("--treeyard", type=Path, default=ROOT / "target/release/treeyard")
    ap.add_argument("--results", type=Path, default=RESULTS)
    ap.add_argument("--budget", type=float, default=40.0, help="series: stop before a run when the runs so far cost this much (USD)")
    a = ap.parse_args()
    if a.cmd == "report":
        return report(a.results)
    scratch = a.scratch.resolve()
    if a.cmd == "setup":
        print(*setup(scratch))
    elif a.cmd == "checks":
        base, warm = setup(scratch)
        all_tasks = [{"key": k, **v} for k, v in sets.T.items()]
        got = run_checks(base, warm, all_tasks, scratch / "checks")
        passing = [k for k, v in got.items() if v]
        print(f"{len(got)} checks on the pin: {len(got) - len(passing)} fail, as they must; passing: {passing}")
        raise SystemExit(1 if passing else 0)
    elif a.cmd == "run":
        run(scratch, a.set, a.arm, a.treeyard.resolve(), a.results)
    else:
        rng = random.Random(SEED)
        order = []
        for s in sets.COUNTED:
            arms = ["git", "treeyard"]
            rng.shuffle(arms)
            order += [(s, arm) for arm in arms]
        only = a.sets.split(",") if a.sets else None
        for s, arm in order:
            if only and s not in only:
                continue
            if (a.results / f"{s}-{arm}.json").is_file():
                continue
            got = load(a.results)
            pairs = [x for x in sets.COUNTED if (x, "git") in got and (x, "treeyard") in got]
            if len(pairs) == 5 and not only:
                mg = statistics.median(got[(x, "git")]["seconds"] for x in pairs)
                mt = statistics.median(got[(x, "treeyard")]["seconds"] for x in pairs)
                if mt > mg:
                    print(f"early stop: after 5 sets the median is {mt:.0f} s on treeyard and {mg:.0f} s on git", flush=True)
                    break
            spent = sum(r["cost_usd"] for r in got.values())
            if spent >= a.budget:
                print(f"budget: {spent:.2f} USD spent, stopping before {s} {arm}", flush=True)
                break
            try:
                run(scratch, s, arm, a.treeyard.resolve(), a.results)
            except Exception as e:  # a broken run must not end the series; it is rerun or reported
                print(f"{s} {arm}: runner error: {e}", flush=True)


if __name__ == "__main__":
    main()
