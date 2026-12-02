#!/bin/sh
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
root=$(CDPATH= cd -- "$here/../.." && pwd -P)
found=
for directory in "$here" "$root/packages/cli" "$root"; do
  if [ ! -d "$directory" ] || [ ! -r "$directory" ] || [ ! -x "$directory" ]; then
    echo "A build directory cannot be listed for dotenv files, so the build is refused." >&2
    exit 1
  fi
  for entry in "$directory"/.[!.]* "$directory"/..?*; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    name=${entry##*/}
    case "$name" in
      .[eE][nN][vV]*) found="$found $entry" ;;
    esac
  done
done
if [ -n "$found" ]; then
  echo "Dotenv files are present:$found. Bun would load them at startup. They were not read or changed, and the build is refused." >&2
  exit 1
fi
for name in MODELS_DEV_API_JSON YCODING_MACOS_SIGNING_IDENTITY YCODING_MACOS_SIGNING_KEYCHAIN APPLE_SIGNING_IDENTITY APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_ISSUER APPLE_API_KEY APPLE_API_KEY_PATH APPLE_PROVIDER_SHORT_NAME ELECTROBUN_DEVELOPER_ID ELECTROBUN_APPLEID ELECTROBUN_APPLEIDPASS ELECTROBUN_TEAMID ELECTROBUN_APPLEAPIISSUER ELECTROBUN_APPLEAPIKEY ELECTROBUN_APPLEAPIKEYPATH; do
  if eval "[ \"\${$name+set}\" = set ]"; then
    echo "$name is set. This build refuses it; its value was not read and the environment is unchanged." >&2
    exit 1
  fi
done
if [ -n "${RELEASE_VERSION:-}" ] && printf '%s\n' "${RELEASE_VERSION%%[-+]*}" | LC_ALL=C awk -F . '
  $1 > 0 || $2 >= 14 { native = 1 }
  END { exit !native }
'; then
  exec /bin/sh "$here/script/build-native.sh" "$@"
fi
cd "$here"
exec bun run script/build.ts "$@"
