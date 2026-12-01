#!/usr/bin/env bash
set -euo pipefail

runtime=$(realpath "${1:?pass the ycoding-runtime executable}")
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
rustc --edition 2024 -C target-feature=+crt-static \
  rust/crates/runtime/tests/fixtures/harness_plugin.rs -o "$scratch/plugin"
export HOME="$scratch/home" XDG_CONFIG_HOME="$scratch/config" XDG_STATE_HOME="$scratch/state"
export XDG_CACHE_HOME="$scratch/cache" XDG_DATA_HOME="$scratch/data"
export YCODING_CONFIG_DIR="$scratch/config/ycoding"
mkdir -p "$HOME" "$YCODING_CONFIG_DIR" "$XDG_STATE_HOME/ycoding/harness"
printf '%s\n' '{"harness":{"enabled":true}}' > "$YCODING_CONFIG_DIR/ycoding.jsonc"
digest=$(sha256sum "$scratch/plugin" | cut -d' ' -f1)
approval="$XDG_STATE_HOME/ycoding/harness/approvals.json"
cd "$scratch"

reject() {
  local reason=$1 artifact=$2 output
  if output=$("$runtime" harness plugin-init fixture "$artifact" 2>&1); then
    echo "Plugin unexpectedly initialized"
    return 1
  fi
  if [[ "$output" != "Rust plugin initialization refused: $reason" ]]; then
    echo "Expected $reason from runtime admission"
    return 1
  fi
}

reject UnapprovedArtifact "$scratch/plugin"
printf '{"schemaVersion":1,"resources":[],"plugins":[{"identity":"fixture","apiVersion":1,"binarySha256":"%s","capabilities":[]}]}\n' \
  "$digest" > "$approval"
cp "$scratch/plugin" "$scratch/replacement"
printf 'replacement' >> "$scratch/replacement"
reject UnapprovedArtifact "$scratch/replacement"

# Report host namespace setup errors independently of the runtime's deliberately
# terse error. No host path or network is exposed to executable code.
if ! env -i /usr/bin/bwrap --unshare-user --disable-userns --unshare-pid --unshare-net \
    --unshare-ipc --unshare-uts --new-session --die-with-parent --clearenv \
    --cap-drop ALL --remount-ro / --chdir / -- /no-executable 2>"$scratch/preflight"; then
  if ! grep -qx 'bwrap: execvp /no-executable: No such file or directory' "$scratch/preflight"; then
    reject ConfinementUnavailable "$scratch/plugin"
    cat "$scratch/preflight" >&2
    exit 1
  fi
fi
"$runtime" harness plugin-init fixture "$scratch/plugin"
echo 'Confined Rust plugin initialized; missing and changed approvals were refused.'
