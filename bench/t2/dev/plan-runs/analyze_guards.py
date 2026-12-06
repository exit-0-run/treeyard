#!/usr/bin/env python3
"""Per cell of the guards screen: delivery, l8/l9, cost, wall time, test runs at integration.
  analyze_guards.py RESULTS_DIR"""
import json
import sys
from collections import defaultdict
from pathlib import Path


def main():
    cells = defaultdict(list)
    for f in sorted(Path(sys.argv[1]).glob("*-real*.json")):
        d = json.loads(f.read_text())
        if d.get("rep") == 60:
            continue
        cells[d["arm"] + ("+guards" if (d.get("guards") or {}).get("on") else "")].append(d)
    for cell, runs in sorted(cells.items()):
        tasks = [r["tasks_on_main"] for r in runs]
        usd = [round(r["cost_usd_claude_only"], 2) for r in runs]
        refs = sum(bool(v) for r in runs for k, v in r["done"].items() if k.startswith(("l8", "l9")))
        entry = [r.get("entry") or {} for r in runs]
        print(f"{cell}: n={len(runs)} status={sorted({r['status'] for r in runs})} reps={[r['rep'] for r in runs]}")
        print(f"  tasks {tasks} sum {sum(tasks)}  l8+l9 delivered {refs}/{2 * len(runs)}  integration {[r['integration_passed'] for r in runs]}"
              f"  green {sum(bool(r['suite_green_all']) for r in runs)}/{len(runs)}")
        print(f"  usd {usd} mean {sum(usd) / len(usd):.2f}  usd per delivered task {sum(usd) / max(sum(tasks), 1):.2f}"
              f"  wall_s {[round(r['wall_s']) for r in runs]}")
        print(f"  not done {[sorted(k.split('-')[0] for k, v in r['done'].items() if not v) for r in runs]}")
        print(f"  test runs {[e.get('test_runs') for e in entry]} failed {[e.get('test_runs_failed') for e in entry]}"
              f"  land tests failed {[r.get('land_tests_failed') for r in runs]}  needs_human {[r.get('interventions') for r in runs]}"
              f"  limit kills {[r.get('limit_kills') for r in runs]}")


if __name__ == "__main__":
    main()
