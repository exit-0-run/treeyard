# Planner gate: three agents on git-bonsai, git worktrees against TreeYard with the plan

The gate of stage 1 of the on-prem plan: does the task planner, with two or three agents, bring main
to green sooner and with fewer interventions than git worktrees with a merge at the end?

Result (2026-12-26): **not passed on time, passed on interventions.** Median time to a green main was
116 s with TreeYard and the plan against 124 s with git worktrees (ratio 0.93; the gate asks for 0.75),
with 0 interventions against 16. Both arms delivered 30 of 30 tasks. Details in [Result](#result).
The rules below were written and committed before the pilot and before any counted run.

## Rules (2026-12-26, before any run with agents)

**Repository.** [Appnice/git-bonsai](https://github.com/Appnice/git-bonsai) at `f575b108` (Rust, about
8 000 lines, 77 offline tests, `cargo test --all-features` in about 50 s cold). The runs start from
that commit plus one commit that removes `CLAUDE.md`, so that both arms give the agents the same
instructions: the prompt.

**Tasks.** `sets.py`: 10 counted sets of 3 tasks (`s01` to `s10`) and a `pilot` set, 27 tasks in all,
written for this gate from the repository's command line and settings: new flags, subcommands,
settings, validation rules, two refactors. Seven sets hold tasks that meet in the same code by design
(three flags on one struct, three subcommands, three `debug` options, two themes), one is disjoint
(`s09`), two have a refactor and tasks on the code it moves (`s08`, `s10`). Each task has a check: a
shell script that passes only when the feature works on the final main, through the built binary
(or, for a refactor, in the source). All 27 checks fail on the pin (`gate.py checks`). There are no
reference solutions, so a check was never seen to pass before the runs; a task that looks delivered
in the transcript but fails its check is reported as such.

**Arms.** Three headless Claude Code agents (`claude -p`, model alias `sonnet`, the same tools, no MCP
server except TreeYard's in arm `treeyard`), one per task, started at the same moment, each with its
own warm cargo target directory. The prompt is `[arm block] PREAMBLE task`.

- `git`: one `git worktree` and branch per agent. When all three have stopped, the runner merges the
  branches into main in order (`git merge --no-ff`). A merge that stops with conflicts goes to one more
  agent session in the main checkout (it stands for the person who merges by hand). Then
  `cargo test --all-features` on main; if it fails, one fix session, then the test again.
- `treeyard`: `treeyard init`, `serve`, land test `cargo test --all-features`, then
  `treeyard plan TASKS --save` with the default order (`files`), then the three agents with the native
  tools (`treeyard mcp --tools native`), the block that `treeyard connect` writes
  (`bench/t2/block-bn.md`) and one line that names the agent's task id. An agent whose task comes after
  another waits inside `start`. At the end main is cloned from the server and tested.

**Measures.** Per run:

- `seconds`: from the start (arm `treeyard`: just before `plan`; server setup is not counted) until
  the final test of main has ended (arm `git`: after the fix session, if any).
- `interventions`: what a person would have had to do. Arm `git`: every merge that stopped with
  conflicts, a red main after the merges, a branch without a commit. Arm `treeyard`: every task that
  is not landed when its agent stops, a red final main. Both: an agent stopped by the 25-minute limit.
- `delivered`: checks that pass on the final main; `green`: the final test; `cost_usd` and `tokens` of
  all sessions (the resolve and fix sessions included).

**Series.** One run per set and arm, 20 runs; the order of the two arms within a set is drawn with a
fixed seed. The pilot (set `pilot`, both arms) is not counted and may lead to fixes of the runner, not
of the tasks' texts or checks. A run that the runner itself breaks (not an agent) is repeated and the
break is noted.

**Gate** (from the plan document): the planner passes when, over at least 10 sets, the median of
`seconds` in arm `treeyard` is at most 75% of the median in arm `git`, and the sum of interventions
is lower. `delivered` is reported next to it; a set where one arm delivers fewer tasks is named.

**Early stop.** After both arms of the first 5 sets: if the median of `treeyard` is above the median of
`git`, the series stops and the gate is not passed (reaching 75% over 10 sets would need the last five
to reverse the first five). A budget of 40 USD at list prices also stops the series.

**What this cannot show.** One run per cell: single sets are anecdotes, only the medians over sets
count, and a difference of a few percent is noise. The merging person is an agent, which is faster
than a person, so arm `git` is flattered on time. The tasks are small (minutes); one model; one
repository; a 4-core machine on which three cargo builds compete. The order rule `files` and the file
kinds of the planner were chosen after looking at the plans of these sets, before any agent ran.

## Commands

```sh
cargo build --release
python3 bench/plan_gate/gate.py setup  --scratch S     # clone at the pin, warm target (about 2 GB)
python3 bench/plan_gate/gate.py checks --scratch S     # 27 checks fail on the pin
python3 bench/plan_gate/gate.py run --scratch S --set pilot --arm git
python3 bench/plan_gate/gate.py series --scratch S --budget 40
python3 bench/plan_gate/gate.py report
```

Run files: `results/<set>-<arm>.json`; the plan and the final test log: `results/logs/<set>-<arm>/`. The
agents' transcripts stay in the scratch directory (`runs/<set>-<arm>/*.jsonl`): they list the account's
plugins and ids, so they are not in the repository.

## Result

20 counted runs on 2026-12-26, one per set and arm, three agents each (`claude-sonnet-5-6`), no agent
stopped by the limit, no run repeated. The early stop did not apply (after 5 sets the medians were
112 s and 123 s). `python3 bench/plan_gate/gate.py report` prints this table from `results/`:

| Set | git s | TreeYard s | git interv. | TY interv. | git delivered | TY delivered | git USD | TY USD | Plan |
|---|---|---|---|---|---|---|---|---|---|
| s01 | 124 | 119 | 2 | 0 | 3/3 | 3/3 | 0.73 | 0.50 | t1, t2, t3 in a row |
| s02 | 123 | 119 | 2 | 0 | 3/3 | 3/3 | 0.80 | 0.50 | in a row |
| s03 | 127 | 112 | 2 | 0 | 3/3 | 3/3 | 0.67 | 0.42 | in a row |
| s04 | 113 | 109 | 2 | 0 | 3/3 | 3/3 | 0.62 | 0.45 | t2 after t1, t3 at once |
| s05 | 110 | 105 | 2 | 0 | 3/3 | 3/3 | 0.80 | 0.52 | in a row |
| s06 | 147 | 171 | 2 | 0 | 3/3 | 3/3 | 0.81 | 0.62 | in a row |
| s07 | 128 | 185 | 1 | 0 | 3/3 | 3/3 | 0.87 | 0.67 | in a row |
| s08 | 79 | 106 | 1 | 0 | 3/3 | 3/3 | 0.51 | 0.47 | t1 and t2 after the refactor t3 |
| s09 | 65 | 93 | 0 | 0 | 3/3 | 3/3 | 0.45 | 0.48 | all at once |
| s10 | 131 | 152 | 2 | 0 | 3/3 | 3/3 | 0.71 | 0.47 | refactor t3, then t1, then t2 |

| | git worktrees | TreeYard with the plan |
|---|---|---|
| Median seconds to a green main | 124 | 116 (ratio 0.93) |
| Mean seconds | 115 | 127 |
| Sets where it was faster | 5 | 5 |
| Interventions | 16 (all merges that stopped with conflicts) | 0 |
| Tasks delivered, final main green | 30 of 30, 10 of 10 | 30 of 30, 10 of 10 |
| Cost at list prices (USD), tokens | 6.98, 9.3 M | 5.10, 9.1 M |

**Verdict by the rule.** The median time is 93% of git's, not 75% or less: the gate is not passed.
Interventions fell from 16 to 0, so that half of the rule holds.

**Reading.**

- The time is the same within what one run per cell can tell. The tasks are short: in arm `git` the
  three agents work at once and all are done after 41 to 81 s; the merges, the resolve sessions and the
  final test take another 37 to 73 s in the sets with a conflict. In arm `treeyard` the plan put the tasks of 7
  sets in one row, so the run is three tasks one after another, each with its land test.
- Where nothing meets (`s09`) TreeYard was slower, 93 s against 65 s: every agent's `land` runs the
  whole test suite on the rebased change, and git tests main once.
- Every set whose tasks meet by design needed 1 or 2 conflicted merges in arm `git` (16 in 9 sets); a
  resolve session took 17 to 42 s (mean 28 s) and all 16 ended with the work of both sides and a
  green main.
- With the plan, `land` answered with a conflict in one set only: `s04`, where the plan left
  `cfg-short-hex` at once with the two tasks it meets in `config.rs` (its guessed file was
  `palette.rs`). The agents settled it themselves.

**Outside the rules** (decided after the series; a hint, not a result):

- How long the merging person takes decides the verdict on time. With the resolve session's time
  replaced by H seconds per conflicted merge, git's median is 121 s at H = 30, 181 s at H = 60 (ratio
  0.64) and 301 s at H = 120 (ratio 0.38). The ratio reaches 0.75 at about H = 47 s. The rules say
  that the agent standing for the person flatters arm `git`; this is by how much it matters.
- TreeYard without a plan (arm `native`, 10 more runs: the same server, tools and land test, every
  agent starts at once): median 119 s, 0 interventions, 30 of 30 delivered, 5.91 USD, 11.8 M tokens.
  So the fall from 16 interventions to 0 comes from the server (an agent whose `land` conflicts gets
  its own conflict back and settles it), not from the plan. What the plan changed against no plan:
  `land` replies with a conflict in the transcripts fell from about 40 to 4 (a reply can be counted
  twice), cost from 5.91 to 5.10 USD, tokens from 11.8 M to 9.1 M; the time did not change (119 s and
  116 s).

**What it means for stage 1.** With three agents and tasks of about a minute, the plan does not make
main green sooner; it trades conflicts for waiting at the same time and about 14% less cost than
TreeYard without it. The part a person feels, no merge to do by hand, comes with TreeYard's `land`
with or without the plan. Not measured: tasks of many minutes (where a wait costs more and a conflict
may too), a person at the merge, more than one repository.

Cost of everything: 18.79 USD at list prices (pilot 0.81, series 12.08, arm `native` 5.91), on a
subscription. All 90 task checks of the 30 runs passed, and no check or task text was changed after
the rules.

## Stage 1a: land tests on the disjoint set (2026-12-26)

Check of the plan document: the set whose tasks do not meet (`s09`) must not be slower on TreeYard than
on git (65 s in the series), with a green main. Tried: `land_retest_disjoint = false` (a passed land test
stands when main moved only in other files), arm `native-keep`, one run, `results/1a/`.

| Run | Seconds | Land test rounds per agent | Delivered, main |
|---|---|---|---|
| git (series) | 65 | none (one test of main at the end) | 3/3, green |
| TreeYard with the plan (series) | 93 | 1, 2, 2 | 3/3, green |
| TreeYard without a plan (series) | 92 | 1, 3, 1 | 3/3, green |
| TreeYard without a plan, proof kept | 95 | 1, 1, 1 | 3/3, green |
| TreeYard without a plan, landing mode `optimistic` | 80 | none (the server tests main after the lands) | 3/3, green |

**Not met.** In this run the three lands ended about 20 s apart, no land met a moved main, so the setting
never had to act, and the run still took 95 s. The repeated rounds of the series (10 to 23 s more for one
agent) are therefore not what makes the set slower. From the tool calls of the transcripts: an agent's
`land` takes 7 to 17 s (sync, rebase, one run of the test suite), which git's agents do not pay, and the
agents' own first build and test took 19 to 37 s against 20 to 22 s on git in this run. One run per
cell: the 30 s between the arms is larger than the spread between the three TreeYard runs (92 to 95 s),
but git has a single run.

What would remove the `land` cost is one test per batch of lands instead of one per land. Landing mode
`optimistic` does that today (lands move main, main is tested afterwards, a failing change is found by
bisect and reverted); it was not run in the series.

**Landing mode `optimistic`** (arm `native-opt`, one run, no code change: `[landing] mode = "optimistic"`
with the same test command, no land test). The clock stops when the server's own test has passed every
landed change. 80 s against 65 s on git: closer, still not met in this run. No change was reverted; the
server tested main twice for three lands. The three agents ran 48, 50 and 76 s; the slow one ran the
test suite three times by its own choice (23, 9 and 14 s), which is the agent, not the server. With one
run per cell this does not say whether the two arms differ: that needs repeats of both.

**Repeats** (three more runs of each arm on `s09`, `results/1a/rep1` to `rep3`; with the earlier run of
each, four per arm):

| Arm | Seconds, four runs | Median | Mean | Delivered, main | USD |
|---|---|---|---|---|---|
| git | 62, 65, 68, 84 | 66 | 70 | 12/12, green 4 of 4 | 1.38 |
| TreeYard without a plan, `optimistic` | 67, 80, 86, 89 | 83 | 80 | 12/12, green 4 of 4 | 1.41 |

**Still not met**: TreeYard is about 17 s slower at the median (11 s at the mean); the ranges overlap and
one run of each arm is on the other's side. The server passed every landed change and reverted
nothing. In three of the four TreeYard runs the agent of the first task took 76 to 88 s while the
other two took 37 to 50 s; in git the slowest agent took 45 to 68 s. In the two TreeYard transcripts
that were kept, that agent ran the test suite once more after `land` had answered `landed` (its reply
says `dir now holds main with your change`), 12 to 14 s that git's agents do not spend because they
commit and stop. Whether that is the whole difference was not tested.
