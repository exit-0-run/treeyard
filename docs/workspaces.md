# Workspaces: a real directory per agent (phase 2)

Agents that only read and edit use the API. Agents that must build and run tests need a directory.
`treeyard workspace` gives each agent one, bound to one change on the server:

```sh
export TREEYARD_URL=http://127.0.0.1:7420          # a running `treeyard serve`
export TREEYARD_HOME=~/.treeyard                   # node home (default)
treeyard daemon &                                   # streams every workspace's edits to the server

treeyard workspace create fix-1 --agent claude-1 --intent "fix the glob bug" --setup "cargo build --offline -q"
cd "$(treeyard workspace path fix-1)"
# ... any tool edits files here: an editor, sed, Claude Code, Codex; tests run here ...
cargo test -p globset
treeyard workspace land fix-1                       # sync, then land on main
treeyard workspace remove fix-1
```

An orchestrator that runs a command when it makes and removes a workspace can call
`treeyard workspace-hook create|remove` instead: see [orchestrators.md](orchestrators.md).

## What happens

1. `create` opens a change on the server (`open_change`, base = main unless `--base`).
2. The node materialises the base changeset once, in `bases/<changeset>/`. The first base comes from the
   `tree` and `blobs` operations. A later base starts as a clone of the newest base and fetches only the
   blobs that differ.
3. The workspace is a copy-on-write clone of the base (`ws/<name>/`).
4. Dependency layers are restored, the `--setup` command runs, and a missing layer is saved after it.
5. `.treeyard/env` holds the workspace environment: `TREEYARD_URL`, `TREEYARD_CHANGE`, `PORT` and a
   block of ports (10 unless `--ports N` or the config says otherwise), and a database name. `treeyard workspace env NAME` prints it as `export` lines;
   `treeyard workspace exec NAME -- CMD` runs a command with it and syncs after it (no command: the
   config's `run`).
6. `sync` (by hand, after `exec`, or from the daemon) sends every file that differs from the last sync as
   one new changeset of the same change. The server sees each agent's work live, and `apply` returns the
   `overlaps` with other open changes (also written to `.treeyard/overlaps.json`) and the stronger
   `collisions` (each pair landed on today's main in both orders: `conflict` with a `reason`, or a
   near `overlap`), written to `.treeyard/collisions.json`. An empty answer removes the file.
   `treeyard workspace status NAME` syncs and asks the server again, so it also shows collisions
   that other agents' edits caused since this workspace's last sync. A `landing_order` conflict carries
   `advice.stack_on`: `treeyard workspace stack NAME --on CHANGE` builds this change on that one, writes
   both edits here now (with markers where they meet) so the agent settles the conflict before it lands,
   and `land` then waits until the other change has landed.
7. `land` syncs, lands, and in `queue` or `optimistic` mode waits (default 600 s, `--wait-s N`) for the
   verdict of the tests (`land_status`): `passed`, `rejected` (the queue's tests failed; fix and land
   again) or `reverted` (optimistic landing found the change broke main and reverted it; the reply has
   the failing output). When the workspace's change has already landed or was reverted, the next `land`
   first opens a follow-up change from the workspace's own base and sends the agent's whole work since
   that base; the land merges it 3-way onto today's main, so work other agents landed meanwhile stays.
8. `remove` syncs first, under the workspace lock, so an edit that the daemon has not sent yet still
   reaches the change. When that sync fails (for example the server is down), nothing is deleted unless
   `--force`. `--abandon` drops the change instead. The record is marked `removing` before the directory
   goes; `treeyard daemon` finishes such a remove at start. Only a directory under `ws/` is deleted.
8. `restore NAME --to N` is undo inside the change. It syncs first, calls `restore_change` (the change
   gets a new head with the tree of checkpoint `N`; `0` = no edits), then rewrites only the files that
   differ and updates the sync state. Other files keep their mtimes, so a build stays warm. The head
   before the restore becomes a checkpoint (`restore.undo` in the reply): restore to it to undo.
   Checkpoints come from the `checkpoint` operation, for example once per agent turn
   ([mcp.md](mcp.md#one-checkpoint-per-turn)).

## Repo config file (`.treeyard/workspace.toml`)

A repo can say how its workspaces are made. `create` reads `.treeyard/workspace.toml` from the base
tree of the new change. A node file `<home>/workspace.toml` overrides it key by key, and CLI flags
override both. Every key is optional:

```toml
setup = "pnpm install --offline"         # like --setup
teardown = "docker compose down"         # remove runs it before it deletes the directory
layers = ["node_modules=pnpm-lock.yaml"] # like --layer
copy = [".env*", "certs/*.pem"]          # gitignored files to copy in from copy_from
copy_from = "~/src/app"                  # like --copy-from DIR
ports = 20                               # ports per workspace (default 10), like --ports N
run = "pnpm dev --port $PORT"            # what `workspace exec NAME` runs with no command
```

- `copy` globs use gitignore syntax. The lines of a root `.worktreeinclude` file (in the base tree or in
  the source directory) add more globs. A file is copied only when it is not tracked, not already there,
  and ignored by the workspace's `.gitignore`. Other files are skipped with a reason in the `copy` field of
  the reply, so a copied secret never reaches the server. The copy never walks into `.git`, `target`,
  `node_modules` or `.venv`. A relative `--copy-from` or `copy_from` is relative to the current directory.
- `teardown` runs with the workspace environment after the final sync. Its output goes to
  `<home>/logs/NAME.teardown.log`. A failure is reported in the `teardown` field of the reply; the remove
  still happens.
- The file is a normal repo file: an edit of it in a workspace syncs like any other file. Other paths
  under `.treeyard/` stay private to the node.
- Flags of `create`: `--setup CMD`, `--teardown CMD`, `--run CMD`, `--ports N`, `--copy-from DIR`,
  `--layer`, `--no-layers`.

Trust: the repo file runs commands on the node that creates the workspace, like a Makefile does when you
run `make`. Create workspaces only from repos whose main you trust. Commands that the server runs (tests
of the landing queue, regenerate drivers) are never read from the repo: they stay in
`<data>/treeyard.toml` ([docs/coordination.md](coordination.md)).

## States and logs

The record `meta/NAME.json` has a `state`. `workspace list` shows it with the other fields.

| State | Meaning |
|---|---|
| `creating` | the change is open; the base, the clone, the ports and the copied files are in progress |
| `setting_up` | layers are restored and the setup command runs |
| `ready` | done; only a ready workspace is synced by the daemon |
| `removing` | `remove` sent the last edits and deletes the directory |
| `failed` | a step failed: `error` holds the message; the record and the directory stay until `remove` |

`create_log` (`<home>/logs/NAME.create.log`) has one line per step with the seconds since the start.
`setup_log` (`<home>/logs/NAME.setup.log`) has the output of the setup command. `counts` has `files`
(files cloned), `layers_restored`, `layers_saved`, `files_copied` and `seconds`. A sync of a workspace in
`creating` is refused, and `remove` of such a workspace does not sync (it has no edits yet).

## Sparse workspaces (`--paths`)

`treeyard workspace create NAME --paths services/api/,libs/core/` makes a workspace with only these
directories plus the files at the root, like git's sparse checkout in cone mode. The files directly in
a parent of a listed directory (here `services/` and `libs/`) are there too. On a large monorepo this
cuts the clone and the scans of every sync.

- The paths are relative directories of the base tree, at most 200. They are kept in the record
  (`paths`), and `workspace list` shows them.
- The directories that are not there are never deletions: a sync compares only the files the workspace
  holds. A file written outside the cone (for example a new `other/x`) is not sent either, so an agent can
  not overwrite a file it never saw.
- With `--git`, the `.git` is set to the same cone (`git sparse-checkout set --cone`), so `git status`
  shows no deletions.
- The node still keeps the whole base once (`bases/<changeset>/`); only the workspace is sparse.
  `--paths` does not work with `--strategy overlay`, and a sparse create does not take a spare.

## Start from a dirty checkout (`--from-dir`)

`treeyard workspace create NAME --from-dir PATH` starts the agent from what a person sees in the git
checkout at PATH, not only from main. The new workspace gets every uncommitted edit of that checkout:

- files that differ from its HEAD, staged or not, and files deleted there;
- untracked files that its `.gitignore` does not ignore.

The files are written right after the clone (so the setup sees them) and sent as the change's first
changeset when the workspace is ready. The reply's `from_dir` field lists `written`, `deleted`,
`skipped` (with the reason, for example `outside --paths`) and the `sync`. PATH can be any directory of
the checkout. Files are copied whole: when the checkout's HEAD is not the base of the change, the copied
files also carry the differences between the two commits. Git runs there with `GIT_OPTIONAL_LOCKS=0` and
reads only, so it never blocks the person's own git. A PATH that is not a git checkout fails the create.

## Mirror: one fixed directory (`workspace mirror`)

Some apps run only from one fixed path, with one port or one database. `treeyard workspace mirror NAME
--into DIR` writes the files of NAME's change into DIR now and after every sync of NAME (by hand, after
`exec`, `land`, or from the daemon). Run the app in DIR; edit in the workspace.

- Only files that differ from the last mirror write are written. Unchanged files keep their mtimes, so
  file watchers and build tools see only real changes. Files that the change no longer has are deleted.
- DIR holds `.treeyard-mirror.json`, the list of files the mirror wrote. Files that the mirror never
  wrote (a local `.env`, build output) are left alone.
- DIR must not be under `<home>/ws`, and it must be new, empty, or an earlier mirror. One DIR serves one
  workspace at a time. `treeyard workspace mirror NAME --off` stops it and leaves DIR as it is.
- Only synced files reach DIR: gitignored files and layer directories do not.
- The sync reply has a `mirror` field (`written`, `deleted`, `kept`, or `error`). A mirror that cannot be
  written does not fail the sync.

## Limits and gc (`workspace gc`)

`treeyard workspace gc [--max 25] [--max-gb 50] [--dry-run]` removes workspaces until at most `--max` are
left and their directories use at most `--max-gb`. The order:

1. workspaces whose change landed or was abandoned, and workspaces whose create failed;
2. then the least recently synced (the last sync that sent a changeset, else the create time).

gc never removes a workspace that is younger than 10 minutes, that is in state `creating`, `setting_up`
or `removing`, or whose directory has edits that no sync sent yet (the same scan as `sync`). It removes
through `remove`, so the last edits are sent and `teardown` runs. Only one gc runs at a time on a node
(`<home>/gc.lock`); a second one stops with an error. The reply lists `removed` (with the change state and
the bytes), `skipped` (with the reason) and `freed_bytes`. Sizes are allocated blocks: on APFS a clone
counts in full, so the real disk cost is lower than the number.

`treeyard daemon --gc-every HOURS` runs gc at start and then every HOURS hours (default 0 = never), with
`--gc-max 25` and `--gc-max-gb 50`. Each gc that removed something is one JSON line.

## Clone strategies (`--strategy`)

| Strategy | Platform | How | Tested |
|---|---|---|---|
| `clone` | macOS, APFS | one `clonefile(2)` call clones the whole base directory | `cargo test` on this Mac |
| `reflink` | Linux btrfs/XFS (`FICLONE`), APFS (`clonefile` per file) | walk the tree, clone each file's blocks | Mac; Linux XFS in Docker (`make test-linux`) |
| `overlay` | Linux, root or a user namespace | `mount -t overlay` with the base as lower dir; writes go to `<ws>.upper` | Linux XFS in Docker as root (`make test-linux`) |
| `hardlink` | any | link each file to a read-only base; tools that replace files (sed -i, most editors) work, in-place writers fail | `cargo test` |
| `copy` | any | plain copy; the last fallback | `cargo test` |
| `auto` | any | `clone`, then `reflink`, then `copy`, by what the file system supports | `cargo test`, `make test-linux` |

`make test-linux` (2026-10-17, colima VM, kernel `Linux 6.8.0-117-generic`, image `rust:1`, cargo
1.99.1) printed for the container's overlayfs root: all suites `ok` (lib 15, workspace 9 with the
overlay test skipped). With `TMPDIR` on a loop-mounted XFS (`mkfs.xfs -m reflink=1`) as root:
`reflink_on_a_reflink_file_system ... ok` (`auto` picks `reflink`) and `overlay_workspace_when_root ... ok`.

Clones keep each file's mtime. The sync stat cache depends on it, and build tools see unchanged sources
as unchanged: `cargo build` in a new ripgrep workspace with the `target` layer is a no-op.

## Dependency layers (`--layer DIR=LOCKFILE[,LOCKFILE]`)

A layer is every directory named `DIR` in the workspace that is not a tracked directory, keyed by a
SHA-256 of `DIR`, OS, CPU and the lockfile contents. The first workspace with `--setup` builds it; later
workspaces with the same lockfiles get a copy-on-write clone (their own writes stay private). A changed
lockfile is a new key. Without `--layer`, layers come from the lockfiles at the root: `Cargo.lock` →
`target`, `pnpm-lock.yaml`/`package-lock.json`/`yarn.lock`/`bun.lockb` → `node_modules`,
`uv.lock`/`poetry.lock`/`Pipfile.lock`/`requirements*.txt` → `.venv`. Layer directories are never synced.

Caveat: a `.venv` holds absolute paths (script shebangs, editable installs that point at the first
workspace). Share it only if it is relocatable; the bench does not share it for requests.

## Warm pool (`treeyard daemon --spares N`, `treeyard workspace spare --count N`)

A spare is a ready directory for current main: a base clone with every saved layer restored. `create`
takes a matching spare with one rename. The daemon refills the pool in its own thread and drops spares
of an old main. On astro, cloning `node_modules` (562 directories) is most of the create time, and a
spare moves that cost out of the request.

## git in a workspace (`--git`)

With `--git`, the base gets a `.git`: HEAD and the index at the base commit, objects through an
alternate to a bare cache in the node home (`git.cache`, fetched from the server's `/git`). The clone
copies it, so `git status`, `git diff`, `git log` and even local commits work. The sync never sends
`.git`; the server gets files. `core.checkStat=minimal` keeps a fresh clone clean (new inodes and ctimes).

The node is polite to the agent's own git:

- The daemon does not sync a workspace while a git operation runs in it: `.git/MERGE_HEAD`,
  `rebase-merge`, `rebase-apply`, `CHERRY_PICK_HEAD` or `REVERT_HEAD` exists, or `.git/index.lock` is younger
  than 30 s (an older lock is stale and does not count). Such a sync would send half-applied files and
  conflict markers. The daemon tries again after 1 s, 5 s, 30 s and then every 120 s, and logs each skip
  as one JSON line (`skipped`, `retry_s`). `sync`, `exec` and `remove` by hand do not wait.
- `gc` skips such a workspace too.
- Git status probes that the node runs in a checkout (`create --from-dir`) set `GIT_OPTIONAL_LOCKS=0`, so
  they never take `index.lock` and never block a git command of the agent.

## A command inside walls (`workspace exec NAME --sandbox`)

For a command that is not trusted, such as one turn of a coding agent that an orchestrator starts.
The command and every process it starts run inside walls the operating system enforces: on macOS a
Seatbelt profile written for the run (`/usr/bin/sandbox-exec`), on Linux namespaces and mounts built
by [bubblewrap](https://github.com/containers/bubblewrap) (`bwrap`, 0.8 or newer, which must be
installed). On other systems, and where the system does not let the walls be built, `--sandbox`
fails with exit 125.

```
treeyard workspace exec NAME --sandbox [--proxy 127.0.0.1:PORT] [--loopback] [--ro PATH]... [--rw PATH]...
    [--env KEY=VALUE]... [--pass-env KEY]... [--timeout SECONDS] [--allow-keychain] [--no-sync] -- CMD ARGS
```

| Wall | What holds |
|---|---|
| Read | the workspace, the `--ro` and `--rw` paths, the run's temp dir, and system files a process needs to start (`/usr` without `/usr/local`, `/bin`, `/sbin`, `/System`, the TLS roots). Not the user's home, not `/etc`, not the node's own files. |
| Write | the workspace without its `.treeyard/`, the `--rw` paths, the run's temp dir. A `--ro` path inside a written one stays read-only, and the directories above it cannot be renamed or removed. |
| Links | the system checks the file a path leads to, so a symbolic link that points outside is refused, one made by the command too. Hard links cannot be made. A `--ro` path that is a link is followed to its end. |
| Network | closed. With `--proxy`, TCP to that one port on this machine; other local ports, UDP, DNS and every other address stay closed, and the command cannot listen. With `--loopback`, the command may also listen on the workspace's own ports and connect to them (below). |
| Environment | `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, `HOME` and `TMPDIR` (two directories in the run's temp dir), the proxy variables when `--proxy` is given, the workspace's own variables, then `--env KEY=VALUE` and `--pass-env KEY`. Nothing else of the caller's environment, and no file the caller held open. A value given as `KEY=VALUE` is an argument, which other local users can read in the process table: a secret goes in with `--pass-env KEY`, which takes the value from `treeyard`'s own environment (not set there: exit 125). |
| Lifetime | SIGTERM, SIGINT or SIGHUP to `treeyard`, or `--timeout`, stops the whole process tree: SIGTERM, 3 s, then SIGKILL. When the command ends by itself, what it left running is killed too. The temp dir is removed. |
| Other processes | the command cannot signal or inspect a process outside the sandbox, or list the user's processes. |

stdin, stdout and stderr are the caller's, untouched; `treeyard` writes to stderr only before the
command starts and after it ended (the sync line, unless `--no-sync`).

Exit status: the command's own; 128 + N when signal N ended it or stopped the run; **124** when
`--timeout` stopped it; **125** when a wall could not be built. In that case the command did not run
and stderr says why (`sandbox: ...; the command did not run`): a path that does not exist, a
`--ro` path that holds the workspace, a proxy that is not on this machine, a system without the
sandbox. There is no run without the walls. Before the command, the profile is tried twice: a
program must start under it, and a file beside the temp dir must not be readable. A command that
itself exits 124 or 125 looks the same in the status; stderr tells them apart (after such a command
the workspace is synced as usual, after a failed setup it is not).

Tools that live outside the system paths need `--ro`: `--ro /opt/homebrew` for Homebrew,
the install directory and the launcher link of an agent CLI. `/usr/bin/git` is a stub that looks for the
developer tools and does not find them here; use a git that is a real binary.

An agent CLI inside (seen with Claude Code on macOS): it needs `--ro` for its launcher link and its
install directory, `--rw` for its config folder with `--env HOME=...` pointing at the real home, and
a temp folder of its own under a written path (`--env CLAUDE_CODE_TMPDIR=...`; it does not use
`TMPDIR` for that). With a login kept in the Keychain it also needs `--allow-keychain` and
`--env USER=... --env LOGNAME=...`; that login belongs to the real config folder, so a fresh config
folder per task works only with a token passed by `--env`, which also keeps the Keychain closed.

### Local ports (`--loopback`)

Tests often start a server on `127.0.0.1` and call it. `--loopback` lets the command and what it
starts listen on the workspace's block of ports (`TREEYARD_PORT_BASE` and the
`TREEYARD_PORT_COUNT` - 1 after it; `PORT` is the first) and connect to them, TCP, on `127.0.0.1`
and `::1`. Every other local port stays closed, so a service of the machine (this server, a
database, another workspace's ports) is out of reach.

On macOS the system's rule names each port ahead of time, so:

- a server must take its port from `TREEYARD_PORT_BASE`. One that asks for port 0 (any free port)
  cannot listen, and no port outside the block can be reached;
- before the command starts, `treeyard` checks that nothing listens on a port of the block, on any
  address of the machine. If something does, the command does not run (exit 125). The same when
  the block reaches into the ports the system hands to programs that ask for any free port
  (49152 and up, unless the machine is set otherwise), where a service could appear at any time;
- UDP stays closed.

On Linux the command's loopback is its own, with or without the flag: any port works, port 0 too,
and nothing of the machine is on it.

### Linux

`bwrap` gives the command its own user, mount, process, network, IPC and host-name namespaces, no
capability, and no way to make namespaces of its own. The file system inside holds `/usr` (without
`/usr/local`), the library and program directories, a few files of `/etc` (TLS roots, the library
cache, time zone; a `passwd` with the user alone), a fresh `/proc`, `/dev` and `/tmp`, and the
workspace, `--rw`, `--ro` and temp-dir paths at their own names. Everything else is absent, so a
path outside is "no such file", and a write to such a path lands in the sandbox's own throw-away
files, not on the machine.

The command's network is a loopback of its own. With `--proxy`, `treeyard` listens inside on
`127.0.0.1:PORT` (the proxy's port number) and carries each connection over a socket to the outside,
where it connects to the proxy and to nothing else; the proxy may be on another machine. Without
`--proxy` nothing listens. The command may use other ports of its own loopback; they lead nowhere.

A stop reaches every process inside as SIGTERM, and after 3 s the namespace is ended, which kills
what is left: nothing can outlive it, a process that left its session neither. The same happens if
`treeyard` itself is killed.

Where it fails with 125: `bwrap` is missing or older than 0.8; user namespaces are off; **Ubuntu
23.10 and later**, where a program may use user namespaces only with an AppArmor profile that allows
it (the message names `kernel.apparmor_restrict_unprivileged_userns`): install a profile for `bwrap`
or lift the restriction, as root, once. Inside a container the outer runtime must allow nested
namespaces.

Not in the Linux walls: a system-call filter (seccomp). The kernel's whole call surface is open to
the command, as it is to any local program without rights. `--allow-keychain` does nothing on Linux.
`tests/sandbox.rs` ran on Debian 12 as an unprivileged user (kernel 6.1, bubblewrap 0.12, the static
musl binary), and as root in a privileged container.

### Limits

What it is not, and what stays open (macOS unless said otherwise):

- **Not a virtual machine.** A flaw in the kernel or in Seatbelt is outside it. `sandbox-exec` is
  marked deprecated by Apple; browsers, build tools and other agent tools depend on it too.
- **A process that leaves fast can outlive the stop.** macOS has no way to name every descendant of a
  process. `treeyard` puts the command in its own process group and looks at the process table every
  20 ms for children of processes it knows. A process that forks twice and starts its own session
  between two looks is not found. It keeps every wall (the profile stays on it), and it loses the
  proxy when the caller closes it. If `treeyard` itself is killed with SIGKILL, nothing is stopped.
- **`--loopback` on macOS opens the block's ports in both directions.** Another process of the
  machine can connect to a server the command runs. The rule cannot tell the loopback from the
  machine's other addresses: a command that listens on every address (`0.0.0.0`) can be reached
  from the network on the block's ports, as far as the machine's firewall lets it. And a service
  that starts listening on a port of the block after the check is within the command's reach.
- **The proxy is part of the wall.** `treeyard` only makes sure there is no other way out. What the
  proxy lets through (private addresses, the metadata address, any host at all) is the proxy's
  rule. The port is named as `localhost` (Seatbelt takes no other host name or address), so it is also open on `::1`: the proxy should hold the
  port on both, or nothing else should. The system temp dir must not lie inside the workspace or a
  `--ro`/`--rw` path (exit 125).
- **`--allow-keychain` is a hole by design.** It opens the user's login Keychain to the command, for
  a tool that keeps its login there: every item the Keychain gives without asking, not one. Off by
  default; pass a token with `--env` where the tool can take one.
- **A command inside cannot start a sandbox of its own** (macOS refuses a second one), so a tool
  that sandboxes its own children must have that turned off.
- **What is open about the machine:** the names in `/`, machine facts through `sysctl` (CPU, memory,
  OS version, the machine's name), who the user is (`getpwuid`), and whether a file exists in a
  directory above an allowed path (not what it holds).
- **A file that is hard-linked into the workspace before the run** is written through that link
  (both systems; on Linux also a read-only path that has a second name in a written place).
- **No limit on memory, CPU, disk or the number of processes** on either system. A command can fill
  the workspace's disk or the machine's memory; use `--timeout` and the system's own limits.
- **Linux: a socket file inside a granted path can be connected to.** Do not pass `--ro` or `--rw`
  for a directory that holds the socket of a service (a container runtime, an SSH agent); macOS
  refuses such connections.
- After the command, the sync reads the workspace as it does for any other command. It does not
  read through a symbolic link that took a directory's place, but a process that outlived the stop
  (see above) could swap a directory while the sync runs. The command
  cannot change `.treeyard/`, and anything a later step runs from the workspace (a `land_test`, a
  git hook) is that step's risk, not covered here.

Tests: `tests/sandbox.rs`, each wall tried from inside.

## Daemon

`treeyard daemon [--debounce-ms 300] [--rescan-s 30] [--spares N] [--gc-every HOURS]` watches `ws/` (FSEvents on macOS,
inotify on Linux, through the `notify` crate). A workspace syncs when no event came for the debounce time.
Events under `target`, `node_modules`, `.venv`, `.git`, `__pycache__`, `.pytest_cache` and `.treeyard`
are ignored; a rescan every 30 s catches anything missed. Each sync that sent something is one JSON line
on stdout.

## Node home layout

```text
node.lock                 node-wide lock (bases, port slots, spares)
bases/<changeset>/        materialised tree; bases/<changeset>.json = entries + stat cache
layers/<dir>-<key>/       dependency dirs at their workspace paths; <dir>-<key>.json lists them
spares/<id>/              warm pool; <id>.json = base, layer keys, git
ws/<name>/                the workspace; ws/<name>/.treeyard/env
meta/<name>.json          workspace record; meta/<name>.state.json = what the server has
logs/<name>.<step>.log    create (steps), setup and teardown output
workspace.toml            node config; overrides the repo's .treeyard/workspace.toml
gc.lock                   held while a gc runs
git.cache/                bare git cache for --git
```

## Limits

- Sync is one way while you work: the workspace pushes edits to the server. A server-side rebase
  does not rewrite the workspace's files until you ask: `treeyard workspace update NAME` writes the
  change as the server holds it (after syncing first, so nothing local is lost). `workspace land` does
  this on its own when the land hits a conflict, so the agent sees the markers and the work that
  landed first.
- No lazy checkout: the base holds the whole tree, and a `--paths` workspace holds its whole cone (a
  virtual file system is phase 5).
- `overlay` needs mount rights. In a container that is `--privileged` or a user namespace with
  overlayfs; it was tested only as root in Docker.
- Removing a workspace with a large `node_modules` clone takes seconds (APFS deletes each cloned inode).
- No auth: anyone who reaches the server can sync into any change.
