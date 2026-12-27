#!/bin/sh
# Landing load test against plain git and TreeYard, the shape of gitai's graft-bench
# (doc/graft/BENCH.md there): N agents land C changes each on one branch, a share of them conflict.
#   sh bench/landbench.sh [--agents 50 --changes 5 --conflict-rate 0.2 --seed 1] [--runs 2] [--arms plain,union,resolver,full]
# Needs git and a release build (cargo build --release --bin treeyard --bin landbench).
# Plain git: one bare repository on local disk (no network), one clone per agent; a rejected push runs
# `git pull --rebase` and retries, up to 20 attempts. TreeYard: `treeyard serve`, landing mode direct.
# TreeYard arms (--arms): plain (no driver: a conflicting change fails), union (merge driver union
# on the shared file in treeyard.toml: both lines are kept), resolver (the same merge by an outside
# resolver command, land with resolve_conflicts: the cost of the protocol and of one process per
# conflict), full (union with SQLite synchronous = FULL: the WAL is synced at every land).
set -eu
export GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=maintenance.auto GIT_CONFIG_VALUE_0=false GIT_CONFIG_KEY_1=gc.auto GIT_CONFIG_VALUE_1=0
here=$(cd "$(dirname "$0")/.." && pwd)
bin="$here/target/release"
runs=1
arms="plain union"
args=""
while [ $# -gt 0 ]; do
  case $1 in
    --runs) runs=$2; shift 2 ;;
    --arms) arms=$(echo "$2" | tr ',' ' '); shift 2 ;;
    *) args="$args $1"; shift ;;
  esac
done
port=$((7600 + $$ % 300))
root=$(mktemp -d "${TMPDIR:-/tmp}/landbench.XXXXXX")
trap 'kill "${SERVER:-}" 2>/dev/null || true; rm -rf "$root"' EXIT
r=1
while [ "$r" -le "$runs" ]; do
  seed="$root/seed-$r"
  git init -q -b main "$seed"
  printf 'shared file\n' > "$seed/shared.txt"
  git -C "$seed" add -A
  git -C "$seed" -c user.email=b@b -c user.name=b commit -qm seed
  git clone -q --bare "$seed" "$root/remote-$r.git"
  echo "== run $r: plain git"
  # shellcheck disable=SC2086
  "$bin/landbench" git --remote "$root/remote-$r.git" --work "$root/git-$r" $args
  for arm in $arms; do
    data="$root/data-$r-$arm"
    "$bin/treeyard" init --data "$data" --from "$seed" --branch main > /dev/null
    extra=""; sync=NORMAL
    case $arm in
      plain) label="TreeYard" ;;
      union)
        label="TreeYard, merge driver union on shared.txt"
        printf '[[merge.driver]]\npaths = ["shared.txt"]\ndriver = "union"\n' >> "$data/treeyard.toml" ;;
      resolver)
        label="TreeYard, resolver command (examples/resolvers/union.py) on shared.txt"
        printf '[merge.resolver]\nenabled = true\ncommand = ["python3", "%s"]\npaths_allow = ["shared.txt"]\nrounds = 20\n' \
          "$here/examples/resolvers/union.py" >> "$data/treeyard.toml"
        extra="--resolve-conflicts" ;;
      full)
        label="TreeYard, merge driver union, SQLite synchronous = FULL"
        printf '[[merge.driver]]\npaths = ["shared.txt"]\ndriver = "union"\n' >> "$data/treeyard.toml"
        sync=FULL ;;
      *) echo "unknown arm $arm (plain, union, resolver, full)" >&2; exit 2 ;;
    esac
    TREEYARD_SYNCHRONOUS=$sync "$bin/treeyard" serve --data "$data" --addr "127.0.0.1:$port" > "$root/serve-$r.log" 2>&1 &
    SERVER=$!
    i=0
    until "$bin/treeyard" call status '{}' --url "http://127.0.0.1:$port" > /dev/null 2>&1; do
      i=$((i + 1)); [ "$i" -lt 100 ] || { cat "$root/serve-$r.log"; exit 1; }; sleep 0.1
    done
    echo "== run $r: $label"
    # shellcheck disable=SC2086
    "$bin/landbench" treeyard --url "http://127.0.0.1:$port" $extra $args
    kill "$SERVER"; wait "$SERVER" 2>/dev/null || true; SERVER=
  done
  r=$((r + 1))
done
