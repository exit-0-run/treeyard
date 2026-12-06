# Wide set with refactors, 53 agents: result (2026-12-06)

Rules: [PREREGISTRATION.md](PREREGISTRATION.md). Run files: [`results/`](results/) (9 counted runs and the
pilot; the agents' last messages and session ids are removed, home paths shortened). 53 `claude -p` agents
(model `sonnet`) per run, at most 12 at once, on more-itertools: 50 feature tasks and 3 refactors that each
move six functions into a new module. 63 hidden checks. Cost at list price, on a subscription: 51.79 USD for
the 9 runs (cap 150).

| Cell | Cost USD (3 runs) | mean | Tokens M | mean | Hidden checks of 63 | Refactors held | Wall s |
|---|---|---|---|---|---|---|---|
| git, everyone at once | 6.18, 4.20, 3.38 | 4.58 | 11.71, 11.78, 10.56 | 11.35 | 58, 56, 58 | 0 of 9 | 345, 339, 341 |
| git, refactors first | 5.77, 6.20, 6.03 | 6.00 | 11.27, 13.17, 12.27 | 12.23 | 58, 60, 61 | 5 of 9 | 375, 411, 411 |
| TreeYard, refactors first | 5.26, 5.86, 8.92 | 6.68 | 12.79, 12.27, 12.36 | 12.47 | 63, 63, 63 | 9 of 9 | 302, 337, 316 |

Every run ended with a green suite on main, and no agent call ended in an error.

## Verdicts by the registered rules

1. **Refactors first on git: not cheaper.** Cost 1.31 times and tokens 1.08 times those of git without a
   plan, runs not separated. No difference shown; the plan did not lower tokens or cost here. It passed 179
   checks against 172.
2. **TreeYard against git, same plan: no difference in cost shown.** Cost 1.11 times, tokens 1.02 times, runs
   not separated. **Git with the plan delivered less** by the rule: 179 checks against 189, more than 3 fewer.

These are screens with 3 runs against 3 (smallest two-sided permutation p 0.10), not tests at 0.05.

## What the runs show beside the verdicts

- **TreeYard passed all 63 checks in 3 of 3 runs. No git run did** (56 to 61).
- **On git the refactors did not hold.** Without a plan, none of the three moves was on the final main in any
  run (0 of 9); with the refactors first, 5 of 9. The suite was green every time: the moved functions are
  defined in `more.py` again, and no test of the repository sees that. The repository's `.gitattributes` sets
  `merge=union` for `more.py`, so a rebase keeps both sides there without stopping. TreeYard does not read that
  file, reported those conflicts to the agents, and all 9 moves held.
- **What TreeYard paid for it:** 65 to 69 agent calls per run against 53, because agents whose change met a
  conflict in the queue were resumed (11 in the first round of the second wave, each time). Tokens 1.02 times
  git with the plan.
- **Cost moves more than tokens between runs of one cell** (git: 3.38 to 6.18 USD at 10.6 to 11.8 M tokens).
  The difference is in the share of cache writes (0.27 to 0.93 M tokens), which are priced above cache reads.
  Tokens are the steadier measure here.
- Other checks git missed, each in one or two runs: `iterate_times`, `chunked_as_tuples`, `tabulate_stop`,
  `one_default`, `intersperse_trailing`, and the pair checks that need them.

## Limits

- One set, one repository, one model, 3 runs per cell.
- Git's loss of the refactors rests on this repository's `merge=union` setting. Without it a rebase would stop
  on those conflicts and the agents would resolve them; what that costs and delivers was not measured.
- The refactors are moves of code. A refactor that changes an interface was not in this set.
