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

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
root=$(CDPATH= cd -- "$here/.." && pwd -P)
version=${RELEASE_VERSION:-}
signer=f1e7c84dcbf980e9bfd3aa046f56111796a7d363

printf '%s\n' "$version" | LC_ALL=C awk '
  NR == 1 && /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$/ {
    split($0, core, "."); valid = core[1] > 0 || core[2] < 7 || core[2] >= 14
  }
  END { exit !(NR == 1 && valid) }
' || fail "RELEASE_VERSION must use the native Desktop layout"
[ "$(uname -s)-$(uname -m)" = Darwin-arm64 ] || fail "Apple Silicon macOS is required"

outdir=
executable=
executable_sha=
speech_library=
discord_voice=
identity=
if [ "${1:-}" = -- ]; then shift; fi
for arg do
  case "$arg" in
    --outdir=?*) [ -z "$outdir" ] || fail "Duplicate --outdir"; outdir=${arg#*=} ;;
    --executable=?*) [ -z "$executable" ] || fail "Duplicate --executable"; executable=${arg#*=} ;;
    --executable-sha256=?*) [ -z "$executable_sha" ] || fail "Duplicate --executable-sha256"; executable_sha=${arg#*=} ;;
    --speech-library=?*) [ -z "$speech_library" ] || fail "Duplicate --speech-library"; speech_library=${arg#*=} ;;
    --discord-voice=?*) [ -z "$discord_voice" ] || fail "Duplicate --discord-voice"; discord_voice=${arg#*=} ;;
    --sign-identity=?*) [ -z "$identity" ] || fail "Duplicate --sign-identity"; identity=${arg#*=} ;;
    *) fail "Expected --outdir, --executable, --executable-sha256, --speech-library, --sign-identity and optional --discord-voice" ;;
  esac
done
[ "$identity" = "$signer" ] || fail "The pinned release signing identity is required"
case "$executable" in /*/ycoding-desktop) ;; *) fail "--executable must name an absolute ycoding-desktop artifact" ;; esac
[ -f "$executable" ] && [ ! -L "$executable" ] && [ -s "$executable" ] && [ -x "$executable" ] || fail "Desktop launcher must be an executable regular file"
printf '%s\n' "$executable_sha" | grep -Eqx '[0-9a-f]{64}' && [ "$(digest "$executable")" = "$executable_sha" ] || fail "Desktop launcher digest does not match the producer"
[ "$(lipo -archs "$executable")" = arm64 ] || fail "Desktop launcher is not an Apple Silicon artifact"
case "$speech_library" in /*/libycoding_speech.dylib) ;; *) fail "--speech-library must name an absolute libycoding_speech.dylib artifact" ;; esac
[ -f "$speech_library" ] && [ ! -L "$speech_library" ] && [ -s "$speech_library" ] || fail "Speech library must be a regular file"
[ "$(lipo -archs "$speech_library")" = arm64 ] || fail "Speech library is not an Apple Silicon artifact"
[ "$(otool -D "$speech_library" | tail -n 1)" = @rpath/libycoding_speech.dylib ] || fail "Speech library has an unexpected install name"
speech_input_sha=$(digest "$speech_library") || fail "Could not hash the speech library"
discord_voice_manifest_sha=
if [ -n "$discord_voice" ]; then
  case "$discord_voice" in /*/discord-voice) ;; *) fail "--discord-voice must name an absolute discord-voice directory" ;; esac
  [ -d "$discord_voice" ] && [ ! -L "$discord_voice" ] || fail "Discord voice helper must be a real directory"
  python3 -B "$here/yecho-sdk.py" --check-helper "$discord_voice" --target darwin-arm64 || fail "Unverified Discord voice helper"
  discord_voice_manifest_sha=$(digest "$discord_voice/SHA256SUMS.json") || fail "Could not hash the Discord voice helper manifest"
fi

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
speech="$contents/Frameworks/libycoding_speech.dylib"
runtime_path=backend/ycoding-runtime
runtime="$resources/$runtime_path"
manifest="$resources/backend-manifest.json"

(
  cd "$root"
  RECEIPT_PROFILE=release RECEIPT_TARGET=darwin-arm64 \
    bash script/runtime-receipt.sh verify "$artifact" "$runtime"
) || fail "Runtime receipt verification failed"
receipt="$artifact/receipt.json"
[ "$(digest "$receipt")" = "$RECEIPT_SHA256" ] || fail "The runtime receipt changed during verification"
runtime_sha=$(jq -er '.binary.sha256' "$receipt") || fail "Invalid runtime receipt digest"
runtime_bytes=$(jq -er '.binary.bytes' "$receipt") || fail "Invalid runtime receipt size"
[ -f "$runtime" ] && [ ! -L "$runtime" ] && [ -x "$runtime" ] && [ "$(digest "$runtime")" = "$runtime_sha" ] &&
  [ "$(wc -c < "$runtime")" -eq "$runtime_bytes" ] || fail "The packaged runtime does not match the producer receipt"
[ "$(lipo -archs "$runtime")" = arm64 ] || fail "Runtime is not an Apple Silicon artifact"
/bin/sh "$here/macos-signing.sh" verify runtime "$runtime" || fail "Runtime signature verification failed"
actual_version=$(unset YCODING_VERSION; "$runtime" --version) || fail "Could not read the runtime version"
[ "$actual_version" = "ycoding-runtime $version" ] || fail "Runtime version does not match $version"

mkdir "$contents/Helpers"
bun "$here/build-interaction-macos.ts" "$contents/Helpers/YCoding Interaction.app" || fail "Interaction helper build failed"
mkdir "$contents/MacOS"
cp "$executable" "$launcher"
chmod 0755 "$launcher"
[ "$(digest "$launcher")" = "$executable_sha" ] || fail "Desktop launcher digest changed while copying the producer artifact"
mkdir "$contents/Frameworks"
cp "$speech_library" "$speech"
chmod 0644 "$speech"
[ "$(digest "$speech")" = "$speech_input_sha" ] || fail "Speech library digest changed while copying the producer artifact"
/bin/sh "$here/macos-signing.sh" sign speech "$speech" || fail "Speech library signing failed"
discord_voice_dest="$resources/backend/discord-voice"
if [ -n "$discord_voice" ]; then
  cp -R "$discord_voice" "$discord_voice_dest" || fail "Discord voice helper copy failed"
  python3 -B "$here/yecho-sdk.py" --check-relative "$runtime" --target darwin-arm64 || fail "Staged Discord voice helper verification failed"
  [ "$(digest "$discord_voice_dest/SHA256SUMS.json")" = "$discord_voice_manifest_sha" ] || fail "Discord voice helper manifest digest changed while copying"
else
  printf 'Native Desktop build: Discord voice route unavailable (discord_helper: --discord-voice not supplied; missing Contents/Resources/backend/discord-voice). Google Meet tab and Attendee routes are unaffected.\n' >&2
fi
iconutil -c icns -o "$resources/AppIcon.icns" "$here/desktop-release/icon.iconset"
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
<key>NSAudioCaptureUsageDescription</key><string>YCoding captures system audio when you start meeting transcription.</string>
<key>NSMicrophoneUsageDescription</key><string>YCoding uses your microphone only when you start a voice conversation.</string>
<key>CFBundleVersion</key><string>$core</string>
<key>CFBundleShortVersionString</key><string>$core</string>
<key>YCodingReleaseVersion</key><string>$version</string>
</dict></plist>
EOF
bun "$here/release-archive.ts" backend-manifest "$version" "$resources" > "$manifest" || fail "Could not bind all backend files"
[ "$(jq -er --arg path "$runtime_path" '.files[$path]' "$manifest")" = "$runtime_sha" ] || fail "Backend runtime changed before sealing"
manifest_sha=$(digest "$manifest") || fail "Could not hash the backend manifest"

/bin/sh "$here/macos-signing.sh" sign desktop "$app" || fail "Desktop app signing failed"
[ -s "$contents/_CodeSignature/CodeResources" ] || fail "Desktop app has no resource seal"
[ "$(digest "$runtime")" = "$runtime_sha" ] && [ "$(digest "$manifest")" = "$manifest_sha" ] || fail "Desktop signing changed the sealed backend"
if [ -n "$discord_voice" ]; then
  [ "$(digest "$discord_voice_dest/SHA256SUMS.json")" = "$discord_voice_manifest_sha" ] || fail "Desktop signing changed the sealed Discord voice helper"
  python3 -B "$here/yecho-sdk.py" --check-relative "$runtime" --target darwin-arm64 || fail "Signed Desktop Discord voice helper verification failed"
fi
launcher_sha=$(digest "$launcher") || fail "Could not hash the signed Desktop launcher"
speech_sha=$(digest "$speech") || fail "Could not hash the signed speech library"

jq -n --arg version "$version" --arg receipt "$RECEIPT_SHA256" --arg runtime "$runtime_sha" --argjson bytes "$runtime_bytes" \
  --arg launcher "$launcher_sha" --arg input "$executable_sha" --arg manifest "$manifest_sha" \
  --arg speech_input "$speech_input_sha" --arg speech "$speech_sha" \
  --arg discord_voice_manifest "$discord_voice_manifest_sha" \
  '{version: $version, runtimeReceiptSha256: $receipt, runtime: {sha256: $runtime, bytes: $bytes}, executable: {inputSha256: $input, sha256: $launcher}, speech: {inputSha256: $speech_input, sha256: $speech}, manifest: {sha256: $manifest}}
  + (if $discord_voice_manifest != "" then {discordVoice: {target: "darwin-arm64", manifestSha256: $discord_voice_manifest, relativePath: "Contents/Resources/backend/discord-voice"}} else {} end)' \
  > "$outdir/build-receipt.json"
complete=true
