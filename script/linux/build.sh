#!/usr/bin/env bash
set -euo pipefail

usage="usage: script/linux/build.sh <version> <frozen source folder> <output directory> [list of open suite programs to run again]"
version=${1:?$usage}
frozen=${2:?$usage}
output=${3:?$usage}
rerun=${4:-}
[ -z "$rerun" ] || [ -f "$rerun" ] || fail "$rerun is missing"
volume=ycoding-release
target=x86_64-unknown-linux-gnu
floor=2.38
systems=(ubuntu:24.04 debian:13)
rosetta="UNPROVEN full: this bubblewrap cannot run under Rosetta emulation; the command did not run"

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

next=$(python3 -B "$(dirname "$0")/proof.py" fixture "$version") || fail "$usage"
frozen=$(cd "$frozen" && pwd -P)
list="$frozen.sha256"
[ -f "$list" ] || fail "$list is missing"
is_linux_alpha() {
  [[ $version == *-alpha.* ]]
}
if [ -e "$frozen/.env" ] || [ -L "$frozen/.env" ]; then
  fail "The frozen Linux source must not contain .env"
fi
for name in CLIENT_ID CLIENT_SECRET USER_AGENT X_GOOG_API_CLIENT; do
  variable="YCODING_ANTIGRAVITY_$name"
  is_linux_alpha || [ -n "${!variable:-}" ] || fail "$variable is not set"
  export -n "${variable?}"
done
command -v bun >/dev/null || fail "bun is required"
export PATH="$PATH:/opt/podman/bin"
command -v podman >/dev/null || fail "podman is required"
python3 -B "$frozen/script/linux/frozen.py" check "$frozen" "$list" || fail "$frozen differs from $list"
output=$(python3 -B -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$output")
home=$(cd "$HOME" && pwd -P)
case "$home/" in "${output%/}/"*) fail "$output holds the home folder; give an empty folder for the output" ;; esac
case "$frozen/" in "${output%/}/"*) fail "$output holds the frozen source; give an empty folder for the output" ;; esac
case "$output/" in "$frozen/"*) fail "$output is inside the frozen source; give an empty folder for the output" ;; esac
markers="$output/done"
source="$output/source"
here="$source/script/linux"
mark="$output/.ycoding-release-output"
digest=$(shasum -a 256 "$list" | awk '{ print $1 }')
keys=$(python3 -B "$frozen/script/linux/suites.py" inputs "$list" "$digest")
read -r inputs web <<<"$keys"
owner="ycoding.release.output=$(printf '%s' "$output" | shasum -a 256 | awk '{ print $1 }')"

. "$frozen/script/linux/machine.sh"
saved="$data/$machine.namespaces"

trap release_lock EXIT
take_lock

if [ -e "$output" ]; then
  [ -d "$output" ] || fail "$output is not a folder"
  if [ -n "$(ls -A "$output")" ]; then
    written=""
    [ -f "$mark" ] && [ ! -L "$mark" ] && written=$(cat "$mark")
    uuid "$written" || fail "$output holds files and was not written by this build, so nothing in it was changed; give an empty folder"
  fi
fi

free_gb() {
  local folder=$output
  while [ ! -d "$folder" ]; do folder=$(dirname "$folder"); done
  df -g "$folder" | awk 'END { print $4 }'
}
note() { printf '%s %s (%s GB free)\n' "$(date '+%m-%d %H:%M:%S')" "$1" "$(free_gb)" | tee -a "$output/steps.log"; }
room() { [ "$(free_gb)" -ge 40 ] || fail "Less than 40 GB free before $1"; }
proof() { python3 -B "$here/proof.py" "$1" "$output" "$digest" "$version" "${@:2}"; }
always() {
  local name=$1
  shift
  room "$name"
  note "start $name"
  "$@"
  note "done $name"
}
step() {
  local name=$1 began statuses
  shift
  if proof current "$name"; then return 0; fi
  rm -f "$markers/$name.json"
  room "$name"
  began=$(date +%s)
  note "start $name"
  set +e
  (
    set -e
    "$@"
  ) 2>&1 | tee "$output/$name.log"
  statuses=("${PIPESTATUS[@]}")
  set -e
  if [ "${statuses[1]}" != 0 ]; then
    note "FAILED $name: tee could not write $output/$name.log (${statuses[1]}), so it has no receipt"
  elif [ "${statuses[0]}" = 0 ]; then
    proof receipt "$name"
    note "done $name after $((($(date +%s) - began) / 60)) min"
  else
    note "FAILED $name (${statuses[0]}) after $((($(date +%s) - began) / 60)) min"
  fi
}
require() { [ -f "$markers/$1.json" ] || fail "$1 did not finish; see $output/steps.log, fix it and run the same command again"; }

use_rosetta
run() { pod run --rm --label "$owner" "$@"; }

restore_namespaces() {
  local value
  [ -f "$saved" ] || return 0
  value=$(cat "$saved")
  if [[ $value =~ ^[0-9]+$ ]] && inside "sudo sysctl -q -w user.max_user_namespaces=$value" && [ "$(inside 'sysctl -n user.max_user_namespaces')" = "$value" ]; then
    rm -f "$saved"
    return 0
  fi
  echo "Could not restore user.max_user_namespaces to $value on $machine" >&2
  return 1
}
remove_owned() { remove_labelled "$owner"; }
finish() {
  local status=$?
  trap - EXIT
  if [ -n "$found" ]; then
    remove_owned || status=1
    restore_namespaces || status=1
  fi
  leave_machine || status=1
  release_lock
  exit "$status"
}
trap finish EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

if machine_exists; then
  use_existing_machine
else
  create_machine
fi
id=$(cat "$marker")
uuid "$id" || fail "$marker does not hold an ID, so $machine is left alone"

require_idle

for name in src registry git cache carry; do
  exists=0
  pod volume exists "$volume-$name" || exists=$?
  case $exists in
    0)
      label=$(pod volume inspect "$volume-$name" --format '{{index .Labels "ycoding.release.machine"}}') || fail "Volume $volume-$name could not be read"
      [ "$label" = "$id" ] || fail "Volume $volume-$name does not carry this release's label, so nothing was mounted or erased"
      ;;
    1) pod volume create --label "ycoding.release.machine=$id" "$volume-$name" >/dev/null ;;
    *) fail "Volume $volume-$name could not be checked" ;;
  esac
done

mkdir -p "$output"
[ -f "$mark" ] || printf '%s\n' "$(uuidgen)" >"$mark"
if [ "$(cat "$output/source.txt" 2>/dev/null)" != "Source: sha256 $digest" ]; then
  [ "$(free_gb)" -ge 70 ] || fail "Needs 70 GB free to stay above 40 GB; $(free_gb) GB free"
  printf 'Source: sha256 %s\n' "$digest" >"$output/source.txt"
fi
rm -f "$output/linux-proof-$version.json"
mkdir -p "$markers" "$output/portable-tar" "$output/verification/home" "$output/verification/tmp"
connections=${PODMAN_CONNECTIONS_CONF:-$home/.config/containers/podman-connections.json}
verified() {
  env -i PATH="$PATH" HOME="$output/verification/home" TMPDIR="$output/verification/tmp" \
    BUN_INSTALL_CACHE_DIR="$output/verification/bun-cache" LANG=C.UTF-8 "$@"
}
verified bun --version >/dev/null || fail "bun does not start with a temporary home; put its install folder before any shim on PATH"

unpack() {
  rm -rf "$source"
  mkdir -p "$source"
  cp -Rp "$frozen/." "$source/"
}
always source unpack
[ ! -L "$output/source.sha256" ] || fail "source.sha256 must not be a symbolic link"
cp "$list" "$output/source.sha256"
python3 -B "$frozen/script/linux/frozen.py" check "$source" "$list" || fail "$source differs from $list"
printf '#!/bin/sh\ncase $1 in -czf) exec /usr/bin/tar --no-xattrs --no-mac-metadata "$@" ;; esac\nexec /usr/bin/tar "$@"\n' >"$output/portable-tar/tar"
chmod +x "$output/portable-tar/tar"

restore_namespaces || fail "The namespace setting of an earlier run could not be restored"
use_emulation
use_swap
remove_owned

images() {
  pod build -q --platform linux/arm64 -t ycoding-builder -f "$here/Containerfile.builder" "$here"
  for image in "${systems[@]}"; do
    pod build -q --platform linux/amd64 --build-arg "IMAGE=docker.io/library/$image" -t "ycoding-test-${image//:/-}" -f "$here/Containerfile.test" "$here"
  done
}
always images images

builder() {
  run -i -v "$volume-src:/src" -v "$volume-registry:/usr/local/cargo/registry" -v "$volume-git:/usr/local/cargo/git" -v "$volume-cache:/root/.cache" -v "$output:/out" \
    -e CARGO_BUILD_JOBS=10 -e CARGO_INCREMENTAL=0 "$@"
}
compiler() (
  local role=$1
  shift
  if is_linux_alpha || [ "$role" = fixture ]; then
    builder -e YCODING_CHANNEL=latest "$@"
    return
  fi
  export YCODING_ANTIGRAVITY_CLIENT_ID YCODING_ANTIGRAVITY_CLIENT_SECRET YCODING_ANTIGRAVITY_USER_AGENT YCODING_ANTIGRAVITY_X_GOOG_API_CLIENT
  builder -e YCODING_CHANNEL=latest -e YCODING_ANTIGRAVITY_CLIENT_ID -e YCODING_ANTIGRAVITY_CLIENT_SECRET \
    -e YCODING_ANTIGRAVITY_USER_AGENT -e YCODING_ANTIGRAVITY_X_GOOG_API_CLIENT "$@"
)

copy() {
  COPYFILE_DISABLE=1 /usr/bin/tar --no-xattrs --no-mac-metadata -C "$source" -cf - . |
    builder ycoding-builder sh -c 'rm -rf /tmp/new && mkdir /tmp/new && tar -xf - --no-same-owner -C /tmp/new && python3 -B /tmp/new/script/linux/frozen.py sync /tmp/new /src target package-target'
}
verify() {
  builder ycoding-builder python3 -B /src/script/linux/frozen.py check /src - target package-target <"$list" | tee "$output/source-verified.txt"
}
always volume copy
always verify-source verify

package_release() {
  local release=$1 staging="$output/stage-$1" package="$output/$2-$1"
  rm -rf "$staging" "$package"
  mkdir -p "$staging"
  compiler "$2" -e "YCODING_VERSION=$release" -e CARGO_TARGET_DIR=/src/package-target ycoding-builder sh -ec "
    cargo build --locked --release --target $target -p ycoding-runtime --bin ycoding-runtime --bin ycoding-chrome-host
    cargo build --locked --release --target $target -p ycoding-tui --bin ycoding-tui
    cd package-target/$target/release
    cp ycoding-tui /out/stage-$release/ycoding
    cp ycoding-runtime ycoding-chrome-host /out/stage-$release/"
  verified bun "$source/script/chrome-extension.ts" "$staging"
  verified env PATH="$output/portable-tar:$PATH" bun "$source/script/release-archive.ts" create linux-x64 "$release" "$staging" "$package"
  (cd "$package" && shasum -a 256 "ycoding-$release-linux-x64.tar.gz" >"ycoding-$release-checksums.txt")
}
step "package-$version" package_release "$version" package
require "package-$version"
note "$next is a local fixture for update and going back; it goes to fixture-$next and is never released"
step "fixture-$next" package_release "$next" fixture
require "fixture-$next"

oldest_glibc() {
  local folder="$output/package-$version" archive="ycoding-$version-linux-x64.tar.gz"
  (cd "$folder" && shasum -a 256 --check --quiet "ycoding-$version-checksums.txt")
  rm -rf "$output/shipped"
  mkdir -p "$output/shipped"
  tar -xzf "$folder/$archive" -C "$output/shipped"
  builder ycoding-builder sh /src/script/linux/glibc.sh /out/shipped "$floor"
  run --platform linux/amd64 -v "$output/shipped:/programs:ro" docker.io/library/ubuntu:23.10 \
    sh -ec 'getconf GNU_LIBC_VERSION; /programs/ycoding-native --version; /programs/ycoding-runtime --version'
}
step oldest-glibc oldest_glibc

old_glibc_refusal() {
  run --network none --platform linux/amd64 -v "$source:/source:ro" -v "$output/package-$version:/package:ro" \
    docker.io/library/ubuntu:22.04 bash /source/script/linux/refusal.sh "$version"
}
step old-glibc-refusal old_glibc_refusal

journey() {
  run --privileged --init --platform linux/amd64 \
    --add-host github.com:127.0.0.1 --add-host api.github.com:127.0.0.1 \
    -v "$source:/source:ro" -v "$output:/packages:ro" -e "BUILD_VERSION=$version" \
    "docker.io/library/$1" bash /source/script/linux/journey.sh "$2"
}
restricted() {
  local status=0
  local value
  value=$(inside 'sysctl -n user.max_user_namespaces')
  [[ $value =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "$value" >"$saved"
  inside 'sudo sysctl -q -w user.max_user_namespaces=0'
  journey "$1" restricted || status=$?
  restore_namespaces || status=1
  return "$status"
}
for image in "${systems[@]}"; do
  step "journey-${image//:/-}-full" journey "$image" full
  step "journey-${image//:/-}-restricted" restricted "$image"
done
step sandbox-debian-13-qemu bash "$here/vm.sh" "$source" "$output" "$version" debian-13
if grep -qxF "$rosetta" "$output/journey-ubuntu-24.04-full.log"; then
  step sandbox-ubuntu-24.04-qemu bash "$here/vm.sh" "$source" "$output" "$version" ubuntu-24.04
fi
browser() {
  [ -f "$here/browser.ts" ] || { echo "the browser check does not exist yet"; return 1; }
  (cd "$source" && verified bun install --frozen-lockfile && verified bun run --cwd apps/web build)
  verified env RELEASE_OWNER="$owner" RELEASE_MACHINE="$machine" PODMAN_CONNECTIONS_CONF="$connections" \
    CONTAINERS_CONF_OVERRIDE="$CONTAINERS_CONF_OVERRIDE" CONTAINERS_MACHINE_PROVIDER="$CONTAINERS_MACHINE_PROVIDER" \
    ${YCODING_WEB_CHROME:+YCODING_WEB_CHROME="$YCODING_WEB_CHROME"} bun "$here/browser.ts" "$output" "$version" "$1"
}
for image in "${systems[@]}"; do
  step "browser-${image//:/-}" browser "$image"
done

suite_folder="suites-${digest:0:12}"
compile() {
  compiler suite -e CARGO_BUILD_JOBS=4 ycoding-builder python3 -B /src/script/linux/suites.py link sh -ec "$1" </dev/null
}
suites() {
  local batch image system folder="$output/$suite_folder" running failed=0 prepared= noise=apps/core/tests/fixtures/cca-noise-reference
  mkdir -p "$folder"
  chmod a+rwx "$folder"
  [ -f "$folder/metadata.json" ] || builder ycoding-builder sh -ec "cargo metadata --no-deps --format-version 1 >/out/$suite_folder/metadata.json" </dev/null
  local list=- shown=-
  if [ -n "$rerun" ]; then
    cp "$rerun" "$folder/rerun.txt"
    python3 -B "$here/suites.py" check-rerun "$output" "$folder" "$digest" "$folder/rerun.txt"
    list="$folder/rerun.txt" shown="/out/$suite_folder/rerun.txt"
  fi
  python3 -B "$here/suites.py" batches "$folder/metadata.json" >"$folder/batches.txt"
  while IFS= read -r batch <&3; do
    python3 -B "$here/suites.py" needed "$output" "$folder" "$digest" "$list" "$batch" || { [ $? = 3 ] && continue; return 1; }
    if [ -z "$prepared" ]; then
      prepared=yes
      builder -v "$volume-carry:/carry" ycoding-builder sh -ec "mkdir -p target/tmp target/$target/tmp && chmod -R a+rwX target/tmp target/$target/tmp apps /carry" </dev/null
      compile "cargo build --locked --release --target $target --manifest-path $noise/Cargo.toml && cp $noise/target/$target/release/cca-noise-reference /out/$suite_folder/"
      run --platform linux/amd64 -v "$volume-src:/src" -v "$volume-cache:/root/.cache" -e BUN_INSTALL_CACHE_DIR=/root/.cache/bun ycoding-test-ubuntu-24.04 sh -ec 'cd /src && bun install --frozen-lockfile && mkdir -p infra/cloudflare/.cloudflare infra/cloudflare/node_modules && chmod -R a+rwX node_modules infra/cloudflare/.cloudflare infra/cloudflare/node_modules'
    fi
    compile "python3 -B /src/script/linux/suites.py compile /out/$suite_folder/listing.json $target '$batch'"
    running=()
    for image in "${systems[@]}"; do
      system=${image//:/-}
      mkdir -p "$folder/$system"
      chmod a+rwx "$folder/$system"
      run --privileged --init --platform linux/amd64 --cpus 4 --hostname V --user tester -e CI=true -e HOME=/home/tester -e TEST_TIMEOUT=900 \
        --tmpfs /tmp:rw,exec,mode=1777 --tmpfs /src/target/tmp:rw,exec,mode=1777 --tmpfs "/src/target/$target/tmp:rw,exec,mode=1777" --tmpfs /src/target/mcp-verification:rw,exec,mode=1777 --tmpfs /src/infra/cloudflare/.cloudflare:rw,exec,mode=1777 --tmpfs /src/infra/cloudflare/node_modules/.vite:rw,exec,mode=1777 --tmpfs /src/infra/cloudflare/node_modules/.vite-temp:rw,exec,mode=1777 --tmpfs /src/infra/cloudflare/node_modules/.mf:rw,exec,mode=1777 \
        -e "CCA_NOISE_REFERENCE_BIN=/out/$suite_folder/cca-noise-reference" -e SUITE_CARRY=/carry -e "SUITE_INPUTS=$inputs" -e "SUITE_WEB=$web" -v "$volume-carry:/carry" -v "$volume-src:/src" -v "$output:/out" "ycoding-test-$system" \
        python3 -B /src/script/linux/suites.py run "/out/$suite_folder/listing.json" "/out/$suite_folder/$system" "/out/$suite_folder" /src "$digest" "$system" "$shown" &
      running+=($!)
    done
    for image in "${running[@]}"; do wait "$image" || failed=1; done
    builder ycoding-builder python3 -B /src/script/linux/suites.py clean "/out/$suite_folder/listing.json" </dev/null
  done 3<"$folder/batches.txt"
  return "$failed"
}
always "$suite_folder" suites
python3 -B "$here/suites.py" report "$output" "$output/$suite_folder" "$digest"
for image in "${systems[@]}"; do
  for package in store core runtime tui; do
    proof receipt "suite-${image//:/-}-$package"
  done
done

proof prove || fail "Not ready. See the open items above and $output/steps.log; the same command repeats what is missing."
printf 'Ready: %s\nProof: %s\nSource: sha256 %s\n' "$output/package-$version/ycoding-$version-linux-x64.tar.gz" "$output/linux-proof-$version.json" "$digest"
