#!/usr/bin/env python3
"""The plan series (PREREGISTRATION.md): 5 cells x 3 repetitions of set heavy on click, 10 Claude Code agents,
cell order shuffled per repetition (seed 2). Starts no run when the Claude cost so far plus the dearest
run so far (5 USD before any run) would pass --max-usd: a forecast, not a bound (the set allows 8 USD per agent).
A run file with status done in --results is not run again; any other status there ends the series. The binary
and the plan must have the preregistered sha256.

  series.py --scratch S --results D [--max-usd 40] [--pilot] [--yes-real]
"""
import argparse
import json
import random
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
T2 = HERE.parent.parent / "t2.py"
PLAN = HERE.parent / "plans" / "heavy-refactors-first.json"
CELLS = [("A", False), ("A2", False), ("BN", False), ("A2", True), ("BN", True)]
BINARY_SHA = "d8a538f6b0aae56337d6936787af47687e2a688ba8926509b170a8d57187d9ca"
PLAN_SHA = "d7bf475cd0ebb6892412fc13b0e8a220d2e7038aabd6f37518d39c093a3759ca"
REPS = (41, 42, 43)
SEED = 2


def order():
    rng = random.Random(SEED)
    out = []
    for rep in REPS:
        cells = CELLS[:]
        rng.shuffle(cells)
        out += [(arm, plan, rep) for arm, plan in cells]
    return out


def name(arm, plan, rep):
    return f"{arm}-click-heavy-r{rep}-real" + (f"-plan-{PLAN.stem}" if plan else "")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--scratch", required=True)
    ap.add_argument("--results", required=True, type=Path)
    ap.add_argument("--max-usd", type=float, default=40.0)
    ap.add_argument("--pilot", action="store_true", help="only the pilot: BN with the plan, repetition 40 (not counted)")
    ap.add_argument("--yes-real", action="store_true")
    a = ap.parse_args()
    runs = [("BN", True, 40)] if a.pilot else order()
    if not a.yes_real:
        for r in runs:
            print(name(*r))
        return
    import hashlib
    for path, want in ((T2.parent.parent.parent / "target" / "debug" / "treeyard", BINARY_SHA), (PLAN, PLAN_SHA)):
        if hashlib.sha256(path.read_bytes()).hexdigest() != want:
            sys.exit(f"{path}: sha256 differs from the preregistered one")
    for arm, plan, rep in runs:
        f = a.results / f"{name(arm, plan, rep)}.json"
        if f.is_file():
            if json.loads(f.read_text()).get("status") != "done":
                sys.exit(f"{f.name}: status is not done; fix the cause and move the file away before a rerun")
            continue
        costs = [json.loads(x.read_text()).get("cost_usd_claude_only") or 0 for x in a.results.glob("*-real*.json")]
        if sum(costs) + max(costs + [5.0]) > a.max_usd:
            print(f"budget: {sum(costs):.2f} USD spent, the next run could pass {a.max_usd}: stopped", flush=True)
            sys.exit(2)
        cmd = [sys.executable, str(T2), "run", "--scratch", a.scratch, "--arm", arm, "--repo", "click", "--set", "heavy",
               "--rep", str(rep), "--harness", "real", "--yes-real", "--mix", "claude", "--results", str(a.results)]
        if plan:
            cmd += ["--plan", str(PLAN)]
        p = subprocess.run(cmd, capture_output=True, text=True)
        print((p.stdout.strip().splitlines() or [p.stderr[-300:]])[-1], flush=True)
        if p.returncode != 0:
            print(f"{name(arm, plan, rep)}: exit {p.returncode}: stopped", flush=True)
            sys.exit(3)


if __name__ == "__main__":
    main()
