#!/usr/bin/env bash
# Compare the Rust port with the JS on recorded and randomly mutated calls.
#   rust/parity/check.sh <recordings dir> [regex for function ids] [fuzz per call]
# Record first: REC_OUT=<dir> npx vitest run --config rust/parity/record.vitest.config.mjs
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); rec=$1; filter=${2:-}; fuzz=${3:-2}
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
replay="$here/../target/release/replay"
"$replay" --ids | grep -vx "src/JSON.parse" | grep -E -- "$filter" > "$work/ids" # that one is for json.mjs
split -n l/4 "$work/ids" "$work/ids."
for part in "$work"/ids.??; do
  [ -s "$part" ] || continue
  DATA_DIR="$work/data" node "$here/golden.mjs" --in "$rec" --ids "$part" --fuzz "$fuzz" --out "$part.jsonl" --max "${MAX:-1200}" 2> "$part.err" &
done
wait
grep -hE "not a function|Error" "$work"/*.err || true
for part in "$work"/ids.??; do
  [ ! -s "$part" ] || grep -q '^done' "$part.err" || { echo "golden.mjs died:"; tail -20 "$part.err"; exit 1; }
done
cat "$work"/ids.??.jsonl > "$work/golden.jsonl"
"$replay" "$work/golden.jsonl" --show "${SHOW:-2}"
