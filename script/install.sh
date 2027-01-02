#!/bin/sh

set -eu

repository="Althenia/ycoding"
signer=f1e7c84dcbf980e9bfd3aa046f56111796a7d363
install_dir="$HOME/.ycoding/bin"
legacy_install_dir="$HOME/.local/bin"
receipt="$install_dir/.ycoding-native-release"
rollback_manifest="$install_dir/.ycoding-rollback-manifest"
rollback_lock="$install_dir/.ycoding-rollback-lock"
rollback_lock_held=false
desktop_name='YCoding Desktop.app'
applications="$HOME/Applications"
desktop="$applications/$desktop_name"
desktop_stage=
desktop_swapping=false
committed=false
temporary=
candidate=
runtime_candidate=
receipt_candidate=
helper_candidate=
app_candidate=
binary_backup=
binary_copy=
runtime_backup=
receipt_backup=
helper_backup=
app_backup=
legacy_app_backup=
computer_use_backup=
legacy_helper_backup=
app_name=
app_executable=ycoding-computer-helper
helper_required=true
bundle_id=app.ycoding.computer-helper
legacy_app=ycoding-computer-helper.app
computer_use_app="YCoding Computer Use.app"
legacy_helper=ycoding-computer-helper
extension_name=ycoding-chrome-extension
extension_files="icons/ycoding-128.png icons/ycoding-16.png icons/ycoding-32.png icons/ycoding-48.png manifest.json popup.css popup.html popup.js protocol.js service-worker.js"
extension_required=false
extension_candidate=
extension_backup=
install_transaction=false
binary_backed_up=false
runtime_backed_up=false
receipt_backed_up=false
helper_backed_up=false
app_backed_up=false
legacy_app_backed_up=false
legacy_helper_backed_up=false
extension_backed_up=false
extension_installed=false
chrome_host_candidate=
chrome_host_backup=
discord_voice_name=discord-voice
discord_voice_required=false
discord_voice_desktop_present=false
discord_voice_candidate=
discord_voice_backup=
discord_voice_backed_up=false
discord_voice_installed=false
discord_voice_pin=
discord_voice_cli_sha=
discord_voice_desktop_sha=
binary_installed=false
runtime_installed=false
chrome_host_backed_up=false
chrome_host_installed=false
receipt_installed=false
helper_installed=false
app_installed=false

cleanup() {
  status=$?
  trap - 0
  trap '' HUP INT TERM
  set +e
  if [ "$committed" = true ]; then status=0; fi
  if [ "$install_transaction" = true ]; then
    restore_status=0
    if [ "$desktop_swapping" = true ]; then
      if [ ! -d "$desktop_stage/$desktop_name" ]; then
        mv -f "$desktop" "$desktop_stage/$desktop_name" || restore_status=1
      fi
      if [ -d "$desktop_stage/previous" ] && { [ -e "$desktop" ] || [ -L "$desktop" ] || ! mv -f "$desktop_stage/previous" "$desktop"; }; then
        printf 'ycoding installer: Desktop backup retained at %s/previous\n' "$desktop_stage" >&2
        desktop_stage=
        restore_status=1
      fi
    fi
    if [ "$binary_installed" = true ] && [ "$binary_backed_up" = false ]; then
      rm -f "$install_dir/ycoding" || restore_status=1
    fi
    if [ "$runtime_installed" = true ]; then
      rm -f "$install_dir/ycoding-runtime" || restore_status=1
    fi
    if [ "$chrome_host_installed" = true ]; then
      rm -f "$install_dir/ycoding-chrome-host" || restore_status=1
    fi
    if [ "$receipt_installed" = true ]; then
      rm -f "$receipt" || restore_status=1
    fi
    if [ "$helper_installed" = true ] || [ "$helper_backed_up" = true ]; then
      rm -f "$install_dir/$legacy_helper" || restore_status=1
    fi
    if [ "$app_installed" = true ] || [ "$app_backed_up" = true ]; then
      rm -rf "$install_dir/$app_name" || restore_status=1
    fi
    if [ "$chrome_host_backed_up" = true ]; then
      if mv -f "$chrome_host_backup" "$install_dir/ycoding-chrome-host"; then
        chrome_host_backed_up=false
        chrome_host_backup=
      else
        printf 'ycoding installer: Chrome host backup retained at %s\n' "$chrome_host_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/ycoding-chrome-host" >&2
        restore_status=1
      fi
    fi
    if [ "$runtime_backed_up" = true ]; then
      if mv -f "$runtime_backup" "$install_dir/ycoding-runtime"; then
        runtime_backed_up=false
        runtime_backup=
      else
        printf 'ycoding installer: Runtime backup retained at %s\n' "$runtime_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/ycoding-runtime" >&2
        restore_status=1
      fi
    fi
    if [ "$binary_backed_up" = true ]; then
      if mv -f "$binary_backup" "$install_dir/ycoding"; then
        binary_backed_up=false
        binary_backup=
      else
        printf 'ycoding installer: YCoding executable backup retained at %s\n' "$binary_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/ycoding" >&2
        restore_status=1
      fi
    fi
    if [ "$receipt_backed_up" = true ]; then
      if mv -f "$receipt_backup" "$receipt"; then
        receipt_backed_up=false
        receipt_backup=
      else
        printf 'ycoding installer: Native release receipt backup retained at %s\n' "$receipt_backup" >&2
        restore_status=1
      fi
    fi
    if [ "$helper_backed_up" = true ]; then
      if mv -f "$helper_backup" "$install_dir/$legacy_helper"; then
        helper_backed_up=false
        helper_backup=
      else
        printf 'ycoding installer: Computer helper backup retained at %s\n' "$helper_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/$legacy_helper" >&2
        restore_status=1
      fi
    fi
    if [ "$app_backed_up" = true ]; then
      if mv -f "$app_backup" "$install_dir/$app_name"; then
        app_backed_up=false
        app_backup=
      else
        printf 'ycoding installer: Computer helper app backup retained at %s\n' "$app_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/$app_name" >&2
        restore_status=1
      fi
    fi
    if [ "$legacy_app_backed_up" = true ]; then
      if mv -f "$legacy_app_backup" "$install_dir/$legacy_app"; then
        legacy_app_backed_up=false
        legacy_app_backup=
      else
        printf 'ycoding installer: Computer helper app backup retained at %s\n' "$legacy_app_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/$legacy_app" >&2
        restore_status=1
      fi
    fi
    if [ "$extension_installed" = true ] || [ "$extension_backed_up" = true ]; then
      rm -rf "$install_dir/$extension_name" || restore_status=1
    fi
    if [ "$discord_voice_installed" = true ] || [ "$discord_voice_backed_up" = true ]; then
      rm -rf "$install_dir/$discord_voice_name" || restore_status=1
    fi
    if [ -n "$computer_use_backup" ] && [ -d "$computer_use_backup/$computer_use_app" ]; then
      if ! mv -f "$computer_use_backup/$computer_use_app" "$install_dir/$computer_use_app"; then
        printf 'ycoding installer: Computer Use app backup retained at %s\n' "$computer_use_backup/$computer_use_app" >&2
        restore_status=1
      fi
    fi
    if [ "$extension_backed_up" = true ]; then
      if mv -f "$extension_backup" "$install_dir/$extension_name"; then
        extension_backed_up=false
        extension_backup=
      else
        printf 'ycoding installer: Chrome extension backup retained at %s\n' "$extension_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/$extension_name" >&2
        restore_status=1
      fi
    fi
    if [ "$discord_voice_backed_up" = true ]; then
      if mv -f "$discord_voice_backup" "$install_dir/$discord_voice_name"; then
        discord_voice_backed_up=false
        discord_voice_backup=
      else
        printf 'ycoding installer: Discord voice helper backup retained at %s\n' "$discord_voice_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/$discord_voice_name" >&2
        restore_status=1
      fi
    fi
    if [ "$legacy_helper_backed_up" = true ]; then
      if mv -f "$legacy_helper_backup" "$install_dir/$legacy_helper"; then
        legacy_helper_backed_up=false
        legacy_helper_backup=
      else
        printf 'ycoding installer: Computer helper backup retained at %s\n' "$legacy_helper_backup" >&2
        printf 'ycoding installer: Move that backup to %s before retrying\n' "$install_dir/$legacy_helper" >&2
        restore_status=1
      fi
    fi
    if [ "$restore_status" -eq 0 ] && [ "${YCODING_PROGRESS:-}" = 1 ]; then
      printf 'YCODING_ROLLED_BACK\n'
    fi
    if [ "$restore_status" -ne 0 ]; then
      printf 'ycoding installer: Failed to restore the previously installed release\n' >&2
      status=1
    fi
  fi
  if [ -n "$candidate" ]; then rm -f "$candidate"; fi
  if [ -n "$binary_copy" ]; then rm -f "$binary_copy"; fi
  if [ -n "$runtime_candidate" ]; then rm -f "$runtime_candidate"; fi
  if [ -n "$receipt_candidate" ]; then rm -f "$receipt_candidate"; fi
  if [ -n "$helper_candidate" ]; then rm -f "$helper_candidate"; fi
  if [ -n "$app_candidate" ]; then rm -rf "$app_candidate"; fi
  if [ -n "$binary_backup" ] && [ "$binary_backed_up" = false ]; then rm -f "$binary_backup"; fi
  if [ -n "$runtime_backup" ] && [ "$runtime_backed_up" = false ]; then rm -f "$runtime_backup"; fi
  if [ -n "$receipt_backup" ] && [ "$receipt_backed_up" = false ]; then rm -f "$receipt_backup"; fi
  if [ -n "$helper_backup" ] && [ "$helper_backed_up" = false ]; then rm -f "$helper_backup"; fi
  if [ -n "$app_backup" ] && [ "$app_backed_up" = false ]; then rm -rf "$app_backup"; fi
  if [ -n "$legacy_app_backup" ] && [ "$legacy_app_backed_up" = false ]; then rm -rf "$legacy_app_backup"; fi
  if [ -n "$computer_use_backup" ] && [ ! -e "$computer_use_backup/$computer_use_app" ]; then rmdir "$computer_use_backup"; fi
  if [ -n "$legacy_helper_backup" ] && [ "$legacy_helper_backed_up" = false ]; then rm -f "$legacy_helper_backup"; fi
  if [ -n "$extension_candidate" ]; then rm -rf "$extension_candidate"; fi
  if [ -n "$extension_backup" ] && [ "$extension_backed_up" = false ]; then rm -rf "$extension_backup"; fi
  if [ -n "$discord_voice_candidate" ]; then rm -rf "$discord_voice_candidate"; fi
  if [ -n "$discord_voice_backup" ] && [ "$discord_voice_backed_up" = false ]; then rm -rf "$discord_voice_backup"; fi
  if [ -n "$chrome_host_candidate" ]; then rm -f "$chrome_host_candidate"; fi
  if [ -n "$chrome_host_backup" ] && [ "$chrome_host_backed_up" = false ]; then rm -f "$chrome_host_backup"; fi
  if [ -n "$desktop_stage" ]; then rm -rf "$desktop_stage"; fi
  if [ -n "$temporary" ]; then rm -rf "$temporary"; fi
  if [ "$rollback_lock_held" = true ]; then
    rollback_lock_held=false
    if [ -d "$rollback_lock" ] && [ ! -L "$rollback_lock" ] && [ -O "$rollback_lock" ]; then
      rm -f "$rollback_lock/pid" 2>/dev/null || :
      rmdir "$rollback_lock" 2>/dev/null || :
    fi
  fi
  exit "$status"
}
trap cleanup 0
trap 'exit 1' HUP INT TERM

fail() {
  printf 'ycoding installer: %s\n' "$1" >&2
  exit 1
}

report_progress() {
  if [ "${YCODING_PROGRESS:-}" = 1 ]; then
    printf 'YCODING_PROGRESS %s %s\n' "$1" "$2"
  fi
}

replace_bun=${YCODING_REPLACE_BUN:-}
check=false
cli_only=false
repair_chrome_host=false
defer_rollback_cleanup=false
cleanup_rollback=false
pinned=false
binary_digest=
runtime_digest=
# An unknown argument fails rather than being ignored, because silently accepting
# a misspelled flag would install less than the user asked for.
while [ "$#" -gt 0 ]; do
  case "$1" in
    --replace-bun) replace_bun=1 ;;
    --check) check=true ;;
    --cli-only) cli_only=true ;;
    --repair-chrome-host) repair_chrome_host=true ;;
    --defer-rollback-cleanup) defer_rollback_cleanup=true ;;
    --cleanup-rollback) cleanup_rollback=true ;;
    *) fail "Unknown argument: $1" ;;
  esac
  shift
done

if [ -n "${YCODING_DESKTOP_APP:-}" ]; then
  case "$YCODING_DESKTOP_APP" in
    /*/"$desktop_name") desktop=$YCODING_DESKTOP_APP; applications=${desktop%/*} ;;
    *) fail "YCODING_DESKTOP_APP must be an absolute path ending in /$desktop_name" ;;
  esac
fi

validate_pin() {
  [ "${#2}" -eq 64 ] || fail "Invalid $1"
  case "$2" in *[!0123456789abcdef]*) fail "Invalid $1" ;; esac
  pinned=true
}
if [ "${YCODING_EXPECTED_CLI_SHA256+x}" = x ]; then validate_pin YCODING_EXPECTED_CLI_SHA256 "$YCODING_EXPECTED_CLI_SHA256"; fi
if [ "${YCODING_EXPECTED_RUNTIME_SHA256+x}" = x ]; then validate_pin YCODING_EXPECTED_RUNTIME_SHA256 "$YCODING_EXPECTED_RUNTIME_SHA256"; fi

valid_version() {
  LC_ALL=C awk '
    NR == 1 && /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$/ { valid = 1 }
    END { exit !(NR == 1 && valid) }
  '
}

layout_at_least() {
  printf '%s\n' "${1%%[-+]*}" | LC_ALL=C awk -F . -v level="$2" '$1 > 0 || $2 < 7 || $2 >= level { found=1 } END { exit !found }'
}

newer_than_selected() {
  LC_ALL=C awk -v installed="${1%%+*}" -v selected="${version%%+*}" '
    function compare(a, b,   x, y) {
      x = a ~ /^[0-9]+$/; y = b ~ /^[0-9]+$/
      if (x != y) return x ? -1 : 1
      if (x && length(a) != length(b)) return length(a) > length(b) ? 1 : -1
      return "v" a == "v" b ? 0 : ("v" a > "v" b ? 1 : -1)
    }
    BEGIN {
      sub(/-/, ".", installed); sub(/-/, ".", selected)
      n = split(installed, a, /[.]/); m = split(selected, b, /[.]/)
      for (i = 1; i <= n && i <= m; i++) {
        order = compare(a[i], b[i])
        if (order) exit !(order > 0)
      }
      exit !(n != m && (n == 3 || (m != 3 && n > m)))
    }
  '
}

reject_downgrade() {
  ! newer_than_selected "$1" || fail "Refusing to downgrade verified ycoding $1 to $version"
}

verify_chrome_host_signature() {
  /usr/bin/codesign --verify --strict -R "=identifier \"app.ycoding.chrome-host\" and certificate leaf = H\"$signer\"" "$1"
}

json_host_path() {
  case "$1" in /*) ;; *) return 1 ;; esac
  [ "$(printf '%s' "$1" | LC_ALL=C tr -d '[:cntrl:]')" = "$1" ] || return 1
  printf '%s\n' "$1" | sed 's/["\\]/\\&/g'
}

# Chrome reads a native messaging host only from a manifest it already knows about.
# Register the host for every browser profile directory that already exists, and
# never create one for a browser that is not installed.
register_chrome_host() {
  registration_status=0
  host_path=$(json_host_path "$1") || { printf 'ycoding installer: Warning: invalid Chrome host path\n' >&2; return 1; }
  if [ "$operating_system" = darwin ]; then
    if [ -L "$HOME/Library" ] || [ -L "$HOME/Library/Application Support" ]; then
      printf 'ycoding installer: Warning: cannot register Chrome host through a linked support directory\n' >&2
      return 1
    fi
    register_chrome_host_profile "$HOME/Library/Application Support/Google/Chrome" "$1" || registration_status=1
    register_chrome_host_profile "$HOME/Library/Application Support/Chromium" "$1" || registration_status=1
  else
    register_chrome_host_profile "${XDG_CONFIG_HOME:-$HOME/.config}/google-chrome" "$1" || registration_status=1
    register_chrome_host_profile "${XDG_CONFIG_HOME:-$HOME/.config}/chromium" "$1" || registration_status=1
  fi
  return "$registration_status"
}

register_chrome_host_profile() {
  [ -e "$1" ] || [ -L "$1" ] || return 0
  directory="$1/NativeMessagingHosts"
  host_manifest="$directory/com.ycoding.extension.json"
  if [ ! -d "$1" ] || [ ! -O "$1" ] || [ -L "$1" ] || [ -L "${1%/*}" ] ||
    [ -L "$directory" ] || { [ -e "$directory" ] && [ ! -O "$directory" ]; } || [ -L "$host_manifest" ] ||
    { [ -e "$host_manifest" ] && { [ ! -f "$host_manifest" ] || [ ! -O "$host_manifest" ]; }; } ||
    { [ "$pinned" = true ] && [ -f "$host_manifest" ] && ! grep -Fq "\"path\": \"$host_path\"" "$host_manifest"; }; then
    printf 'ycoding installer: Warning: failed to prepare %s\n' "$host_manifest" >&2
    return 1
  fi
  registration="{
  \"name\": \"com.ycoding.extension\",
  \"description\": \"Discovers YCoding and pairs a Chrome profile on Connect\",
  \"path\": \"$host_path\",
  \"type\": \"stdio\",
  \"allowed_origins\": [\"chrome-extension://gdhiogddidamidlaagllklagfnghpjmn/\"]
}"
  if [ "$repair_chrome_host" = true ] && [ -f "$host_manifest" ]; then
    if [ "$(/usr/bin/plutil -extract name raw -expect string -o - "$host_manifest")" = com.ycoding.extension ] &&
      [ "$(/usr/bin/plutil -extract path raw -expect string -o - "$host_manifest")" = "$2" ] &&
      [ "$(/usr/bin/plutil -extract type raw -expect string -o - "$host_manifest")" = stdio ] &&
      [ "$(/usr/bin/plutil -extract allowed_origins raw -expect array -o - "$host_manifest")" = 1 ] &&
      [ "$(/usr/bin/plutil -extract allowed_origins.0 raw -expect string -o - "$host_manifest")" = chrome-extension://gdhiogddidamidlaagllklagfnghpjmn/ ]; then
      return 0
    fi
    printf 'ycoding installer: Warning: leaving a different registration at %s\n' "$host_manifest" >&2
    return 1
  fi
  if ! mkdir -p "$directory" || ! manifest=$(mktemp "$directory/.com.ycoding.extension.XXXXXX"); then
    printf 'ycoding installer: Warning: failed to prepare %s\n' "$host_manifest" >&2
    return 1
  fi
  if ! printf '%s\n' "$registration" >"$manifest" ||
    { [ "$repair_chrome_host" = true ] && ! link "$manifest" "$host_manifest"; } ||
    { [ "$repair_chrome_host" = false ] && ! mv -f "$manifest" "$host_manifest"; }; then
    printf 'ycoding installer: Warning: failed to register %s\n' "$host_manifest" >&2
    rm -f "$manifest"
    return 1
  fi
  if [ "$repair_chrome_host" = true ]; then rm -f "$manifest"; fi
}

unregister_chrome_host() {
  host_path=$(json_host_path "$install_dir/ycoding-chrome-host") || return 1
  legacy_host_path=$(json_host_path "$legacy_install_dir/ycoding-chrome-host") || return 1
  if [ "$operating_system" = darwin ]; then
    unregister_chrome_host_profile "$HOME/Library/Application Support/Google/Chrome"
    unregister_chrome_host_profile "$HOME/Library/Application Support/Chromium"
  else
    unregister_chrome_host_profile "${XDG_CONFIG_HOME:-$HOME/.config}/google-chrome"
    unregister_chrome_host_profile "${XDG_CONFIG_HOME:-$HOME/.config}/chromium"
  fi
}

unregister_chrome_host_profile() {
  host_manifest="$1/NativeMessagingHosts/com.ycoding.extension.json"
  [ -f "$host_manifest" ] && [ ! -L "$host_manifest" ] && [ -O "$host_manifest" ] || return 0
  if grep -Fq "\"path\": \"$host_path\"" "$host_manifest" ||
    grep -Fq "\"path\": \"$legacy_host_path\"" "$host_manifest"; then
    rm -f "$host_manifest" || printf 'ycoding installer: Warning: failed to remove %s\n' "$host_manifest" >&2
  fi
}

same_directory() {
  [ "$1" = "$2" ] && return 0
  first_physical=$(cd -P "$1" 2>/dev/null && pwd) && second_physical=$(cd -P "$2" 2>/dev/null && pwd) &&
    [ "$first_physical" = "$second_physical" ]
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    digest=$(sha256sum < "$1") || return 1
  elif command -v shasum >/dev/null 2>&1; then
    digest=$(shasum -a 256 < "$1") || return 1
  else
    return 1
  fi
  printf '%s\n' "${digest%% *}"
}

sha256_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then
    digest=$(sha256sum) || return 1
  elif command -v shasum >/dev/null 2>&1; then
    digest=$(shasum -a 256) || return 1
  else
    return 1
  fi
  printf '%s\n' "${digest%% *}"
}

verify_desktop() {
  [ -d "$1" ] && [ ! -L "$1" ] && [ -O "$1" ] &&
    links=$(find "$1" -type l -print) && [ -z "$links" ] &&
    /usr/bin/codesign --verify --deep --strict -R "=identifier \"app.ycoding.desktop\" and certificate leaf = H\"$signer\"" "$1" ||
    fail "Desktop signature verification failed for $1"
}

# Pins match vendor/yecho-v2/extensions/discord-voice/platforms.json.
discord_voice_pin_for() {
  case "$1" in
    darwin-arm64) printf '%s\n' 417479794e60996f95c0f3fea3e26835bf6bf1750611976de16e43b17a47cb2e ;;
    linux-x64) printf '%s\n' d0d821f87e674f321add767dc0423d7977b14a647c41c610bf706e8d8130f012 ;;
    *) return 1 ;;
  esac
}

verify_discord_voice_dir() {
  dv_dir=$1
  dv_expected_pin=$2
  [ -d "$dv_dir" ] && [ ! -L "$dv_dir" ] && [ -O "$dv_dir" ] ||
    fail "Discord voice helper must be an owned directory: $dv_dir"
  dv_bad=$(find "$dv_dir" ! -type f ! -type d -print) || fail "Failed to inspect Discord voice helper"
  [ -z "$dv_bad" ] || fail "Discord voice helper contains unexpected file types"
  dv_manifest="$dv_dir/SHA256SUMS.json"
  [ -f "$dv_manifest" ] && [ ! -L "$dv_manifest" ] && [ -O "$dv_manifest" ] && [ -s "$dv_manifest" ] ||
    fail "Discord voice helper manifest is missing or invalid"
  [ "$(wc -c < "$dv_manifest")" -le 1048576 ] || fail "Discord voice helper manifest exceeds size limit"
  dv_actual_pin=$(sha256 "$dv_manifest") || fail "Failed to hash Discord voice helper manifest"
  [ "$dv_actual_pin" = "$dv_expected_pin" ] || fail "Discord voice helper manifest does not match the pinned platform"
  for dv_core in node src/cli.ts package.json; do
    [ -f "$dv_dir/$dv_core" ] && [ ! -L "$dv_dir/$dv_core" ] && [ -O "$dv_dir/$dv_core" ] ||
      fail "Discord voice helper is missing $dv_core"
  done
  [ -s "$dv_dir/src/cli.ts" ] || fail "Discord voice helper entry script is empty"
  [ -x "$dv_dir/node" ] || fail "Discord voice helper runtime is not executable"
  dv_pairs=$(LC_ALL=C awk '
    function next_tok(   t) {
      while (1) {
        sub(/^[ \t\r\n]+/, "", rest)
        if (rest != "") break
        if ((getline rest) <= 0) return ""
      }
      if (!match(rest, /^([{},:]|"[^"\\[:cntrl:]]*")/)) exit 1
      t = substr(rest, 1, RLENGTH)
      rest = substr(rest, RLENGTH + 1)
      return t
    }
    function unquote(s) {
      if (substr(s, 1, 1) != "\"" || substr(s, length(s), 1) != "\"") exit 1
      return substr(s, 2, length(s) - 2)
    }
    BEGIN {
      if (next_tok() != "{") exit 1
      tok = next_tok()
      if (tok == "}") exit 1
      while (1) {
        key = unquote(tok)
        if (index(key, "*") || index(key, "?") || index(key, "[") || index(key, "]")) exit 1
        if (key == "" || key ~ /^\// || key ~ /\/$/ || key ~ /\/\// || key ~ /\\/ || key ~ /(^|\/)\.\.?(\/|$)/ || key == "SHA256SUMS.json") exit 1
        lkey = tolower(key)
        if (seen[lkey]++) exit 1
        if (next_tok() != ":") exit 1
        val = unquote(next_tok())
        if (val !~ /^[0-9a-f]{64}$/) exit 1
        printf "%s\t%s\n", val, key
        count++
        tok = next_tok()
        if (tok == "}") break
        if (tok != ",") exit 1
        tok = next_tok()
      }
      if (next_tok() != "" || count == 0) exit 1
    }
  ' "$dv_manifest") || fail "Discord voice helper manifest is invalid"
  dv_expected_files=$(printf '%s\n' "$dv_pairs" | LC_ALL=C awk -F '\t' '{ print $2 }' | { cat; printf 'SHA256SUMS.json\n'; } | LC_ALL=C sort)
  dv_actual_files=$(cd "$dv_dir" && find . -type f -print | sed 's|^\./||' | LC_ALL=C sort) ||
    fail "Failed to list Discord voice helper files"
  [ "$dv_actual_files" = "$dv_expected_files" ] || fail "Unexpected Discord voice helper inventory"
  dv_tab=$(printf '\t')
  printf '%s\n' "$dv_pairs" | while IFS="$dv_tab" read -r dv_sha dv_rel; do
    dv_file="$dv_dir/$dv_rel"
    [ -f "$dv_file" ] && [ ! -L "$dv_file" ] && [ -O "$dv_file" ] || exit 1
    [ "$(sha256 "$dv_file")" = "$dv_sha" ] || exit 1
  done || fail "Discord voice helper file digest mismatch"
  dv_node_mode=$(ls -ld "$dv_dir/node" | LC_ALL=C awk '{ print $1 }')
  printf '%s\n' "$dv_node_mode" | LC_ALL=C grep -Eq '^-[r-][w-]x[r-]-[x-][r-]-[x-]([+@.]?)$' ||
    fail "Discord voice helper runtime has an invalid executable mode"
}

verify_active_desktop() {
  expected_ver=$1
  expected_rt=$2
  verify_desktop "$desktop"
  active_contents="$desktop/Contents"
  active_plist="$active_contents/Info.plist"
  active_manifest="$active_contents/Resources/backend-manifest.json"
  active_runtime="$active_contents/Resources/backend/ycoding-runtime"
  [ "$(/usr/bin/plutil -extract CFBundleIdentifier raw -o - "$active_plist")" = app.ycoding.desktop ] &&
    [ "$(/usr/bin/plutil -extract CFBundleExecutable raw -o - "$active_plist")" = ycoding-desktop ] &&
    [ "$(/usr/bin/plutil -extract YCodingReleaseVersion raw -o - "$active_plist")" = "$expected_ver" ] &&
    [ "$(/usr/bin/plutil -extract CFBundleVersion raw -o - "$active_plist")" = "${expected_ver%%[-+]*}" ] &&
    [ "$(/usr/bin/plutil -extract CFBundleShortVersionString raw -o - "$active_plist")" = "${expected_ver%%[-+]*}" ] &&
    [ "$(/usr/bin/plutil -extract version raw -o - "$active_manifest")" = "$expected_ver" ] ||
    fail "Active Desktop does not match rollback manifest target; retaining rollback artifacts"
  if [ -n "$expected_rt" ]; then
    [ -f "$active_runtime" ] && [ ! -L "$active_runtime" ] && [ -O "$active_runtime" ] &&
      [ "$(sha256 "$active_runtime")" = "$expected_rt" ] &&
      [ "$(/usr/bin/plutil -extract files.backend/ycoding-runtime raw -o - "$active_manifest")" = "$expected_rt" ] ||
      fail "Active Desktop runtime does not match rollback manifest target; retaining rollback artifacts"
  fi
}

installed_native_in() {
  [ -d "$1" ] && [ ! -L "$1" ] && [ -O "$1" ] &&
    verified_native_pair "$1/ycoding" "$1/.ycoding-native-release" "$1/ycoding-runtime"
}

native_record() {
  native_receipt=$1
  [ -f "$native_receipt" ] && [ ! -L "$native_receipt" ] && [ -O "$native_receipt" ] || return 1
  [ "$(wc -c < "$native_receipt")" -le 512 ] && [ "$(wc -l < "$native_receipt")" -eq 1 ] || return 1
  IFS= read -r record < "$native_receipt" || return 1
  installed_version=${record%% *}
  digests=${record#* }
  expected_digest=${digests%% *}
  printf '%s\n' "$installed_version" | valid_version && layout_at_least "$installed_version" 13 &&
    printf '%s\n' "$expected_digest" | grep -Eq '^[a-f0-9]{64}$' || return 1
  expected_runtime=
  if layout_at_least "$installed_version" 14; then
    expected_runtime=${digests#* }
    [ "$digests" != "$expected_runtime" ] && printf '%s\n' "$expected_runtime" | grep -Eq '^[a-f0-9]{64}$' &&
      [ "$(wc -c < "$native_receipt")" -eq "$((${#installed_version} + 131))" ]
    return
  fi
  [ "$(wc -c < "$native_receipt")" -eq "$((${#installed_version} + 66))" ]
}

verified_native_pair() {
  [ -f "$1" ] && [ ! -L "$1" ] && [ -O "$1" ] && native_record "$2" &&
    [ "$(sha256 "$1")" = "$expected_digest" ] || return 1
  [ -z "$expected_runtime" ] || {
    [ -f "$3" ] && [ ! -L "$3" ] && [ -O "$3" ] && [ -x "$3" ] &&
      [ "$(sha256 "$3")" = "$expected_runtime" ]
  }
}

pending_rollback_launcher() {
  [ -n "${YCODING_VERSION:-}" ] && [ -x "$install_dir/ycoding" ] || return 1
  for pending in "$install_dir"/.ycoding.??????; do
    suffix=${pending##*.}
    case "$suffix" in *[!a-zA-Z0-9]*) continue ;; esac
    [ -x "$pending" ] && verified_native_pair "$pending" "$receipt" "$install_dir/ycoding-runtime" &&
      [ "$installed_version" = "$version" ] && [ -n "$expected_runtime" ] || continue
    verified_native_pair "$install_dir/ycoding" "$install_dir/.ycoding-native-receipt-backup.$suffix" "$install_dir/.ycoding-runtime-backup.$suffix" &&
      [ -n "$expected_runtime" ] && newer_than_selected "$installed_version" || continue
    data_versions="$installed_version $version"
    return 0
  done
  return 1
}

release_records() {
  for record_file in "$receipt" "$install_dir"/.ycoding-native-receipt-backup.?????? "$install_dir"/.ycoding-native-receipt.??????; do
    if native_record "$record_file"; then printf '%s\n' "$record"; fi
  done
}

interrupted_native_install() {
  [ -d "$install_dir" ] && [ ! -L "$install_dir" ] && [ -O "$install_dir" ] || return 1
  staged=false
  for record_file in "$install_dir"/.ycoding-native-receipt.??????; do
    case "${record_file##*.}" in *[!a-zA-Z0-9]*) continue ;; esac
    if native_record "$record_file"; then staged=true; break; fi
  done
  if [ "$staged" = false ]; then pending_rollback_launcher; return; fi
  records=$(release_records) || return 1
  [ -n "$records" ] || return 1
  for present in ycoding:2 ycoding-runtime:3; do
    file="$install_dir/${present%:*}"
    [ -e "$file" ] || [ -L "$file" ] || continue
    [ -f "$file" ] && [ ! -L "$file" ] && [ -O "$file" ] || return 1
    printf '%s\n' "$records" | awk -v column="${present#*:}" -v found="$(sha256 "$file")" '$column == found { known=1 } END { exit !known }' || return 1
  done
  installed_version=
  reached=
  recovery_versions=$(printf '%s\n' "$records" | awk '{ print $1 }')
  for recorded in $recovery_versions; do
    if [ "$check" = true ] && [ "$recorded" = "$version" ]; then
      reached=$recorded
    elif [ -z "$installed_version" ] || (version=$installed_version && newer_than_selected "$recorded"); then
      installed_version=$recorded
    fi
  done
  installed_version=${installed_version:-$reached}
  data_versions=$recovery_versions
}

resume_same_release() (
  [ "$installed_version" = "$version" ] || return 1
  if [ "$interrupted_install" = true ]; then
    for saved in "$install_dir"/.ycoding-native-receipt-backup.??????; do
      case "${saved##*.}" in *[!a-zA-Z0-9]*) continue ;; esac
      if native_record "$saved" && [ "$installed_version" = "$version" ]; then return 0; fi
    done
    [ ! -f "$install_dir/ycoding-runtime" ]
    return
  fi
  for staged in "$install_dir"/.ycoding-native-receipt.??????; do
    case "${staged##*.}" in *[!a-zA-Z0-9]*) continue ;; esac
    native_record "$staged" && [ "$installed_version" = "$version" ] && [ -n "$expected_runtime" ] &&
      [ ! "$receipt" -nt "$staged" ] || continue
    for pending in "$install_dir"/.ycoding-runtime.??????; do
      case "${pending##*.}" in *[!a-zA-Z0-9]*) continue ;; esac
      [ -f "$pending" ] && [ ! -L "$pending" ] && [ -O "$pending" ] && [ -x "$pending" ] &&
        [ "$(sha256 "$pending")" = "$expected_runtime" ] && return 0
    done
  done
  return 1
)

stable_rust_version() {
  LC_ALL=C awk -v best="$version" -v page_size="${2:-20}" '
    function token(   result) {
      while (1) {
        sub(/^[ \t\r]+/, "", line)
        if (line != "") break
        if ((getline line) <= 0) return ""
      }
      if (!match(line, /^([{}\[\],:]|true|false|null|-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?|"([^"\\\001-\037]|\\(["\\\/bfnrt]|u[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]))*")/)) exit 1
      result = substr(line, 1, RLENGTH)
      line = substr(line, RLENGTH + 1)
      return result
    }
    function value(first, depth,   item) {
      if (depth > 64 || first == "") exit 1
      if (first == "{" || first == "[") {
        item = token()
        if (item == (first == "{" ? "}" : "]")) return
        while (1) {
          if (first == "{") {
            if (substr(item, 1, 1) != "\"" || token() != ":") exit 1
            item = token()
          }
          value(item, depth + 1)
          item = token()
          if (item == (first == "{" ? "}" : "]")) return
          if (item != ",") exit 1
          item = token()
        }
      }
      if (first ~ /^["0-9-]/ || first == "true" || first == "false" || first == "null") return
      exit 1
    }
    function compare(left, right,   a, b, i) {
      split(left, a, /[.+]/)
      split(right, b, /[.+]/)
      for (i = 1; i <= 3; i++) {
        if (length(a[i]) != length(b[i])) return length(a[i]) > length(b[i]) ? 1 : -1
        if ("v" a[i] != "v" b[i]) return "v" a[i] > "v" b[i] ? 1 : -1
      }
      return 0
    }
    function release(   key, item, tag, draft, prerelease, version, order) {
      while (1) {
        key = token()
        if (substr(key, 1, 1) != "\"" || key ~ /\\/ || token() != ":") exit 1
        item = token()
        if (key == "\"tag_name\"") {
          if (tag != "" || substr(item, 1, 1) != "\"") exit 1
          tag = item
        } else if (key == "\"draft\"") {
          if (draft != "" || item !~ /^(true|false)$/) exit 1
          draft = item
        } else if (key == "\"prerelease\"") {
          if (prerelease != "" || item !~ /^(true|false)$/) exit 1
          prerelease = item
        } else value(item, 1)
        item = token()
        if (item == "}") break
        if (item != ",") exit 1
      }
      if (tag == "" || draft == "" || prerelease == "") exit 1
      if (draft == "true" || prerelease == "true" || tag !~ /^"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?"$/) return
      version = substr(tag, 3, length(tag) - 3)
      if (compare(version, "0.7.0") >= 0 && compare(version, "0.13.0") < 0) return
      order = best == "" ? 1 : compare(version, best)
      if (order > 0) { best = version; ambiguous = 0 }
      else if (order == 0) ambiguous = 1
    }
    BEGIN {
      if (token() != "[") exit 1
      item = token()
      while (item != "]") {
        if (++releases > page_size || item != "{") exit 1
        release()
        item = token()
        if (item == "]") break
        if (item != ",") exit 1
        item = token()
        if (item == "]") exit 1
      }
      if (token() != "" || ambiguous) exit 1
      if (best != "") print best
      if (releases == page_size) exit 42
      if (best == "") exit 43
    }
  ' "$1"
}

if [ "$repair_chrome_host" = true ]; then
  [ "$check" = false ] && [ "$cli_only" = false ] && [ "$pinned" = false ] && [ -z "$replace_bun" ] ||
    fail "Use --repair-chrome-host alone"
  [ "$(uname -s)" = Darwin ] || fail "Chrome host repair requires macOS"
  operating_system=darwin
  [ ! -L "$HOME/.ycoding" ] && installed_native_in "$install_dir" || fail "Cannot verify the installed YCoding release"
  if ! layout_at_least "$installed_version" 15; then exit 0; fi
  host="$install_dir/ycoding-chrome-host"
  [ -f "$host" ] && [ ! -L "$host" ] && [ -O "$host" ] && [ -x "$host" ] && [ -s "$host" ] &&
    verify_chrome_host_signature "$host" ||
    fail "Cannot verify ycoding-chrome-host; rerun the current YCoding installer"
  register_chrome_host "$host" || fail "Could not repair Chrome host registration"
  exit 0
fi

allowed_rollback_entry() {
  candidate_entry=$1
  case "$candidate_entry" in
    *".."*|*"*"*|*"?"*|*"["*|*"]"*|*"	"*|*"$install_dir"/*/*|*"$applications"/*/*) return 1 ;;
  esac
  case "$candidate_entry" in
    "$install_dir"/.ycoding-backup.?*|\
    "$install_dir"/.ycoding-runtime-backup.?*|\
    "$install_dir"/.ycoding-native-receipt-backup.?*|\
    "$install_dir"/.ycoding-chrome-host-backup.?*|\
    "$install_dir"/.ycoding-computer-helper-backup.?*|\
    "$install_dir"/.ycoding-computer-helper-legacy-backup.?*|\
    "$install_dir"/.ycoding-computer-helper-app-backup.?*|\
    "$install_dir"/.ycoding-computer-helper-legacy-app-backup.?*|\
    "$install_dir"/.ycoding-computer-use-backup.?*|\
    "$install_dir"/.ycoding-chrome-extension-backup.?*|\
    "$install_dir"/.ycoding-discord-voice-backup.?*|\
    "$applications"/.ycoding-desktop.?*)
      return 0 ;;
    *) return 1 ;;
  esac
}

entry_stat_id() {
  if stat_out=$(stat -f '%d:%i:%z:%m:%c' "$1" 2>/dev/null) && printf '%s\n' "$stat_out" | grep -Eq '^[0-9]+:[0-9]+:[0-9]+:[0-9]+:[0-9]+$'; then
    printf '%s\n' "$stat_out"
  elif stat_out=$(stat -c '%d:%i:%s:%Y:%Z' "$1" 2>/dev/null) && printf '%s\n' "$stat_out" | grep -Eq '^[0-9]+:[0-9]+:[0-9]+:[0-9]+:[0-9]+$'; then
    printf '%s\n' "$stat_out"
  else
    return 1
  fi
}

entry_identity() {
  id_target=$1
  [ ! -L "$id_target" ] && [ -O "$id_target" ] || return 1
  id_stat=$(entry_stat_id "$id_target") || return 1
  if [ -f "$id_target" ]; then
    id_sha=$(sha256 "$id_target") || return 1
    printf 'file:%s:%s\n' "$id_stat" "$id_sha"
  elif [ -d "$id_target" ]; then
    id_links=$(find "$id_target" -type l -print 2>/dev/null) || return 1
    [ -z "$id_links" ] || return 1
    dir_manifest=$(
      cd "$id_target" 2>/dev/null || exit 1
      find . ! -name . -print 2>/dev/null | LC_ALL=C sort | while IFS= read -r rel; do
        [ ! -L "$rel" ] && [ -O "$rel" ] || exit 1
        if [ -d "$rel" ]; then
          printf 'd:%s\n' "$rel"
        elif [ -f "$rel" ]; then
          f_sha=$(sha256 "$rel") || exit 1
          printf 'f:%s:%s\n' "$rel" "$f_sha"
        else
          exit 1
        fi
      done
    ) || return 1
    id_sha=$(printf '%s\n' "$dir_manifest" | sha256_stdin) || return 1
    printf '%s\n' "$id_sha" | grep -Eq '^[a-f0-9]{64}$' || return 1
    printf 'dir:%s:%s\n' "$id_stat" "$id_sha"
  else
    return 1
  fi
}

entry_bytes() {
  target_entry=$1
  if [ -f "$target_entry" ] && [ ! -L "$target_entry" ]; then
    wc -c < "$target_entry" 2>/dev/null | tr -d '[:space:]'
  elif [ -d "$target_entry" ] && [ ! -L "$target_entry" ]; then
    find "$target_entry" -type f ! -type l -exec wc -c {} + 2>/dev/null | LC_ALL=C awk '{s+=$1} END {print s+0}'
  else
    printf '0\n'
  fi
}

release_rollback_lock() {
  if [ "$rollback_lock_held" = true ]; then
    rollback_lock_held=false
    if [ -d "$rollback_lock" ] && [ ! -L "$rollback_lock" ] && [ -O "$rollback_lock" ]; then
      rm -f "$rollback_lock/pid" 2>/dev/null || :
      rmdir "$rollback_lock" 2>/dev/null || :
    fi
  fi
}

acquire_rollback_lock() {
  lock_attempt=0
  empty_lock_ticks=0
  stale_pid=
  while [ "$lock_attempt" -lt 150 ]; do
    if [ -L "$rollback_lock" ]; then
      return 1
    fi
    if mkdir "$rollback_lock" 2>/dev/null; then
      rollback_lock_held=true
      if ! printf '%s\n' "$$" > "$rollback_lock/pid" 2>/dev/null; then
        release_rollback_lock
        return 1
      fi
      return 0
    fi
    if [ -L "$rollback_lock" ]; then
      return 1
    fi
    if [ -d "$rollback_lock" ] && [ -O "$rollback_lock" ]; then
      if [ -f "$rollback_lock/pid" ] && [ ! -L "$rollback_lock/pid" ] && [ -O "$rollback_lock/pid" ]; then
        lock_pid=
        IFS= read -r lock_pid < "$rollback_lock/pid" 2>/dev/null || lock_pid=
        case "$lock_pid" in
          ''|*[!0-9]*)
            stale_pid=
            empty_lock_ticks=$((empty_lock_ticks + 1))
            if [ "$empty_lock_ticks" -ge 10 ]; then
              rm -f "$rollback_lock/pid" 2>/dev/null || :
              rmdir "$rollback_lock" 2>/dev/null || :
              empty_lock_ticks=0
              continue
            fi
            ;;
          *)
            if kill -0 "$lock_pid" 2>/dev/null; then
              empty_lock_ticks=0
              stale_pid=
            elif [ "$stale_pid" = "$lock_pid" ]; then
              rm -f "$rollback_lock/pid" 2>/dev/null || :
              rmdir "$rollback_lock" 2>/dev/null || :
              stale_pid=
              empty_lock_ticks=0
              continue
            else
              stale_pid=$lock_pid
            fi
            ;;
        esac
      elif [ ! -e "$rollback_lock/pid" ] && [ ! -L "$rollback_lock/pid" ]; then
        stale_pid=
        empty_lock_ticks=$((empty_lock_ticks + 1))
        if [ "$empty_lock_ticks" -ge 10 ]; then
          rmdir "$rollback_lock" 2>/dev/null || :
          empty_lock_ticks=0
          continue
        fi
      else
        return 1
      fi
    elif [ -e "$rollback_lock" ]; then
      return 1
    fi
    sleep 0.1 2>/dev/null || sleep 1
    lock_attempt=$((lock_attempt + 1))
  done
  return 1
}

write_rollback_manifest() {
  [ ! -L "$rollback_manifest" ] || return 1
  if [ -e "$rollback_manifest" ] && { [ ! -f "$rollback_manifest" ] || [ ! -O "$rollback_manifest" ]; }; then
    return 1
  fi
  acquire_rollback_lock || return 1
  manifest_entries=
  manifest_count=0
  for backup_entry in \
    "$chrome_host_backup" \
    "$binary_backup" \
    "$runtime_backup" \
    "$receipt_backup" \
    "$helper_backup" \
    "$app_backup" \
    "$legacy_app_backup" \
    "$computer_use_backup" \
    "$legacy_helper_backup" \
    "$extension_backup" \
    "$discord_voice_backup"; do
    if [ -n "$backup_entry" ] && [ -e "$backup_entry" ] && [ ! -L "$backup_entry" ] && allowed_rollback_entry "$backup_entry"; then
      if backup_id=$(entry_identity "$backup_entry"); then
        manifest_entries="${manifest_entries}entry=${backup_entry}
entry_id=${backup_id}
"
        manifest_count=$((manifest_count + 1))
      fi
    fi
  done
  if [ -n "$desktop_stage" ] && [ -d "$desktop_stage/previous" ] && [ ! -L "$desktop_stage" ] && allowed_rollback_entry "$desktop_stage"; then
    if backup_id=$(entry_identity "$desktop_stage"); then
      manifest_entries="${manifest_entries}entry=${desktop_stage}
entry_id=${backup_id}
"
      manifest_count=$((manifest_count + 1))
    fi
  fi
  if [ -f "$rollback_manifest" ] && [ ! -L "$rollback_manifest" ] && [ -O "$rollback_manifest" ]; then
    prev_schema=
    prev_owner=
    prev_state=
    prev_pending=
    prev_pairs=
    prev_valid=true
    tab=$(printf '\t')
    while IFS= read -r line; do
      case "$line" in
        schema=*) prev_schema=${line#schema=} ;;
        owner=*) prev_owner=${line#owner=} ;;
        state=*) prev_state=${line#state=} ;;
        target_version=*|target_cli_sha256=*|target_runtime_sha256=*|'') ;;
        entry=*)
          prev_pending=${line#entry=}
          ;;
        entry_id=*)
          if [ -n "$prev_pending" ]; then
            prev_pairs="${prev_pairs}${prev_pending}${tab}${line#entry_id=}
"
            prev_pending=
          else
            prev_valid=false
          fi
          ;;
        *) prev_valid=false ;;
      esac
    done < "$rollback_manifest"
    if [ "$prev_valid" = true ] && [ "$prev_schema" = 1 ] && [ "$prev_owner" = ycoding-installer ] && [ "$prev_state" = committed ]; then
      while IFS="$tab" read -r prev_entry prev_id; do
        [ -n "$prev_entry" ] && [ -n "$prev_id" ] || continue
        [ "$manifest_count" -lt 32 ] || break
        case "$prev_entry" in
          "$applications"/.ycoding-desktop.*)
            [ "$desktop_installed" = true ] || continue
            ;;
        esac
        if allowed_rollback_entry "$prev_entry" && [ -e "$prev_entry" ] && [ ! -L "$prev_entry" ] && [ -O "$prev_entry" ]; then
          actual_prev_id=$(entry_identity "$prev_entry") || actual_prev_id=
          if [ "$actual_prev_id" = "$prev_id" ]; then
            manifest_entries="${manifest_entries}entry=${prev_entry}
entry_id=${prev_id}
"
            manifest_count=$((manifest_count + 1))
          fi
        fi
      done <<EOF
$prev_pairs
EOF
    fi
  fi
  if [ "$manifest_count" -eq 0 ]; then
    release_rollback_lock
    return 0
  fi
  manifest_tmp=$(mktemp "$install_dir/.ycoding-rollback-manifest.XXXXXX") || { release_rollback_lock; return 1; }
  chmod 600 "$manifest_tmp" || { rm -f "$manifest_tmp"; release_rollback_lock; return 1; }
  {
    printf 'schema=1\n'
    printf 'owner=ycoding-installer\n'
    printf 'state=committed\n'
    printf 'target_version=%s\n' "$version"
    printf 'target_cli_sha256=%s\n' "$binary_digest"
    printf 'target_runtime_sha256=%s\n' "$runtime_digest"
    printf '%s' "$manifest_entries"
  } > "$manifest_tmp" || { rm -f "$manifest_tmp"; release_rollback_lock; return 1; }
  mv -f "$manifest_tmp" "$rollback_manifest" || { rm -f "$manifest_tmp"; release_rollback_lock; return 1; }
  release_rollback_lock
}

cleanup_rollback_manifest() {
  if [ ! -e "$rollback_manifest" ] && [ ! -L "$rollback_manifest" ]; then
    return 0
  fi
  case "${HOME:-}" in
    /*) ;;
    *) fail "HOME must be an absolute path" ;;
  esac
  [ ! -L "$HOME/.ycoding" ] && [ -d "$install_dir" ] && [ ! -L "$install_dir" ] && [ -O "$install_dir" ] ||
    fail "Cannot clean rollback artifacts in an untrusted install directory"
  [ -w "$install_dir" ] ||
    fail "Install directory is not writable; retaining rollback artifacts"
  acquire_rollback_lock || fail "Could not acquire rollback cleanup lock"
  if [ ! -e "$rollback_manifest" ] && [ ! -L "$rollback_manifest" ]; then
    release_rollback_lock
    return 0
  fi
  [ -f "$rollback_manifest" ] && [ ! -L "$rollback_manifest" ] && [ -O "$rollback_manifest" ] ||
    fail "Refusing to process untrusted rollback manifest"
  m_schema=
  m_owner=
  m_state=
  m_version=
  m_cli_sha=
  m_runtime_sha=
  m_pairs=
  m_count=0
  pending_entry=
  has_desktop_entry=false
  tab=$(printf '\t')
  while IFS= read -r line; do
    case "$line" in
      schema=*) m_schema=${line#schema=} ;;
      owner=*) m_owner=${line#owner=} ;;
      state=*) m_state=${line#state=} ;;
      target_version=*) m_version=${line#target_version=} ;;
      target_cli_sha256=*) m_cli_sha=${line#target_cli_sha256=} ;;
      target_runtime_sha256=*) m_runtime_sha=${line#target_runtime_sha256=} ;;
      entry=*)
        if [ -n "$pending_entry" ]; then
          m_pairs="${m_pairs}${pending_entry}${tab}
"
        fi
        m_count=$((m_count + 1))
        [ "$m_count" -le 32 ] || fail "Rollback manifest exceeds maximum entry bound"
        pending_entry=${line#entry=}
        case "$pending_entry" in
          "$applications"/.ycoding-desktop.*) has_desktop_entry=true ;;
        esac
        ;;
      entry_id=*)
        [ -n "$pending_entry" ] || fail "Malformed rollback manifest entry_id"
        m_pairs="${m_pairs}${pending_entry}${tab}${line#entry_id=}
"
        pending_entry=
        ;;
      '') ;;
      *) fail "Malformed rollback manifest entry" ;;
    esac
  done < "$rollback_manifest"
  if [ -n "$pending_entry" ]; then
    m_pairs="${m_pairs}${pending_entry}${tab}
"
  fi
  [ "$m_schema" = 1 ] && [ "$m_owner" = ycoding-installer ] && [ "$m_state" = committed ] ||
    fail "Rollback manifest is not in a verified committed state"
  printf '%s\n' "$m_version" | valid_version || fail "Rollback manifest has invalid target version"
  printf '%s\n' "$m_cli_sha" | grep -Eq '^[a-f0-9]{64}$' ||
    fail "Rollback manifest has invalid CLI digest; retaining rollback artifacts"
  if layout_at_least "$m_version" 13; then
    installed_native_in "$install_dir" || fail "Active installation is not verified; retaining rollback artifacts"
    [ "$installed_version" = "$m_version" ] && [ "$expected_digest" = "$m_cli_sha" ] ||
      fail "Active installation does not match rollback manifest target; retaining rollback artifacts"
    if layout_at_least "$m_version" 14; then
      printf '%s\n' "$m_runtime_sha" | grep -Eq '^[a-f0-9]{64}$' && [ "${expected_runtime:-}" = "$m_runtime_sha" ] ||
        fail "Active runtime does not match rollback manifest target; retaining rollback artifacts"
    elif [ -n "$m_runtime_sha" ]; then
      [ "${expected_runtime:-}" = "$m_runtime_sha" ] ||
        fail "Active runtime does not match rollback manifest target; retaining rollback artifacts"
    fi
  else
    [ -f "$install_dir/ycoding" ] && [ ! -L "$install_dir/ycoding" ] && [ -O "$install_dir/ycoding" ] &&
      [ "$(sha256 "$install_dir/ycoding")" = "$m_cli_sha" ] ||
      fail "Active executable does not match rollback manifest target; retaining rollback artifacts"
  fi
  if [ "$has_desktop_entry" = true ]; then
    verify_active_desktop "$m_version" "$m_runtime_sha"
  fi
  removed_count=0
  reclaimed_bytes=0
  skipped_untrusted=0
  failed_entries=
  had_failure=false
  while IFS="$tab" read -r entry entry_id; do
    [ -n "$entry" ] || continue
    if ! allowed_rollback_entry "$entry"; then
      skipped_untrusted=$((skipped_untrusted + 1))
      continue
    fi
    if [ ! -e "$entry" ] && [ ! -L "$entry" ]; then
      continue
    fi
    if [ -L "$entry" ] || [ ! -O "$entry" ] || [ -z "$entry_id" ]; then
      skipped_untrusted=$((skipped_untrusted + 1))
      continue
    fi
    actual_id=$(entry_identity "$entry") || actual_id=
    if [ "$actual_id" != "$entry_id" ]; then
      skipped_untrusted=$((skipped_untrusted + 1))
      continue
    fi
    entry_parent=$(dirname "$entry")
    if [ ! -w "$entry_parent" ]; then
      had_failure=true
      failed_entries="${failed_entries}entry=${entry}
entry_id=${entry_id}
"
      continue
    fi
    bytes=$(entry_bytes "$entry")
    if [ -f "$entry" ]; then
      if rm -f "$entry" 2>/dev/null; then
        removed_count=$((removed_count + 1))
        reclaimed_bytes=$((reclaimed_bytes + bytes))
      else
        had_failure=true
        failed_entries="${failed_entries}entry=${entry}
entry_id=${entry_id}
"
      fi
    elif [ -d "$entry" ]; then
      if rm -rf "$entry" 2>/dev/null; then
        removed_count=$((removed_count + 1))
        reclaimed_bytes=$((reclaimed_bytes + bytes))
      else
        had_failure=true
        failed_entries="${failed_entries}entry=${entry}
entry_id=${entry_id}
"
      fi
    else
      skipped_untrusted=$((skipped_untrusted + 1))
    fi
  done <<EOF
$m_pairs
EOF
  if [ "$had_failure" = true ]; then
    if manifest_retry=$(mktemp "$install_dir/.ycoding-rollback-manifest.XXXXXX" 2>/dev/null); then
      chmod 600 "$manifest_retry" 2>/dev/null || :
      {
        printf 'schema=1\n'
        printf 'owner=ycoding-installer\n'
        printf 'state=committed\n'
        printf 'target_version=%s\n' "$m_version"
        printf 'target_cli_sha256=%s\n' "$m_cli_sha"
        printf 'target_runtime_sha256=%s\n' "$m_runtime_sha"
        printf '%s' "$failed_entries"
      } > "$manifest_retry" 2>/dev/null && mv -f "$manifest_retry" "$rollback_manifest" 2>/dev/null || rm -f "$manifest_retry" 2>/dev/null
    fi
    fail "Failed to remove one or more rollback artifacts; manifest retained for retry"
  fi
  rm -f "$rollback_manifest" || fail "Failed to clear rollback manifest"
  release_rollback_lock
  if [ "${YCODING_CLEANUP_REPORT:-}" = 1 ]; then
    printf 'ycoding rollback cleanup: removed=%s reclaimed_bytes=%s skipped_untrusted=%s\n' \
      "$removed_count" "$reclaimed_bytes" "$skipped_untrusted"
  fi
}

if [ "$cleanup_rollback" = true ]; then
  [ "$check" = false ] && [ "$cli_only" = false ] && [ "$pinned" = false ] && [ -z "$replace_bun" ] && [ "$defer_rollback_cleanup" = false ] ||
    fail "Use --cleanup-rollback alone"
  cleanup_rollback_manifest
  exit 0
fi

command -v curl >/dev/null 2>&1 || fail "curl is required"
command -v tar >/dev/null 2>&1 || fail "tar is required"

version=${YCODING_VERSION:-}
if [ -z "$version" ]; then
  temporary=$(mktemp -d "${TMPDIR:-/tmp}/ycoding-install.XXXXXX") || fail "Failed to create a temporary directory"
  endpoint="https://api.github.com/repos/$repository/releases?per_page=20"
  url=$endpoint
  page=1
  while :; do
    status_code=$(curl --disable --proto '=https' --proto-redir '=https' --max-redirs 0 --max-time 6 --max-filesize 2097152 -fsS -o "$temporary/releases" -w '%{http_code}' "$url") ||
      fail "Incomplete GitHub release list: failed to fetch page $page"
    [ "$status_code" = 200 ] && [ "$(wc -c < "$temporary/releases")" -le 2097152 ] || fail "Invalid GitHub release list response"
    if version=$(stable_rust_version "$temporary/releases"); then break; else result=$?; fi
    case "$result" in
      42) [ "$page" -lt 8 ] || fail "Incomplete GitHub release list: page limit reached" ;;
      43) fail "GitHub release list: no stable Rust release found" ;;
      *) fail "Invalid GitHub release list" ;;
    esac
    page=$((page + 1))
    url="$endpoint&page=$page"
  done
fi

printf '%s\n' "$version" | valid_version ||
  fail "Invalid YCoding version: $version"

binary=ycoding
runtime_required=false
chrome_host_required=false
if layout_at_least "$version" 14; then runtime_required=true; fi
if layout_at_least "$version" 15; then chrome_host_required=true; fi
recognized_native=false
data_versions=
interrupted_install=false
managed_runtime=false
migrating_legacy_install=false
cleaning_legacy_install=false
if installed_native_in "$install_dir"; then
  recognized_native=true
  if layout_at_least "$installed_version" 14; then managed_runtime=true; fi
  data_versions=$installed_version
elif interrupted_native_install; then
  recognized_native=true
  interrupted_install=true
  if [ -f "$install_dir/ycoding-runtime" ]; then managed_runtime=true; fi
fi
if [ "$recognized_native" = true ]; then
  current_version=$installed_version
  if ! same_directory "$legacy_install_dir" "$install_dir" && installed_native_in "$legacy_install_dir"; then
    if [ "$pinned" = true ] && [ "$check" = false ]; then reject_downgrade "$installed_version"; fi
    data_versions="$data_versions $installed_version"
    cleaning_legacy_install=true
  fi
  installed_version=$current_version
elif [ ! -e "$install_dir/ycoding" ] && [ ! -L "$install_dir/ycoding" ] && installed_native_in "$legacy_install_dir"; then
  recognized_native=true
  migrating_legacy_install=true
  cleaning_legacy_install=true
  data_versions=$installed_version
fi
# `ycoding update` runs this embedded installer with --check to compare the verified
# installed release with the selected one before it installs anything.
if [ "$check" = true ]; then
  if [ "$recognized_native" = true ]; then
    if [ "${YCODING_PROGRESS:-}" = 1 ] && resume_same_release; then printf 'YCODING_RESUME\n'; fi
    printf '%s %s\n' "$installed_version" "$version"
  else
    printf '%s %s\n' - "$version"
  fi
  exit 0
fi
is_linux_alpha() {
  [ "$1" = 0.4.3-alpha.2 ] || [ "$1" = 0.4.3-alpha.3 ]
}
mac_alpha=0.5.0-alpha.1
if newer_than_selected 0.5.0; then
  store_owners=$data_versions
  if [ -f "$desktop/Contents/Info.plist" ] && [ "$(uname -s)" = Darwin ] &&
    (verify_desktop "$desktop") 2>/dev/null &&
    desktop_version=$(/usr/bin/plutil -extract YCodingReleaseVersion raw -o - "$desktop/Contents/Info.plist" 2>/dev/null) &&
    printf '%s\n' "$desktop_version" | valid_version; then
    store_owners="$store_owners $desktop_version"
  fi
  for minimum in 0.5.0 "$mac_alpha"; do
    newer_than_selected "$minimum" || continue
    for owner in $store_owners; do
      if [ "${owner%%+*}" = "$minimum" ] || (version=$minimum; newer_than_selected "$owner"); then
        fail "ycoding $owner cannot go back to $version; keep version $minimum or newer to protect the installed data."
      fi
    done
  done
fi
for owner in $data_versions; do
  is_linux_alpha "${owner%%+*}" || [ "${owner%%+*}" = 0.4.3-alpha.4 ] || continue
  case "${version%%+*}" in
    0.4.3 | 0.4.4 | 0.4.5 | 0.4.6) ;;
    *) newer_than_selected "$owner" || continue ;;
  esac
  fail "ycoding $owner cannot go back to $version; it cannot read the newer data."
done
rollback_launcher=false
if [ "$recognized_native" = true ] && newer_than_selected "$installed_version"; then
  [ -n "${YCODING_VERSION:-}" ] ||
    fail "ycoding $installed_version is newer than the latest release $version. To install an older version, name it with YCODING_VERSION."
  case "${installed_version%%[-+]*} $version" in
    "0.4.7 0.4.6" | "0.4.7 0.4.7-"*) ;;
    "0.4.7 "*) fail "ycoding $installed_version can go back to 0.4.6 only; $version cannot read its data." ;;
  esac
  if [ "$runtime_required" = true ] && { [ "$managed_runtime" = true ] || [ "$interrupted_install" = true ]; }; then rollback_launcher=true; fi
fi
if [ "$pinned" = true ]; then
  [ "$runtime_required" = true ] || fail "Pinned installation requires a signed runtime"
  replace_bun=
  if [ "$recognized_native" = true ]; then reject_downgrade "$installed_version"; fi
fi
if [ "$runtime_required" = true ] && [ "$managed_runtime" = false ] &&
  { [ -e "$install_dir/ycoding-runtime" ] || [ -L "$install_dir/ycoding-runtime" ]; }; then
  fail "The installed ycoding-runtime does not match a verified release receipt"
fi
if layout_at_least "$version" 13; then
  binary=ycoding-native
  if [ "$replace_bun" != 1 ] && [ "$replace_bun" != true ]; then
    if [ -n "${XDG_DATA_HOME:-}" ]; then data="$XDG_DATA_HOME/ycoding"; else data="$HOME/.ycoding/data"; fi
    if { { [ -e "$install_dir/ycoding" ] || [ -L "$install_dir/ycoding" ]; } && [ "$recognized_native" = false ]; } ||
      { { [ -e "$data/ycoding.db" ] || [ -L "$data/ycoding.db" ]; } &&
        ! { [ -f "$data/core.redb" ] && [ ! -L "$data/core.redb" ] && [ -s "$data/core.redb" ] && [ -O "$data/core.redb" ]; }; }; then
      fail "An existing Bun or unrecognized installation was found. To keep your existing installation, stop here. Otherwise pass --replace-bun to replace the executable without migrating data."
    fi
  fi
fi

case "$(uname -s)" in
  Darwin) operating_system=darwin ;;
  Linux) operating_system=linux ;;
  *) fail "Unsupported operating system: $(uname -s)" ;;
esac

case "$(uname -m)" in
  arm64 | aarch64) architecture=arm64 ;;
  x86_64 | amd64) architecture=x64 ;;
  *) fail "Unsupported architecture: $(uname -m)" ;;
esac

target="$operating_system-$architecture"
case "$target" in
  darwin-arm64 | darwin-x64 | linux-x64) ;;
  *) fail "Unsupported platform: $target" ;;
esac

case "$version" in
  "$mac_alpha" | 0.5.0-alpha.2 | 0.5.0-alpha.3 | 0.5.0-alpha.4 | 0.5.0-alpha.5 | 0.5.0-alpha.6 | 0.5.0-alpha.7 | 0.5.0-alpha.8 | 0.5.0-alpha.9 | 0.5.0-beta.1)
    [ "$target" = darwin-arm64 ] || fail "YCoding $version is available only for Apple Silicon."
    ;;
esac

if [ "$target" = linux-x64 ]; then
  glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || glibc=
  case "$glibc" in
    "glibc "*) ;;
    *) fail "YCoding for Linux needs glibc 2.38 or newer; this system has no glibc (musl systems such as Alpine are not supported)." ;;
  esac
  printf '%s\n' "${glibc#glibc }" | LC_ALL=C awk -F . '{ exit !($1 > 2 || ($1 == 2 && $2 >= 38)) }' ||
    fail "YCoding for Linux needs glibc 2.38 or newer; this system has $glibc."
  cpu_flags=$(cat /proc/cpuinfo 2>/dev/null | grep -m 1 '^flags[[:space:]]*:') || cpu_flags=
  case "$cpu_flags " in
    " " | *" avx "*) ;;
    *) fail "YCoding for Linux needs a processor with AVX; this one does not report it." ;;
  esac
fi

if [ "$version" = 0.4.3-alpha.2 ] && [ "$target" != linux-x64 ]; then
  fail "YCoding $version is available only for Linux x64."
fi

if [ "$target" = linux-x64 ] && ! is_linux_alpha "$version" && printf '%s\n' "${version%%[-+]*}" | LC_ALL=C awk -F . '
  { before_linux = $1 == 0 && ($2 < 4 || ($2 == 4 && $3 < 7)) }
  END { exit !before_linux }
'; then
  fail "YCoding $version has no Linux build. Linux x64 releases start at 0.4.3-alpha.2."
fi

if [ "$target" != darwin-arm64 ] && printf '%s\n' "${version%%[-+]*}" | YCODING_TARGET="$target" LC_ALL=C awk -F . '
  ENVIRON["YCODING_TARGET"] == "linux-x64" && ($1 > 0 || ($2 >= 4 && $2 <= 6) || $2 >= 17) { apple_silicon = 0; next }
  $1 > 0 || $2 < 7 || $2 > 13 || ($2 == 13 && $3 != 1) { apple_silicon = 1 }
  END { exit !apple_silicon }
'; then
  fail "YCoding $version is available only for Apple Silicon."
fi

asset="ycoding-$version-$target.tar.gz"
desktop_asset=
if [ "$cli_only" = false ] && [ "$target" = darwin-arm64 ] && printf '%s\n' "${version%%[-+]*}" | LC_ALL=C awk -F . '
  $1 > 0 || ($2 >= 1 && $2 < 7) || $2 > 15 { combined = 1 }
  END { exit !combined }
'; then
  desktop_asset="YCoding-Desktop-v$version-$target.zip"
fi
checksums="ycoding-$version-checksums.txt"
release_url="https://github.com/$repository/releases/download/v$version"
if [ -z "$temporary" ]; then
  temporary=$(mktemp -d "${TMPDIR:-/tmp}/ycoding-install.XXXXXX") || fail "Failed to create a temporary directory"
fi

# Download the release asset and verify it against the release checksum file.
fetch_verified() {
  file=$1
  curl --proto '=https' --proto-redir '=https' --max-filesize 536870912 -fsSL -o "$temporary/$file" "$release_url/$file" ||
    fail "Failed to download $file"
  report_progress 65 verify
  [ "$(wc -c < "$temporary/$file")" -le 536870912 ] || fail "Download is too large: $file"
  expected=$(awk -v wanted="$file" '
    ($2 == wanted || $2 == "*" wanted) {
      if (found || NF != 2) exit 2
      print $1
      found = 1
    }
    END { if (!found) exit 1 }
  ' "$temporary/$checksums") || fail "Checksum file does not contain exactly one entry for $file"
  printf '%s\n' "$expected" | grep -Eq '^[0-9a-f]{64}$' || fail "Checksum file contains an invalid SHA256 value"

  actual=$(sha256 "$temporary/$file") || fail "Failed to compute the SHA256 value; sha256sum or shasum is required"
  [ "$actual" = "$expected" ] || fail "Checksum verification failed for $file"
  if [ "$file" = "$asset" ] && [ -n "${YCODING_EXPECTED_CLI_SHA256:-}" ] && [ "$actual" != "$YCODING_EXPECTED_CLI_SHA256" ]; then
    fail "CLI archive does not match YCODING_EXPECTED_CLI_SHA256"
  fi
}

report_progress 20 checksums
curl --proto '=https' --proto-redir '=https' --max-filesize 1048576 -fsSL -o "$temporary/$checksums" "$release_url/$checksums" || fail "Failed to download $checksums"
[ "$(wc -c < "$temporary/$checksums")" -le 1048576 ] || fail "Checksum file is too large"
report_progress 30 download
fetch_verified "$asset"
if [ -n "$desktop_asset" ]; then fetch_verified "$desktop_asset"; fi

app_required=false
version_core=${version%%+*}
interaction_layout=false
if layout_at_least "$version" 12; then
  interaction_layout=true
  extension_files="icons/active-16.png icons/active-32.png icons/idle-128.png icons/idle-16.png icons/idle-32.png icons/idle-48.png manifest.json panel.css panel.html panel.js popup.css popup.html popup.js service-worker.js"
fi
case "${version_core%%-*}" in
  0.7.0|0.7.1) ;;
  *) extension_required=true ;;
esac
if [ "$operating_system" = darwin ]; then
  case "$version_core" in
    0.7.0|0.7.0-*|0.7.1-*) ;;
    *) app_required=true ;;
  esac
  app_name=$legacy_app
  app_display_name="YCoding Computer Use"
  if [ "$extension_required" = true ]; then
    app_name=$computer_use_app
    app_executable=ycoding-computer-use
    helper_required=false
    bundle_id=app.ycoding.computer-use
  fi
  if [ "$interaction_layout" = true ]; then
    app_name="YCoding Interaction.app"
    app_display_name="YCoding Interaction"
    app_executable=ycoding-interaction
    bundle_id=app.ycoding.interaction
  fi
fi

tar -tzf "$temporary/$asset" >"$temporary/entries" || fail "Failed to inspect $asset"
tar -tvzf "$temporary/$asset" >"$temporary/details" || fail "Failed to inspect archive entry types"
[ "$(wc -l <"$temporary/entries")" -eq "$(wc -l <"$temporary/details")" ] || fail "Release archive has invalid entry names"
if grep -Fqx "$discord_voice_name" "$temporary/entries"; then
  fail "Release archive discord-voice must be a directory"
fi
max_archive_entries=1024
if grep -q "^$discord_voice_name/" "$temporary/entries"; then
  [ "$interaction_layout" = true ] && [ "$runtime_required" = true ] ||
    fail "Release archive discord-voice requires the native split layout"
  discord_voice_pin=$(discord_voice_pin_for "$target") ||
    fail "Discord voice helper is unsupported for $target"
  discord_voice_required=true
  max_archive_entries=8192
fi
LC_ALL=C awk -v max_entries="$max_archive_entries" '
  { name = $0; sub(/\/$/, "", name) }
  name == "" || name ~ /^\// || name ~ /\/$/ || name ~ /\\/ || name ~ /[[:cntrl:]]/ || name ~ /(^|\/)\.\.?(\/|$)/ { bad = 1 }
  seen[tolower(name)]++ { bad = 1 }
  END { exit bad || NR > max_entries }
' "$temporary/entries" || fail "Release archive has unsafe or duplicate entry names, or too many entries"
required_files=$binary
if [ "$runtime_required" = true ]; then required_files=$(printf '%s\n' "$required_files" ycoding-runtime); fi
if [ "$chrome_host_required" = true ]; then required_files=$(printf '%s\n' "$required_files" ycoding-chrome-host); fi
if [ "$operating_system" = "darwin" ]; then
  if [ "$helper_required" = true ]; then required_files=$(printf '%s\n' "$required_files" "$legacy_helper"); fi
  if [ "$app_required" = true ]; then
    required_files=$(printf '%s\n' "$required_files" \
      "$app_name/Contents/Info.plist" \
      "$app_name/Contents/MacOS/$app_executable" \
      "$app_name/Contents/Resources/YCoding.icns" \
      "$app_name/Contents/_CodeSignature/CodeResources")
  fi
fi
if [ "$extension_required" = true ]; then
  required_files=$({
    printf '%s\n' "$required_files"
    for file in $extension_files; do printf '%s\n' "$extension_name/$file"; done
  })
fi
printf '%s\n' "$required_files" >"$temporary/required"
login_agent="$app_name/Contents/Library/LaunchAgents/app.ycoding.interaction.agent.plist"
if [ "$interaction_layout" = true ] && [ "$app_required" = true ] && grep -Fqx "$login_agent" "$temporary/entries"; then
  printf '%s\n' "$login_agent" >>"$temporary/required"
fi
if [ "$discord_voice_required" = true ]; then
  for dv_core in SHA256SUMS.json node src/cli.ts package.json; do
    grep -Fqx "$discord_voice_name/$dv_core" "$temporary/entries" ||
      fail "Release archive discord-voice is missing $dv_core"
  done
  grep "^$discord_voice_name/" "$temporary/entries" | grep -v '/$' >>"$temporary/required" ||
    fail "Release archive discord-voice contains no files"
fi
if [ "$interaction_layout" = true ]; then
  awk 'NR == FNR {
    allowed[$0] = 1
    dir = $0
    while (sub(/\/[^\/]+$/, "", dir)) allowed[dir "/"] = 1
    next
  }
  !($0 in allowed) { exit 1 }
  ' "$temporary/required" "$temporary/entries" || fail "Release archive has unexpected entries"
fi
missing=$(while IFS= read -r file; do grep -Fx -- "$file" "$temporary/entries" >/dev/null || printf '%s ' "$file"; done <"$temporary/required")
[ -z "$missing" ] || fail "Release archive is missing required entries: $missing"
# Check types and advertised uncompressed sizes before writing extracted files.
awk '
  substr($1, 1, 1) == "d" { next }
  { size = $2 ~ /\// ? $3 : $5 }
  substr($1, 1, 1) != "-" || size !~ /^[0-9]+$/ || size > 536870912 { exit 1 }
  { total += size; if (total > 536870912) exit 1 }
' "$temporary/details" || fail "Release archive has invalid entry types or sizes"
awk '{ print $1 }' "$temporary/details" >"$temporary/modes" || fail "Failed to inspect archive entry modes"
paste "$temporary/entries" "$temporary/modes" | while IFS="$(printf '\t')" read -r entry mode; do
  case "$entry" in
    */) case "$mode" in d*) ;; *) exit 1 ;; esac ;;
    *) case "$mode" in -*) ;; *) exit 1 ;; esac ;;
  esac
done || fail "Release archive has invalid entry types"
if [ "$runtime_required" = true ]; then
  paste "$temporary/entries" "$temporary/modes" | LC_ALL=C awk -F '\t' '
    $1 == "ycoding-runtime" { valid = $2 ~ /^-[r-][w-]x[r-]-[x-][r-]-[x-]([+@.]?)$/ }
    END { exit !valid }
  ' || fail "Release archive has an invalid ycoding-runtime executable mode"
fi
if [ "$chrome_host_required" = true ]; then
  paste "$temporary/entries" "$temporary/modes" | LC_ALL=C awk -F '\t' '
    $1 == "ycoding-chrome-host" { valid = $2 ~ /^-[r-][w-]x[r-]-[x-][r-]-[x-]([+@.]?)$/ }
    END { exit !valid }
  ' || fail "Release archive has an invalid ycoding-chrome-host executable mode"
fi
if [ "$discord_voice_required" = true ]; then
  paste "$temporary/entries" "$temporary/modes" | LC_ALL=C awk -F '\t' '
    $1 == "discord-voice/node" { valid = $2 ~ /^-[r-][w-]x[r-]-[x-][r-]-[x-]([+@.]?)$/ }
    END { exit !valid }
  ' || fail "Release archive has an invalid discord-voice/node executable mode"
fi
report_progress 75 extract
mkdir "$temporary/extract"
tar -xzf "$temporary/$asset" -C "$temporary/extract" -T "$temporary/required" || fail "Failed to extract $asset"
binary_file="$temporary/extract/$binary"
[ -f "$binary_file" ] && [ ! -L "$binary_file" ] && [ -s "$binary_file" ] ||
  fail "Release archive did not contain a regular ycoding executable"
if [ "$runtime_required" = true ]; then
  runtime_file="$temporary/extract/ycoding-runtime"
  [ -f "$runtime_file" ] && [ ! -L "$runtime_file" ] && [ -s "$runtime_file" ] && [ -x "$runtime_file" ] ||
    fail "Release archive did not contain a regular ycoding-runtime executable"
  if [ -n "${YCODING_EXPECTED_RUNTIME_SHA256:-}" ] && [ "$(sha256 "$runtime_file")" != "$YCODING_EXPECTED_RUNTIME_SHA256" ]; then
    fail "Runtime does not match YCODING_EXPECTED_RUNTIME_SHA256"
  fi
fi
if [ "$chrome_host_required" = true ]; then
  chrome_host_file="$temporary/extract/ycoding-chrome-host"
  [ -f "$chrome_host_file" ] && [ ! -L "$chrome_host_file" ] && [ -s "$chrome_host_file" ] && [ -x "$chrome_host_file" ] ||
    fail "Release archive did not contain a regular ycoding-chrome-host executable"
fi
if [ "$discord_voice_required" = true ]; then
  verify_discord_voice_dir "$temporary/extract/$discord_voice_name" "$discord_voice_pin"
  discord_voice_cli_sha=$(sha256 "$temporary/extract/$discord_voice_name/SHA256SUMS.json") ||
    fail "Failed to hash Discord voice helper manifest"
fi
if [ "$operating_system" = "darwin" ] && [ "$helper_required" = true ]; then
  [ -f "$temporary/extract/$legacy_helper" ] && [ ! -L "$temporary/extract/$legacy_helper" ] && [ -s "$temporary/extract/$legacy_helper" ] ||
    fail "Release archive did not contain a regular computer helper"
fi
if [ "$app_required" = true ]; then
  app="$temporary/extract/$app_name"
  for directory in "$app" "$app/Contents" "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/_CodeSignature"; do
    [ -d "$directory" ] && [ ! -L "$directory" ] || fail "Release archive contains an invalid computer helper app directory"
  done
  for file in "$app/Contents/Info.plist" "$app/Contents/MacOS/$app_executable" "$app/Contents/Resources/YCoding.icns" "$app/Contents/_CodeSignature/CodeResources"; do
    [ -f "$file" ] && [ ! -L "$file" ] && [ -s "$file" ] || fail "Release archive contains an invalid computer helper app file"
  done
  grep -Fq "<key>CFBundleIdentifier</key><string>$bundle_id</string>" "$app/Contents/Info.plist" ||
    fail "Computer helper app has an invalid bundle identifier"
  grep -Fq "<key>CFBundleDisplayName</key><string>$app_display_name</string>" "$app/Contents/Info.plist" ||
    fail "Computer helper app has an invalid display name"
  grep -Fq '<key>CFBundleIconFile</key><string>YCoding.icns</string>' "$app/Contents/Info.plist" ||
    fail "Computer helper app has an invalid icon reference"
  if [ "$interaction_layout" = true ]; then
    report_progress 82 signatures
    /usr/bin/codesign --verify --strict -R "=identifier \"app.ycoding.cli\" and certificate leaf = H\"$signer\"" "$binary_file" ||
      fail "YCoding executable signature verification failed"
    if [ "$runtime_required" = true ]; then
      /usr/bin/codesign --verify --strict -R "=identifier \"app.ycoding.runtime\" and certificate leaf = H\"$signer\"" "$runtime_file" ||
        fail "ycoding-runtime signature verification failed"
      runtime_version=$(unset YCODING_VERSION; "$runtime_file" --version) || fail "Could not read the ycoding-runtime version"
      [ "$runtime_version" = "ycoding-runtime $version" ] || fail "The ycoding-runtime version does not match $version"
    fi
    if [ "$chrome_host_required" = true ]; then
      verify_chrome_host_signature "$chrome_host_file" ||
        fail "ycoding-chrome-host signature verification failed"
    fi
    /usr/bin/codesign --verify --deep --strict -R "=identifier \"$bundle_id\" and certificate leaf = H\"$signer\"" "$app" ||
      fail "Interaction app signature verification failed"
  else
    /usr/bin/codesign --verify --deep --strict "$app" || fail "Computer helper app signature verification failed"
  fi
fi
if [ "$extension_required" = true ]; then
  extension="$temporary/extract/$extension_name"
  [ -d "$extension" ] && [ ! -L "$extension" ] || fail "Release archive contains an invalid Chrome extension directory"
  if [ "$interaction_layout" = false ]; then
    [ -d "$extension/icons" ] && [ ! -L "$extension/icons" ] || fail "Release archive contains an invalid Chrome extension icons directory"
  fi
  for file in $extension_files; do
    [ -f "$extension/$file" ] && [ ! -L "$extension/$file" ] && [ -s "$extension/$file" ] || fail "Release archive contains an invalid Chrome extension file"
  done
fi

if [ -n "$desktop_asset" ]; then
  unset UNZIP UNZIPOPT ZIPINFO ZIPINFOOPT
  archive="$temporary/$desktop_asset"
  /usr/bin/unzip -Z1 "$archive" > "$temporary/zip-names" &&
    /usr/bin/unzip -Z -l "$archive" > "$temporary/zip-details" || fail "Failed to inspect $desktop_asset"
  cat > "$temporary/zip-required" <<EOF
$desktop_name/
$desktop_name/Contents/
$desktop_name/Contents/Info.plist
$desktop_name/Contents/MacOS/
$desktop_name/Contents/MacOS/ycoding-desktop
$desktop_name/Contents/Resources/
$desktop_name/Contents/Resources/AppIcon.icns
$desktop_name/Contents/Resources/backend/
$desktop_name/Contents/Resources/backend/ycoding-runtime
$desktop_name/Contents/Resources/backend-manifest.json
$desktop_name/Contents/_CodeSignature/
$desktop_name/Contents/_CodeSignature/CodeResources
EOF
  speech_library="$desktop_name/Contents/Frameworks/libycoding_speech.dylib"
  if grep -Fqx "$speech_library" "$temporary/zip-names"; then
    printf '%s\n' "$desktop_name/Contents/Frameworks/" "$speech_library" >> "$temporary/zip-required"
  fi
  helper="$desktop_name/Contents/Helpers/YCoding Interaction.app"
  if grep -Fqx "$helper/" "$temporary/zip-names"; then
    cat >> "$temporary/zip-required" <<EOF
$desktop_name/Contents/Helpers/
$helper/
$helper/Contents/
$helper/Contents/Info.plist
$helper/Contents/MacOS/
$helper/Contents/MacOS/ycoding-interaction
$helper/Contents/Resources/
$helper/Contents/Resources/YCoding.icns
$helper/Contents/_CodeSignature/
$helper/Contents/_CodeSignature/CodeResources
$helper/Contents/Library/
$helper/Contents/Library/LaunchAgents/
$helper/Contents/Library/LaunchAgents/app.ycoding.interaction.agent.plist
EOF
  fi
  desktop_voice="$desktop_name/Contents/Resources/backend/$discord_voice_name"
  if grep -Fqx "$desktop_voice" "$temporary/zip-names"; then
    fail "Invalid Desktop archive: discord-voice must be a directory"
  fi
  if grep -q "^$desktop_voice/" "$temporary/zip-names"; then
    [ "$runtime_required" = true ] || fail "Invalid Desktop archive: discord-voice requires the native split layout"
    discord_voice_pin=$(discord_voice_pin_for "$target") || fail "Discord voice helper is unsupported for $target"
    for dv_core in SHA256SUMS.json node src/cli.ts package.json; do
      grep -Fqx "$desktop_voice/$dv_core" "$temporary/zip-names" ||
        fail "Invalid Desktop archive: discord-voice is missing $dv_core"
    done
    grep "^$desktop_voice/" "$temporary/zip-names" > "$temporary/desktop-voice-entries"
    LC_ALL=C awk '
      { name = $0; sub(/\/$/, "", name) }
      index(name, "*") || index(name, "?") || index(name, "[") || index(name, "]") { bad = 1 }
      name == "" || name ~ /^\// || name ~ /\/$/ || name ~ /\/\// || name ~ /\\/ || name ~ /[[:cntrl:]]/ || name ~ /(^|\/)\.\.?(\/|$)/ { bad = 1 }
      seen[tolower(name)]++ { bad = 1 }
      END { exit bad || NR == 0 || NR > 8192 }
    ' "$temporary/desktop-voice-entries" || fail "Invalid Desktop archive: unsafe or duplicate discord-voice entry"
    cat "$temporary/desktop-voice-entries" >> "$temporary/zip-required"
    discord_voice_desktop_present=true
  fi
  if [ "$discord_voice_required" != "$discord_voice_desktop_present" ]; then
    fail "CLI and Desktop release archives do not match on Discord voice helper presence"
  fi
  LC_ALL=C awk -v voice_prefix="$desktop_voice/" '
    FILENAME == ARGV[1] { required[$0] = 1; count++; next }
    FILENAME == ARGV[2] {
      if (!required[$0] || seen[$0]++) exit 1
      names[++n] = $0; next
    }
    /^[bcdhlps-][rwx-]/ {
      name = names[++i]
      if ($4 !~ /^[0-9]+$/ || (total += $4) > 536870912) exit 1
      if (name ~ /\/$/) { if ($1 !~ /^d/ || $4 != 0) exit 1; next }
      if ($1 !~ /^-/) exit 1
      if (index(name, voice_prefix) != 1 && $4 == 0) exit 1
      if ((name ~ /\/ycoding-(desktop|runtime|interaction)$/ || name == voice_prefix "node") && $1 !~ /^-[r-][w-]x[r-]-[x-][r-]-[x-]([+@.]?)$/) exit 1
    }
    END { if (n != count || i != count || n > 8192) exit 1 }
  ' "$temporary/zip-required" "$temporary/zip-names" "$temporary/zip-details" || fail "Invalid Desktop archive inventory, file types or sizes"
  if [ ! -e "$applications" ]; then mkdir "$applications" || fail "Failed to create $applications"; fi
  [ -d "$applications" ] && [ ! -L "$applications" ] && { [ -O "$applications" ] || [ "$(stat -f %u "$applications")" = 0 ]; } ||
    fail "Applications must be a directory owned by you or the system"
  desktop_stage=$(mktemp -d "$applications/.ycoding-desktop.XXXXXX") || fail "Failed to stage Desktop"
  while IFS= read -r entry; do
    case "$entry" in
      */) mkdir -p "$desktop_stage/$entry" || fail "Failed to prepare Desktop directory" ;;
      *) mkdir -p "$(dirname "$desktop_stage/$entry")" && /usr/bin/unzip -p "$archive" "$entry" </dev/null > "$desktop_stage/$entry" || fail "Failed to extract $entry" ;;
    esac
  done < "$temporary/zip-required"
  contents="$desktop_stage/$desktop_name/Contents"
  desktop_runtime="$contents/Resources/backend/ycoding-runtime"
  chmod 755 "$contents/MacOS/ycoding-desktop" "$desktop_runtime" || fail "Failed to prepare Desktop executables"
  if [ -d "$desktop_stage/$helper" ]; then
    chmod 755 "$desktop_stage/$helper/Contents/MacOS/ycoding-interaction" || fail "Failed to prepare the Interaction helper"
  fi
  if [ "$discord_voice_desktop_present" = true ]; then
    desktop_voice_dir="$contents/Resources/backend/$discord_voice_name"
    chmod 755 "$desktop_voice_dir/node" || fail "Failed to prepare the Discord voice helper runtime"
    verify_discord_voice_dir "$desktop_voice_dir" "$discord_voice_pin"
    discord_voice_desktop_sha=$(sha256 "$desktop_voice_dir/SHA256SUMS.json") ||
      fail "Failed to hash Desktop Discord voice helper manifest"
    [ "$discord_voice_desktop_sha" = "$discord_voice_cli_sha" ] ||
      fail "CLI and Desktop Discord voice helper manifests do not match"
  fi
  verify_desktop "$desktop_stage/$desktop_name"
  plist="$contents/Info.plist"
  backend_manifest="$contents/Resources/backend-manifest.json"
  [ "$(/usr/bin/plutil -extract CFBundleIdentifier raw -o - "$plist")" = app.ycoding.desktop ] &&
    [ "$(/usr/bin/plutil -extract CFBundleExecutable raw -o - "$plist")" = ycoding-desktop ] &&
    [ "$(/usr/bin/plutil -extract YCodingReleaseVersion raw -o - "$plist")" = "$version" ] &&
    [ "$(/usr/bin/plutil -extract CFBundleVersion raw -o - "$plist")" = "${version%%[-+]*}" ] &&
    [ "$(/usr/bin/plutil -extract CFBundleShortVersionString raw -o - "$plist")" = "${version%%[-+]*}" ] &&
    [ "$(/usr/bin/plutil -extract version raw -o - "$backend_manifest")" = "$version" ] || fail "Desktop does not match release $version"
  runtime_hash=$(sha256 "$runtime_file") || fail "Failed to hash signed runtime"
  cmp -s "$desktop_runtime" "$runtime_file" &&
    [ "$(/usr/bin/plutil -extract files.backend/ycoding-runtime raw -o - "$backend_manifest")" = "$runtime_hash" ] ||
    fail "Desktop backend does not match the signed ycoding-runtime"
  if [ -e "$desktop" ] || [ -L "$desktop" ]; then verify_desktop "$desktop"; fi
fi

report_progress 90 install
[ ! -L "$HOME/.ycoding" ] || fail "Install parent cannot be a symlink"
mkdir -p "$install_dir"
[ -d "$install_dir" ] && [ ! -L "$install_dir" ] && [ -O "$install_dir" ] || fail "Install directory must be an owned directory"
for existing_file in "$install_dir/ycoding" "$install_dir/$legacy_helper" "$receipt" "$install_dir/ycoding-chrome-host"; do
  if [ -e "$existing_file" ] || [ -L "$existing_file" ]; then
    [ -f "$existing_file" ] && [ ! -L "$existing_file" ] && [ -O "$existing_file" ] || fail "Installed executable must be an owned regular file: $existing_file"
  fi
done
if [ "$pinned" = true ]; then
  if [ -f "$install_dir/ycoding" ] || [ -f "$receipt" ] || [ -e "$install_dir/ycoding-runtime" ] || [ -L "$install_dir/ycoding-runtime" ]; then
    if [ "$interrupted_install" = false ]; then installed_native_in "$install_dir" || fail "Cannot replace an unverified CLI installation"; fi
    reject_downgrade "$installed_version"
    if [ "$interrupted_install" = false ] && layout_at_least "$installed_version" 14; then
      [ "$managed_runtime" = true ] || fail "Cannot replace a changed runtime installation"
    fi
  fi
fi
if [ "$pinned" = true ] || [ -n "$desktop_asset" ]; then
  if [ "$operating_system" = darwin ] && [ -f "$install_dir/ycoding-chrome-host" ]; then
    verify_chrome_host_signature "$install_dir/ycoding-chrome-host" ||
      fail "Cannot replace an unverified Chrome host"
  fi
  if [ "$operating_system" = darwin ] && [ -e "$install_dir/$app_name" ]; then
    /usr/bin/codesign --verify --deep --strict -R "=identifier \"$bundle_id\" and certificate leaf = H\"$signer\"" "$install_dir/$app_name" ||
      fail "Cannot replace an unverified Interaction app"
  fi
  for obsolete in "$legacy_helper" "$legacy_app" "$computer_use_app"; do
    if [ -e "$install_dir/$obsolete" ] || [ -L "$install_dir/$obsolete" ]; then fail "Cannot remove unverified $obsolete"; fi
  done
fi
candidate=$(mktemp "$install_dir/.ycoding.XXXXXX") || fail "Failed to create an install candidate"
cp "$binary_file" "$candidate" || fail "Failed to prepare the ycoding executable"
chmod 755 "$candidate" || fail "Failed to make the ycoding executable runnable"
if [ "$runtime_required" = true ]; then
  runtime_candidate=$(mktemp "$install_dir/.ycoding-runtime.XXXXXX") || fail "Failed to create a runtime install candidate"
  cp "$runtime_file" "$runtime_candidate" || fail "Failed to prepare ycoding-runtime"
  chmod 755 "$runtime_candidate" || fail "Failed to make ycoding-runtime runnable"
fi
if [ "$chrome_host_required" = true ]; then
  chrome_host_candidate=$(mktemp "$install_dir/.ycoding-chrome-host.XXXXXX") || fail "Failed to create a Chrome host install candidate"
  cp "$chrome_host_file" "$chrome_host_candidate" || fail "Failed to prepare ycoding-chrome-host"
  chmod 755 "$chrome_host_candidate" || fail "Failed to make ycoding-chrome-host runnable"
fi
binary_digest=$(sha256 "$candidate") || fail "Failed to compute the executable digest"
if [ "$binary" = ycoding-native ]; then
  receipt_candidate=$(mktemp "$install_dir/.ycoding-native-receipt.XXXXXX") || fail "Failed to create a native release receipt candidate"
  if [ -n "$runtime_candidate" ]; then
    runtime_digest=$(sha256 "$runtime_candidate") || fail "Failed to compute the runtime digest"
    if [ -n "${YCODING_EXPECTED_RUNTIME_SHA256:-}" ] && [ "$runtime_digest" != "$YCODING_EXPECTED_RUNTIME_SHA256" ]; then
      fail "Staged runtime does not match YCODING_EXPECTED_RUNTIME_SHA256"
    fi
    if [ -n "$desktop_stage" ] && [ "$runtime_digest" != "$runtime_hash" ]; then fail "Staged runtimes do not match"; fi
    printf '%s %s %s\n' "$version" "$binary_digest" "$runtime_digest" > "$receipt_candidate" || fail "Failed to write the native release receipt candidate"
  else
    printf '%s %s\n' "$version" "$binary_digest" > "$receipt_candidate" || fail "Failed to write the native release receipt candidate"
  fi
fi
if [ "$extension_required" = true ]; then
  extension_candidate=$(mktemp -d "$install_dir/.ycoding-chrome-extension.XXXXXX") || fail "Failed to create a Chrome extension install candidate"
  cp -R "$extension/." "$extension_candidate/" || fail "Failed to prepare the Chrome extension"
  if [ -e "$install_dir/$extension_name" ] || [ -L "$install_dir/$extension_name" ]; then
    [ -d "$install_dir/$extension_name" ] && [ ! -L "$install_dir/$extension_name" ] && [ -O "$install_dir/$extension_name" ] || fail "Installed Chrome extension must be an owned directory"
    if [ "$pinned" = true ]; then
      installed_extension="$install_dir/$extension_name"
      [ "$recognized_native" = true ] && [ -d "$installed_extension/icons" ] && [ ! -L "$installed_extension/icons" ] || fail "Cannot replace an unverified extension"
      entries=2
      for file in $extension_files; do
        [ -f "$installed_extension/$file" ] && [ ! -L "$installed_extension/$file" ] && [ -O "$installed_extension/$file" ] || fail "Cannot replace an unverified extension file"
        entries=$((entries + 1))
      done
      find "$installed_extension" -print > "$temporary/extension-entries" && [ "$(wc -l < "$temporary/extension-entries")" -eq "$entries" ] || fail "Unexpected installed extension files"
    fi
    extension_backup=$(mktemp -d "$install_dir/.ycoding-chrome-extension-backup.XXXXXX") || fail "Failed to reserve the Chrome extension rollback path"
    rmdir "$extension_backup" || fail "Failed to prepare the Chrome extension rollback path"
  fi
fi
if [ "$discord_voice_required" = true ]; then
  discord_voice_candidate=$(mktemp -d "$install_dir/.ycoding-discord-voice.XXXXXX") || fail "Failed to create a Discord voice helper install candidate"
  cp -R "$temporary/extract/$discord_voice_name/." "$discord_voice_candidate/" || fail "Failed to prepare the Discord voice helper"
  chmod 755 "$discord_voice_candidate/node" || fail "Failed to make the Discord voice helper runtime runnable"
  if [ -e "$install_dir/$discord_voice_name" ] || [ -L "$install_dir/$discord_voice_name" ]; then
    [ -d "$install_dir/$discord_voice_name" ] && [ ! -L "$install_dir/$discord_voice_name" ] && [ -O "$install_dir/$discord_voice_name" ] ||
      fail "Installed Discord voice helper must be an owned directory"
    verify_discord_voice_dir "$install_dir/$discord_voice_name" "$discord_voice_pin"
    discord_voice_backup=$(mktemp -d "$install_dir/.ycoding-discord-voice-backup.XXXXXX") || fail "Failed to reserve the Discord voice helper rollback path"
    rmdir "$discord_voice_backup" || fail "Failed to prepare the Discord voice helper rollback path"
  fi
fi
interrupted=false
transaction_move() {
  [ "$interrupted" = false ] || exit 1
  (trap '' HUP INT TERM; exec mv -f "$1" "$2")
}
reserve_backup() {
  if [ "$rollback_launcher" = false ]; then mktemp "$install_dir/$1.XXXXXX"; return; fi
  destination="$install_dir/$1.${candidate##*.}"
  [ ! -e "$destination" ] && [ ! -L "$destination" ] &&
    (umask 077; set -C; : > "$destination") && printf '%s\n' "$destination"
}
install_launcher() {
  transaction_move "$candidate" "$install_dir/ycoding" || fail "Failed to install ycoding"
  binary_installed=true
  candidate=
}
trap 'interrupted=true' HUP INT TERM
if [ "$operating_system" = "darwin" ]; then
  if [ "$helper_required" = true ]; then
    helper_candidate=$(mktemp "$install_dir/.ycoding-computer-helper.XXXXXX") || fail "Failed to create a computer helper install candidate"
    cp "$temporary/extract/$legacy_helper" "$helper_candidate" || fail "Failed to prepare the computer helper"
    chmod 755 "$helper_candidate" || fail "Failed to make the computer helper runnable"
  fi
  if [ "$app_required" = true ]; then
    app_candidate=$(mktemp -d "$install_dir/.ycoding-computer-helper-app.XXXXXX") || fail "Failed to create an app install candidate"
    cp -R "$app/." "$app_candidate/" || fail "Failed to prepare the computer helper app"
    if [ -e "$install_dir/$app_name" ] || [ -L "$install_dir/$app_name" ]; then
      [ -d "$install_dir/$app_name" ] && [ ! -L "$install_dir/$app_name" ] && [ -O "$install_dir/$app_name" ] || fail "Installed computer helper app must be an owned directory"
      app_backup=$(mktemp -d "$install_dir/.ycoding-computer-helper-app-backup.XXXXXX") || fail "Failed to reserve the app rollback path"
      rmdir "$app_backup" || fail "Failed to prepare the app rollback path"
    fi
    if [ "$app_name" != "$legacy_app" ] && { [ -e "$install_dir/$legacy_app" ] || [ -L "$install_dir/$legacy_app" ]; }; then
      [ -d "$install_dir/$legacy_app" ] && [ ! -L "$install_dir/$legacy_app" ] && [ -O "$install_dir/$legacy_app" ] || fail "Installed computer helper app must be an owned directory"
      legacy_app_backup=$(mktemp -d "$install_dir/.ycoding-computer-helper-legacy-app-backup.XXXXXX") || fail "Failed to reserve the legacy app rollback path"
      rmdir "$legacy_app_backup" || fail "Failed to prepare the legacy app rollback path"
    fi
  fi

  if [ "$helper_required" = true ] && { [ -e "$install_dir/$legacy_helper" ] || [ -L "$install_dir/$legacy_helper" ]; }; then
    helper_backup=$(mktemp "$install_dir/.ycoding-computer-helper-backup.XXXXXX") || fail "Failed to reserve the computer helper rollback path"
    rm -f "$helper_backup" || fail "Failed to prepare the computer helper rollback path"
  fi
  if [ "$helper_required" = false ] && { [ -e "$install_dir/$legacy_helper" ] || [ -L "$install_dir/$legacy_helper" ]; }; then
    legacy_helper_backup=$(mktemp "$install_dir/.ycoding-computer-helper-legacy-backup.XXXXXX") || fail "Failed to reserve the legacy computer helper rollback path"
    rm -f "$legacy_helper_backup" || fail "Failed to prepare the legacy computer helper rollback path"
  fi

  install_transaction=true
  if [ "$interaction_layout" = true ] && { [ -e "$install_dir/$computer_use_app" ] || [ -L "$install_dir/$computer_use_app" ]; }; then
    [ -d "$install_dir/$computer_use_app" ] && [ ! -L "$install_dir/$computer_use_app" ] && [ -O "$install_dir/$computer_use_app" ] || fail "Installed Computer Use app must be an owned directory"
    computer_use_backup=$(mktemp -d "$install_dir/.ycoding-computer-use-backup.XXXXXX") || fail "Failed to reserve the Computer Use app rollback path"
    transaction_move "$install_dir/$computer_use_app" "$computer_use_backup/$computer_use_app" || fail "Failed to preserve the superseded Computer Use app"
  fi
  if [ -n "$helper_backup" ]; then
    transaction_move "$install_dir/$legacy_helper" "$helper_backup" || fail "Failed to preserve the installed computer helper"
    helper_backed_up=true
  fi
  if [ -n "$app_backup" ]; then
    transaction_move "$install_dir/$app_name" "$app_backup" || fail "Failed to preserve the installed computer helper app"
    app_backed_up=true
  fi
  if [ -n "$legacy_app_backup" ]; then
    transaction_move "$install_dir/$legacy_app" "$legacy_app_backup" || fail "Failed to preserve the superseded computer helper app"
    legacy_app_backed_up=true
  fi
  if [ -n "$legacy_helper_backup" ]; then
    transaction_move "$install_dir/$legacy_helper" "$legacy_helper_backup" || fail "Failed to preserve the superseded computer helper"
    legacy_helper_backed_up=true
  fi
  if [ "$helper_required" = true ]; then
    transaction_move "$helper_candidate" "$install_dir/$legacy_helper" || fail "Failed to install the computer helper"
    helper_installed=true
    helper_candidate=
  fi
  if [ "$app_required" = true ]; then
    transaction_move "$app_candidate" "$install_dir/$app_name" || fail "Failed to install the computer helper app"
    app_installed=true
    app_candidate=
  fi
fi
if [ "$extension_required" = true ]; then
  install_transaction=true
  if [ -n "$extension_backup" ]; then
    transaction_move "$install_dir/$extension_name" "$extension_backup" || fail "Failed to preserve the installed Chrome extension"
    extension_backed_up=true
  fi
  transaction_move "$extension_candidate" "$install_dir/$extension_name" || fail "Failed to install the Chrome extension"
  extension_installed=true
  extension_candidate=
fi
if [ "$discord_voice_required" = true ]; then
  install_transaction=true
  if [ -n "$discord_voice_backup" ]; then
    transaction_move "$install_dir/$discord_voice_name" "$discord_voice_backup" || fail "Failed to preserve the installed Discord voice helper"
    discord_voice_backed_up=true
  fi
  transaction_move "$discord_voice_candidate" "$install_dir/$discord_voice_name" || fail "Failed to install the Discord voice helper"
  discord_voice_installed=true
  discord_voice_candidate=
fi
install_transaction=true
if [ -f "$install_dir/ycoding" ]; then
  binary_backup=$(mktemp "$install_dir/.ycoding-backup.XXXXXX") || fail "Failed to reserve the ycoding rollback path"
  binary_copy=$(mktemp "$install_dir/.ycoding-backup-stage.XXXXXX") || fail "Failed to stage the ycoding backup"
  cp -p "$install_dir/ycoding" "$binary_copy" && transaction_move "$binary_copy" "$binary_backup" || fail "Failed to preserve the installed ycoding executable"
  binary_copy=
  binary_backed_up=true
  if [ "$rollback_launcher" = false ]; then install_launcher; fi
fi
if [ -f "$receipt" ]; then
  receipt_backup=$(reserve_backup .ycoding-native-receipt-backup) || fail "Failed to reserve the native release receipt rollback path"
  transaction_move "$receipt" "$receipt_backup" || fail "Failed to preserve the native release receipt"
  receipt_backed_up=true
fi
if [ "$managed_runtime" = true ]; then
  runtime_backup=$(reserve_backup .ycoding-runtime-backup) || fail "Failed to reserve the runtime rollback path"
  transaction_move "$install_dir/ycoding-runtime" "$runtime_backup" || fail "Failed to preserve the installed runtime"
  runtime_backed_up=true
fi
if [ -f "$install_dir/ycoding-chrome-host" ]; then
  chrome_host_backup=$(mktemp "$install_dir/.ycoding-chrome-host-backup.XXXXXX") || fail "Failed to reserve the Chrome host rollback path"
  transaction_move "$install_dir/ycoding-chrome-host" "$chrome_host_backup" || fail "Failed to preserve the installed Chrome host"
  chrome_host_backed_up=true
fi
if [ -n "$runtime_candidate" ]; then
  transaction_move "$runtime_candidate" "$install_dir/ycoding-runtime" || fail "Failed to install ycoding-runtime"
  runtime_installed=true
  runtime_candidate=
fi
if [ -n "$chrome_host_candidate" ]; then
  transaction_move "$chrome_host_candidate" "$install_dir/ycoding-chrome-host" || fail "Failed to install ycoding-chrome-host"
  chrome_host_installed=true
  chrome_host_candidate=
fi
if [ "$binary_installed" = false ] && [ "$rollback_launcher" = false ]; then install_launcher; fi
if [ -n "$desktop_stage" ]; then
  desktop_swapping=true
  if [ -e "$desktop" ] || [ -L "$desktop" ]; then
    verify_desktop "$desktop"
    transaction_move "$desktop" "$desktop_stage/previous" || fail "Failed to preserve the installed Desktop app"
  fi
  transaction_move "$desktop_stage/$desktop_name" "$desktop" || fail "Failed to install Desktop"
fi
if [ -n "$receipt_candidate" ]; then
  transaction_move "$receipt_candidate" "$receipt" || fail "Failed to install the native release receipt"
  receipt_installed=true
  receipt_candidate=
fi
if [ "$rollback_launcher" = true ]; then install_launcher; fi
[ "$interrupted" = false ] || { trap 'exit 1' HUP INT TERM; exit 1; }
install_transaction=false committed=true
trap '' HUP INT TERM PIPE
set +e
for leftover in "$install_dir"/.ycoding-native-receipt.??????; do
  case "${leftover##*.}" in *[!a-zA-Z0-9]*) continue ;; esac
  if (native_record "$leftover"); then rm -f "$leftover"; fi
done
desktop_installed=false
if [ -n "$desktop_stage" ]; then desktop_installed=true; fi
write_rollback_manifest || :
if [ -n "$desktop_stage" ] && [ -d "$desktop_stage/previous" ]; then
  desktop_stage=
fi
chrome_host_backup=
binary_backup=
runtime_backup=
receipt_backup=
helper_backup=
app_backup=
legacy_app_backup=
computer_use_backup=
legacy_helper_backup=
extension_backup=
discord_voice_backup=
trap 'exit 1' HUP INT TERM
if [ "$chrome_host_required" = true ]; then
  register_chrome_host "$install_dir/ycoding-chrome-host" || :
else
  unregister_chrome_host
fi
if [ "$cleaning_legacy_install" = true ] && [ "$pinned" = false ]; then
  if installed_native_in "$legacy_install_dir"; then
    for artifact in ycoding-computer-helper.app 'YCoding Computer Use.app' 'YCoding Interaction.app' ycoding-chrome-extension; do
      legacy_artifact="$legacy_install_dir/$artifact"
      if [ -d "$legacy_artifact" ] && [ ! -L "$legacy_artifact" ] && [ -O "$legacy_artifact" ]; then
        rm -rf "$legacy_artifact" || printf 'ycoding installer: Warning: failed to remove legacy artifact %s\n' "$legacy_artifact" >&2
      fi
    done
    for artifact in ycoding-chrome-host ycoding-computer-helper ycoding-runtime ycoding .ycoding-native-release; do
      legacy_artifact="$legacy_install_dir/$artifact"
      if [ -f "$legacy_artifact" ] && [ ! -L "$legacy_artifact" ] && [ -O "$legacy_artifact" ]; then
        rm -f "$legacy_artifact" || printf 'ycoding installer: Warning: failed to remove legacy artifact %s\n' "$legacy_artifact" >&2
      fi
    done
  else
    printf 'ycoding installer: Warning: %s no longer matches its release receipt; leaving it in place\n' "$legacy_install_dir" >&2
  fi
fi

printf 'Installed ycoding %s to %s/ycoding\n' "$version" "$install_dir"
if [ "$desktop_installed" = true ]; then printf 'Installed YCoding Desktop %s to %s\n' "$version" "$desktop"; fi
if [ "$pinned" = true ]; then exit 0; fi

legacy_remains=false
if ! same_directory "$legacy_install_dir" "$install_dir" && { [ -e "$legacy_install_dir/ycoding" ] || [ -L "$legacy_install_dir/ycoding" ]; }; then
  legacy_remains=true
fi
install_dir_on_path=false
case ":${PATH:-}:" in
  *":$install_dir:"*) install_dir_on_path=true ;;
esac

if [ "$legacy_remains" = true ]; then
  path_all=":${PATH:-}:"
  path_after_legacy=${path_all#*":$legacy_install_dir:"}
  if [ "$path_after_legacy" != "$path_all" ]; then
    case ":$path_after_legacy" in
      *":$install_dir:"*)
        printf 'ycoding installer: Warning: %s/ycoding shadows %s/ycoding on PATH; remove it or put %s first\n' "$legacy_install_dir" "$install_dir" "$install_dir" >&2
        ;;
      *)
        printf 'ycoding installer: Warning: %s/ycoding is still present and runs instead of %s/ycoding; remove it or put %s first on PATH\n' "$legacy_install_dir" "$install_dir" "$install_dir" >&2
        ;;
    esac
  fi
elif [ "$cleaning_legacy_install" = true ]; then
  printf 'The previous %s/ycoding was removed. Restart your shell or run `hash -r` so it stops resolving the old path.\n' "$legacy_install_dir"
fi

if [ "$install_dir_on_path" = true ]; then exit 0; fi

path_line='export PATH="$HOME/.ycoding/bin:$PATH"'
shell_name=${SHELL:-}
shell_name=${shell_name##*/}
case "$shell_name" in
  zsh) profile="${ZDOTDIR:-$HOME}/.zshrc" ;;
  bash)
    if [ "$operating_system" = "darwin" ]; then profile="$HOME/.bash_profile"; else profile="$HOME/.bashrc"; fi
    ;;
  sh | dash | ksh) profile="$HOME/.profile" ;;
  *)
    if [ -n "$shell_name" ]; then
      printf 'Add $HOME/.ycoding/bin to PATH in your %s shell configuration, then restart your shell.\n' "$shell_name"
      exit 0
    fi
    printf 'Add $HOME/.ycoding/bin to PATH in your shell configuration, then restart your shell.\n'
    exit 0
    ;;
esac

profile_has_install_dir() {
  [ -f "$profile" ] && awk -v home="$HOME" '
    /^[[:space:]]*#/ { next }
    ($0 ~ /(^|[[:space:];])(export[[:space:]]+)?PATH[[:space:]]*=/) &&
      (index($0, "$HOME/.ycoding/bin") || index($0, "${HOME}/.ycoding/bin") || index($0, home "/.ycoding/bin")) {
      found = 1
    }
    END { exit !found }
  ' "$profile"
}

if [ -L "$profile" ] || { [ -e "$profile" ] && { [ ! -f "$profile" ] || [ ! -O "$profile" ]; }; }; then
  printf 'ycoding installer: Warning: cannot edit %s; add $HOME/.ycoding/bin to PATH manually.\n' "$profile" >&2
  exit 0
fi
if ! profile_has_install_dir; then
  if [ -s "$profile" ]; then
    last_character=$(tail -c 1 "$profile" 2>/dev/null || true)
    if [ -n "$last_character" ]; then printf '\n' >>"$profile"; fi
  fi
  if ! printf '%s\n' "$path_line" >>"$profile"; then
    printf 'ycoding installer: Warning: add $HOME/.ycoding/bin to PATH manually.\n' >&2
    exit 0
  fi
  printf 'Added $HOME/.ycoding/bin to PATH in %s. Restart your shell to use ycoding.\n' "$profile"
  exit 0
fi

printf '$HOME/.ycoding/bin is already configured in %s. Restart your shell to use ycoding.\n' "$profile"
