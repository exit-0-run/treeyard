#!/usr/bin/env python3
"""The widep series (PREREGISTRATION.md): 3 cells x 3 repetitions of demo.py, one run at a time, in the
registered random order. A run whose result file exists is not run again. Stops before a run when the cost
so far plus the dearest run so far would pass the cap.

    python3 series.py [--max-usd 200] [--dry]
"""
import json, os, random, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
D = os.environ.get("DEMO_DIR", os.path.expanduser("~/.cache/treeyard-live-agents"))
CELLS = {"git": ("git", ""), "git-plan": ("git", "refactors-first"), "treeyard-plan": ("treeyard", "refactors-first")}
REPS = (1, 2, 3)
SEED = 20261207
ENV = {"DEMO_SET": "widep", "DEMO_POOL": "12", "DEMO_LANDING": "queue", "DEMO_LAND_AND_GO": "1", "DEMO_MODEL": "sonnet"}


def result_path(cell, rep):
    arm, plan = CELLS[cell]
    return os.path.join(D, "results", "widep" + (f"-plan-{plan}" if plan else "") + f"-r{rep}-{arm}.json")


def main():
    cap = float(sys.argv[sys.argv.index("--max-usd") + 1]) if "--max-usd" in sys.argv else 200.0
    runs = [(c, r) for r in REPS for c in CELLS]
    random.Random(SEED).shuffle(runs)
    if "--dry" in sys.argv:
        print(runs)
        return
    spent, dearest = 0.0, 0.0
    for cell, rep in runs:
        path = result_path(cell, rep)
        if not os.path.exists(path):
            if spent + dearest > cap:
                print(f"stopped before {cell} r{rep}: {spent:.2f} USD spent, cap {cap}", flush=True)
                sys.exit(2)
            arm, plan = CELLS[cell]
            env = {**os.environ, **ENV, "DEMO_PLAN": plan, "DEMO_TAG": f"r{rep}"}
            log = open(os.path.join(D, f"widep-{cell}-r{rep}.log"), "w")
            rc = subprocess.run([sys.executable, os.path.join(HERE, "..", "demo.py"), arm], env=env, stdout=log, stderr=subprocess.STDOUT).returncode
            if rc != 0 or not os.path.exists(path):
                print(f"{cell} r{rep}: runner exit {rc}, no result; series stopped", flush=True)
                sys.exit(3)
        r = json.load(open(path))
        t = r["totals"]
        spent, dearest = spent + t["cost_usd"], max(dearest, t["cost_usd"])
        print(json.dumps({"cell": cell, "rep": rep, "cost_usd": t["cost_usd"], "tokens_all": t["tokens_all"],
                          "checks": r["final"]["hidden_checks_passed"], "pytest_exit": r["final"]["pytest_exit"],
                          "wall_s": r["agents_wall_s"], "spent": round(spent, 2)}), flush=True)


main()
