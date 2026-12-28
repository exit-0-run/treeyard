# The conflict resolver with a model: ten changes on click

One small run that answers two questions about `[merge.resolver]` with a model behind it
(`examples/resolvers/claude.py`): what does a resolved conflict cost, and does the rule "a model's
answer lands only after `verify` passed" keep main right?

## Rules (2026-12-27, written before the run with the model)

**Repository.** pallets/click at the pin of `bench/t2/dev/repos.json`, chosen because `verify` is worth
what the repository's tests are worth: click's own suite has about 2 400 tests and
runs in under 3 s.

**Changes.** The ten reference patches of the `heavy` set (`bench/t2/dev/tasks/click/heavy`): feature-sized
tasks, eight of them edit `src/click/core.py`. No agent writes code in this run: the patches are known
to be right one by one (the kit's oracle run), so every loss on main is the resolver's or the merge's.
All ten changes are opened from the same main, as ten agents that started together would leave them.

**Run.** `python3 bench/resolver_model/run.py --scratch S`: the changes land one after the other, in
the set's order, each with `resolve_conflicts`. Resolver: `claude.py --model sonnet` (it sends the
three sides of each conflicted file and takes the reply as the whole merged file). `verify`: click's
suite with `-x`. One run. The model calls stop at 20 USD of list price (`--cap-usd`); they run on a
subscription, so the figure is notional. The run sets `CLAUDE_CODE_MAX_OUTPUT_TOKENS=64000`: `core.py` is
about 37 000 tokens and the resolver writes whole files.

**Free checks before it.** `run.py --stub` (no model: the stand-in answers with the landing change's
side of each file). It must end with no resolver answer on main that drops another change's work. Then a pilot with
the model on the first three changes (`--tasks 3`: one conflicting land), not counted.

**Measures.**

- per land: status, conflicted files sent, model calls, seconds, verify result;
- per model call: input and output tokens, list price, seconds;
- on the final main: click's suite, the ten hidden task tests, the nine hidden tests for pairs of tasks.

**What counts as what.** This is a description, not a gate: one run, ten changes, one model.
"Cost per conflict" is the list price of all model calls divided by the lands that asked the resolver.
A resolver answer is "wrong on main" when it landed and a hidden test of a landed task fails that
passes when the same patches are merged by hand (the kit's `resolved-k.patch` order, 10 of 10 and 9 of 9).

## Result (2026-12-27)

`results/run.json` (the counted run), `results/pilot.json`, `results/stub.json`.

| Ten changes, landed one after the other | |
|---|---|
| Landed without a conflict | 4 |
| Conflicting lands that asked the resolver | 6 (11 files sent: `core.py` 5 times, `termui.py` 4, `formatting.py`, `docs/prompts.md`) |
| Landed with the model's merge, after `verify` passed | 3 |
| `verify` passed, land held as `undoes` (the merge removed lines another change had landed) | 3 |
| `verify` failed | 0 |
| List price of the 11 model calls | 12.08 USD: 2.01 USD per conflicting land, 1.10 USD per file |
| Time in the model | 1 566 s: 4 to 6 minutes per conflicting land that held `core.py` (about 4 minutes for that file alone), 34 s for the one that did not |
| `verify` (click's suite) | 3.1 to 3.3 s per run |

On the final main (7 of 10 changes): click's suite is green, the hidden tests of all 7 landed tasks
pass, and so do the 4 pair tests whose two tasks both landed. The other 5 pair tests need one of the 3
held changes. **Nothing the resolver landed was wrong by these tests.**

What it shows, within one run:

- **`verify` alone would not have been enough.** In 3 of 6 conflicts the model's file passed click's
  2 400 tests and still dropped lines that another change had landed (5, 5 and 1 lines). The `undoes`
  hold stopped all three; the owner gets the list and decides. Looked at afterwards (below): two of
  the three were real losses, one was a false alarm. In the pilot the same conflict (`h3`) was held
  once, with a merge that routed the prompt around the refactor's class, and landed clean in the counted
  run: the model's answer differs from call to call.
- **This resolver is slow and dear because it rewrites whole files.** `core.py` is 149 KB; each call
  wrote about 52 000 tokens and took 4 minutes, for a conflict of a few lines. The CLI reported 560 000
  to 710 000 input tokens per call, also for a 9 KB file, so most of the input is not the three sides.
  The price per `core.py` call was 1.22 to 3.34 USD. A resolver that sends and gets back only the
  conflicted regions would cost a fraction; `claude.py` is an example of the protocol, not that tool.
- **Resolving lands wait for each other**: the six conflicts took 26 minutes one after the other, while
  the four clean lands took under 0.1 s each.

### The three held merges, looked at afterwards

Each held tree was tested as it stood: click's suite, the hidden tests of the tasks it holds, and the
hidden pair tests whose two tasks it holds.

| Held change | Lines of other changes it removed | Its own hidden test | Pair test with the refactor `h1` | Verdict |
|---|---|---|---|---|
| `h7-byte-size` | 5 (`core.py`, `termui.py`) | passes | `i7` fails | a real loss |
| `h8-choice-menu` | 5 (`termui.py`) | passes | `i1` fails | a real loss |
| `h9-help-theme` | 1 (`core.py`) | not run | not run | a false alarm, by reading |

- `h7` and `h8`: the model's `termui.py` drops parts of the prompt refactor `h1` that the hand-merged
  reference keeps: in `h8` the prompt is built without the refactor's `PromptText(...).render()` in one
  place, in `h7` the import of its `_format_default` is gone. click's 2 400 tests pass and the task's
  own test passes; only the test that uses both tasks together fails
  (`test_prompt_text_shows_enum_names_like_the_prompt`, `test_prompt_text_shows_sizes_like_the_prompt`).
  With `verify` as the only gate both would be on main.
- `h9`: the one line is the `return` of `Option.get_help_record`, which the task itself has to change
  to style the bracket. The merged function still calls the refactor's `get_help_spec` and
  `append_help_extra`. Its tests could not be run afterwards: a later `land` call of mine rebased the
  change onto the final main, where it conflicts with `h10`.

So in this run the hold was right twice and cautious once, and it caught what the repository's tests
did not.

Free checks before the run: `--stub` (answers with the landing side): 5 of 6 conflicts failed `verify`,
1 passed it and was held as `undoes`; nothing wrong reached main. Pilot (`--tasks 3`): 3.70 USD, one
conflict, held.

Not measured: live agents (the changes are reference patches), repeats, a repository with weak tests.
A second model: below.

## Second run, another model: rules (2026-12-28, written before the run)

The same script, pin, ten changes, order, `verify` and reply limit; only the model changes:
`python3 bench/resolver_model/run.py --scratch S --model opus --cap-usd 40`. One run, no pilot (the
plumbing is the first run's). The cap is higher because the list price per token is higher.

It asks one thing: does a stronger model also write merges that pass click's suite and still remove
lines another change had landed? Counted the same way as the first run. Each held change's tree is
tested as it stands (suite, its own hidden test, its pair tests) before any further call touches it.
Whatever comes out is reported here next to the first run, also if it weakens the first run's point.

## Second run: result (2026-12-28)

`results/run2-opus.json`.

| Ten changes, landed one after the other | Run 1 (`sonnet`) | Run 2 (`opus`) |
|---|---|---|
| Landed without a conflict | 4 | 4 |
| Conflicting lands that asked the resolver | 6 | 6 |
| Landed with the model's merge, after `verify` passed | 3 | 2 |
| `verify` passed, land held as `undoes` | 3 | 3 |
| `verify` failed | 0 | 0 |
| The resolver failed | 0 | 1 (`h7`: the CLI refused the call as too long, see below) |
| Model calls, list price | 11, 12.08 USD | 8 answered, 33.32 USD |
| Time in the model | 1 566 s | 1 354 s |

On the final main of run 2 (6 of 10 changes): click's suite is green, the hidden tests of the 6 landed
tasks pass, and so do the 2 pair tests whose two tasks both landed. Nothing the resolver landed was
wrong by these tests, as in run 1.

The three held trees, each tested as it stood (suite, hidden tests of the tasks it holds, pair tests
whose two tasks it holds):

| Held change | Lines of other changes it removed | Suite | Its own hidden test | Pair tests it holds | Verdict |
|---|---|---|---|---|---|
| `h3-secrets` | 2 (`termui.py`) | green | passes | `i2` passes; none exists with the refactor `h1` | no loss by the tests; the call goes back through the old helper |
| `h8-choice-menu` | 2 (`termui.py`) | green | passes | `i1` fails | a real loss, the same one as in run 1 |
| `h9-help-theme` | 1 (`core.py`) | green | passes | `i3` passes | a false alarm, as in run 1 |

- `h8`: the stronger model made the same mistake as the first. `prompt()` calls the old helper
  `_build_prompt` again instead of the refactor's `PromptText(...).render()`, and the task's new
  behaviour (the menu, enum names) sits in that helper. `click.PromptText` used directly then shows
  `Color (Color.RED, Color.GREEN) [Color.GREEN]: ` where the hand-merged reference shows
  `Color (RED, GREEN) [GREEN]: `. click's 2 405 tests pass, the task's own test passes, only the pair
  test `i1` fails.
- `h3`: the same shape (the call site goes back to `_build_prompt`, the hiding of the default is done
  there), but the helper still ends in `PromptText(...).render()` and no test of the set tells it from
  the reference. In run 1 this change landed clean.
- `h7` got no answer: the CLI refused the call ("the request is ~1067822 tokens (limit 1000000)").
  The CLI itself put the three sides of `core.py` at about 120 000 tokens of that; the rest is what it
  adds on the machine of the run (system prompt, tool definitions). The same is behind the 600 000 to
  950 000 input tokens of every other call, and so behind most of the price in both runs: **the cost
  figures describe this CLI set-up, not the price of resolving a conflict.**

Both runs together: 12 conflicting lands, 11 answered by a model. 6 answers passed click's suite and
removed lines another change had landed; the `undoes` hold stopped all 6. Looked at afterwards, 3 of
the 6 were real losses (a pair test fails), 2 were false alarms and 1 is not told apart by any test.
The 5 answers that landed were right by every hidden test. Two runs, two models, one repository,
reference patches: a description, not a rate.
