#!/bin/sh
set -eu

# The one production macOS signing contract. release.yml and local release publishing both sign
# and verify through this script, so a component carries the same identifier, designated
# requirement, options and entitlements whichever machine signed it. Development builds use their
# own identifiers (for example `app.ycoding.desktop.local`) and never call this script.
#
# The designated requirement is explicit: codesign otherwise derives it from the certificate chain
# in the signer's keychain search list, which differs between the CI keychain and a workstation.

signer=f1e7c84dcbf980e9bfd3aa046f56111796a7d363

fail() {
  printf 'macOS signing: %s\n' "$1" >&2
  exit 1
}

usage="usage: macos-signing.sh sign|verify cli|runtime|chrome-host|speech|interaction|desktop <path>"
[ "$#" -eq 3 ] || fail "$usage"
case "$1" in sign | verify) ;; *) fail "$usage" ;; esac
action=$1
component=$2
target=$3
case "$component" in
  cli | runtime | chrome-host | speech) bundle=false options= flags='0x0(none)' ;;
  interaction) bundle=true options=runtime flags='0x10000(runtime)' ;;
  desktop) bundle=true options= flags='0x0(none)' ;;
  *) fail "unknown component $component" ;;
esac
identifier=app.ycoding.$component
requirement="identifier \"$identifier\" and certificate leaf = H\"$signer\""

[ "$(uname -s)" = Darwin ] || fail "macOS is required"
if [ "$bundle" = true ]; then
  case "$target" in *.app) ;; *) fail "$target is not an application bundle" ;; esac
  [ -d "$target" ] && [ ! -L "$target" ] || fail "$target is not an application bundle directory"
  [ "$(plutil -extract CFBundleIdentifier raw -o - "$target/Contents/Info.plist")" = "$identifier" ] ||
    fail "$target does not declare CFBundleIdentifier $identifier"
else
  [ -f "$target" ] && [ ! -L "$target" ] || fail "$target is not a regular file"
fi

if [ "$action" = sign ]; then
  set -- --sign "$signer" --force --timestamp=none
  if [ -n "$options" ]; then set -- "$@" --options "$options"; fi
  codesign "$@" --identifier "$identifier" --requirements "=designated => $requirement" "$target" ||
    fail "signing $target as $identifier failed"
fi

set -- --verify --strict
if [ "$bundle" = true ]; then set -- --verify --deep --strict; fi
codesign "$@" -R "=$requirement" "$target" || fail "$target does not satisfy $requirement"
details=$(codesign -d -r- --verbose=2 "$target" 2>&1) || fail "could not read the signature of $target"
printf '%s\n' "$details" | grep -Fqx "designated => $requirement" ||
  fail "$target does not carry the designated requirement $requirement"
actual=$(printf '%s\n' "$details" | sed -n 's/^CodeDirectory .* flags=\([^ ]*\) .*/\1/p')
[ "$actual" = "$flags" ] || fail "$target has code signature flags ${actual:-unknown}, expected $flags"
if printf '%s\n' "$details" | grep -q '^Timestamp='; then fail "$target carries a secure timestamp"; fi
entitlements=$(codesign -d --entitlements - --xml "$target" 2>/dev/null) || fail "could not read the entitlements of $target"
[ -z "$entitlements" ] || fail "$target carries entitlements"
