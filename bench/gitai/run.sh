#!/usr/bin/env bash
# The landbench workload against gitai (https://github.com/feder-cr/git-ai) with its own tools:
# 50 agents land 5 changes each on one branch, 20 % append to one shared file.
#   bash bench/gitai/run.sh [WORKDIR]
# Three arms, each a gitai server of its own:
#   off, on   gitai's acceptance-phase4.sh as it is (batching off and on, graft-bench --mode land):
#             a conflicting change fails.
#   resolve   batching on plus [graft.land.resolver] with gitai's own graft-resolve and its demo
#             resolve.toml (strategy union on the shared file), graft-bench --mode land-resolve:
#             the planned conflicts land too. The counterpart of `landbench.sh --arms resolver`.
# Needs what gitai's build needs (go, make, a C compiler, meson, ninja), openssl, curl, python3.
# Tunables: GITAI_DIR (clone, default ~/.cache/ty-gitai/git-ai), GITAI_REV (commit to check out,
# default: the clone as it is), AGENTS (50), CHANGES (5), RATE (0.2), SEED (1).
# Results: WORKDIR/results/{off,on,resolve}-AGENTS.json; the last line of each arm is its summary.
set -euo pipefail
dir=${GITAI_DIR:-$HOME/.cache/ty-gitai/git-ai}
work=${1:-$(mktemp -d)}
AGENTS=${AGENTS:-50}
CHANGES=${CHANGES:-5}
RATE=${RATE:-0.2}
SEED=${SEED:-1}
out="$work/results"
[ -d "$dir" ] || git clone -q https://github.com/feder-cr/git-ai "$dir"
[ -z "${GITAI_REV:-}" ] || git -C "$dir" checkout -q "$GITAI_REV"
echo "gitai at $(git -C "$dir" rev-parse --short HEAD)"

AGENT_COUNTS=$AGENTS CHANGES=$CHANGES RATE=$RATE SEED=$SEED \
  bash "$dir/examples/graft/demo/acceptance-phase4.sh" "$work"

# The resolve arm: the configuration of the `on` server plus the resolver, on its own socket.
(cd "$dir/tools/graft-agents" && go build -o "$work/bin/graft-resolve" ./cmd/graft-resolve)
name=resolve
mkdir -p "$work/$name/repos" "$work/$name/run"
token=$(sed -n 's/^token = "\(.*\)"$/\1/p' "$work/on/config.toml" | head -1)
sed -e "s|$work/on/|$work/$name/|g" -e 's|^prometheus_listen_addr = .*|prometheus_listen_addr = "127.0.0.1:9243"|' \
  "$work/on/config.toml" > "$work/$name/config.toml"
cat >> "$work/$name/config.toml" <<EOF

[graft.land.resolver]
enabled = true
command = ["$work/bin/graft-resolve", "--config", "$dir/examples/graft/demo/resolve.toml"]
paths_allow = ["shared/log.txt"]
EOF
# acceptance-phase4.sh removed the agent tokens the configuration names; the bench uses the shared one.
mkdir -p "$work/tokens"
for agent in planner builder; do openssl rand -hex 32 > "$work/tokens/$agent"; chmod 0600 "$work/tokens/$agent"; done
"$work/bin/gitaly" serve "$work/$name/config.toml" > "$out/gitaly-$name.log" 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true; wait $pid 2>/dev/null || true; rm -rf "$work/tokens"' EXIT
for _ in $(seq 100); do [ -S "$work/$name/run/gitaly.sock" ] && break; sleep 0.1; done
[ -S "$work/$name/run/gitaly.sock" ] || { tail -20 "$out/gitaly-$name.log" >&2; exit 1; }
"$work/bin/graft-bench" --address "unix:$work/$name/run/gitaly.sock" --storage default --repo bench.git \
  --create-repo --branch "bench-$AGENTS" --agents "$AGENTS" --changes "$CHANGES" --conflict-rate "$RATE" \
  --seed "$SEED" --mode land-resolve --token "$token" --label "resolve-$AGENTS" \
  --json-out "$out/$name-$AGENTS.json" --md-out "$out/$name-$AGENTS.md"

python3 - "$out" "$AGENTS" <<'PY'
import json, sys
out, n = sys.argv[1], sys.argv[2]
for arm in ("off", "on", "resolve"):
    d = json.load(open(f"{out}/{arm}-{n}.json"))
    print(f"{arm:8} landed {d['landed']}/{d['changes']} failed {d['failed']} resolutions {d.get('resolutions', 0)} "
          f"time {d['duration_seconds']:.2f} s lands/min {d['lands_per_minute']:.0f} "
          f"p50 {d['p50_ms']:.0f} ms p99 {d['p99_ms']:.0f} ms attempts/land {d['attempts_per_land']:.2f}")
PY
