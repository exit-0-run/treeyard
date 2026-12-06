# Plan series on `long`: result (2026-12-06)

Rules and cells: [PREREGISTRATION-long.md](PREREGISTRATION-long.md). Run files: [`results-long/`](results-long/)
(15 counted runs, repetitions 51 to 55, and the pilot, repetition 50). Set `long` on networkx: 9 agents, 9 tasks,
12 integration tests. Every run: status done, green suite, no agent killed by its limit. Claude cost at list
price, pilot included: 79.60 USD (forecast cap 80). Numbers below come from
`python3 bench/t2/dev/plan-runs/analyze_long.py <results dir>`.

| Cell | Tokens M (5 runs) | mean | Claude USD | mean | Wall s | mean | Tasks on main | Integration |
|---|---|---|---|---|---|---|---|---|
| A (plain git, no plan) | 13.69, 13.15, 13.85, 14.27, 12.47 | 13.49 | 5.68, 5.56, 5.52, 5.89, 5.23 | 5.58 | 3162, 1441, 2113, 1627, 3131 | 2295 | 34/45 | 53/60 |
| A2+plan (git, planned start) | 12.66, 13.25, 10.80, 10.58, 10.13 | 11.48 | 4.64, 4.77, 4.36, 4.29, 4.02 | 4.42 | 2637, 1114, 1255, 945, 1263 | 1443 | 23/45 | 41/60 |
| BN+plan (TreeYard, planned start) | 15.39, 13.39, 17.10, 12.70, 12.68 | 14.25 | 5.28, 4.99, 5.60, 4.76, 4.63 | 5.05 | 1653, 2541, 2626, 4134, 1184 | 2427 | 22/45 | 37/60 |

Exact two-sided permutation tests on the difference of means (5 + 5 values):

| Pair | Tokens | Cost | Wall | Tasks | Integration |
|---|---|---|---|---|---|
| BN+plan against A | 1.06, p 0.47 | 0.91, p 0.056 | 1.06, p 0.82 | 22 against 34, p 0.016 | 37 against 53, p 0.024 |
| A2+plan against A | 0.85, p 0.040 | 0.79, p 0.008 | 0.63, p 0.12 | 23 against 34, p 0.008 | 41 against 53, p 0.024 |
| BN+plan against A2+plan | 1.24, p 0.032 | 1.14, p 0.040 | 1.68, p 0.13 | 22 against 23, p 1.0 | 37 against 41, p 0.75 |

**Answer to 1 (BN+plan against plain git): not shown, and it delivered less.** It is not "better": wall time is
not lower, cost is lower only at p 0.056, and it put 22 tasks on main against 34. It is not "worse" by the
registered rule either, which looks only at cost and wall time. The rule gives delivery no verdict of its own;
the difference in delivery is the largest effect in the series.

**Answer to 2 (the plan on git; what the server adds): not shown.** A2+plan is cheaper than A (0.79, p 0.008)
but not faster at p < 0.05 and it delivered 23 tasks against 34, so it fails the rule. BN+plan against A2+plan
has higher cost and higher wall time, so "the server adds to the plan" is not shown; the server arm used 24 %
more tokens (p 0.032) for the same delivery.

Also seen:

- **The tasks the plan starts first are the ones lost.** The plan starts the three refactors (l7, l8, l9) first
  and the six other tasks on top of them. l8 and l9 are not delivered in all 10 plan runs; in cell A, l8 is
  delivered in all 5 runs and l9 in 4. l2 and l3 are lost almost everywhere, in every cell. Checked afterwards on the final trees
  of two plan runs (A2+plan r53, BN+plan r51): the hidden tests of l8 and l9 fail on "every option of the
  functions is an option of the class" (`header`, `comments`, `compression` are missing in the class) and on a
  file opened with an argument the class does not take. The refactor landed first; the feature tasks that
  started after it added options to the functions and not to the class, and the visible suite stayed green.
  In cell A the refactor agent merges late and sees those options.
- **Cell A is not unaided.** Its runner handed 8 merge conflicts back to agents in every run and they resolved
  them all. Conflicts in A2+plan: 15 to 19 per run (integrate); in BN+plan: 8 to 16 (land).
- **Waiting.** Agents waited 1199 to 2352 agent-seconds per run in A2+plan and 1287 to 3287 in BN+plan.
- **One BN+plan run (r54) went badly:** 4134 s, 3 tasks, 3/12 integration tests, 3 conflicts left for a human,
  and three agents started although l9 was not on main (its agent had ended without landing). It is counted.
- Wall time varies by a factor of two to three inside every cell; five runs cannot separate the cells on it.

What this does not show: anything about another plan. This plan (written by a model from the task prompts
only, before any run) puts refactors first; a plan that starts them last, or a plan with fewer edges, was not
measured. Together with the series on `heavy` ([README.md](README.md)), where the plan cut tokens inside each
arm without losing tasks, the reading is: a planned start lowers cost, on this set at the price of delivery,
and in neither series did the gain need the server.
