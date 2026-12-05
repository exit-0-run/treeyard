# Second plan series: plain git against a planned start, on a set no multi-agent run has seen (2026-12-05)

Written before the first real run of this series, after the first series ([README.md](README.md)).

## Question

1. Is TreeYard with a planned start (BN+plan) better than plain git (A) on a fresh workload: cheaper, faster,
   and with no less delivered?
2. Does the planned start on git (A2+plan) do the same, that is, does the gain need the server?

The first series (set `heavy` on click) suggested 1 (BN+plan 30/30 tasks, 2.56 USD and 154 s a run against
A's 29/30, 2.82 USD and 251 s) without showing it, and could not answer 2.

## Workload and cells

Set `long` on networkx (9 tasks, of them 3 refactors, 12 hidden integration tests), 9 Claude Code agents (the
set's own mix), the CLI's default model, one binary and one kit. The set was written on 2026-11-22/23 and has
only been run solo (one agent, one task); no run with several agents exists, and nothing of it was used for
the first series.

| Cell | Version control | Start of the agents |
|---|---|---|
| A | git, a worktree per agent, the runner merges at the end | all at once |
| A2+plan | git, agents integrate themselves (`t2-integrate`) | `run --plan plans/long-refactors-first.json` |
| BN+plan | TreeYard native | the same plan |

The plan follows the rule of the first series (a refactor runs before every task that changes the code it
moves; nothing else is ordered). It was written by Codex (`gpt-6.1-sol`) in a directory that held only the nine
task prompts, and is used as it came. The author of this file had seen the set's list of integration pairs
before, so did not write the plan.

Five runs per cell (repetitions 51 to 55), all 15 in one random order (seed 20261205, `series_long.py`), so
that the pooled permutation test below matches the design. One pilot run first (BN+plan, repetition 50), not
counted; the series does not start unless the pilot ended with status done.

Every run uses `run --long-tools`: the networkx suite takes 60 to 77 s alone and longer when nine agents test
at once, so the Claude agents of every cell get the long tool timeouts (30 minutes default), the same in all
three cells.

## Measures and analysis

`analyze_long.py`, written before the first run; it refuses a results directory that does not hold exactly
one done run per cell and repetition with the registered plan. Per run: tokens (`tokens_in` + `tokens_out`),
cost (`cost_usd_claude_only`), `wall_s`, `tasks_on_main`, `integration_passed`, `suite_green_all`. Per pair of
cells: the ratio of the means and an exact two-sided permutation test on the difference of means (252 splits
of 5 + 5 values; the smallest possible p is 0.008).

**Answer to 1.** "BN+plan is better than plain git on this set" when its mean cost and its mean wall time are
both lower than A's with p < 0.05 each, all five of its runs have a green suite, and its tasks on main and its
passed integration tests over the five runs are not fewer than A's. "Worse" when its mean cost or its mean wall
time is higher than A's with p < 0.025 (two measures, Bonferroni). "Not shown" otherwise. Delivery (tasks,
integration tests) is reported with its p, without a verdict of its own.

**Answer to 2.** The same rule for A2+plan against A. "The server adds to the plan" when BN+plan against
A2+plan has a lower mean cost or a lower mean wall time with p < 0.025, all five of its suites green and no
less delivered; "not shown" otherwise. A plan on git that fails the rule is not proof that it gives nothing.

Also reported: conflicts, hand-backs in A (`merges[].handback`), `interventions`, limit kills (the set allows
1.5 USD per agent; a killed agent counts as it is), the tasks not delivered per run, the plan's waiting, and
every `after_on_main: false`.

Five runs per cell show differences of roughly a quarter or more; smaller ones stay open. The result holds
for this set, this plan rule and this model.

The rules were reviewed by Codex (`gpt-6.1-sol`) before the pilot; its points (random order, one-directional
server rule, the correction for two measures, all suites green, input checks in the analysis, tool timeouts,
the pilot's status and the cost of earlier attempts in the forecast) are in this version.

## Stops

- `series_long.py` starts no run when the Claude cost so far (list price, on the subscription) plus the dearest
  run so far would pass 80 USD, the pilot and any earlier attempt included: a forecast, not a bound. (60 USD
  before the pilot; the pilot cost 4.39 USD, so 16 runs need about 70.)
- A run that ends with status `stopped` ends the series; the cause is fixed and written here before a rerun,
  and its run file is kept in `results-long/attempts/`.
- No run is dropped for its result.

## Fixed inputs

- Kit: branch `plan-waves`. Binary `target/debug/treeyard` 0.2.0, sha256
  `32d0bd4bb3af04506d36d1aee43f7bdd57a0b64d26cc500f00fc476c1cceeac1`. Plan sha256 `d88f09476018a9ef4c0144e9f52cd7860d8cb7d4c7526667d5b5ade87d0e8662`. Claude Code 2.1.337.

## History

- 2026-12-05, pilot (BN+plan, repetition 50, not counted): done, 1115 s, 10.94 M tokens, 4.39 USD, 5/9 tasks
  (l2, l3 and the refactors l8 and l9 failed their hidden tests), 10/12 integration tests, green suite, 11 land
  conflicts, no limit kill; the agents started in plan order, every earlier task on main. After it only the
  budget line changed (60 to 80 USD).
