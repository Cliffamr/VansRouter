#!/usr/bin/env bash
# Compare the gateway with the Node server on whole requests.
#   rust/parity/e2e.sh <.next/standalone> [regex for case names] [jobs]
# GATEWAY: another program than the release build.
set -uo pipefail
# No request may reach a real provider: when the made-up proxy fails on purpose,
# both servers try the real address. So everything runs without a network.
if [ -z "${ALONE:-}" ] && unshare -n true 2> /dev/null; then exec env ALONE=1 unshare -n "$0" "$@"; fi
if [ -n "${ALONE:-}" ]; then
  # Brings the loopback device up, with a second address that counts as one on
  # the internet: some requests are refused when they lead anywhere else.
  python3 -c 'import fcntl, socket, struct
s = socket.socket()
fcntl.ioctl(s, 0x8914, struct.pack("16sH14x", b"lo", 0x41))
fcntl.ioctl(s, 0x8916, struct.pack("16sHH4s8x", b"lo:1", socket.AF_INET, 0, socket.inet_aton("93.184.216.34")))' || exit 1
fi
here=$(cd "$(dirname "$0")" && pwd); node=$1; only=${2:-.}; jobs=${3:-4}
work=${WORK:-$(mktemp -d)}; mkdir -p "$work"
rm -f "$work"/*.out "$work"/*/sides.json "$work"/*/different.json
node "$here/e2e/local.mjs" &
local=$!
trap 'kill $local; [ -n "${WORK:-}" ] || rm -rf "$work"' EXIT
pids=()
for i in $(seq 0 $((jobs - 1))); do
  node --no-warnings "$here/e2e/run.mjs" --node "$node" --gateway "${GATEWAY:-$here/../target/release/vansrouter}" \
    --work "$work/$i" --only "$only" --part "$i/$jobs" --show "${SHOW:-1}" > "$work/$i.out" 2>&1 &
  pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid" || fail=1; done
grep -hE "^[0-9]+ equal|Error|did not" "$work"/*.out
exit "${fail:-0}"
