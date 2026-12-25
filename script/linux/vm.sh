#!/usr/bin/env bash
set -euo pipefail

usage="usage: script/linux/vm.sh <source folder> <output directory> <version> <debian-13|ubuntu-24.04>"
source=${1:?$usage}
output=${2:?$usage}
version=${3:?$usage}
system=${4:?$usage}
next=$(python3 -B "$(dirname "$0")/proof.py" fixture "$version")
case $system in
  debian-13) image=debian-13-genericcloud-amd64.qcow2 base=https://cloud.debian.org/images/cloud/trixie/latest sums=SHA512SUMS bits=512 ;;
  ubuntu-24.04) image=ubuntu-24.04-server-cloudimg-amd64.img base=https://cloud-images.ubuntu.com/releases/noble/release sums=SHA256SUMS bits=256 ;;
  *) echo "$usage" >&2; exit 1 ;;
esac
command -v qemu-system-x86_64 >/dev/null || { echo "qemu-system-x86_64 is required" >&2; exit 1; }
mkdir -p "$output"
work=$(mktemp -d "$output/vm-$system.XXXXXX")
mkdir "$work/seed"
echo "Evidence of this run: $work"

curl --proto '=https' --proto-redir '=https' -fsSL -o "$work/$sums" "$base/$sums"
expected=$(awk -v name="$image" '$2 == name || $2 == "*" name { print $1 }' "$work/$sums")
[ -n "$expected" ] || { echo "$sums has no $image" >&2; exit 1; }
matches() { [ -f "$output/$image" ] && [ "$(shasum -a "$bits" "$output/$image" | awk '{ print $1 }')" = "$expected" ]; }
matches || curl --proto '=https' --proto-redir '=https' -fsSL -o "$output/$image" "$base/$image"
matches || { echo "$image does not match $sums" >&2; exit 1; }

ssh-keygen -q -t ed25519 -N '' -f "$work/key"
printf '#cloud-config\ndisable_root: false\nusers:\n  - name: root\n    ssh_authorized_keys:\n      - %s\n' "$(cat "$work/key.pub")" >"$work/seed/user-data"
printf 'instance-id: ycoding-proof\nlocal-hostname: proof\n' >"$work/seed/meta-data"
hdiutil makehybrid -quiet -iso -joliet -default-volume-name cidata -o "$work/seed.iso" "$work/seed"
qemu-img create -q -f qcow2 -F qcow2 -b "$output/$image" "$work/disk.qcow2" 10G
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')

qemu-system-x86_64 -machine q35 -accel tcg,thread=multi -cpu max -smp 4 -m 4096 -display none -serial "file:$work/console.log" \
  -drive "file=$work/disk.qcow2,if=virtio" -drive "file=$work/seed.iso,if=virtio,format=raw,readonly=on" \
  -netdev "user,id=net,hostfwd=tcp:127.0.0.1:$port-:22" -device virtio-net-pci,netdev=net &
machine=$!
here=$(cd "$(dirname "$0")" && pwd)
began=
signal_machine() { python3 -B "$here/pidstart.py" signal "$machine" "$began" "$1"; }
end_machine() {
  local found=0 status=0
  signal_machine TERM || found=$?
  [ "$found" = 0 ] || [ "$found" = 1 ] || return 1
  if [ "$found" = 0 ]; then
    for _ in $(seq 1 60); do
      kill -0 "$machine" 2>/dev/null || break
      sleep 0.5
    done
    if kill -0 "$machine" 2>/dev/null; then
      found=0
      signal_machine KILL || found=$?
      [ "$found" = 0 ] || [ "$found" = 1 ] || return 1
    fi
    wait "$machine" || status=$?
    case $status in 0 | 137 | 143) return 0 ;; esac
  else
    wait "$machine" || status=$?
    [ "$status" != 0 ] || return 0
  fi
  echo "QEMU ended with $status; see $work/console.log" >&2
  return 1
}
finish() {
  local status=$?
  trap - EXIT
  if end_machine; then rm -f "$work/disk.qcow2" "$work/key"; else status=1; fi
  exit "$status"
}
trap finish EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
began=$(python3 -B "$here/pidstart.py" start "$machine")

guest() { ssh -i "$work/key" -p "$port" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=10 root@127.0.0.1 "$@"; }
deadline=$(($(date +%s) + 900))
until guest true 2>/dev/null; do
  kill -0 "$machine"
  [ "$(date +%s)" -lt "$deadline" ] || { echo "the $system machine did not answer; see $work/console.log" >&2; exit 1; }
  sleep 5
done
guest 'cloud-init status --wait >/dev/null || [ $? = 2 ]'
COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata -C "$source" -cf - script | guest 'mkdir -p /source && tar -xf - -C /source'
COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata -C "$output" -cf - "package-$version" "fixture-$next" | guest 'mkdir -p /packages && tar -xf - -C /packages'
guest "printf '127.0.0.1 github.com api.github.com\n' >>/etc/hosts && BUILD_VERSION=$version timeout 3600 bash /source/script/linux/journey.sh full"
