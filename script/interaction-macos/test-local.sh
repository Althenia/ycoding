#!/bin/sh
set -eu

if [ "$#" -ne 1 ] || [ "${1-}" != --local-mac ] ||
   [ -n "${CI+x}${SSH_CONNECTION+x}${SSH_TTY+x}${YCODING_TEST_ISOLATED_MACOS+x}" ] ||
   [ -n "${PILL_RENDER_DIR+x}${YCODING_OVERLAY_RENDER_DIR+x}${LIVE_CONTROL_EVENTS+x}" ]; then
  echo 'Local fixture tests require only --local-mac, on the local console without recording.' >&2
  exit 77
fi
if [ "$(uname -s)" != Darwin ] || [ "$(stat -f %u /dev/console)" != "$(id -u)" ]; then
  echo 'Local fixture tests require the foreground Mac account.' >&2
  exit 77
fi

cd "$(dirname "$0")/../.."
work=$(mktemp -d "${TMPDIR:-/tmp}/ycoding-local-mac.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
export CLANG_MODULE_CACHE_PATH="$work/modules"
export YCODING_LIVE_TESTAPPS="$work/fixtures"
sh script/live-control-testapp/build.sh "$YCODING_LIVE_TESTAPPS"

set -- script/computer-use/main.swift
for file in script/interaction-macos/*.swift; do
  [ "$file" = script/interaction-macos/Entry.swift ] || set -- "$@" "$file"
done
suites='InteractionWindows LiveControl Overlay PenReset PillMemory Pill WindowSafety ServiceWiring'
for suite in $suites; do
  xcrun swiftc -parse-as-library -D YCODING_INTERACTION -target "$(uname -m)-apple-macosx14.0" \
    -import-objc-header script/computer-use/CGVirtualDisplay.h "$@" \
    "script/interaction-macos/tests/${suite}Tests.swift" -o "$work/${suite}Tests"
done

echo 'Running local fixtures. Floating panels and drawing surfaces may appear. Control-C stops the run.'
result=0
for suite in $suites; do
  rc=0
  "$work/${suite}Tests" --local-mac || rc=$?
  printf '%sTests exit=%s\n' "$suite" "$rc"
  case "$rc" in
    0) ;;
    2) if [ "$result" = 0 ]; then result=2; fi ;;
    77|130|143) exit "$rc" ;;
    *) result=1 ;;
  esac
done
exit "$result"
