#!/bin/sh
set -eu

fail() {
  printf 'Native Desktop build: %s\n' "$1" >&2
  exit 1
}

digest() {
  hash=$(shasum -a 256 < "$1") || return 1
  printf '%s\n' "${hash%% *}"
}

here=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
root=$(CDPATH= cd -- "$here/../.." && pwd -P)
version=${RELEASE_VERSION:-}
signer=9dd524184b0db949ffac7f0ada0ae860ac7f5f85

printf '%s\n' "$version" | LC_ALL=C awk '
  NR == 1 && /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$/ {
    split($0, core, "."); valid = core[1] > 0 || core[2] >= 14
  }
  END { exit !(NR == 1 && valid) }
' || fail "RELEASE_VERSION must be a release version on the 0.14 or later line"
[ "$(uname -s)-$(uname -m)" = Darwin-arm64 ] || fail "Apple Silicon macOS is required"

outdir=
executable=
executable_sha=
identity=
if [ "${1:-}" = -- ]; then shift; fi
for arg do
  case "$arg" in
    --outdir=?*) [ -z "$outdir" ] || fail "Duplicate --outdir"; outdir=${arg#*=} ;;
    --executable=?*) [ -z "$executable" ] || fail "Duplicate --executable"; executable=${arg#*=} ;;
    --executable-sha256=?*) [ -z "$executable_sha" ] || fail "Duplicate --executable-sha256"; executable_sha=${arg#*=} ;;
    --sign-identity=?*) [ -z "$identity" ] || fail "Duplicate --sign-identity"; identity=${arg#*=} ;;
    *) fail "Expected --outdir, --executable, --executable-sha256 and --sign-identity" ;;
  esac
done
[ "$identity" = "$signer" ] || fail "The pinned release signing identity is required"
case "$executable" in /*/ycoding-desktop) ;; *) fail "--executable must name an absolute ycoding-desktop artifact" ;; esac
[ -f "$executable" ] && [ ! -L "$executable" ] && [ -s "$executable" ] && [ -x "$executable" ] || fail "Desktop launcher must be an executable regular file"
printf '%s\n' "$executable_sha" | grep -Eqx '[0-9a-f]{64}' && [ "$(digest "$executable")" = "$executable_sha" ] || fail "Desktop launcher digest does not match the producer"
[ "$(lipo -archs "$executable")" = arm64 ] || fail "Desktop launcher is not an Apple Silicon artifact"

artifact=${YCODING_RELEASE_RUNTIME_DIR:-}
case "$artifact" in /*) ;; *) fail "YCODING_RELEASE_RUNTIME_DIR must be an absolute runtime artifact directory" ;; esac
printf '%s\n' "${RECEIPT_SHA256:-}" | grep -Eqx '[0-9a-f]{64}' || fail "The producer runtime receipt digest is required"
[ -n "$outdir" ] || fail "--outdir must name a fresh output directory"
case "$outdir" in /*) ;; *) outdir="$PWD/$outdir" ;; esac
parent=$(CDPATH= cd -- "$(dirname -- "$outdir")" && pwd -P) || fail "The output parent must already exist"
outdir="$parent/$(basename -- "$outdir")"
case "$outdir" in "$root"|"$root"/*) fail "The output directory must be outside the repository" ;; esac

mkdir -- "$outdir" || fail "The output directory must be a fresh path"
complete=false
trap '[ "$complete" = true ] || rm -rf -- "$outdir"' 0
trap 'exit 1' HUP INT TERM

app="$outdir/YCoding Desktop.app"
contents="$app/Contents"
resources="$contents/Resources"
launcher="$contents/MacOS/ycoding-desktop"
runtime_path=backend/ycoding-runtime
runtime="$resources/$runtime_path"
manifest="$resources/backend-manifest.json"

(
  cd "$root"
  RECEIPT_PROFILE=release RECEIPT_TARGET=darwin-arm64 YCODING_BUNDLED_MODELS_PATH="$root/packages/cli/script/models-dev.snapshot.json" \
    bash script/runtime-receipt.sh verify "$artifact" "$runtime"
) || fail "Runtime receipt verification failed"
receipt="$artifact/receipt.json"
[ "$(digest "$receipt")" = "$RECEIPT_SHA256" ] || fail "The runtime receipt changed during verification"
runtime_sha=$(jq -er '.binary.sha256' "$receipt") || fail "Invalid runtime receipt digest"
runtime_bytes=$(jq -er '.binary.bytes' "$receipt") || fail "Invalid runtime receipt size"
[ -f "$runtime" ] && [ ! -L "$runtime" ] && [ -x "$runtime" ] && [ "$(digest "$runtime")" = "$runtime_sha" ] &&
  [ "$(wc -c < "$runtime")" -eq "$runtime_bytes" ] || fail "The packaged runtime does not match the producer receipt"
[ "$(lipo -archs "$runtime")" = arm64 ] || fail "Runtime is not an Apple Silicon artifact"
codesign --verify --strict -R "=identifier \"app.ycoding.runtime\" and certificate leaf = H\"$signer\"" "$runtime" || fail "Runtime signature verification failed"
actual_version=$(unset YCODING_VERSION; "$runtime" --version) || fail "Could not read the runtime version"
[ "$actual_version" = "ycoding-runtime $version" ] || fail "Runtime version does not match $version"

mkdir "$contents/MacOS"
cp "$executable" "$launcher"
chmod 0755 "$launcher"
[ "$(digest "$launcher")" = "$executable_sha" ] || fail "Desktop launcher digest changed while copying the producer artifact"
iconutil -c icns -o "$resources/AppIcon.icns" "$here/icon.iconset"
core=${version%%[-+]*}
cat > "$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>app.ycoding.desktop</string>
<key>CFBundleName</key><string>YCoding Desktop</string>
<key>CFBundleDisplayName</key><string>YCoding Desktop</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleExecutable</key><string>ycoding-desktop</string>
<key>CFBundleIconFile</key><string>AppIcon.icns</string>
<key>CFBundleVersion</key><string>$core</string>
<key>CFBundleShortVersionString</key><string>$core</string>
<key>YCodingReleaseVersion</key><string>$version</string>
</dict></plist>
EOF
jq -n --arg version "$version" --arg path "$runtime_path" --arg sha256 "$runtime_sha" '{version: $version, files: {($path): $sha256}}' > "$manifest"
manifest_sha=$(digest "$manifest") || fail "Could not hash the backend manifest"

codesign --sign "$signer" --force --timestamp=none --identifier app.ycoding.desktop "$app" || fail "Desktop app signing failed"
codesign --verify --deep --strict -R "=identifier \"app.ycoding.desktop\" and certificate leaf = H\"$signer\"" "$app" || fail "Desktop app signature verification failed"
[ -s "$contents/_CodeSignature/CodeResources" ] || fail "Desktop app has no resource seal"
[ "$(digest "$runtime")" = "$runtime_sha" ] && [ "$(digest "$manifest")" = "$manifest_sha" ] || fail "Desktop signing changed the sealed backend"
launcher_sha=$(digest "$launcher") || fail "Could not hash the signed Desktop launcher"

jq -n --arg version "$version" --arg receipt "$RECEIPT_SHA256" --arg runtime "$runtime_sha" --argjson bytes "$runtime_bytes" \
  --arg launcher "$launcher_sha" --arg input "$executable_sha" --arg manifest "$manifest_sha" \
  '{version: $version, runtimeReceiptSha256: $receipt, runtime: {sha256: $runtime, bytes: $bytes}, executable: {inputSha256: $input, sha256: $launcher}, manifest: {sha256: $manifest}}' \
  > "$outdir/build-receipt.json"
complete=true
