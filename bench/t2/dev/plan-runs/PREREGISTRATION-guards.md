# Guards screen: rules written before the first run (2026-12-06)

## Why

In the plan series on `long` ([README-long.md](README-long.md)) the two refactors that the plan starts first
(l8, l9) were not delivered in any of 10 plan runs. Their hidden tests demand a rule ("every option of the
functions is an option of the class"); the feature tasks that started after the refactor added options to the
functions only, and the visible suite stayed green. A **guard** is a test the author of a change leaves behind
so that a later change which breaks such a rule fails a test. This screen asks whether asking agents for guards
recovers those tasks. It is a screen: 3 runs per cell on a set that is now development data.

## What changes

`run --guards` adds one item to the common preamble (`GUARDS_NOTE` in `t2.py`, sha256
`d20cb61ffd421be949749e303cc25ad3d351a3de0d784fde3f0c1d38f1ff4c07`): write a `test_guard_` test for a rule later
changes must keep, check that it fails on a rule-breaking edit, and keep the rule of another agent's failing
guard. The text names no task, class or option of the set. Guards are ordinary tests in the repository; only
the arm's own test step enforces them. Nothing protects a guard from being edited; edits are counted afterwards.

## Cells

Set `long` on networkx, 9 Claude Code agents (`claude-sonnet-5-5`, the set's limits), plan
`plans/long-refactors-first.json` (sha256 d88f0947...) in every run, `--long-tools`, binary sha256 32d0bd4b....

- **Block 1.** Arm G (git, each agent its own clone, `t2-integrate` runs the suite on the merged result before
  main moves) without guards and with guards, repetitions 61 to 63, the 6 runs in one random order (seed
  20261206). The cell without guards is the control of the same day.
- **Block 2**, run only when block 1 passes its rule: arm BN with `--land-test` (the suite on the rebased change
  at `land`) and guards, repetitions 61 to 63. It measures guards on today's server, which has no guard-specific
  code; it cannot show that the server adds to guards.
- Pilot: G with guards, repetition 60, not counted. Driver: `series_guards.py`. Forecast cap 60 USD list price.

## Measures and rules

Per run: `done` per task, `tasks_on_main`, `integration_passed`, `suite_green_all`, cost, wall time, cost per
delivered task, test runs and failed test runs at integration, the number of `test_guard_` tests in the final
tree, and guards of an earlier agent that a later agent edited or removed (from main's history).

- **The lever exists** when l8 and l9 together are delivered in at least 4 of the 6 task slots of G+guards and
  in at most 1 of 6 in the control, and G+guards has no fewer tasks on main in total than the control.
- **Worth a counted series** when also G+guards' mean tasks per run is at least 6.0 (cell A of the earlier
  series: 6.8) and its cost per delivered task is not above the control's.
- Otherwise: not shown on this screen. With 3 runs nothing here is a claim about another set.
- Block 2 is reported beside block 1 with the same measures and no verdict.

A run that ends with a status other than done stops the series; its file is kept and the cause is written
below before any rerun.

## History

- 2026-12-06, pilot (G with guards, repetition 60, not counted): status done, 2523 s, 3.98 USD, 5/9 tasks,
  10/12 integration tests, green, 14 test runs at integration, none failed, no limit kills. 8 `test_guard_`
  tests in the final tree. l8 and l9 not delivered. Seen in the final tree: the l8 agent's guard states "every
  option of a generate function is a keyword of LineWriter" and accepts the constructor or the method; later
  agents then added `header` and `comments` to the method `LineWriter.edgelist`, and the hidden test of l8 asks
  for the constructor. So the guard was kept and the hidden test still fails. The rules above stay as written
  (delivery by the hidden tests); beside them the result will report, per run, whether each option the feature
  tasks added to a generate function is reachable through `LineWriter` at all (constructor or method), as a
  measure added after the pilot. The 6 runs of block 1 start after this note.
- 2026-12-06, block 1 done: 6 runs, all status done. Result in [README-guards.md](README-guards.md). l8 + l9
  delivered: G+guards 3 of 6, control 1 of 6. The rule "the lever exists" needs 4 of 6: not met. Block 2 not
  run, as registered.
