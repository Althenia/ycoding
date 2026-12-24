#!/usr/bin/env bash
set -euo pipefail

mode=${1:?restricted or full}
: "${BUILD_VERSION:?}"
IFS=. read -r major minor patch <<<"$BUILD_VERSION"
next="$major.$minor.$((patch + 1))"

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends ca-certificates curl openssl procps python3 >/dev/null

mirror=/tmp/mirror
for version in "$BUILD_VERSION" "$next"; do
  mkdir -p "$mirror/Althenia/ycoding/releases/download/v$version"
  cp "/source/packages/package-$version/"* "$mirror/Althenia/ycoding/releases/download/v$version/"
done
chmod -R a+rX "$mirror"

publish() {
  printf '[{"tag_name":"v%s","draft":false,"prerelease":false}]\n' "$1" >"$mirror/releases"
  chmod 666 "$mirror/releases"
}
publish "$BUILD_VERSION"

openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=journey CA" -keyout /tmp/ca.key -out /usr/local/share/ca-certificates/journey.crt 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj "/CN=github.com" -keyout /tmp/mirror.key -out /tmp/mirror.csr 2>/dev/null
printf 'subjectAltName=DNS:github.com,DNS:api.github.com\n' >/tmp/mirror.ext
openssl x509 -req -in /tmp/mirror.csr -CA /usr/local/share/ca-certificates/journey.crt -CAkey /tmp/ca.key -CAcreateserial -days 1 -extfile /tmp/mirror.ext -out /tmp/mirror.crt 2>/dev/null
update-ca-certificates >/dev/null

python3 -B /source/script/linux/mirror.py "$mirror" /tmp/mirror.crt /tmp/mirror.key &
for _ in $(seq 1 50); do
  curl -fsS -o /dev/null "https://api.github.com/repos/Althenia/ycoding/releases?per_page=20" 2>/dev/null && break
  sleep 0.2
done

journey() {
  publish "$BUILD_VERSION"
  useradd --create-home "tester-$1"
  su "tester-$1" -c "BUILD_VERSION=$BUILD_VERSION NEXT_VERSION=$next python3 -B /source/script/linux/journey.py $1"
}

if [ "$mode" = restricted ]; then journey absent; fi
apt-get install -y -qq --no-install-recommends bubblewrap >/dev/null
journey "$mode"
