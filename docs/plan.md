# Plan: what runs at once, what comes one after another

`treeyard plan` takes a list of tasks in plain text and the repository on the server, and says before
any agent starts which tasks can run at once and which must wait for another. It is made for two or
three agents on one repository. It uses no model and opens no connection: the files of a task are
guessed from the words of its text with the server's symbol and search indexes.

What exists is the planner, the start of an agent by task (below), a check of the guessed files against
two task sets ([How good the guesses are](#how-good-the-guesses-are)) and the gate with three agents in
[bench/plan_gate](../bench/plan_gate/README.md). Its result (2026-12-26, 10 sets of 3 tasks on
a small Rust command-line tool): with the plan main was green in a median of 116 s against 124 s on git worktrees, with 0
merges left to a person against 16; the gate asked for 75% of git's time, so it did not pass. TreeYard
without a plan also had 0; the plan cut conflicts at `land` and cost, not time.
Earlier series with hand-made plans that started agents in waves (branch `plan-waves`,
`bench/t2/dev/plan-runs/`) did not show a win over git without a plan.

## From a task list to a plan

```sh
treeyard plan tasks.md --agents 2 --save --order symbols
```

`tasks.md` (one task per list item, or per paragraph when there is no list; headings are skipped):

```
- t1: Give `prompt` a `max_attempts` argument: after that many empty answers it returns the default.
- t2: `wrap_text` must keep paragraphs apart (a blank line stays a blank line).
- t3: Refactor termui: move `prompt` and `confirm` into a new class Prompter, keep the functions as thin wrappers.
- t4: echo() gets a `file` argument like print.
- t5: `prompt` gets a `hide_input` flag.
- t6: Write the release checklist.
  paths: RELEASING.md
```

Output (the fixture of `tests/plan.rs`, run on 2026-12-26):

```
wave 1 (4 tasks, start at once)
  t2 [agent-2]: `wrap_text` must keep paragraphs apart (a blank line stays a blank line).
      files: pkg/formatting.py (defines wrap_text), tests/test_all.py (mentions wrap_text)
  t3 [agent-1]: Refactor termui: move `prompt` and `confirm` into a new class Prompter, keep the functions
      files: pkg/termui.py (defines confirm), tests/test_all.py (mentions prompt)
  t4 [agent-2]: echo() gets a `file` argument like print.
      files: pkg/utils.py (defines echo)
  t6 [agent-2]: Write the release checklist.
      files: RELEASING.md (given)
wave 2 (1 task, start when the tasks they come after have landed, or build on them)
  t1 [agent-1]: Give `prompt` a `max_attempts` argument: after that many empty answers it returns the defa
      after t3: pkg/termui.py
      files: pkg/termui.py (defines prompt), tests/test_all.py (mentions prompt)
wave 3 (1 task, start when the tasks they come after have landed, or build on them)
  t5 [agent-1]: `prompt` gets a `hide_input` flag.
      after t1: pkg/termui.py#prompt
      files: pkg/termui.py (defines prompt), tests/test_all.py (mentions prompt)
agent-1: t3, t1, t5
agent-2: t2, t4, t6
saved: an agent starts its task with start (or open_change) task = <id>
```

| Option | Meaning |
|---|---|
| `TASKS` | the file; `-` reads stdin. Without it the command prints the saved plan with the state of each task |
| `--agents N` | gives each task an agent (`agent-1` ...): a schedule in which the agent that did a task continues with the task after it |
| `--save` | keeps the plan on the server (it replaces the last one). Only a saved plan steers `start` |
| `--order files\|symbols\|refactors` | the rule that puts two tasks in order (below); default `files` |
| `--json`, `--after-json` | the whole reply, or only `{"after": {TASK: [TASK, ...]}}`, the plan file of `bench/t2/t2.py run --plan` |

The operations are `plan` (`text` or `tasks`, `agents`, `save`, `order`) and `plan_status` (`task`); see
[api.md](api.md).

### The task list

- An item may start with its id: `t1: ...`, `h3-secrets: ...` (a first word that ends in a colon and
  holds a digit, `-` or `_`). Without one the ids are `t1`, `t2`, ... by position.
- A line `paths: a, b/` under a task gives its files (globs as in `open_change`). Nothing is guessed for
  that task, and these files always order it against other tasks that have them. A path that names no
  file of main is taken as a file the task adds.
- A line `after: t1, t2` puts the task after those tasks whatever the files say. A cycle is an error.

### How the files are guessed

From the task text, on main as it is when the plan is made:

| Evidence (`why`) | From |
|---|---|
| `named` | a token that is a path or a file name of the repository (`src/click/termui.py`, `termui.py`) |
| `defines X` | an identifier in backticks or shaped like code (`a_b`, `aB`, `a.b`, `a()`): the files that define it, by the symbol index (Rust, Python, Go, JavaScript, TypeScript) |
| `mentions X` | the files that hold that identifier as a whole word, by the search index; an identifier in more than 25 files counts for nothing |
| `name matches X` | a plain word of four letters or more that is a file's name without its extension, or a directory |

Each piece of evidence adds a score that falls with the number of files it points at. A task keeps up to
6 source files that score at least 2.0 and at least 40% of its best file, and up to 2 files of each other
kind. A file is `test`, `doc`, `other` or `source` by its path: `tests/`, `test_*`, `*_test`, `*.test.*`,
`*.spec.*`; `.md`, `.rst`, `.txt`, `docs/`; settings, lock files and data (`.yml`, `.json`, `.toml`,
`.lock`, ..., and names without an extension); everything else is source.

### What puts two tasks in order

| `--order` | Two tasks are put in order when |
|---|---|
| `files` (default) | they share a guessed source file |
| `symbols` | both name the same function or method of a file (`because`: `path#name`), or one of them is a refactor and they share a source file |
| `refactors` | one of them is a refactor and they share a source file |

Under every rule a file given with `paths:` orders the tasks that have it, and test, documentation and
other files order nothing. A task is a refactor when its text holds one of: refactor, restructure,
reorganize, extract, rename, move, split (and the Polish przenieś, wydziel, rozbij, refaktor). The
refactor goes first; otherwise the order is the order of the list. A dependency that another one implies
is dropped. Tasks that share a source file and still run at once are listed in `beside`: a merge of the
two can still conflict there.

Which rule: `files` is made for two or three agents, where the tasks that meet in a file are few and
putting them in a row costs little. With more agents it turns into one long row: on the 10 feature-sized
tasks of the click set `heavy`, `files` gives 7 waves because `core.py` is in most tasks, `symbols` 5
waves in two chains, `refactors` 3. `symbols` needs task texts that name functions. In the gate's sets, with
tasks written from the command line's side, it missed real meetings (three flags added to one struct
name no shared function) and saw false ones (the subcommands `grow`, `plant` and `render` are also
function names); that is why it is not the default.

## Starting a task

With a saved plan an agent starts by task id. In native mode (`treeyard connect`, `treeyard mcp --tools
native`) the tool is `start {"task": "t1"}`; over the API it is `open_change {"task": "t1"}`. The
intent defaults to the task's text and the declared paths to its guessed source files.

| The tasks it comes after | What the start does |
|---|---|
| all landed (or none) | opens the change on main |
| one has not landed, and its open change holds edits | opens the change on top of that change (`built_on`): the agent sees its edits so far. `land` answers `waiting` until that change has landed and then rebases onto main |
| one has not landed and has sent no edits; or two or more have not landed | opens nothing: `status: wait` with `waiting_for` |

The native `start` waits up to 45 seconds for this to change (`TREEYARD_START_WAIT_S`) before it answers
`wait`; the agent then calls `start` again with the same task. Tell each agent its task id in its prompt,
for example "Your task is t1 of the plan: call start with task t1."

`plan_status` (or `treeyard plan` without a file) gives each task's state: `landed`, `open` (with its
changes), `ready` (with `stack_on` when it would build on an open change) or `waiting`. A task counts
as started or landed through changes opened with `task` since the plan was saved; a new `--save` starts
every task fresh. The landed change keeps `task`.

Limits of building on an open change: a native agent sends its edits when it calls `sync` or `land`, so
the task after it usually starts when the first one lands, not earlier. The workspace daemon
([workspaces.md](workspaces.md)) and API mode send edits as they are made.

## How good the guesses are

`bench/plan_guess.py` compares the guessed source files of every task of a bench/t2 set with the files
its reference patch edits. Run on 2026-12-26 on click at the pin of `bench/t2/dev/repos.json`
(`cf19179e`), one `plan` call of about 1 second for 10 tasks, release build:

```sh
treeyard init --data D --from CLICK_AT_THE_PIN && treeyard serve --data D &
python3 bench/plan_guess.py --tasks bench/t2/dev/tasks/click/heavy
python3 bench/plan_guess.py --tasks bench/t2/dev/tasks/click/mixed
```

| Set | Tasks | Guessed and edited | Guessed, not edited | Edited, not guessed | Waves `files` | Waves `symbols` |
|---|---|---|---|---|---|---|
| `heavy` (prompts of 1 to 3 KB that name files and functions) | 10 | 21 | 2 | 8 | 7 | 5 |
| `mixed` | 10 | 15 | 6 | 0 | 8 | 4 |

Of the 8 missed files of `heavy`, 6 are `src/click/__init__.py` (a new name exported there). The task
prompts of these sets are long and name functions and often files; a one-line task in everyday words
gives the planner less, and a task with no file found is printed with `files: none found`. The
`heavy` result and the plans of the sets of `bench/plan_gate` were looked at while the
ordering rule and the file kinds were chosen (not the scores). Neither says anything about time or
conflicts saved: that is what `bench/plan_gate` measures with agents.

Tests: `tests/plan.rs` (guesses, order, start by task, native `start`, the command) and the unit tests
in `src/plan.rs`.
