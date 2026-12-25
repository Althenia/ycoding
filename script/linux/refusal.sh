#!/usr/bin/env bash
set -euo pipefail

version=${1:?usage: script/linux/refusal.sh <version>, inside a container whose glibc is older than 2.38}

fail() {
  printf 'FAILED refused: %s\n' "$1"
  exit 1
}

glibc=$(getconf GNU_LIBC_VERSION) || fail "this system has no glibc"
[ "$glibc" = "glibc 2.35" ] || fail "this system has $glibc, not glibc 2.35"

work=$(mktemp -d)
export HOME="$work/home"
mkdir -p "$HOME/.ycoding/bin" "$work/package" "$work/shim"
tar -xzf "/package/ycoding-$version-linux-x64.tar.gz" -C "$work/package"
printf '#!/bin/sh\ntouch "%s/requested"\nexit 1\n' "$work" >"$work/shim/curl"
chmod +x "$work/shim/curl"

state() { (cd "$HOME" && find . -printf '%p %y %m %s\n' | LC_ALL=C sort && find . -type f -exec sha256sum {} + | LC_ALL=C sort -k 2); }
before=$(state)
unchanged() {
  [ ! -e "$work/requested" ] || fail "$1 made a download request"
  [ "$(state)" = "$before" ] || fail "$1 changed the home folder"
}

if said=$(PATH="$work/shim:$PATH" YCODING_VERSION="$version" sh /source/script/install.sh 2>&1); then fail "install.sh succeeded"; fi
printf '%s\n' "$said"
grep -qF "YCoding for Linux needs glibc 2.38 or newer; this system has glibc 2.35." <<<"$said" || fail "install.sh did not name the minimum"
unchanged install.sh
echo "PASS refused: install.sh on glibc 2.35 names glibc 2.38 and changes nothing"

cp "$work/package/ycoding-native" "$HOME/.ycoding/bin/ycoding"
cp "$work/package/ycoding-runtime" "$HOME/.ycoding/bin/ycoding-runtime"
before=$(state)

if said=$(PATH="$work/shim:$PATH" "$HOME/.ycoding/bin/ycoding" update 2>&1); then fail "ycoding update succeeded"; fi
printf '%s\n' "$said"
grep -qF "GLIBC_2.38" <<<"$said" || fail "ycoding update did not name the minimum"
unchanged "ycoding update"
echo "PASS refused: ycoding update on glibc 2.35 names GLIBC_2.38 and changes nothing"
