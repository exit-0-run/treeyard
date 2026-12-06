"""Wide task set with refactors (DEMO_SET=widep): the 50 tasks of tasks_wide.py plus 3 refactors, 53 agents.

Each refactor moves six functions of more_itertools/more.py, word for word, into a new module. 22 of the 50
feature tasks change one of the moved functions, so a refactor and those features meet in the same lines.
Hidden checks: probes_widep.py (the 60 checks of probes_wide.py plus one per refactor). The reference tree is
made by ref_widep.py from wide_ref.patch.
"""
from tasks_wide import TASKS as WIDE

# new module -> the functions it takes from more.py (none of them uses another name defined in more.py
# outside its own group, so the new module does not import more.py)
GROUPS = {
    "selecting": ["first", "last", "nth_or_last", "one", "only", "argmax"],
    "chunking": ["chunked", "split_into", "substrings", "partitions", "collapse", "consecutive_groups"],
    "combining": ["interleave_longest", "interleave_evenly", "zip_offset", "stagger", "unique_to_each", "iequals"],
}

REFACTOR = (
    "Move the functions {names} out of more_itertools/more.py into a new module more_itertools/{mod}.py, word "
    "for word, together with the imports they need. The new module must not import more_itertools.more, and it "
    "has an `__all__` with exactly these six names. more.py imports the six names from the new module, so "
    "`more_itertools.more.{first}`, `more_itertools.{first}` and `more_itertools.{mod}.{first}` are one object, "
    "and `__all__` of more.py does not change. No copy of a moved function stays in more.py. Leave the type "
    "stubs (more.pyi) and the tests as they are. Other agents change some of these functions at the same time: "
    "the moved function must carry their changes, so that the newest body is the one in the new module."
)

REFACTORS = [(f"move_{mod}", f"move six functions into more_itertools/{mod}.py",
              REFACTOR.format(names=", ".join(names), mod=mod, first=names[0])) for mod, names in GROUPS.items()]

TASKS = REFACTORS + WIDE
