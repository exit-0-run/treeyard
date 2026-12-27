# The conflict resolver with a model: ten changes on click

One small run that answers two questions about `[merge.resolver]` with a model behind it
(`examples/resolvers/claude.py`): what does a resolved conflict cost, and does the rule "a model's
answer lands only after `verify` passed" keep main right?

## Rules (2026-12-27, written before the run with the model)

**Repository.** pallets/click at the pin of `bench/t2/dev/repos.json`, chosen over git-bonsai because
`verify` is worth what the repository's tests are worth: click's own suite has about 2 400 tests and
runs in under 3 s.

**Changes.** The ten reference patches of the `heavy` set (`bench/t2/dev/tasks/click/heavy`): feature-sized
tasks, eight of them edit `src/click/core.py`. No agent writes code in this run: the patches are known
to be right one by one (the kit's oracle run), so every loss on main is the resolver's or the merge's.
All ten changes are opened from the same main, as ten agents that started together would leave them.

**Run.** `python3 bench/resolver_model/run.py --scratch S`: the changes land one after the other, in
the set's order, each with `resolve_conflicts`. Resolver: `claude.py --model sonnet` (it sends the
three sides of each conflicted file and takes the reply as the whole merged file). `verify`: click's
suite with `-x`. One run. The model calls stop at 20 USD of list price (`--cap-usd`); they run on a
subscription, so the figure is notional. The run sets `CLAUDE_CODE_MAX_OUTPUT_TOKENS=64000`: `core.py` is
about 37 000 tokens and the resolver writes whole files.

**Free checks before it.** `run.py --stub` (no model: the stand-in answers with the landing change's
side of each file). It must end with no resolver answer on main that drops another change's work. Then a pilot with
the model on the first three changes (`--tasks 3`: one conflicting land), not counted.

**Measures.**

- per land: status, conflicted files sent, model calls, seconds, verify result;
- per model call: input and output tokens, list price, seconds;
- on the final main: click's suite, the ten hidden task tests, the nine hidden tests for pairs of tasks.

**What counts as what.** This is a description, not a gate: one run, ten changes, one model.
"Cost per conflict" is the list price of all model calls divided by the lands that asked the resolver.
A resolver answer is "wrong on main" when it landed and a hidden test of a landed task fails that
passes when the same patches are merged by hand (the kit's `resolved-k.patch` order, 10 of 10 and 9 of 9).

## Result

Not run yet.
