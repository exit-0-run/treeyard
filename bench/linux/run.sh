#!/bin/sh
# The landing load test on Linux, in a container: plain git and the TreeYard arms (bench/landbench.sh),
# then gitai with its own tools (bench/gitai/run.sh), all on the container's own disk (a volume).
#   sh bench/linux/run.sh [--runs 2] [--no-gitai]
# Needs docker. The working tree as it is (tracked files) is copied in; builds are kept in the volumes
# ty-bench-work, ty-bench-gitai and ty-bench-data, so a second run only measures.
# Tunables: GITAI_REV (default a17ad0f), AGENTS (50), CHANGES (5), RATE (0.2), SEED (1).
set -eu
here=$(cd "$(dirname "$0")/../.." && pwd)
runs=2; gitai=1
while [ $# -gt 0 ]; do
  case $1 in
    --runs) runs=$2; shift 2 ;;
    --no-gitai) gitai=0; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
docker build -q -t ty-bench-linux "$here/bench/linux" > /dev/null
(cd "$here" && git ls-files -z | COPYFILE_DISABLE=1 tar --no-xattrs --null -T - -cf -) | docker run --rm -i \
  -v ty-bench-work:/work -v ty-bench-gitai:/gitai -v ty-bench-data:/bench \
  -e RUNS="$runs" -e GITAI="$gitai" -e GITAI_REV="${GITAI_REV:-a17ad0f}" \
  -e AGENTS="${AGENTS:-50}" -e CHANGES="${CHANGES:-5}" -e RATE="${RATE:-0.2}" -e SEED="${SEED:-1}" \
  ty-bench-linux sh -euc '
    mkdir -p /work/treeyard && tar -xf - -C /work/treeyard
    cd /work/treeyard
    export CARGO_TARGET_DIR=/work/target TMPDIR=/bench/tmp
    rm -rf /bench/tmp /bench/gitai-run && mkdir -p /bench/tmp
    cargo build -q --release --bin treeyard --bin landbench
    mkdir -p target && ln -sfn /work/target/release target/release
    echo "== machine: $(uname -sm), $(nproc) CPUs, $(awk "/MemTotal/ {printf \"%.0f GiB\", \$2/1048576}" /proc/meminfo), $(git --version), $(df -T /bench | awk "NR==2 {print \$2}")"
    sh bench/landbench.sh --agents "$AGENTS" --changes "$CHANGES" --conflict-rate "$RATE" --seed "$SEED" \
      --runs "$RUNS" --arms plain,union,resolver,full
    if [ "$GITAI" = 1 ]; then
      r=1
      while [ "$r" -le "$RUNS" ]; do
        echo "== gitai run $r"
        GITAI_DIR=/gitai/git-ai bash bench/gitai/run.sh "/bench/gitai-run/$r" 2>&1 | tail -8
        r=$((r + 1))
      done
    fi'
