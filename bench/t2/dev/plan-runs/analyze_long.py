#!/usr/bin/env python3
"""The registered analysis of the second plan series (PREREGISTRATION-long.md).

  analyze_long.py RESULTS_DIR
"""
import itertools
import json
import statistics as st
import sys
from pathlib import Path

REPS = (51, 52, 53, 54, 55)
MEASURES = ("tokens_m", "usd", "wall_s")
PLAN_SHA = "d88f09476018a9ef4c0144e9f52cd7860d8cb7d4c7526667d5b5ade87d0e8662"


def cell(r):
    return r["arm"] + ("+plan" if r.get("plan") else "")


def perm_p(xs, ys):
    """Exact two-sided permutation test on the difference of means (all splits of the pooled values)."""
    pool, n = xs + ys, len(xs)
    obs = abs(st.mean(xs) - st.mean(ys))
    hits = total = 0
    for idx in itertools.combinations(range(len(pool)), n):
        a = [pool[i] for i in idx]
        b = [pool[i] for i in range(len(pool)) if i not in idx]
        total += 1
        hits += abs(st.mean(a) - st.mean(b)) >= obs - 1e-12
    return hits / total


def main():
    cells = {}
    seen = set()
    for f in sorted(Path(sys.argv[1]).glob("*.json")):
        r = json.loads(f.read_text())
        if r["rep"] not in REPS:
            continue
        ok = (r["repo"], r["set"], r["harness"], r["status"]) == ("networkx", "long", "real", "done") and r.get("long_tools") is True
        ok = ok and ((r["arm"] == "A" and not r.get("plan")) or (r["arm"] in ("A2", "BN") and (r.get("plan") or {}).get("sha256") == PLAN_SHA))
        if not ok or (cell(r), r["rep"]) in seen:
            sys.exit(f"{f.name}: not a counted run of this series (wrong cell, status, plan or a duplicate)")
        seen.add((cell(r), r["rep"]))
        plan = r.get("plan") or {}
        false_flags = sum(1 for v in (plan.get("starts") or {}).values() for x in ((v or {}).get("after_on_main") or {}).values() if not x)
        conf = r.get("integrate_conflicts") if r["arm"] == "A2" else r.get("merge_conflicts")
        cells.setdefault(cell(r), []).append({
            "rep": r["rep"], "status": r["status"], "tokens_m": (r["tokens_in"] + r["tokens_out"]) / 1e6,
            "usd": r["cost_usd_claude_only"], "wall_s": r["wall_s"], "tasks": r["tasks_on_main"],
            "integration": r.get("integration_passed", 0), "green": bool(r.get("suite_green_all")), "conflicts": conf,
            "needs_human": r.get("interventions"), "handbacks": sum(1 for m in r.get("merges") or [] if m.get("handback")),
            "waited_s": plan.get("waited_s"), "not_on_main_at_start": false_flags, "limit_kills": len(r.get("limit_kills") or []),
            "not_done": sorted(k.split("-")[0] for k, v in r["done"].items() if not v)})
    for c, v in cells.items():
        print(f"{c}: n={len(v)} status={sorted({x['status'] for x in v})}")
        for m in MEASURES:
            print(f"  {m}: {[round(x[m], 2) for x in v]} mean {st.mean(x[m] for x in v):.3f}")
        print(f"  tasks {sum(x['tasks'] for x in v)}  integration {sum(x['integration'] for x in v)}  green {sum(x['green'] for x in v)}/{len(v)}"
              f"  conflicts {[x['conflicts'] for x in v]}  needs_human {[x['needs_human'] for x in v]}  limit_kills {[x['limit_kills'] for x in v]}")
        print(f"  not done {[x['not_done'] for x in v]}")
        print(f"  handbacks {[x['handbacks'] for x in v]}  waited_s {[x['waited_s'] for x in v]}  not on main at start {[x['not_on_main_at_start'] for x in v]}")
    want = {(c, rep) for c in ("A", "A2+plan", "BN+plan") for rep in REPS}
    if seen != want:
        sys.exit(f"incomplete: missing {sorted(want - seen)}")
    for a, b in (("BN+plan", "A"), ("BN+plan", "A2+plan"), ("A2+plan", "A")):
        if a in cells and b in cells:
            print(f"{a} against {b}:")
            for m in MEASURES:
                xs, ys = [x[m] for x in cells[a]], [x[m] for x in cells[b]]
                print(f"  {m}: ratio of means {st.mean(xs) / st.mean(ys):.3f}  p {perm_p(xs, ys):.4f}")
            for m in ("tasks", "integration"):
                xs, ys = [x[m] for x in cells[a]], [x[m] for x in cells[b]]
                print(f"  {m}: {sum(xs)} against {sum(ys)}  p {perm_p(xs, ys):.4f}")


if __name__ == "__main__":
    main()
