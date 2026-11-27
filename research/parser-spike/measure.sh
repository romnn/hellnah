#!/bin/bash
# Cold-start cost of each parser: runs each one-shot binary 200 times on one
# command and prints the median in-process parse time and the median wall time
# of the whole process. Build them first:
#   cargo build --release --bins
# The command is only parsed, never run.
set -euo pipefail
dir=${CARGO_TARGET_DIR:-/mnt/ssd2/cargo-targets/yeahnah-parser-spike}/release
cmd=${1:-'git -C repo log --oneline -n 20 | grep -v fixup && cargo test --workspace 2>&1 | tail -n 50'}

median() { sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}'; }

for parser in none brush ts rable; do
  bin=$dir/cold-$parser
  parse=$(for _ in $(seq 200); do "$bin" "$cmd" | cut -d' ' -f1; done | median)
  wall=$(for _ in $(seq 200); do
    start=$(date +%s%N)
    "$bin" "$cmd" >/dev/null
    echo $(($(date +%s%N) - start))
  done | median)
  printf "%-6s parse %7d ns   process %6d us\n" "$parser" "$parse" $((wall / 1000))
done
