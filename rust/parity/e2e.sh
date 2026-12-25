#!/usr/bin/env bash
# Compare the gateway with the Node server on whole requests.
#   rust/parity/e2e.sh <.next/standalone> [regex for case names] [jobs]
set -uo pipefail
# No request may reach a real provider: when the made-up proxy fails on purpose,
# both servers try the real address. So everything runs without a network.
if [ -z "${ALONE:-}" ] && unshare -n true 2> /dev/null; then exec env ALONE=1 unshare -n "$0" "$@"; fi
if [ -n "${ALONE:-}" ]; then
  ip link set lo up 2> /dev/null || python3 -c 'import fcntl, socket, struct
fcntl.ioctl(socket.socket(), 0x8914, struct.pack("16sH14x", b"lo", 0x41))' || exit 1
fi
here=$(cd "$(dirname "$0")" && pwd); node=$1; only=${2:-.}; jobs=${3:-4}
work=${WORK:-$(mktemp -d)}; mkdir -p "$work"
rm -f "$work"/*.out "$work"/*/sides.json "$work"/*/different.json
node "$here/e2e/local.mjs" &
local=$!
trap 'kill $local; [ -n "${WORK:-}" ] || rm -rf "$work"' EXIT
pids=()
for i in $(seq 0 $((jobs - 1))); do
  node --no-warnings "$here/e2e/run.mjs" --node "$node" --gateway "$here/../target/release/vansrouter" \
    --work "$work/$i" --only "$only" --part "$i/$jobs" --show "${SHOW:-1}" > "$work/$i.out" 2>&1 &
  pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid" || fail=1; done
grep -hE "^[0-9]+ equal|Error|did not" "$work"/*.out
exit "${fail:-0}"
