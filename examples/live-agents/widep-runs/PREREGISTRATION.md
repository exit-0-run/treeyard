# Wide set with refactors, 53 agents: rules written before the counted runs (2026-12-06)

## Question

With about 50 agents on one repository, measured in tokens and cost only:

1. Does a planned start (refactors first) lower tokens and cost on plain git?
2. With the same plan, does TreeYard cost less or more than plain git?

Wall time is recorded and reported, and decides nothing.

## Set

`DEMO_SET=widep` (`tasks_widep.py`): the 50 tasks of the `wide` set on more-itertools at `4aeb433` and 3
refactors. Each refactor moves six functions of `more.py` into a new module; 22 of the 50 feature tasks change
one of the moved functions. 63 hidden checks (`probes_widep.py`): 50 tasks, 10 pairs, 3 refactors. Checked
before any agent ran: the reference tree (`wide_ref.patch`, then `ref_widep.py`) passes 63 of 63 and the
repository's suite; the base passes 0 of 63.

The repository's `.gitattributes` sets `merge=union` for `more.py`, so a git rebase keeps both sides there
without stopping, and only the tests catch a broken result. TreeYard does not read that file. This is how the
repository is; it is the same in every run.

## Cells

Runner `demo.py`, model `sonnet`, at most 12 agents at once (`DEMO_POOL=12`), 3 repetitions per cell, 9 runs, one
at a time, in the order `series.py --dry` prints (seed 20261207).

| Cell | Arm | Start |
|---|---|---|
| git | worktrees and a serial merge queue (`land.py`) | everyone in one queue of the pool |
| git-plan | the same | the 3 refactor agents first; the 50 others start when those have exited, from that master |
| treeyard-plan | TreeYard workspaces, queue landing, land and go | the same plan |

The task text is the same in every cell. TreeYard binary: `target/debug/treeyard` of this branch, sha256
`32d0bd4bb3af04506d36d1aee43f7bdd57a0b64d26cc500f00fc476c1cceeac1`.

## Measures

Per run, from the `claude -p` JSON of every call (resumed calls included): `total_cost_usd` summed (list price,
on a subscription) and tokens summed (input, cache write, cache read, output). Beside them: hidden checks
passed of 63, whether the suite is green on the final main, wall time, land attempts.

## Rules

A is "cheaper than" B when the mean cost and the mean tokens of A are both at most 0.90 of B's, every run of A
costs less than every run of B, and A passes in total at most 3 hidden checks fewer than B (of 189). "Dearer"
is the same the other way round, without the condition on checks. Anything else: no difference shown.

- Answer 1 compares git-plan with git. Answer 2 compares treeyard-plan with git-plan.
- With 3 runs against 3 the smallest two-sided permutation p is 0.10. The verdicts above are screens, not
  tests at 0.05; the report says so and gives the nine numbers.
- A cell that passes more than 3 checks fewer than the cell it is compared with is reported as "delivered
  less", whatever it cost.

## Stops

- A run that ends without a result file stops the series; the cause is written below before a rerun, and the
  rerun replaces that run only.
- A finished run is kept whatever it shows (red suite, missing checks, agents at their limit).
- Cost cap: set below after the pilot. The series stops before a run that could pass it.

## History

- 2026-12-06, pilot (not counted): the first 6 tasks (3 refactors, 3 features), plan on, pool 6. git: 0.98 USD,
  1.73 M tokens, 5 of 7 checks, suite green; two of the three moves did not hold on master (the functions are
  defined in `more.py` again after the rebases of the other refactors, which `merge=union` lets through, and
  the suite does not see it). TreeYard: 1.43 USD, 2.09 M tokens, 7 of 7, suite green, 3 resumed calls. About
  0.16 to 0.24 USD per agent call, so a run of 53 agents is expected at 9 to 14 USD and the series at about
  100 to 125 USD. **Cost cap: 150 USD.** The rules above are unchanged by the pilot.
- 2026-12-06, the 9 runs done, 51.79 USD. Result: [README.md](README.md).
- 2026-12-06, a cell added after seeing the result, so it is a follow-up and not part of the registered
  comparison: **git-plan-nounion**, 3 runs: git with the plan, `more.py` merged as plain text
  (`DEMO_NO_UNION=1` writes `more_itertools/more.py !merge` to `.git/info/attributes`), so a rebase stops on
  a conflict there and the agent resolves it. Why: git lost the refactors through `merge=union`, and the open
  question is what git costs and delivers without it. It is read against treeyard-plan with the same rule as
  answer 2. Written before its first run.
- 2026-12-06, git-plan-nounion done (18.74 USD): cost 5.84, 5.98, 6.91; tokens 11.69, 12.11, 12.97 M; checks
  57, 57, 61; all 9 moves held. **Its delivery is not a fair reading of git.** The 7 agents that did not land
  (3, 3, 1) all stopped at the same place: after resolving a conflict they ran
  `GIT_EDITOR=true git rebase --continue`, the runner's permission list (`Bash(git:*)`) refused a command that
  starts with a variable, and the agent ended asking for approval. That is the runner, not git. The same
  refusal can sit behind feature checks that the registered git cells missed (their moves were lost through
  `merge=union`, which is a different cause). Fix, for the git arm: `GIT_EDITOR=true` in the agents'
  environment and `Bash(GIT_EDITOR=true git:*)` allowed. The three runs are kept as they are. The cell is run
  again with the fix as **git-plan-nounion-b** (tags r1b, r2b, r3b), written before its first run.
- 2026-12-06, git-plan-nounion-b done: 63, 63, 63 checks; cost 6.40, 6.46, 6.13; tokens 13.07, 13.60, 12.46 M.
  Result in README.md, "Follow-up".
