# Access control and audit

TreeYard has API tokens: one per agent (or person), each with read and write path globs, plus
admin tokens. An audit log records every write and every denied call.

## Turn auth on

A new data directory is open: every caller acts as `open` with full rights, as in v0.1. The first
token turns auth on, and auth stays on, even after you revoke every token.

```sh
treeyard token create --data D --name root --admin          # prints the token once
treeyard token create --data D --name claude-1 --write 'src/**' --write 'tests/**'
treeyard token create --data D --name reviewer               # read everything, write nothing
treeyard token create --data D --name ci-1 --expires 30d --ops read,change
treeyard token list --data D                                  # ids, names, globs, expiry, ops, state; never secrets
treeyard token revoke --data D <id>
treeyard token rotate --data D <id>                           # same grant, new secret; the old one is revoked
```

The server keeps only a SHA-256 hash of each token. Store a token where the agent reads it, for
example in the environment variable `TREEYARD_TOKEN` or in a secret manager. Do not commit it.
`treeyard call`, `treeyard mcp` and the workspace commands send `TREEYARD_TOKEN` as
`Authorization: Bearer <token>`. An admin can also call `token_create`, `token_list`, `token_revoke`
and `token_rotate` through the API.

## Expiry

A token can have an end. `--expires` takes a duration (`30d`, `12h`, `45m`, `90s`) or a date
(`2027-03-01`: the start of that day, UTC); the API takes `expires_s` (seconds from now) or
`expires_at` (Unix seconds). Without it a token never expires.

- After its end a token answers HTTP 401 with `token expired`, a different message from an unknown
  token (`unknown token`) and a revoked one (`token <id> is revoked`). Each such refusal is a row in
  the audit log (status `denied`, detail `token expired`, the operation that was tried; `git_fetch`
  and `git_push` for git).
- `token list` shows `expires` and `state`: `active`, `expired` or `revoked`. `whoami` shows the
  caller's own `expires`.
- `treeyard token rotate <id>` (API `token_rotate`) makes a new token with the same name, globs and
  ops and revokes the old one in the same transaction. The new secret is printed once. The new
  expiry is `--expires` when given, else the old token's lifetime again from now (none if it had
  none). An expired token can be rotated; a revoked one cannot.
- Expiry never opens a server: one whose tokens have all expired still answers 401 to everyone.
- The server reads its clock at each call. There is no grace period and no warning before the end.

## Operation scopes

`ops` limits a token to a list of operations. An entry is an operation name (`land`, `apply`,
`queue_run`, any name of docs/api.md) or a group of the API reference:

| Group | Operations |
|---|---|
| `read` | `status`, `read`, `list`, `tree`, `blobs`, `grep`, `diff` |
| `history` | `log`, `blame`, `symbols`, `outline`, `bisect` |
| `change` | `open_change`, `declare`, `apply`, `resolve`, `rebase`, `land`, `abandon`, `revert` |
| `best-of-n` | `group`, `land_one_of` |
| `checkpoint` | `checkpoint`, `checkpoints`, `restore_change`, `attach`, `attachments` |
| `inspect` | `change`, `changes`, `land_status`, `export_change` |
| `coordination` | `events`, `reviews`, `review_close`, `queue`, `queue_run`, `test_main`, `config` |
| `plan` | `plan`, `plan_status` |
| `share` | `assign`, `claim`, `apply_assigned` |
| `access` | `whoami`, `token_create`, `token_list`, `token_revoke`, `token_rotate`, `audit` |

A call outside the list is HTTP 403 with a row in the audit log. A token without `ops` may call
everything its globs and admin flag allow, as before. `ops` only narrows: a name in the list gives
no right the token lacks (token calls stay admin only, `write` globs still apply). `whoami` and
`tools` are always allowed. An unknown name is refused when the token is created.

```sh
# Opens changes and edits, but cannot land (a person or another agent lands):
treeyard token create --data D --name drafter --write 'src/**' --ops read,history,inspect,open_change,apply,resolve,rebase
# Reads, and nothing else:
treeyard token create --data D --name reviewer --ops read,history,inspect
# CI that only drives the landing queue (those two calls need admin):
treeyard token create --data D --name ci --admin --ops queue_run,test_main
```

Agents that work through the stdio bridge need more than the calls they name themselves: the bridge
calls `change`, `rebase`, `events` and, for the native set, `blobs` and `tree` for them. Start from
the groups `read`, `inspect` and `change` and remove what the agent must not do.

Git over HTTP follows the scope: a fetch needs `read`, a push needs `land` (a push lands), and the
event stream `GET /api/events` needs `events`. MCP over HTTP goes through the same check per tool call.

## Rules

- No token, or an unknown, revoked or expired token: HTTP 401. A valid token without the right, or
  an operation outside its `ops`: HTTP 403.
- `read` globs (default `**`) limit `read`, `blame`, `outline` and `blobs`. They filter the results of
  `list`, `tree`, `grep`, `symbols`, `diff`, `log`, `change` and `changes`.
- `write` globs limit `apply` and `resolve` (per path), and `land` and `revert` (every path of the
  change). A token without write globs is read-only and cannot open a change.
- A non-admin token always acts as the agent with its own name: `open_change` with another `agent` is
  denied. It may only change, land or abandon its own changes.
- Admin tokens may do everything, including `config`, `queue_run`, `test_main` and token calls.
- `audit` needs an admin token or a token that reads every path. `bisect` needs a token that reads
  every path and may write something (it runs a command on the server).
- Globs use the gitignore style of `treeyard.toml`: `Cargo.lock` matches at any depth, `docs/` covers
  a directory, `src/*.rs` stays in one directory, `**` is everything.
- Git over HTTP: git sends the token as the Basic password (or user name), for example
  `git clone http://x:$TREEYARD_TOKEN@host:7420/git` (`https://` on a server with TLS; a private CA goes
  in `GIT_SSL_CAINFO`). A clone needs a token that reads every path. A
  push needs a write token, and every path the pushed commits change must match its write globs.

## Audit log

One row per call of `open_change`, `declare`, `apply`, `resolve`, `rebase`, `land`, `abandon`,
`revert`, `export_change`, `review_close`, `queue_run`, `test_main`, `bisect`, `token_create`,
`token_revoke`, per landed commit of a git push, and per denied call of any operation. A row holds:

| Field | What |
|---|---|
| `seq`, `time_ms` | order and time (Unix milliseconds) |
| `actor`, `token` | the token name and id (`open` when auth is off, `cli` for the token CLI) |
| `agent`, `model`, `session`, `intent` | from the change (set at `open_change`) |
| `op`, `status`, `detail` | the operation; `ok`, a land status (`landed`, `conflict`, ...), `denied` or `error`; the error text |
| `change`, `changeset`, `commit` | what the call touched or produced |
| `paths` | the paths it changed (or tried to change) |

```sh
treeyard call audit '{"path": "src/parser", "status": "landed"}'   # who landed what under src/parser
treeyard call audit '{"agent": "claude-1", "limit": 50}'
treeyard call audit '{"status": "denied"}'                          # every refusal
```

Filters: `agent`, `actor`, `change`, `op`, `status`, `path` (a file or a directory), `since` and
`until` (Unix seconds); page with `before` (the `seq` the reply returns). The row is written in the
same lock hold as the operation. Reads are not audited. Token secrets never reach the log.

## Cost

HTTP land latency on ripgrep `3fce3b5bb023`, 300 sequential lands of one new file each, release
build, 15-core CPU, 48 GB RAM, 2026-10-17: auth off p50 1.63 ms, p95 2.4 ms; auth on p50 1.75 ms, p95 2.67 ms.
Both write one audit row per land (300 rows). Command: `python3 bench/derived.py --repo <ripgrep
clone> --dir <scratch> --history 0 --only land [--auth]`.

## Tests

`cargo test --test iam`: 401 and 403 cases, read filtering of `list`, `tree`, `grep` and `blobs`,
write globs, ownership, revocation, the audit rows of a land and of each denial, git clone and push
with tokens, and MCP with `TREEYARD_TOKEN`; expiry (401, audit row, git, a server whose tokens all
expired), `token_rotate`, `ops` (403, audit row, git push, admin-only token calls) and the CLI flags.
Unit tests in `src/auth.rs`: a database of 0.2.0 gets the two columns and its tokens keep working.

## Limits

- Events (`events`, `GET /api/events`) carry path names to any valid token.
- A partial reader cannot clone over git: git has no partial checkout of a single history.
- `ops` names operations, not arguments: a token that may `land` may land any change it owns.
- TLS is off unless `serve` gets `--tls-cert` and `--tls-key` (docs/install.md, "TLS"). A server with
  tokens on an address beyond loopback without TLS does not start; `serve --plaintext-ok` starts it
  with a warning (tokens then travel in clear text: only behind a TLS proxy or on a private network).
