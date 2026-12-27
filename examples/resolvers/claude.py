#!/usr/bin/env python3
"""A model resolver for TreeYard's [merge.resolver]: asks Claude Code for the merged file.

It reads one protocol v1 request on stdin and answers on stdout (docs/coordination.md, "Conflict
resolver"). For each conflicted file it runs `claude -p` with the three sides and takes the reply
as the merged file. The answer is marked `origin: "model"`: the server lands it only after
`verify` passed on the merged tree, and otherwise hands it to the agent as a proposal.

    [merge.resolver]
    enabled = true
    command = ["python3", "/path/to/examples/resolvers/claude.py", "--model", "sonnet"]
    timeout_s = 180
    paths_deny = ["deploy/**", "*.lock"]
    verify = "cargo test --offline"

Needs the `claude` CLI on the server's PATH, signed in. Every conflicted file that is sent leaves
the server and goes to the model: keep secrets out with `paths_deny`. Each call spends tokens.
"""
import argparse
import base64
import json
import subprocess
import sys

PROMPT = """You merge one file of a three-way merge. Two changes edited the same lines.

Path: {path}
What the landing change is for: {message}

Write the complete merged file: keep what BOTH changes do. When both rewrote the same lines, combine
them so that the intent of each holds. Do not drop either side's work, do not add anything else.
Reply with the file content only: no explanation, no code fence, no conflict markers.

===== BASE (before both changes) =====
{base}
===== MAIN (already landed) =====
{ours}
===== LANDING CHANGE =====
{theirs}
===== END =====
"""


def fail(why):
    print(json.dumps({"error": why}))
    sys.exit(1)


def text(side):
    if side is None:
        return "(the file does not exist on this side)"
    return base64.b64decode(side["content"]).decode("utf-8")


def strip_fence(out):
    lines = out.split("\n")
    if lines and lines[0].startswith("```") and lines[-1].strip() == "```":
        return "\n".join(lines[1:-1])
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default="sonnet")
    ap.add_argument("--claude", default="claude", help="the Claude Code binary")
    ap.add_argument("--timeout", type=int, default=150, help="seconds per file")
    a = ap.parse_args()
    req = json.load(sys.stdin)
    if req.get("version") != 1:
        fail("this resolver speaks protocol version 1")
    files = []
    for f in req["files"]:
        if f["ours"] is None or f["theirs"] is None:
            fail(f"{f['path']}: one side deleted the file; left to the agent")
        try:
            prompt = PROMPT.format(path=f["path"], message=req["messages"]["commit"], base=text(f["base"]),
                                   ours=text(f["ours"]), theirs=text(f["theirs"]))
        except UnicodeDecodeError:
            fail(f"{f['path']}: not UTF-8 text")
        cmd = [a.claude, "-p", "--model", a.model, "--output-format", "text", "--tools", ""]
        try:
            r = subprocess.run(cmd, input=prompt, capture_output=True, text=True, timeout=a.timeout)
        except (OSError, subprocess.TimeoutExpired) as e:
            fail(f"{f['path']}: claude did not answer: {e}")
        if r.returncode != 0 or not r.stdout.strip():
            fail(f"{f['path']}: claude failed: {r.stderr.strip()[-500:]}")
        merged = strip_fence(r.stdout.strip("\n")) + "\n"
        # A change keeps its mode unless only the landing change set another one.
        base_mode = f["base"]["mode"] if f["base"] else f["ours"]["mode"]
        mode = f["theirs"]["mode"] if f["ours"]["mode"] == base_mode else f["ours"]["mode"]
        files.append({"path": f["path"], "action": "write", "mode": mode,
                      "content": base64.b64encode(merged.encode()).decode(), "origin": "model"})
    print(json.dumps({"version": 1, "resolver": f"treeyard-examples/claude/{a.model}", "files": files,
                      "explanation": "merged by a model from the three sides; not a rule"}))


if __name__ == "__main__":
    main()
