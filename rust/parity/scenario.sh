#!/usr/bin/env bash
# Compare the database layer on random operation sequences.
#   rust/parity/scenario.sh [steps] [seeds...]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); steps=${1:-800}; shift || true
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
export TZ=${TZ:-Asia/Jakarta} DATA_DIR_ALLOW_TEMP=1
one() {
  DATA_DIR="$work/$1" node "$here/scenario.mjs" --out "$work/$1.jsonl" --base "$work/$1.sqlite" --steps "$steps" --seed "$1" > "$work/$1.log" 2>&1 \
    || { echo "seed $1: scenario.mjs failed"; tail -5 "$work/$1.log"; return 1; }
  "$here/../target/release/replay" --scenario "$work/$1.jsonl" "$work/$1.sqlite" | sed "s/^/seed $1: /"
}
for seed in "${@:-1}"; do one "$seed" & done
for job in $(jobs -p); do wait "$job" || fail=1; done
exit "${fail:-0}"
