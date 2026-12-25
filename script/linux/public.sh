#!/usr/bin/env bash
set -euo pipefail

usage="usage: script/linux/public.sh <journey folder> <version> <archive sha256> <installer sha256> <log folder> <image>..."
journey=${1:?$usage}
version=${2:?$usage}
built=${3:?$usage}
installer=${4:?$usage}
logs=${5:?$usage}
shift 5

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

export PATH="$PATH:/opt/podman/bin"
. "$(dirname "$0")/machine.sh"
label="ycoding.release.consumer=$(uuidgen)"
used=
exec 3>&2

finish() {
  local status=$? clean=yes
  trap - EXIT
  exec 2>&3
  if [ -n "$used" ] && ! remove_labelled "$label"; then
    echo "The containers labelled $label are not all gone" >&2
    clean=
  fi
  leave_machine || clean=
  release_lock
  if [ -n "$clean" ] && [ -n "$used" ]; then
    for log in "$logs"/linux-*.log; do
      [ ! -f "$log" ] || echo "CLEANUP: this run's containers are gone and the machine is as it was found" >>"$log"
    done
    : >"$logs/cleanup.ok"
  fi
  [ -n "$clean" ] || status=1
  exit "$status"
}
take_lock
trap finish EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

podman machine inspect "$machine" >/dev/null 2>&1 || fail "$machine does not exist; script/linux/build.sh creates it"
[ -f "$marker" ] && use_rosetta
use_existing_machine
require_idle
use_emulation
used=yes
printf '%s\n' "$guest" >"$logs/machine.id"

for image in "$@"; do
  system=${image//:/-}
  mode=public
  pulled=$image
  if [ "$image" = debian:12 ]; then
    mode=refusal
    pulled=debian@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
  fi
  status=0
  pod run --rm --init --label "$label" --platform linux/amd64 -v "$journey:/source/script/linux:ro" \
    -e "BUILD_VERSION=$version" -e "BUILT_SHA256=$built" -e "INSTALLER_SHA256=$installer" \
    "docker.io/library/$pulled" bash /source/script/linux/journey.sh "$mode" 2>&1 |
    awk '/^(GUEST (ubuntu|debian) [0-9.]+ [a-z0-9_]+|PASS (public|full|restricted|absent): .*|UNPROVEN public: .*|FAIL (public|full|restricted|absent): .*|(journey|refusal|public|browser): .*)$/ { print; next } /^(FAIL|UNPROVEN)/ { print "FAIL a line outside the approved results" }' >"$logs/linux-$system.log" || status=$?
  printf '%s\n' "$status" >"$logs/linux-$system.exit"
done
