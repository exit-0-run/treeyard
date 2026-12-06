#!/usr/bin/env python3
"""Reference for the refactors of tasks_widep.py: moves each group of functions of more_itertools/more.py
into its new module, in place, in the tree given.

    python3 ref_widep.py TREE [GROUP ...]     (default: every group)
"""
import ast, os, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from tasks_widep import GROUPS  # noqa: E402


def move(tree, mod, names):
    path = os.path.join(tree, "more_itertools", "more.py")
    src = open(path).read()
    lines = src.splitlines(True)
    body = ast.parse(src).body
    top = {n.name for n in body if isinstance(n, (ast.FunctionDef, ast.ClassDef))}
    top |= {t.id for n in body if isinstance(n, ast.Assign) for t in n.targets if isinstance(t, ast.Name)}
    defs = {n.name: n for n in body if isinstance(n, ast.FunctionDef) and n.name in names}
    assert sorted(defs) == sorted(names), (mod, sorted(set(names) - set(defs)))
    for n in defs.values():  # the group is closed: no name of more.py from outside it
        used = {x.id for x in ast.walk(n) if isinstance(x, ast.Name)} & top
        assert used <= set(names), (mod, n.name, sorted(used - set(names)))
    all_at = next(i for i, n in enumerate(body) if isinstance(n, ast.Assign) and n.targets[0].id == "__all__")
    imports = [n for n in body[:all_at] if isinstance(n, (ast.Import, ast.ImportFrom))]
    head = "".join("".join(lines[n.lineno - 1:n.end_lineno]) for n in imports)
    spans = {}
    for name, n in defs.items():
        start = min([n.lineno] + [d.lineno for d in n.decorator_list]) - 1
        spans[name] = (start, n.end_lineno)
    parts = ["".join(lines[a:b]).rstrip("\n") + "\n" for a, b in (spans[x] for x in names)]
    new = (f'"""Functions moved out of more.py: {", ".join(names)}."""\n\n' + head + "\n__all__ = [\n"
           + "".join(f"    '{x}',\n" for x in names) + "]\n\n\n" + "\n\n".join(parts))
    open(os.path.join(tree, "more_itertools", f"{mod}.py"), "w").write(new)
    drop = set()
    for a, b in spans.values():
        while b < len(lines) and not lines[b].strip():  # the blank lines after the function go with it
            b += 1
        drop |= set(range(a, b))
    last = imports[-1].end_lineno
    out = []
    for i, line in enumerate(lines):
        if i == last:
            out.append(f"from .{mod} import (\n" + "".join(f"    {x},\n" for x in names) + ")\n")
        if i not in drop:
            out.append(line)
    open(path, "w").write("".join(out))


if __name__ == "__main__":
    for g in sys.argv[2:] or list(GROUPS):
        move(sys.argv[1], g, GROUPS[g])
