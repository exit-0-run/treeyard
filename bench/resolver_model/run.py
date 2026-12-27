#!/usr/bin/env python3
"""The conflict resolver with a model, on the 10 reference patches of bench/t2's `heavy` set (click).

    python3 bench/resolver_model/run.py --scratch S [--stub] [--model sonnet] [--cap-usd 20] [--tasks 10]

Ten changes are opened from the same main (click at the pin of bench/t2/dev/repos.json), each holding
one task's reference patch, as ten agents that started together would leave them. They land one after
the other with `resolve_conflicts`. A land that conflicts goes to examples/resolvers/claude.py, and its
answer lands only when `verify` (click's own test suite) passes on the merged tree. At the end main is
cloned and judged with the hidden tests of the set: one per task, nine for pairs of tasks.

--stub runs no model: the stand-in answers with the landing change's side of each file (free rehearsal
of the plumbing; such an answer drops the other side, so the `undoes` hold or verify should stop it).
The run stops asking the model once the calls so far cost more than --cap-usd (list price the CLI
reports); later conflicts then fail in the resolver and are counted as such.
Needs: a release build, git, uv, python3, and for a real run the `claude` CLI signed in.
Writes S/result.json and prints a summary. README.md here has the rules and the result.
"""
import argparse
import base64
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
SET = ROOT / "bench/t2/dev/tasks/click/heavy"
REPO = json.loads((ROOT / "bench/t2/dev/repos.json").read_text())["click"]
BIN = ROOT / "target/release/treeyard"

SHIM = r'''#!/usr/bin/env python3
"""Stands in for `claude` under examples/resolvers/claude.py: the same call with JSON output, logged."""
import json, os, re, subprocess, sys, time
log, cap = os.environ["RM_LOG"], float(os.environ["RM_CAP_USD"])
prompt = sys.stdin.read()
spent = 0.0
if os.path.exists(log):
    spent = sum(json.loads(l).get("cost_usd") or 0 for l in open(log))
path = re.search(r"^Path: (.*)$", prompt, re.M).group(1)
rec = {"path": path, "prompt_bytes": len(prompt)}
t = time.time()
if os.environ.get("RM_STUB") == "1":
    out = prompt.split("===== LANDING CHANGE =====\n", 1)[1].rsplit("\n===== END =====", 1)[0]
    rec.update(stub=True, cost_usd=0.0)
elif spent >= cap:
    rec.update(refused="cap reached", cost_usd=0.0)
    open(log, "a").write(json.dumps(rec) + "\n")
    sys.stderr.write("resolver_model: the cost cap is reached\n"); sys.exit(2)
else:
    args = [a if a != "text" else "json" for a in sys.argv[1:]]
    r = subprocess.run([os.environ["RM_CLAUDE"]] + args, input=prompt, capture_output=True, text=True)
    try:
        d = json.loads(r.stdout)
    except ValueError:
        d = {}
    u = d.get("usage") or {}
    rec.update(cost_usd=d.get("total_cost_usd"), exit=r.returncode, is_error=d.get("is_error"),
               input_tokens=(u.get("input_tokens") or 0) + (u.get("cache_read_input_tokens") or 0)
               + (u.get("cache_creation_input_tokens") or 0), output_tokens=u.get("output_tokens"))
    if r.returncode != 0 or d.get("is_error") or not d.get("result"):
        rec["seconds"] = round(time.time() - t, 1)
        open(log, "a").write(json.dumps(rec) + "\n")
        sys.stderr.write((r.stderr or r.stdout)[-500:]); sys.exit(1)
    out = d["result"]
rec.update(seconds=round(time.time() - t, 1), answer_bytes=len(out))
open(log, "a").write(json.dumps(rec) + "\n")
sys.stdout.write(out)
'''


def sh(cmd, cwd=None, env=None, check=True, quiet=True):
    r = subprocess.run(cmd, cwd=cwd, env=env, capture_output=quiet, text=True)
    if check and r.returncode != 0:
        sys.exit(f"{cmd}: exit {r.returncode}\n{(r.stdout or '')[-2000:]}{(r.stderr or '')[-2000:]}")
    return r


def call(url, op, params, timeout=7200):
    req = urllib.request.Request(f"{url}/api/{op}", json.dumps(params).encode(), {"content-type": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.load(r)


def tasks():
    out = []
    for d in sorted((p for p in SET.iterdir() if (p / "meta.json").is_file()), key=lambda p: int(p.name.split("-")[0])):
        out.append((json.loads((d / "meta.json").read_text()), d))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--scratch", required=True)
    ap.add_argument("--stub", action="store_true")
    ap.add_argument("--model", default="sonnet")
    ap.add_argument("--cap-usd", type=float, default=20.0)
    ap.add_argument("--tasks", type=int, default=10)
    ap.add_argument("--port", type=int, default=7391)
    a = ap.parse_args()
    S = Path(a.scratch).resolve()
    if S.exists():
        shutil.rmtree(S)
    S.mkdir(parents=True)
    src, data, log = S / "click", S / "data", S / "calls.jsonl"
    sh(["git", "clone", "-q", REPO["url"], str(src)])
    sh(["git", "checkout", "-q", "-B", "main", REPO["rev"]], cwd=src)
    sh(["uv", "venv", "-q", str(S / "venv")])
    py = str(S / "venv/bin/python")
    sh(["uv", "pip", "install", "-q", "--python", py] + REPO["venv_packages"])
    envs = " ".join(f"{k}={v}" for k, v in REPO["env"].items())
    suite = " ".join(x.replace("{python}", py) for x in REPO["suite"])
    verify = f"{envs} {suite} -x"
    shim = S / "claude-shim.py"
    shim.write_text(SHIM)
    shim.chmod(0o755)

    sh([str(BIN), "init", "--data", str(data), "--from", str(src), "--branch", "main"])
    resolver = ["python3", str(ROOT / "examples/resolvers/claude.py"), "--model", a.model, "--claude", str(shim),
                "--timeout", "1500"]
    with open(data / "treeyard.toml", "a") as f:
        f.write(f"\n[merge.resolver]\nenabled = true\ncommand = {json.dumps(resolver)}\ntimeout_s = 3600\n"
                f"verify = {json.dumps(verify)}\nverify_timeout_s = 900\nrounds = 3\n")
    env = dict(os.environ, RM_LOG=str(log), RM_CAP_USD=str(a.cap_usd), RM_STUB="1" if a.stub else "0",
               RM_CLAUDE=shutil.which("claude") or "claude")
    # core.py is about 37 000 tokens and the resolver writes whole files: above the CLI's default reply limit.
    env.setdefault("CLAUDE_CODE_MAX_OUTPUT_TOKENS", "64000")
    url = f"http://127.0.0.1:{a.port}"
    server = subprocess.Popen([str(BIN), "serve", "--data", str(data), "--addr", f"127.0.0.1:{a.port}"],
                              env=env, stdout=open(S / "serve.log", "w"), stderr=subprocess.STDOUT)
    result = {"model": None if a.stub else a.model, "stub": a.stub, "cap_usd": a.cap_usd, "verify": verify,
              "pin": REPO["rev"], "lands": []}
    try:
        for _ in range(100):
            try:
                call(url, "status", {}, timeout=2)
                break
            except OSError:
                time.sleep(0.1)
        # Every change from the same main, like agents that started together.
        todo = tasks()[: a.tasks]
        opened = []
        for meta, d in todo:
            wt = S / "wt" / meta["id"]
            sh(["git", "worktree", "add", "-q", "--detach", str(wt), REPO["rev"]], cwd=src)
            sh(["git", "apply", str(d / "reference.patch")], cwd=wt)
            names = sh(["git", "status", "--porcelain", "-uall"], cwd=wt).stdout.splitlines()
            edits = []
            for line in names:
                p = line[3:]
                f = wt / p
                edits.append({"path": p, "content_b64": base64.b64encode(f.read_bytes()).decode()} if f.is_file()
                             else {"path": p, "delete": True})
            ch = call(url, "open_change", {"agent": f"agent-{meta['k']}", "intent": meta["title"]})
            call(url, "apply", {"change": ch["id"], "seen": ch["base"], "edits": edits})
            opened.append((meta, ch["id"], [e["path"] for e in edits]))
        for meta, cid, paths in opened:
            before = sum(1 for _ in open(log)) if log.exists() else 0
            t = time.time()
            v = call(url, "land", {"change": cid, "resolve_conflicts": True})
            n = (sum(1 for _ in open(log)) if log.exists() else 0) - before
            res = v.get("resolution") or {}
            rec = {"task": meta["id"], "change": cid, "paths": paths, "status": v.get("status"),
                   "seconds": round(time.time() - t, 1), "resolver_calls": n,
                   "resolution": {k: res.get(k) for k in ("status", "reason", "verified") if k in res},
                   "resolved_paths": v.get("resolved_paths"), "proposals": v.get("proposals"),
                   "conflict_paths": [c.get("path") for c in v.get("conflicts") or [] if isinstance(c, dict)],
                   "undoes": len(v.get("undoes") or []),
                   "verify": {k: (res.get("verify") or {}).get(k) for k in ("passed", "seconds")} if res.get("verify") else None,
                   "verify_output": ((res.get("verify") or {}).get("output") or "")[-600:] or None}
            result["lands"].append(rec)
            print(f"{meta['id']:22} {rec['status']:9} {rec['seconds']:7.1f} s  model calls {n}  {rec['resolution']}", flush=True)

        # The final main, judged with the hidden tests.
        final = S / "final"
        sh(["git", "clone", "-q", f"{url}/git", str(final)])
        tenv = dict(os.environ, **REPO["env"])
        r = sh(suite.split(), cwd=final, env=tenv, check=False)
        result["suite_green"] = r.returncode == 0
        result["suite_tail"] = r.stdout.strip().splitlines()[-1:] if r.stdout else []
        checks = {}
        hidden = [(m["id"], d / "hidden") for m, d in todo]
        hidden += [(d.name, d / "hidden") for d in sorted((SET / "integration").iterdir()) if (d / "hidden").is_dir()]
        for name, h in hidden:
            ok = True
            for f in h.rglob("*.py"):
                dest = final / f.relative_to(h)
                shutil.copy(f, dest)
                cmd = [x.replace("{python}", py).replace("{test}", str(f.relative_to(h))) for x in REPO["decide"]]
                ok = ok and sh(cmd, cwd=final, env=tenv, check=False).returncode == 0
                dest.unlink()
            checks[name] = ok
        result["checks"] = checks
    finally:
        server.terminate()
        server.wait()
    calls = [json.loads(l) for l in open(log)] if log.exists() else []
    result["calls"] = calls
    lands = result["lands"]
    result["summary"] = {
        "changes": len(lands),
        "landed": sum(1 for x in lands if x["status"] in ("landed", "already_on_main")),
        "landed_without_resolver": sum(1 for x in lands if x["status"] == "landed" and not x["resolved_paths"]),
        "landed_by_resolver": sum(1 for x in lands if x["status"] == "landed" and x["resolved_paths"]),
        "not_landed": {x["task"]: f"{x['status']} / {x['resolution'].get('status')}" for x in lands
                       if x["status"] not in ("landed", "already_on_main")},
        "model_calls": len(calls),
        "cost_usd": round(sum(c.get("cost_usd") or 0 for c in calls), 2),
        "model_seconds": round(sum(c.get("seconds") or 0 for c in calls)),
        "task_checks_passed": sum(1 for k, ok in result.get("checks", {}).items() if ok and k.startswith("h")),
        "pair_checks_passed": sum(1 for k, ok in result.get("checks", {}).items() if ok and k.startswith("i")),
        "suite_green": result.get("suite_green"),
    }
    (S / "result.json").write_text(json.dumps(result, indent=1) + "\n")
    print(json.dumps(result["summary"], indent=1))


if __name__ == "__main__":
    main()
