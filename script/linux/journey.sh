#!/usr/bin/env bash
set -euo pipefail

mode=${1:?restricted, full, public, refusal or browser}
: "${BUILD_VERSION:?}"
export DEBIAN_FRONTEND=noninteractive
quietly() {
  local label=$1 status=0
  shift
  "$@" >/dev/null 2>&1 || status=$?
  [ "$status" = 0 ] || { echo "journey: $label exit $status" >&2; exit "$status"; }
}
quietly "package lists" apt-get update -qq
quietly "tool packages" apt-get install -y -qq --no-install-recommends ca-certificates curl git openssl procps python3

guest_identity() {
  local release
  release=$(cat /etc/os-release)
  echo "GUEST $(sed -n 's/^ID=//p' <<<"$release" | tr -d '"') $(sed -n 's/^VERSION_ID=//p' <<<"$release" | tr -d '"') $(uname -m)"
}
case $mode in public | refusal) guest_identity ;; esac

if [ "$mode" = refusal ]; then
  [[ ${INSTALLER_SHA256:-} =~ ^[a-f0-9]{64}$ ]] || { echo "refusal: INSTALLER_SHA256 must be the SHA-256 of the frozen script/install.sh" >&2; exit 1; }
  found=$(getconf GNU_LIBC_VERSION)
  [[ $found =~ ^glibc\ [0-9]+\.[0-9]+$ ]] || found="an unlisted version"
  echo "$found"
  [ "$found" = "glibc 2.36" ] || { echo "refusal: this proof needs a real glibc 2.36 system, found $found" >&2; exit 1; }
  box=$(mktemp -d)
  mkdir "$box/home" "$box/tmp"
  quietly "installer download" curl --proto '=https' --proto-redir '=https' -fsSL -o "$box/install.sh" "https://raw.githubusercontent.com/Althenia/ycoding/v$BUILD_VERSION/script/install.sh"
  [ "$(sha256sum "$box/install.sh" | awk '{ print $1 }')" = "$INSTALLER_SHA256" ] || { echo "refusal: the installer at the release tag is not the frozen one" >&2; exit 1; }
  status=0
  env -i HOME="$box/home" TMPDIR="$box/tmp" PATH="$PATH" YCODING_VERSION="$BUILD_VERSION" bash "$box/install.sh" >"$box/said" 2>&1 || status=$?
  echo "installer exit $status, $(($(wc -c <"$box/said"))) bytes of output"
  [ "$status" != 0 ] || { echo "refusal: the installer exited 0" >&2; exit 1; }
  grep -qF "needs glibc 2.38 or newer; this system has $found." "$box/said" || { echo "refusal: the installer did not name 2.38 and the found version" >&2; exit 1; }
  left=$(find "$box/home" "$box/tmp" -mindepth 1)
  [ -z "$left" ] || { echo "refusal: the installer left $(grep -c . <<<"$left") entries" >&2; exit 1; }
  rm -rf "$box"
  echo "PASS public: a system with glibc 2.36 is refused by the published installer, naming 2.38 and 2.36, with nothing installed or left behind"
  exit
fi

if [ "$mode" = public ]; then
  [[ ${BUILT_SHA256:-} =~ ^[a-f0-9]{64}$ ]] || { echo "public: BUILT_SHA256 must be the SHA-256 of the built Linux archive" >&2; exit 1; }
  [[ ${INSTALLER_SHA256:-} =~ ^[a-f0-9]{64}$ ]] || { echo "public: INSTALLER_SHA256 must be the SHA-256 of the frozen script/install.sh" >&2; exit 1; }
  [ ! -e /source/script/install.sh ] || { echo "public: the frozen installer must not be mounted" >&2; exit 1; }
  [ ! -e /packages ] || { echo "public: no local package may be mounted" >&2; exit 1; }
  ! grep -q 'github\.com' /etc/hosts || { echo "public: /etc/hosts must not redirect GitHub" >&2; exit 1; }
  quietly "user tester-public" useradd --create-home tester-public
  su tester-public -c "BUILD_VERSION=$BUILD_VERSION BUILT_SHA256=$BUILT_SHA256 INSTALLER_SHA256=$INSTALLER_SHA256 python3 -B /source/script/linux/journey.py public"
  exit
fi

next=$(python3 -B "$(dirname "$0")/proof.py" fixture "$BUILD_VERSION")
echo "$next is a local fixture, built from the same source only to test update and going back. It is never released."

mirror=/tmp/mirror
serve() {
  mkdir -p "$mirror/Althenia/ycoding/releases/download/v$1"
  cp "$2/"* "$mirror/Althenia/ycoding/releases/download/v$1/"
}
serve "$BUILD_VERSION" "/packages/package-$BUILD_VERSION"
serve "$next" "/packages/fixture-$next"
chmod -R a+rX "$mirror"

publish() {
  printf '[{"tag_name":"v%s","draft":false,"prerelease":false}]\n' "$1" >"$mirror/releases"
  chmod 666 "$mirror/releases"
}
publish "$BUILD_VERSION"

quietly "test authority" openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=journey CA" -keyout /tmp/ca.key -out /usr/local/share/ca-certificates/journey.crt
quietly "mirror key" openssl req -newkey rsa:2048 -nodes -subj "/CN=github.com" -keyout /tmp/mirror.key -out /tmp/mirror.csr
printf 'subjectAltName=DNS:github.com,DNS:api.github.com\n' >/tmp/mirror.ext
quietly "mirror certificate" openssl x509 -req -in /tmp/mirror.csr -CA /usr/local/share/ca-certificates/journey.crt -CAkey /tmp/ca.key -CAcreateserial -days 1 -extfile /tmp/mirror.ext -out /tmp/mirror.crt
quietly "certificate store" update-ca-certificates

python3 -B /source/script/linux/mirror.py "$mirror" /tmp/mirror.crt /tmp/mirror.key "$BUILD_VERSION" "$next" >/dev/null 2>&1 &
for _ in $(seq 1 50); do
  curl -fsS -o /dev/null "https://api.github.com/repos/Althenia/ycoding/releases?per_page=20" 2>/dev/null && break
  sleep 0.2
done

journey() {
  publish "$BUILD_VERSION"
  quietly "user tester-$1" useradd --create-home "tester-$1"
  su "tester-$1" -c "BUILD_VERSION=$BUILD_VERSION NEXT_VERSION=$next python3 -B /source/script/linux/journey.py $1"
}

if [ "$mode" = browser ]; then
  [[ ${RELAY_PORT:-} =~ ^[0-9]+$ && ${ENROLLMENT_ID:-} =~ ^[A-Za-z0-9_-]+$ && ${ENROLLMENT_CODE:-} =~ ^[A-Za-z0-9_-]+$ ]] || { echo "browser: RELAY_PORT, ENROLLMENT_ID and ENROLLMENT_CODE are required" >&2; exit 1; }
  quietly "user tester-browser" useradd --create-home tester-browser
  su tester-browser -c "BUILD_VERSION=$BUILD_VERSION RELAY_PORT=$RELAY_PORT ENROLLMENT_ID=$ENROLLMENT_ID ENROLLMENT_CODE=$ENROLLMENT_CODE python3 -B /source/script/linux/journey.py browser"
  exit
fi

if [ "$mode" = restricted ]; then journey absent; fi
quietly "bubblewrap package" apt-get install -y -qq --no-install-recommends bubblewrap
journey "$mode"
