machine=ycoding-release-x64
data="$HOME/.ycoding/data"
marker="$data/$machine.id"
hostmark="$data/$machine.host"
creating="$data/$machine.creating"
lock="$data/$machine.lock"

uuid() { [[ $1 =~ ^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$ ]]; }
claim() { ln "$lock.$$" "$lock" 2>/dev/null; }
taking=
found=
starting=
guest=
take_lock() {
  local holder listed
  mkdir -p "$data"
  trap release_lock EXIT
  trap 'exit 129' HUP
  trap 'exit 130' INT
  trap 'exit 143' TERM
  echo $$ >"$lock.$$"
  if claim; then return 0; fi
  [ -f "$lock" ] && [ ! -L "$lock" ] && holder=$(cat "$lock") || fail "In use: $lock could not be read, so nothing was changed"
  [[ $holder =~ ^[1-9][0-9]*$ ]] || fail "In use: $lock does not hold one process ID, so nothing was changed"
  listed=$(ps -p "$$,$holder" -o pid= | tr -d ' ') && grep -qx "$$" <<<"$listed" ||
    fail "In use: the holder of $lock could not be checked, so nothing was changed"
  ! grep -qx "$holder" <<<"$listed" || fail "In use: another release build holds $lock (PID $holder)"
  mkdir "$lock.takeover" 2>/dev/null || fail "In use: another release build is taking over $lock; if none is running, remove $lock.takeover"
  taking=yes
  [ "$(cat "$lock" 2>/dev/null)" = "$holder" ] || fail "In use: $lock changed while it was being taken over"
  rm -f "$lock"
  claim || fail "In use: another release build took $lock"
  rmdir "$lock.takeover"
  taking=
}
release_lock() {
  [ -z "$starting" ] || echo "The start of $machine by this run was not verified; it was not stopped and is now $(state_of || echo unknown)" >&2
  starting=
  [ -z "$taking" ] || rmdir "$lock.takeover"
  taking=
  rm -f "$lock.$$"
  if [ "$(cat "$lock" 2>/dev/null)" = "$$" ]; then rm -f "$lock"; fi
}

export CONTAINERS_MACHINE_PROVIDER=applehv
use_rosetta() {
  export CONTAINERS_CONF_OVERRIDE="$data/$machine.containers.conf"
  printf '[machine]\nrosetta=true\n' >"$CONTAINERS_CONF_OVERRIDE"
}
pod() { podman --connection "$machine-root" "$@"; }
others_running() { podman machine list --format '{{.Name}} {{.Running}}' | awk -v own="$machine" '$2 == "true" { sub(/[*]$/, "", $1); if ($1 != own) print $1 }'; }
cannot_start() { fail "$machine did not start; running now: $(others_running | tr '\n' ' ')"; }
inside() { podman machine ssh "$machine" "$1"; }

state_of() { podman machine inspect "$machine" --format '{{.State}}'; }
born() { podman machine inspect "$machine" --format '{{.Created}}'; }
guest_id() { inside 'cat /etc/ycoding-release-id'; }
same_machine() {
  local created
  [ -f "$hostmark" ] && created=$(born) && [ -n "$created" ] && [ "$created" = "$(cat "$hostmark")" ]
}

use_existing_machine() {
  local state id seen
  [ ! -e "$creating" ] || fail "$creating is there: a creation of $machine did not finish, so it is not adopted; look at that file"
  [ -f "$marker" ] || fail "$machine exists but $marker does not: it is not this release's machine, so it is left alone"
  [ ! -L "$marker" ] && id=$(cat "$marker") && uuid "$id" || fail "$machine does not carry the ID in $marker, which must hold one ID, so it is left alone"
  same_machine || fail "$machine was not created when $hostmark says, so it is not known to be this release's machine and is left alone"
  state=$(state_of) || fail "$machine could not be inspected, so it is left alone"
  case $state in
    running) ;;
    stopped)
      starting=yes
      podman machine start "$machine" || cannot_start
      state=$(state_of) || state=unknown
      [ "$state" = running ] || fail "$machine is $state after its start"
      ;;
    *) fail "In use: $machine is $state" ;;
  esac
  seen=$(guest_id) || fail "The ID of $machine could not be read, so it is left alone"
  [ "$seen" = "$id" ] || fail "$machine does not carry the ID in $marker, so it is left alone"
  guest=$seen
  if [ -n "$starting" ]; then found=started; else found=running; fi
  starting=
}
machine_exists() {
  local said names
  said=$(podman machine inspect "$machine" 2>&1 >/dev/null) && return 0
  [[ $said == *"$machine: VM does not exist"* ]] && names=$(podman machine list --format '{{.Name}}') && ! grep -qx "$machine[*]\{0,1\}" <<<"$names" && return 1
  fail "podman could not say whether $machine exists, so nothing was changed: $said"
}
create_machine() {
  local id seen created
  printf '%s\n' "$$" >"$creating"
  podman machine init "$machine" --cpus 10 --memory 14336 --disk-size 200 --rootful || fail "$machine was not created; nothing was removed, look at $creating"
  starting=yes
  podman machine start "$machine" || fail "$machine did not start; running now: $(others_running | tr '\n' ' '); nothing was removed, look at $creating"
  [ "$(state_of)" = running ] || fail "$machine is not running after its start; look at $creating"
  id=$(uuidgen)
  inside "echo $id | sudo tee /etc/ycoding-release-id >/dev/null"
  seen=$(guest_id) && [ "$seen" = "$id" ] || fail "The ID written inside $machine could not be read back, so it is left alone; look at $creating"
  created=$(born) && [ -n "$created" ] || fail "The creation time of $machine could not be read, so it is left alone; look at $creating"
  printf '%s\n' "$id" >"$marker"
  printf '%s\n' "$created" >"$hostmark"
  rm -f "$creating"
  guest=$id
  found=started
  starting=
}
leave_machine() {
  local state
  case $found in
    started)
      if same_machine && [ "$(guest_id)" = "$guest" ]; then
        podman machine stop "$machine" && [ "$(state_of)" = stopped ] && return 0
        echo "$machine was started for this check and could not be stopped" >&2
      else
        echo "$machine was started for this check but no longer answers as itself, so it is not stopped; it is $(state_of || echo unknown)" >&2
      fi
      return 1
      ;;
    running)
      state=$(state_of) || state=unknown
      [ "$state" = running ] && [ "$(guest_id)" = "$guest" ] && return 0
      echo "$machine was running before this check and is not still running with its ID; it is $state" >&2
      return 1
      ;;
  esac
}
require_idle() {
  local running
  running=$(pod ps -q) || fail "The containers of $machine could not be listed"
  [ -z "$running" ] || fail "In use: a container is running on $machine: $(printf '%s' "$running" | tr '\n' ' ')"
}
use_emulation() {
  inside 'test -e /proc/sys/fs/binfmt_misc/rosetta || { sudo touch /etc/containers/enable-rosetta; sudo systemctl restart rosetta-activation.service; }; test -e /proc/sys/fs/binfmt_misc/rosetta'
}
use_swap() {
  inside 'test -e /var/swapfile || sudo sh -c "fallocate -l 16G /var/swapfile && chmod 600 /var/swapfile && mkswap -q /var/swapfile"; grep -q "^/var/swapfile[[:space:]]" /proc/swaps || sudo swapon /var/swapfile' ||
    fail "$machine has no swap, and a test build needs more memory than the machine holds"
}
remove_labelled() {
  local containers
  containers=$(pod ps -aq --filter "label=$1") || return 1
  [ -z "$containers" ] || pod rm -f $containers >/dev/null || return 1
  containers=$(pod ps -aq --filter "label=$1") && [ -z "$containers" ]
}
