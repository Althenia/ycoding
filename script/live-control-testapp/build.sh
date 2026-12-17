#!/bin/sh
set -eu

usage="usage: build.sh <absolute output directory>"
[ "$#" -eq 1 ] || { echo "$usage" >&2; exit 64; }
case "$1" in /*) ;; *) echo "$usage" >&2; exit 64 ;; esac
here=$(cd "$(dirname "$0")" && pwd)
for name in BuildSettings ReleaseNotes; do
  app="$1/$name.app"
  mkdir -p "$app/Contents/MacOS"
  /usr/bin/xcrun swiftc -O -parse-as-library -target "$(uname -m)-apple-macosx14.0" \
    "$here/$name.swift" "$here/Ledger.swift" -o "$app/Contents/MacOS/$name"
  cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.synthetic.$name</string>
<key>CFBundleExecutable</key><string>$name</string>
<key>CFBundleName</key><string>$name</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST
  printf '%s\n' "$app"
done
