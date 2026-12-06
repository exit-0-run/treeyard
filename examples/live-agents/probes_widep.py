#!/usr/bin/env python3
"""Hidden behaviour checks for the wide set with refactors (tasks_widep.py): the 60 checks of probes_wide.py
and one check per refactor, named as the task (63 checks). Run against a repo's final main:

    python probes_widep.py REPO   -> one JSON object {check: true|false|"error: ..."}
Each check fails on the base commit 4aeb433. Checks only use the public API and never hang.
"""
import ast, importlib, inspect, json, os, sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from tasks_widep import GROUPS  # noqa: E402

_src = open(os.path.join(HERE, "probes_wide.py")).read().partition("\nout = {}\n")[0]
exec(compile(_src, "probes_wide.py", "exec"))  # CHECKS, mi and the helpers of the 60 checks


def moved(mod, names):
    m = importlib.import_module(f"more_itertools.{mod}")
    left = {n.name for n in ast.parse(inspect.getsource(mi.more)).body if isinstance(n, (ast.FunctionDef, ast.ClassDef))}
    return (sorted(m.__all__) == sorted(names) and not left & set(names) and "more_itertools.more" not in
            {getattr(v, "__name__", None) for v in vars(m).values() if inspect.ismodule(v)}
            and all(getattr(m, n).__module__ == f"more_itertools.{mod}" and getattr(mi, n) is getattr(m, n)
                    and getattr(mi.more, n) is getattr(m, n) and n in mi.more.__all__ for n in names))


for _mod, _names in GROUPS.items():
    CHECKS[f"move_{_mod}"] = lambda _mod=_mod, _names=_names: moved(_mod, _names)

out = {}
for name, f in CHECKS.items():
    try:
        out[name] = bool(f())
    except Exception as e:  # a crash counts as a failed check
        out[name] = f"error: {type(e).__name__}: {e}"[:200]
print(json.dumps(out))
