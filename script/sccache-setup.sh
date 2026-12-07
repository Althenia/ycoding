#!/usr/bin/env bash
set -euo pipefail

bucket=ycoding-rust-cache
profile=ycoding-r2

: "${SCCACHE_R2_ENDPOINT:?set SCCACHE_R2_ENDPOINT to the R2 S3 endpoint (https://<account-id>.r2.cloudflarestorage.com)}"
: "${SCCACHE_R2_ACCESS_KEY_ID:?set SCCACHE_R2_ACCESS_KEY_ID}"
if [ -z "${SCCACHE_R2_SECRET_ACCESS_KEY:-}" ]; then
  [ -t 0 ] || { echo "set SCCACHE_R2_SECRET_ACCESS_KEY or run from a terminal" >&2; exit 1; }
  read -r -s -p "R2 secret access key: " SCCACHE_R2_SECRET_ACCESS_KEY
  echo
fi

[ "$(uname -s)" = Darwin ] || { echo "sccache-setup.sh supports macOS only" >&2; exit 1; }
command -v sccache >/dev/null 2>&1 || brew install sccache

cargo_home="${CARGO_HOME:-$HOME/.cargo}"
sccache_config="$HOME/Library/Application Support/Mozilla.sccache/config"
credentials="${AWS_SHARED_CREDENTIALS_FILE:-$HOME/.aws/credentials}"

umask 077
mkdir -p "$(dirname "$sccache_config")" "$(dirname "$credentials")" "$cargo_home"

cat > "$sccache_config" <<CONFIG
basedirs = ["$cargo_home/registry/src"]

[cache.s3]
bucket = "$bucket"
endpoint = "$SCCACHE_R2_ENDPOINT"
region = "auto"
key_prefix = "sccache"
use_ssl = true
no_credentials = false
CONFIG

touch "$credentials"
{
  awk -v header="[$profile]" '
    /^\[/ { skip = ($0 == header) }
    !skip { print }
  ' "$credentials"
  printf '[%s]\naws_access_key_id = %s\naws_secret_access_key = %s\n' "$profile" "$SCCACHE_R2_ACCESS_KEY_ID" "$SCCACHE_R2_SECRET_ACCESS_KEY"
} > "$credentials.tmp"
mv "$credentials.tmp" "$credentials"
chmod 600 "$credentials"

cat > "$cargo_home/sccache.toml" <<CONFIG
[build]
rustc-wrapper = "sccache"
incremental = false

[env]
AWS_PROFILE = "$profile"
SCCACHE_SKIP_CACHE_CHECK = "1"
CONFIG

cargo_config="$cargo_home/config.toml"
touch "$cargo_config"
if ! grep -q '^include *=.*sccache\.toml' "$cargo_config"; then
  { printf 'include = ["sccache.toml"]\n\n'; cat "$cargo_config"; } > "$cargo_config.tmp"
  mv "$cargo_config.tmp" "$cargo_config"
fi

sccache --stop-server >/dev/null 2>&1 || true
AWS_PROFILE="$profile" sccache --start-server
sccache --show-stats | grep -E 'Cache location|Cache errors'
