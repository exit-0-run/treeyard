# Plan series: does starting agents in a planned order save tokens? (2026-12-05, final before the first counted run)

## Question

1. Does a plan made before the start (which tasks run at once, which wait for another) lower the tokens and the
   Claude cost of a run against the better arm without a plan?
2. Does that gain need TreeYard, or does the plan alone on plain git give it?

## Cells

Set `heavy` on click (10 tasks, 9 integration tests), 10 Claude Code agents (`run --mix claude`), the CLI's
default model (the run file records it; the pilot ran `claude-sonnet-5-5`), the same binary and kit in every run.

| Cell | Version control | Start of the agents |
|---|---|---|
| A | git, a worktree per agent, the runner merges at the end | all at once |
| A2 | git, agents integrate themselves (`t2-integrate`) | all at once |
| BN | TreeYard native | all at once |
| A2+plan | as A2 | `run --plan plans/heavy-refactors-first.json` |
| BN+plan | as BN | the same plan |

The plan was written from the ten task prompts only (no reference patch, no hidden test, no earlier transcript
was read for it). Its rule: a refactor (h1, h2) runs before the tasks that change the code it moves; everything
else starts at once. A task starts when the tasks it comes after have ended, on main as it is then. The series
tests **this refactors-first plan**, not planning in general: it leaves h3/h7/h8, h5/h8, h6/h9 and h6/h10
unordered. The plan stays as registered; no other plan is picked after a real run.

Three repetitions per cell (41, 42, 43), cell order shuffled per repetition with seed 2 (`series.py`; seed
20261205 put cell A last in all three repetitions, so it was replaced before any counted run).

## Measures and rules

Per run: tokens = `tokens_in` + `tokens_out`; cost = `cost_usd_claude_only`. About 94 % of the tokens are
cache reads, so the two measures move together with different weights.

**Rule 1, the practical target (a strict screen).** Baseline = the cell without a plan (A, A2 or BN) with the
lowest mean tokens; its quality is the comparator. A plan cell **wins** when in each of its three runs the
tokens are at most 0.80 of the baseline's mean tokens and the cost at most 0.80 of the baseline's mean cost,
every one of its runs has a green suite (`suite_green_all`), and over its three runs it has no fewer tasks on
main and no fewer passed integration tests than the baseline cell. With three runs this screen is strict: a
true saving of 20 % would pass it in about one case in eight. A non-win means "did not clear the screen", not
"planning does not help".

**Rule 2, the effect of the plan inside an arm (reported, no verdict).** `mean(A2+plan) / mean(A2)` and
`mean(BN+plan) / mean(BN)` for tokens and for cost, with the three values of each cell. The question "does the
gain need the server" is read from these two ratios side by side, not from rule 1, because the two arms start
from different costs. Three runs show only large differences (the stored runs have a spread of 6 to 9 % in
tokens within a cell).

Also reported per cell: `wall_s`, conflicts (`integrate_conflicts`, `land_conflicts`), hand-backs
(`interventions`), the plan's waiting (`plan.waited_s`) and every `after_on_main: false` (a task that started
although the task before it had not reached main; such a run counts as it is).

Wall time is not in rule 1, by choice: the plan is tested for what it saves in agent work. For orientation
only: replaying the stored Claude-only durations under this plan gives 128 s at each task's fastest time and
150 s at the medians, against 125.5 s for the best stored cell without a plan. That is no lower bound (the
stored durations contain the conflict work a plan may remove).

Known difference between the arms, with and without a plan: an A2 agent's base is main when its process
starts; a BN agent's base is main when it calls `start`, some seconds later.

## Stops

- Budget: `series.py` starts no run when the Claude cost so far (list price, on the subscription) plus the
  dearest run so far would pass 55 USD, the pilot included. This is a forecast, not a bound: the set allows
  8 USD per agent.
- A run that ends with status `stopped` ends the series; the cause is fixed and written here before a rerun.
- No run is dropped for its result.

## History

- 2026-12-05, first version: four cells, rule on the better of A2 and BN.
- 2026-12-05, pilot (BN+plan, repetition 40, not counted): done, 9/10 tasks, 9/9 integration tests, 6.80 M
  tokens, 2.84 USD, 270 s, 8 land conflicts, 1 hand-back; the runner started the agents as planned.
- 2026-12-05, after the pilot and before any counted run, an outside review (Codex, `gpt-6.1-sol`, read-only)
  led to this version: cell A added (with time out of the rule, plain git had the fewest tokens in the stored
  runs), rule 2 added, the suite in the quality gate, the claim narrowed to this plan, the sentence "no plan
  can be 20 % faster" withdrawn, the run record's `base` and `start_s` taken after the worktree moves, the
  series driver checks the status of existing run files and the two hashes.

## Fixed inputs

- Kit: this branch (`plan-waves`), `bench/t2/t2.py` with `run --plan` and `run --mix`.
- Binary: `target/debug/treeyard` 0.2.0, sha256 `d8a538f6b0aae56337d6936787af47687e2a688ba8926509b170a8d57187d9ca`.
- Plan: sha256 `d7bf475cd0ebb6892412fc13b0e8a220d2e7038aabd6f37518d39c093a3759ca`.
- Claude Code 2.1.337.

## Free checks done before the first real run

- `test_t2.PlanTests` (7 tests), the whole kit suite: 121 tests, 0 failures, 6 skipped.
- Scripted runs of `heavy` with the plan: noop A2 and BN 0/10, start order and waiting as planned. The oracle
  delivers 4/10 under a plan in both arms (10/10 without): its reference patches are written against the pin
  and do not apply to a main that already holds another task, so it is no check of a planned run.
- `run --dry-run --harness real` of both plan cells.
