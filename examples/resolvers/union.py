#!/usr/bin/env python3
"""A rule resolver for TreeYard's [merge.resolver]: keeps the lines of both sides.

It reads one protocol v1 request on stdin and answers on stdout (docs/coordination.md, "Conflict
resolver"). Every file is merged with `git merge-file --union`; the answer is marked
`origin: "rule"`, so it lands without verification. Use it for files where both sides only add
lines (logs, registries, changelogs), and limit it with `paths_allow`:

    [merge.resolver]
    enabled = true
    command = ["python3", "/path/to/examples/resolvers/union.py"]
    paths_allow = ["shared.txt", "CHANGELOG.md"]

The built-in merge driver `union` does the same inside the server; this script shows the protocol
and measures what an outside resolver costs. A file it cannot merge (a deleted side, a binary
side, a mode both sides changed) makes it exit 1, and the land stays a conflict.
"""
import base64
import json
import os
import subprocess
import sys
import tempfile


def fail(why):
    print(json.dumps({"error": why}))
    sys.exit(1)


def union(base, ours, theirs):
    with tempfile.TemporaryDirectory() as d:
        paths = []
        for name, data in (("ours", ours), ("base", base), ("theirs", theirs)):
            p = os.path.join(d, name)
            with open(p, "wb") as f:
                f.write(data)
            paths.append(p)
        r = subprocess.run(["git", "merge-file", "--union", "-p", *paths], capture_output=True)
        if r.returncode != 0:
            fail("git merge-file --union failed: " + r.stderr.decode(errors="replace").strip())
        return r.stdout


def main():
    req = json.load(sys.stdin)
    if req.get("version") != 1:
        fail("this resolver speaks protocol version 1")
    files = []
    for f in req["files"]:
        ours, theirs, base = f["ours"], f["theirs"], f["base"]
        if ours is None or theirs is None:
            fail(f"{f['path']}: one side deleted the file; a union cannot decide that")
        if ours["mode"] != theirs["mode"]:
            fail(f"{f['path']}: the sides have different modes")
        sides = [base64.b64decode(s["content"]) if s else b"" for s in (base, ours, theirs)]
        if any(b"\0" in s for s in sides):
            fail(f"{f['path']}: binary")
        merged = union(*sides)
        files.append({"path": f["path"], "action": "write", "mode": ours["mode"],
                      "content": base64.b64encode(merged).decode(), "origin": "rule"})
    print(json.dumps({"version": 1, "resolver": "treeyard-examples/union", "files": files,
                      "explanation": "lines of both sides kept (git merge-file --union)"}))


if __name__ == "__main__":
    main()
