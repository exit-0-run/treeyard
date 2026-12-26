# Planner gate: three agents on git-bonsai, git worktrees against TreeYard with the plan

The gate of stage 1 of the on-prem plan: does the task planner, with two or three agents, bring main
to green sooner and with fewer interventions than git worktrees with a merge at the end?

Result: at the end of this file, once the series has run. The rules below were written and committed
before the pilot and before any counted run.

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
