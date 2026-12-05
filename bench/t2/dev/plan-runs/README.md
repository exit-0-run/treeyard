# Plan series on `heavy`: result (2026-12-05)

Rules and cells: [PREREGISTRATION.md](PREREGISTRATION.md). Run files: [`results/`](results/) (15 counted runs,
repetitions 41 to 43, and the pilot, repetition 40). Every run: status done, green suite, 9/9 integration
tests, model `claude-sonnet-5-5`, one binary; no conflict left for a human (`interventions` 0; the pilot had 1). Cell A's runner handed 6, 7 and 7
merge conflicts back to agents, which resolved them all. Claude cost at list price, pilot included: 44.74 USD.

| Cell | Tokens M (3 runs) | mean | Claude USD | mean | Wall s | mean | Tasks on main | Conflicts |
|---|---|---|---|---|---|---|---|---|
| A | 5.49, 5.87, 6.27 | 5.87 | 2.68, 2.79, 2.99 | 2.82 | 222, 236, 297 | 251 | 29/30 | 6, 7, 7 (runner's merge) |
| A2 | 6.81, 6.98, 9.56 | 7.79 | 2.89, 3.02, 3.42 | 3.11 | 126, 132, 153 | 137 | 28/30 | 9, 12, 12 (integrate) |
| BN | 7.30, 6.33, 6.95 | 6.86 | 2.96, 2.66, 2.85 | 2.83 | 141, 123, 133 | 132 | 28/30 | 9, 11, 13 (land) |
| A2+plan | 5.21, 5.60, 5.41 | 5.41 | 2.66, 2.70, 2.59 | 2.65 | 164, 190, 137 | 164 | 27/30 | 5, 7, 6 |
| BN+plan | 5.71, 5.61, 5.61 | 5.64 | 2.55, 2.53, 2.60 | 2.56 | 151, 165, 147 | 154 | 30/30 | 7, 8, 8 |

**Rule 1 (each run at most 0.80 of the cheapest cell without a plan): no plan cell wins.** The baseline is A
(5.87 M tokens, 2.82 USD); the thresholds are 4.70 M and 2.26 USD. A2+plan is at 0.92 of A's tokens and 0.94 of
its cost, BN+plan at 0.96 and 0.91: differences of that size are not established by three runs. A2+plan also has fewer tasks on main than A
(27 against 29).

**Rule 2 (the plan inside an arm, no verdict):** A2+plan / A2 = 0.69 in tokens and 0.85 in cost (0.78 in tokens
without A2's run of 9.56 M); BN+plan / BN = 0.82 and 0.91. In both arms every plan run used fewer tokens than
every run of the same arm without a plan, and conflicts fell by 30 to 45 %. Three runs per cell cannot tell the two ratios apart, so these runs neither show that the gain needs the
server nor that it does not.

Also seen: the plan costs wall time in its own arm (A2 137 to 164 s, BN 132 to 154 s; the waiting adds up to
177 to 206 agent-seconds per run), and both plan cells are still much faster than A (251 s). BN+plan is the
only cell with all 30 tasks on main; with three runs that is an observation. No task started before the task
it waits for was on main.

Lost tasks: almost all are h7 (byte size). It failed its hidden test in all three A2+plan runs, in two of
three A2 runs, two of three BN runs, in no counted BN+plan run and in the BN+plan pilot; cell A lost h9 once.
A green suite and 9/9 integration tests do not mean every task was delivered.

A2's run of 9.56 M tokens (r43) is counted. An outside reading of its transcripts (Codex `gpt-6.1-sol`, not
re-checked here): the h6 agent integrated conflict markers into main after a failed `sed` whose test status a
pipe hid, and four other agents spent 6.65 M tokens repairing what they inherited.

An independent recount of all run files by Codex `gpt-6.1-sol` gave the same table and the same reading of
both rules; its corrections (hand-backs in A, A's mean, the h7 pattern, the wording about the spread) are in
this text.

What this does not show: anything about another plan (this one leaves h3/h7/h8, h5/h8, h6/h9, h6/h10
unordered), about longer tasks, or about differences of a few percent.
