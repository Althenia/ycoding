#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
[[ -d node_modules ]] || bun install --frozen-lockfile

fixtures=rust/crates/tui/tests/fixtures
rm -rf "$fixtures"
mkdir -p "$fixtures"

cd packages/tui
for capture in test/oracle-capture/*.capture.ts; do
  echo "capturing $capture"
  TZ=UTC bun test "./$capture"
done
