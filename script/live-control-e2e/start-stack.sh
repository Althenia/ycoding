#!/bin/sh
set -eu

runtime=${1:?Usage: [STACK_FRONTEND=<dir>/ycoding] start-stack.sh <ycoding-runtime> <disposable home> <model directory> [roles...]}
home=${2:?}
models=${3:?}
shift 3
here=$(cd "$(dirname "$0")" && pwd)
detach() { /usr/bin/python3 -c 'import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$@"; }
mkdir -p "$home/config" "$home/tmp" "$home/work" "$home/logs"
LIVE_MODEL="$models/sherpa-onnx-streaming-zipformer-en-2023-06-26" bun -e '
  const config = await Bun.file(process.argv[1]).json()
  config.live_control.speech.local_model = process.env.LIVE_MODEL
  await Bun.write(process.argv[2], JSON.stringify(config, null, 2))
' "$here/local.jsonc" "$home/config/ycoding.jsonc"

for role in "$@"; do
  YCODING_LIVE_MODELS=$models bun "$here/local-models.ts" serve "$role" "$home/logs/$role.log"
done

detach /usr/bin/sandbox-exec -f "$here/egress-deny.sb" "$(command -v bun)" "$here/planner-proxy.ts" \
  '{"smollm2-1.7b-instruct":"http://127.0.0.1:18082","qwen3-vl-2b-instruct":"http://127.0.0.1:18083"}' 18180 \
  < /dev/null > "$home/logs/proxy.log" 2>&1 &
echo "{\"proxy\":$!}"

cd "$home/work"
if [ -n "${STACK_FRONTEND:-}" ]; then
  set -- "$runtime" serve --hostname 127.0.0.1 --port 18190 --frontend-executable "$STACK_FRONTEND"
else
  set -- /usr/bin/sandbox-exec -f "$here/egress-deny.sb" "$runtime" serve --hostname 127.0.0.1 --port 18190
fi
detach /usr/bin/env -i PATH=/usr/bin:/bin HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_STATE_HOME="$home/.state" \
  XDG_DATA_HOME="$home/.data" XDG_CACHE_HOME="$home/.cache" YCODING_CONFIG_DIR="$home/config" TMPDIR="$home/tmp" \
  YCODING_DISABLE_AUTOUPDATE=1 "$@" < /dev/null > "$home/logs/runtime.log" 2>&1 &
echo "{\"runtime\":$!}"
for _ in $(seq 1 120); do
  grep -q '^server password ' "$home/logs/runtime.log" 2>/dev/null && break
  sleep 0.25
done
(umask 077 && sed -n 's/^server password //p' "$home/logs/runtime.log" > "$home/password")
test -s "$home/password"
