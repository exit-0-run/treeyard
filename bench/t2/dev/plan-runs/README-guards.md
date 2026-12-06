# Guards screen on `long`: result (2026-12-06)

Rules: [PREREGISTRATION-guards.md](PREREGISTRATION-guards.md). Run files: [`results-guards/`](results-guards/)
(6 counted runs, repetitions 61 to 63, and the pilot, repetition 60). Arm G (plain git, own clone per agent,
the full suite runs on the merged result before main moves), plan `refactors-first`, without and with
`--guards`. Every run: status done, green suite, no agent killed by its limit. Claude cost at list price, pilot
included: 34.19 USD (cap 60). Numbers come from `python3 bench/t2/dev/plan-runs/analyze_guards.py <results dir>`.

| Cell | Tasks on main (3 runs) | l8 + l9 delivered | Integration tests | Claude USD, mean | USD per delivered task | Wall s |
|---|---|---|---|---|---|---|
| G + plan (control) | 5, 7, 4 = 16/27 | 1 of 6 | 8, 8, 8 = 24/36 | 5.19 | 0.97 | 1869, 3203, 3177 |
| G + plan + guards | 6, 5, 7 = 18/27 | 3 of 6 | 11, 10, 11 = 32/36 | 4.88 | 0.81 | 1588, 1670, 1618 |

**Verdict by the registered rule: the lever is not shown on this screen.** The rule asked for l8 and l9
delivered in at least 4 of 6 slots with guards; it was 3 of 6 (control 1 of 6, within its limit; tasks in total
18 against 16, within the rule). Block 2 (the same on TreeYard) was conditional on this rule and was not run.
Three runs per cell: nothing here is a claim about another set, and no test of significance was registered.

## What the runs show beside the verdict

- **Agents wrote guards and later agents kept them.** 9 `test_guard_` tests in the final tree of each of the 3
  guards runs (8 in the pilot). No guard was removed in main's history in any of the 4 runs
  (`git log -p --no-merges`, removed `def test_guard_` lines: 0).
- **Whether l8 counted as delivered followed the wording of its guard.** In repetitions 61 and 63 the l8 agent's
  guard says "every option of a generate function is a keyword argument of `LineWriter` with the same name and
  default"; later agents then added `header` and `comments` to the constructor and the hidden test of l8
  passes. In repetition 62 and in the pilot the guard accepts the option on a method as well; later agents
  satisfied that, and the hidden test, which asks for the constructor, fails. In all 14 runs with this
  plan and no guards (11 in the plan series with its pilot, 3 here) l8 was never delivered.
- **Added after the pilot, before the counted runs:** is each option of the generate functions reachable through
  `LineWriter` at all (constructor or a method)? With guards: yes in 4 of 4 runs. Control: `header` not
  reachable in 2 of 3.
- **l9 with guards: 1 of 3.** Both failures are one assertion: the hidden test expects the encoding name
  `'UTF-8'` where the tree passes `'utf-8'` in the Pajek writer. No guard covered it.
- **Integration tests: 32/36 against 24/36**, every guards run above every control run.
- **l3 is not delivered in any run of any arm on this set** (0 of 23 runs, both series): one assertion of its
  hidden test expects the exception to strip the line end from `line` itself. l2 is delivered in 3 of 23. The
  set therefore has about 7 tasks that agents deliver in practice; the rule's 6.0 threshold was written against
  9. This is a property of the set, the same for every cell.

## Reading

Guards are a cheap instruction that changed what later agents did, on plain git, with no server. On this
screen they recovered part of what the planned order loses (the refactor's rule is now a test, so features that
land later must follow it), and whether the recovered work matches the hidden test depends on how well the
author of the guard worded the rule. The effect is smaller than the registered threshold, so it stays a lead,
not a result.
