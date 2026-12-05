#!/usr/bin/env python3
"""The second plan series (PREREGISTRATION-long.md): set long on networkx, 9 Claude Code agents, cells A,
A2+plan and BN+plan, 5 runs each (repetitions 51 to 55), the 15 runs in one random order (seed 20261205), every
run with --long-tools. The pilot's run file must be there with status done. Starts no
run when the Claude cost so far plus the dearest run so far (6 USD before any run) would pass --max-usd: a
forecast, not a bound (the set allows 1.5 USD per agent); every run file below --results counts, also in
subdirectories (earlier attempts are kept there). A run file with status done in --results is not run again;
any other status there ends the series. The binary and the plan must have the registered sha256.

  series_long.py --scratch S --results D [--max-usd 60] [--pilot] [--yes-real]
"""
import argparse
import hashlib
import json
import random
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
T2 = HERE.parent.parent / "t2.py"
PLAN = HERE.parent / "plans" / "long-refactors-first.json"
CELLS = [("A", False), ("A2", True), ("BN", True)]
REPS = (51, 52, 53, 54, 55)
BINARY_SHA = "32d0bd4bb3af04506d36d1aee43f7bdd57a0b64d26cc500f00fc476c1cceeac1"
PLAN_SHA = "d88f09476018a9ef4c0144e9f52cd7860d8cb7d4c7526667d5b5ade87d0e8662"


def order():
    out = [(arm, plan, rep) for rep in REPS for arm, plan in CELLS]
    random.Random(20261205).shuffle(out)
    return out


def name(arm, plan, rep):
    return f"{arm}-networkx-long-r{rep}-real" + (f"-plan-{PLAN.stem}" if plan else "")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--scratch", required=True)
    ap.add_argument("--results", required=True, type=Path)
    ap.add_argument("--max-usd", type=float, default=60.0)
    ap.add_argument("--pilot", action="store_true", help="only the pilot: BN with the plan, repetition 50 (not counted)")
    ap.add_argument("--yes-real", action="store_true")
    a = ap.parse_args()
    runs = [("BN", True, 50)] if a.pilot else order()
    if not a.yes_real:
        for r in runs:
            print(name(*r))
        return
    for path, want in ((T2.parent.parent.parent / "target" / "debug" / "treeyard", BINARY_SHA), (PLAN, PLAN_SHA)):
        if hashlib.sha256(path.read_bytes()).hexdigest() != want:
            sys.exit(f"{path}: sha256 differs from the registered one")
    pilot = a.results / f"{name('BN', True, 50)}.json"
    if not a.pilot and not (pilot.is_file() and json.loads(pilot.read_text()).get("status") == "done"):
        sys.exit("the pilot's run file is missing or not done")
    for arm, plan, rep in runs:
        f = a.results / f"{name(arm, plan, rep)}.json"
        if f.is_file():
            if json.loads(f.read_text()).get("status") != "done":
                sys.exit(f"{f.name}: status is not done; fix the cause and move the file away before a rerun")
            continue
        costs = [json.loads(x.read_text()).get("cost_usd_claude_only") or 0 for x in a.results.rglob("*-real*.json")]
        if sum(costs) + max(costs + [6.0]) > a.max_usd:
            print(f"budget: {sum(costs):.2f} USD spent, the next run could pass {a.max_usd}: stopped", flush=True)
            sys.exit(2)
        cmd = [sys.executable, str(T2), "run", "--scratch", a.scratch, "--arm", arm, "--repo", "networkx", "--set", "long",
               "--rep", str(rep), "--harness", "real", "--yes-real", "--long-tools", "--results", str(a.results)]
        if plan:
            cmd += ["--plan", str(PLAN)]
        p = subprocess.run(cmd, capture_output=True, text=True)
        print((p.stdout.strip().splitlines() or [p.stderr[-300:]])[-1], flush=True)
        if p.returncode != 0:
            print(f"{name(arm, plan, rep)}: exit {p.returncode}: stopped", flush=True)
            sys.exit(3)


if __name__ == "__main__":
    main()
