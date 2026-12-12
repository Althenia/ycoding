#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"

command -v sccache >/dev/null 2>&1 || { echo "install sccache and run script/sccache-setup.sh first" >&2; exit 1; }
stats="$(sccache --show-stats)"
case "$stats" in
  *"Cache location"*"s3"*) ;;
  *) echo "sccache is not using the R2 bucket; run script/sccache-setup.sh" >&2; exit 1 ;;
esac

packages=(-p ycoding-runtime --bin ycoding-runtime --bin ycoding-chrome-host -p ycoding-tui --bin ycoding-tui)
if [ "${1:-}" = --desktop ]; then packages+=(-p ycoding-desktop --bin ycoding-desktop); fi

cd "$root"
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-1.100.1}"
export CARGO_HOME="$cargo_home"
export CARGO_INCREMENTAL=0
export YCODING_CHANNEL="${YCODING_CHANNEL:-latest}"
export CARGO_PROFILE_RELEASE_OPT_LEVEL=1
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256
export SCCACHE_BASEDIRS="$cargo_home/registry/src:${RUSTUP_HOME:-$HOME/.rustup}"
export SCCACHE_SKIP_CACHE_CHECK=1

sccache --zero-stats >/dev/null
cargo build --locked --release "${packages[@]}"
sccache --show-stats | grep -E 'Compile requests|Cache hits|Cache misses|Cache errors|Cache write errors'
