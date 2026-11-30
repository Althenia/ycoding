#!/bin/sh
# Build a locally sealed debug app and its sibling terminal client.
set -eu
umask 022
test "$(uname -s)-$(uname -m)" = Darwin-arm64 || { echo "Apple Silicon macOS required" >&2; exit 1; }
test "$#" = 1 || { echo "Usage: $0 <new-output-directory>" >&2; exit 2; }
root=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd -P)
out=$(cd -- "$(dirname -- "$1")" && pwd -P)/$(basename -- "$1")
mkdir "$out"
cd "$root"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/rust/target}"
export YCODING_VERSION=0.14.1 YCODING_CHANNEL=local
cargo build --offline --locked --manifest-path rust/Cargo.toml -p ycoding-runtime -p ycoding-tui

app="$out/YCoding Desktop Local.app"
contents="$app/Contents"
resources="$contents/Resources"
mkdir -p "$contents/MacOS" "$resources/backend"
runtime="$resources/backend/ycoding-runtime"
install -m 755 "$CARGO_TARGET_DIR/debug/ycoding-runtime" "$runtime"
codesign --force --sign - --timestamp=none --identifier app.ycoding.runtime.local "$runtime"
test "$(env -u YCODING_VERSION "$runtime" --version)" = "ycoding-runtime $YCODING_VERSION"
YCODING_LOCAL_RUNTIME_SHA256=$(shasum -a 256 "$runtime" | cut -d' ' -f1)
export YCODING_LOCAL_RUNTIME_SHA256
cargo build --offline --locked --manifest-path rust/Cargo.toml -p ycoding-desktop --features local-bundle
install -m 755 "$CARGO_TARGET_DIR/debug/ycoding-desktop" "$contents/MacOS/ycoding-desktop"
iconutil -c icns -o "$resources/AppIcon.icns" packages/desktop/icon.iconset
printf '{"version":"%s","files":{"backend/ycoding-runtime":"%s"}}\n' "$YCODING_VERSION" "$YCODING_LOCAL_RUNTIME_SHA256" > "$resources/backend-manifest.json"
cat >"$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>app.ycoding.desktop.local</string>
<key>CFBundleName</key><string>YCoding Desktop Local</string>
<key>CFBundleExecutable</key><string>ycoding-desktop</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>AppIcon.icns</string>
<key>CFBundleVersion</key><string>$YCODING_VERSION</string>
<key>CFBundleShortVersionString</key><string>$YCODING_VERSION</string>
<key>YCodingReleaseVersion</key><string>$YCODING_VERSION</string>
</dict></plist>
EOF
codesign --force --sign - --timestamp=none --identifier app.ycoding.desktop.local "$app"
codesign --verify --deep --strict -R '=identifier "app.ycoding.desktop.local"' "$app"
test "$(shasum -a 256 "$runtime" | cut -d' ' -f1)" = "$YCODING_LOCAL_RUNTIME_SHA256"
install -m 755 "$runtime" "$out/ycoding-runtime"
install -m 755 "$CARGO_TARGET_DIR/debug/ycoding-tui" "$out/ycoding-tui"
test "$("$out/ycoding-tui" --version)" = "ycoding-tui $YCODING_VERSION"
printf 'Local clients built in %s\n' "$out"
