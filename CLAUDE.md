# treeyard — working notes

Version control server for agent swarms (Rust, single binary). Notes for coding agents working on this repo.

## Commands

- `make check`: `cargo fmt --check`, `clippy -D warnings`, `cargo test`, `make bench-test`. Run before every commit. `make release`.
- Benchmarks: `make bench-cow`, `make bench-quick` (minutes) or `make bench` (about 3 h, ~70 GB scratch peak), both
  with `BENCH_DIR=<scratch>`; optional `BENCH_OSS=<dir with clones>`, `BENCH_REPOS`, `BENCH_N`.
  Results are JSON in `$BENCH_DIR/results`; docs/benchmarks.md quotes them with the commands.
- Rust: Homebrew `rustup` (`/opt/homebrew/opt/rustup/bin`, not on PATH); the Makefile finds it (`CARGO`).
- Run: `treeyard init --data D --from REPO [--history N]`, `treeyard serve --data D [--tls-cert PEM --tls-key PEM]`, `treeyard call <op> '<json>'`, `treeyard mcp --url URL --agent NAME [--tools agent|all|native]` (its own tool `checkout`; CLI `treeyard checkout CH [--into DIR]`),
  `git clone http://127.0.0.1:7420/git`, `treeyard mirror --data D --remote URL`, `treeyard connect [--harness all] [--agents N] [--mirror] [--native]`, `connect status`, `disconnect [--purge]` (docs/connect.md; state in `.git/treeyard/`).
- Workspaces (node side, `TREEYARD_HOME`, default `~/.treeyard`; docs/workspaces.md): `treeyard workspace create NAME
  [--setup CMD] [--layer DIR=LOCK] [--copy-from DIR] [--paths a/,b/] [--from-dir PATH]`, `list`, `sync`, `land`, `exec NAME [-- CMD]`, `env`, `path`,
  `remove [--abandon]`, `restore NAME --to N`, `gc`, `mirror NAME --into DIR`; repo config `.treeyard/workspace.toml`; `treeyard daemon [--gc-every H]`; `workspace-hook create|remove` (docs/orchestrators.md).
- Plan (docs/plan.md): `treeyard plan TASKS.md [--agents N] [--save] [--order files|symbols|refactors] [--json|--after-json]`
  (no file: the saved plan and task states); agents start with `start {task}` / `open_change {task}`.
  `python3 bench/plan_guess.py --tasks bench/t2/dev/tasks/click/heavy` (server on a click clone at the pin).
  Gate with agents: rules and result in bench/plan_gate/README.md (the kit is not in the repository).
- Coordination (docs/coordination.md): `<data>/treeyard.toml` (template written by `init`).
  `treeyard replay ... [--config TOML] [--intents] [--wave-base]`. `MERGIRAF=/path cargo test --test
  coordination` also runs the mergiraf branch of the drivers test.
- Derived data and IAM (docs/derived.md, docs/access.md): `treeyard token create --data D --name N
  [--admin] [--read G] [--write G] [--expires 30d|DATE] [--ops read,land,...]`, `token rotate ID`; clients send `TREEYARD_TOKEN`. `python3 bench/derived.py --repo
  CLONE --dir SCRATCH [--history N] [--only blame,log,grep,symbols,bisect,land]`. Real-repo checks
  (ignored): `cargo test --release --test derived --test xdiff_git -- --ignored` (`TREEYARD_REAL_REPO`).
- Hardening (SECURITY.md): `TREEYARD_FUZZ_SEEDS=300 cargo test --test fuzz_history` (default 12 seeds);
  `python3 bench/scale.py --repo CLONE --dir SCRATCH --tag T [--history N] [--git]`; `bench/grep_stall.py` (docs/benchmarks.md).
- Release and docs: `sh scripts/dist.sh` (dist/ + SHA256SUMS + install.sh; Linux musl needs cargo-zigbuild and zig on
  PATH, docs/install.md); `sh scripts/check-quickstart.sh docs/quickstart.md|README.md [--write]` (runs ```sh blocks in
  an empty dir); `examples/swarm-demo.sh --agents N [--pairs P]`; `treeyard api-doc > docs/api.md`; `python3 scripts/demo-svg.py assets/demo.txt > assets/demo.svg`. `tests/docs.rs` fails when any of these is stale.

## Layout

| File | What |
|---|---|
| `src/model.rs` | Entry, Manifest (im::OrdMap), Changeset (content-addressed), Change, Conflict |
| `src/store.rs` | SQLite: blobs written by agents, changesets, changes, refs, changeset → git commit |
| `src/git.rs` | object ids, loose writes, tree/commit encoding, incremental trees, cat-file readers, lazy object cache |
| `src/merge.rs`, `src/xmerge.rs` | per-path 3-way merge: entry level, then `xmerge` (git's histogram merge in process; the repo) or `diffy` (dry trial merges) |
| `src/safety.rs`, `src/failpoint.rs` | path/size limits, hostile trees, no write through a symlink, loopback check; crash points |
| `src/repo.rs`, `src/conflict_view.rs` | changes, rebase, land, revert, export, read queries; conflicts in replies as regions (marker blocks + context) |
| `src/rpc.rs` | the one operation table (HTTP, MCP and CLI share it) + MCP tool schemas |
| `src/config.rs` | `treeyard.toml`: drivers, landing mode, continuous rebase; gitignore-style globs |
| `src/coord.rs`, `src/undoes.rs` | event bus (poll + SSE), intents, live collisions (trial merge), semantic guard, reviews; `undoes` (removed text of other agents, cached per change; `tests/undoes.rs`) |
| `src/plan.rs` | task planner: task list parser, file guesses (symbols, grep, names), order (`Order`), waves, agent schedule; saved plan, `plan_start` for `open_change` `task` (`tests/plan.rs`) |
| `src/drivers.rs` | merge drivers: union, Cargo.lock per package, mergiraf; regenerate is in `repo.rs` |
| `src/sandbox.rs` | `workspace exec --sandbox`: Seatbelt profile per run (macOS); `bwrap` + hidden `sandbox-init` (proxy bridge, stop) on Linux; clean environment, exit 124/125 (`tests/sandbox.rs`; Linux run: privileged container as root with `bubblewrap` installed) |
| `src/spawn.rs` | the lock around every child start (`LockedSpawn`: `spawn_locked`, `output_locked`, `status_locked`); use it for every new `Command`, never plain `spawn()`/`output()` (macOS pipe leak) |
| `src/resolver.rs` | conflict resolver (`[merge.resolver]`, `land` `resolve_conflicts`): gitai protocol v1 to an outside command, never-send filter, answer validation, verify on the merged tree, proposals; runs outside the repo lock (`tests/resolver.rs`, `examples/resolvers/`) |
| `src/landing.rs` | queue mode (batch test, bisect), optimistic mode (test main, bisect, revert), worker |
| `src/server.rs`, `src/client.rs`, `src/mcp.rs`, `src/main.rs`, `src/githttp.rs` | axum API, ureq client, stdio MCP (+ `checkout` tool, `workspace::checkout`; `tests/checkout.rs`; agent view of replies `src/lean.rs`; native set start/sync/land `src/native.rs`, manifest beside the dir, `tests/native.rs`), CLI; git smart HTTP under `/git` (upload-pack; own receive-pack → `land_push`), `mirror`; `src/connect.rs`: connect/disconnect (project MCP configs, AGENTS.md block, undo records, agent-name pool) |
| `src/tls.rs` | TLS (rustls, ring): `serve --tls-cert --tls-key` through an `axum::serve::Listener` whose handshakes run on their own tasks; client CA file `TREEYARD_CA_FILE` (`agent_builder`; `tests/tls.rs`) |
| `src/cow.rs` | directory clones: APFS `clonefile`, reflink (`FICLONE`), overlayfs mount, hardlink, copy |
| `src/workspace.rs`, `src/daemon.rs`, `src/hook.rs` | node home: bases, workspaces, layers by lockfile hash, ports, `sync`; `notify` daemon; `workspace-hook` (`tests/workspace_hook.rs`) |
| `src/hunks.rs`, `src/share.rs` | one shared directory, many agents: hunk ids, owners (claim, intent, sticky), `depends_on`; `treeyard share join\|sync\|claim` (`tests/share.rs`) |
| `src/replay.rs` | `treeyard replay`: real history in waves of N agents, stale or stacked, checked against git |
| `src/history.rs`, `src/blame.rs`, `src/xdiff.rs` | mainline + changed-path index, `log`; blame cached per (changeset, path); git's Myers diff port |
| `src/search.rs`, `src/symbols.rs`, `src/indexer.rs` | trigram grep index; tree-sitter symbols; eager background indexing |
| `src/bisect.rs`, `src/auth.rs`, `src/audit.rs`, `src/attach.rs` | server-side bisect; API tokens with path globs; audit log; attachments (redacted) → git notes on land |
| `src/apidoc.rs` | docs/api.md from `rpc::tools()`; `GROUPS` must list every operation once |
| `tests/swarm.rs`, `tests/replay.rs`, `tests/best_of_n.rs` | phase-1 gate: 50 agents, merges = `git merge-tree`; synthetic replay (stale, stacked, intents); `group`, `land_one_of` |
| `tests/coordination.rs`, `tests/conflicts.rs` | phase 3 (a)-(f) over HTTP: intents, collisions + SSE, continuous rebase, drivers, landing modes, guard; `keep_conflicted` |
| `tests/git_http.rs`, `tests/git_bridge.rs` | clone/push over HTTP, non-fast-forward, mirror; tree bytes vs git, fsck, trailers, revert, MCP |
| `tests/workspace.rs`, `tests/workspace_lifecycle.rs`, `tests/checkpoints.rs` | create/sync/remove, clone strategies, layers, ports, daemon, CLI; overlay (Linux, root); repo config, gc, mirror, sparse; checkpoints and restore |
| `tests/read.rs`, `tests/mcp_agent.rs`, `tests/derived.rs`, `tests/iam.rs`, `tests/xdiff_git.rs`, `tests/xmerge_git.rs`, `tests/attachments.rs` | `read` line ranges, `max_bytes`, grep `context`; agent tool set over stdio; blame = git blame, log index, grep index = scan, symbols, bisect; tokens and audit; hunks = git diff; merges = git merge-file; notes |
| `tests/hardening.rs`, `tests/fuzz_history.rs`, `tests/old_git.rs` | git < 2.44 merges; kill at 6 failpoints + restart, races, retries, 503, lock, bind, hostile input; random histories = git |
| `bench/bench.py`, `bench/test_bench.py`, `bench/derived.py`, `bench/landbench.sh`, `bench/scion/`, `bench/t2/` | landing load test vs git (`src/bin/landbench.rs`) and vs CarterT27/scion (`run.sh`, `landrace.rs`); phase-0 baseline (worktrees, late conflicts, queue, API) and its unittest; phase-4 blame/log/grep/symbols/bisect vs git; T2 kit (`t2.py`: 30 tasks, worktrees vs connect, 5 agents per T2 set, a set's `set.json` can give more (dev sets `mixed`, `heavy`: 10); arm BN = B with `connect --native`, `block-bn.md`; PREREGISTRATION.md; `bench/t2/dev/`: click sets for tuning the arm B block, `--repo click`, `run --block`) |
| `bench/plan_guess.py`, `bench/plan_gate/README.md` | planner: guessed files vs reference patches of a t2 set; rules and result of the gate with three Claude Code agents (the kit is not in the repository) |
| `tests/docs.rs`, `tests/swarm_demo.rs`, `tests/claude_hooks.rs`, `tests/connect.rs` | api.md, spec, links, demo SVG, README demo table; demo end to end; Claude Code worktree and checkpoint hooks; connect: config snapshots, byte-identical undo |
| `examples/`, `scripts/`, `site/` | swarm demo, Claude Code hooks; dist, install, quickstart check, demo SVG; static landing page (no deploy) |

## Conventions and gotchas

- All state goes through `Repo::with` (one mutex). Landing is serialised by it, so there is no git lock.
- A change's `head` equals `base` while empty, else its only parent is `base`. Stacked on an open change: `land` = `waiting`.
- Keep the commit message across amend, resolve and rebase (`head_message`); replay caught it being dropped.
- New operation: dispatch + `tools()` in rpc.rs, a group in `apidoc::GROUPS`, a name in docs/spec/rpc.md, regenerate docs/api.md.
- Line merges must equal `git merge-file --diff-algorithm histogram` (merge-ort's choice; `diffy` once merged
  cleanly where git conflicts): `xmerge.rs` ports it, `xmerge_git` checks it. Land writes objects, then one SQLite tx, then the ref.
- Cold `manifest`: `ls-tree` of a mapped commit after `MANIFEST_WALK` steps (mapped tree == manifest, always).
- Export is incremental (`write_tree_changed` from the parent commit's tree); `verify_export` compares it
  with a full `write_tree`. A shallow local source is imported by cloning `objects/` copy-on-write.
- Git tree order: a directory sorts as if its name ended in `/` (`write_dir`). Any change to tree or
  commit encoding must keep `import_tree_matches_git_byte_for_byte` green.
- Commits must stay deterministic: their dates and author come from the changeset, never from the clock.
- Human push (`Inner::land_push`): one change per commit on the ancestry path, each through `land`, mapped
  as is (`map_commit`). New packs reach `Odb::learn`; a rejected pack is deleted. Push tests: `cargo test` only.
- Bench: pinned revisions live in `REPOS` in `bench/bench.py`; worktrees come from a local clone in
  `$BENCH_DIR/src`, never from your clones. `replay` reports `first_conflicts` and `flagged_early`; it counts
  only new fsck errors (real histories carry their own, e.g. requests has a bad timezone).
- On APFS `du` counts clones in full; `df_delta_mb` (statvfs) is the physical cost, noisy under other load.
- Workspaces: `sync` sends changed whole files (base64), one `apply` per 8 MiB; new files obey `.gitignore`
  (`ignore` crate). Layer dirs and `.treeyard/` are never synced. Clones keep mtimes (stat cache; `cargo build`
  is a no-op). Never share a `.venv` layer: it holds absolute paths.
- Resolver: a file lands by itself only with `origin: "rule"` or after `verify` passed on the exact tree (`Snap` must
  still hold and main be unchanged under the lock); everything else is a `Proposal` on the `Conflict`. Never add an exception.
  Resolving lands take turns (`Repo::resolving`, held from the first conflict to the end of the land, never under the repo lock).
  `Meta.resolved` is skipped when unset, so old changeset ids do not change. Failpoint `resolve:verify` is not in `POINTS`.
- Plan: `plan` prepares the indexes outside the lock (`plan::prepare`), like `grep`. A task's state comes from changes
  with `task` created since the plan was saved. Only `source` files order tasks (`kind_of`). No model, no network in `plan.rs`.
- `Repo::with` publishes `Inner::emit` events after the closure succeeds. `events`, `queue_run`, `test_main` run outside the lock.
- `land` = mode dispatch (`queue` enqueues); `land_direct` moves main. `revert` and `land_push` always
  use `land_direct`. An empty change can land only if it once had edits (`predecessors`).
- Drivers run only on line-merge conflicts and only when the base is an ancestor of `onto` (`is_ancestor`); on a
  replay stale-parent base they would apply fake deletions. Continuous rebase sets `view` (stale whole-file writes merge 3-way).
- Blame must equal `git blame --first-parent`: hunks from `xdiff.rs` (git's Myers, indent heuristic), renames
  from `diff-tree -M` on the path plus deleted files. Never `git log --follow` (finds copies). Check: `xdiff_git`.
- Derived data is keyed by content (blob, or changeset + path), so it never goes stale; `touch` holds
  files and `dir/` keys. Bump `INDEX_VERSION` in history.rs when rows change meaning.
- Token `ops` are checked once, at the top of `rpc::call_as` (`Caller::require_op`); git and SSE check `has_op` themselves.
  `auth::OP_GROUPS` must name every group of `apidoc::GROUPS`. Authenticate HTTP callers with `Repo::authenticate` (audits an expired token).
- `rpc::call` runs as `Caller::internal()`; HTTP uses `call_as` with the token's caller. Writes and
  denials write an audit row inside the same `Repo::with`. Never put a token secret in a row or a log.
- README: install + MCP lines first, 3 bullets, hero cards (`assets/hero/make.py`), live run; the rest in `<details>`; GitHub alerts; numbers only from docs/benchmarks.md; hardware as "15-core CPU, 48 GB RAM".
- Spawn git only through `git::cmd()` (or `NO_MAINTENANCE` for tokio): auto maintenance once ran 39 repacks (16 GB).
- No `.github/workflows/`: checks run locally with `make check`.
