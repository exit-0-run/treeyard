#!/usr/bin/env python3
"""How well `treeyard plan` guesses the files of a task: the guessed source files of each task of a
bench/t2 task set against the files its reference patch edits.

  treeyard init --data D --from CLONE_AT_THE_PIN && treeyard serve --data D &
  python3 bench/plan_guess.py --tasks bench/t2/dev/tasks/click/heavy [--url URL] [--order symbols] [--treeyard BIN]

Prints one line per task and the totals: hit (guessed and edited), extra (guessed, not edited),
missed (edited, not guessed); files the patch adds are counted apart (a guess cannot name them
unless the task text does). Then the waves of the plan."""
import argparse
import json
import re
import subprocess
from pathlib import Path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--tasks", type=Path, required=True, help="a set directory: <k>-<id>/prompt.md and reference.patch")
    ap.add_argument("--url", default="http://127.0.0.1:7420")
    ap.add_argument("--order", default="files")
    ap.add_argument("--treeyard", default="treeyard")
    a = ap.parse_args()
    dirs = sorted((d for d in a.tasks.iterdir() if (d / "prompt.md").is_file()), key=lambda d: int(d.name.split("-")[0]))
    tasks, ref, new = [], {}, {}
    for d in dirs:
        tid = d.name.split("-", 1)[1]
        tasks.append({"id": tid, "text": (d / "prompt.md").read_text().strip()})
        patch = (d / "reference.patch").read_text()
        added = set(re.findall(r"^--- /dev/null\n\+\+\+ b/(\S+)", patch, re.M))
        edited = set(re.findall(r"^\+\+\+ b/(\S+)", patch, re.M))
        new[tid], ref[tid] = added, edited - added
    out = subprocess.run([a.treeyard, "call", "plan", json.dumps({"tasks": tasks, "order": a.order}), "--url", a.url],
                         capture_output=True, text=True, check=True).stdout
    plan = json.loads(out)
    tot = {"hit": 0, "extra": 0, "missed": 0, "new": 0}
    for t in plan["tasks"]:
        kinds = {f["path"]: f["kind"] for f in t["files"]}
        guess = {p for p, k in kinds.items() if k == "source"}
        # Tests and documentation never order tasks: compare source files only (by the planner's own rule).
        want = {p for p in ref[t["id"]] if kinds.get(p, kind_of(p)) == "source"}
        hit, extra, missed = guess & want, guess - want, want - guess
        added = {p for p in new[t["id"]] if kind_of(p) == "source"}
        for k, v in (("hit", hit), ("extra", extra), ("missed", missed), ("new", added - guess)):
            tot[k] += len(v)
        print(f"{t['id']}: hit {len(hit)} extra {sorted(extra)} missed {sorted(missed)} wave {t['wave']} after {t['after']}")
    print(f"source files: hit {tot['hit']}, extra {tot['extra']}, missed {tot['missed']}; new files not guessed {tot['new']}")
    print(f"waves ({a.order}): {plan['waves']}")


def kind_of(path):
    low = path.lower()
    name = low.rsplit("/", 1)[-1]
    stem = name.split(".")[0]
    if any(d in ("test", "tests", "__tests__", "spec", "testing") for d in low.split("/")[:-1]) or stem.startswith("test_") \
            or stem.endswith("_test") or ".test." in name or ".spec." in name or stem == "conftest":
        return "test"
    if name.rsplit(".", 1)[-1] in ("md", "rst", "txt", "adoc") or low.startswith(("docs/", "doc/")):
        return "doc"
    if name.rsplit(".", 1)[-1] in ("yml", "yaml", "json", "toml", "lock", "ini", "cfg", "xml", "csv", "svg", "snap", "sum") or "." not in name:
        return "other"
    return "source"


if __name__ == "__main__":
    main()
