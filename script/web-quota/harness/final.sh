#!/usr/bin/env bash
set -eu -o pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd -P)
usage() {
  printf '%s\n' 'Usage: bash script/web-quota/harness/final.sh (--check|--run) OUTPUT' \
    'Local only. Set YCODING_WEB_CHROME, BEFORE_TREE, BEFORE_DIST, BEFORE_BIN, AFTER_TREE, AFTER_DIST, AFTER_BIN.' \
    '--check validates paths without starting programs or creating OUTPUT. --run requires a new external directory.'
}
if [[ ${1:-} == --help ]]; then usage; exit 0; fi
if [[ $# != 2 || ( $1 != --check && $1 != --run ) ]]; then usage >&2; exit 2; fi
command -v bun >/dev/null || { echo 'Bun is required' >&2; exit 2; }
python3 -B - "$here" "$1" "$2" <<'PY'
import hashlib, os, pathlib, sys

Path = pathlib.Path
here, mode, output = sys.argv[1:]

def refuse(reason):
    print(reason, file=sys.stderr)
    sys.exit(2)

def location(key):
    name = os.environ.get(key, '')
    if not name or not Path(name).is_absolute():
        refuse(f'{key} must be an absolute local path')
    return Path(name).resolve()

def executable(path, name):
    if not path.is_file() or not os.access(path, os.X_OK):
        refuse(f'{name} is not executable')

executable(location('YCODING_WEB_CHROME'), 'YCODING_WEB_CHROME')
out = Path(output).resolve()
def separate(root):
    if out == root or root in out.parents:
        refuse('OUTPUT must be outside the checkout and inputs')

separate(Path(here).parents[2])
if location('BEFORE_TREE') == location('AFTER_TREE'):
    refuse('BEFORE_TREE and AFTER_TREE must be distinct')
if os.path.lexists(output) or not out.parent.is_dir() or not os.access(out.parent, os.W_OK):
    refuse('OUTPUT must be new, with an existing writable parent')
for part in ('BIN', 'DIST'):
    if location('BEFORE_' + part) == location('AFTER_' + part):
        refuse(f'Use distinct {part} paths')

inputs = []
for side in ('BEFORE', 'AFTER'):
    tree, dist, programs = [location(side + '_' + k) for k in ('TREE','DIST','BIN')]
    for folder in (tree, dist, programs):
        separate(folder)
    for name in ('ycoding', 'ycoding-runtime'):
        executable(programs / name, side + ' ' + name)
    executable(tree / 'node_modules/.bin/cf', side + ' cf')
    for name in ('infra/cloudflare/src/index.ts', 'infra/cloudflare/test/support/local-worker.ts', 'infra/cloudflare/migrations', 'infra/cloudflare/node_modules', 'apps/shared/src/remote/transport.ts'):
        if not (tree / name).exists():
            refuse(f'{side} missing {name}')
    if not (dist / 'index.html').is_file():
        refuse(f'{side} missing built Web index.html')
    inputs.append((tree, dist, programs))
if mode == '--check':
    print('Paths ready; no program launched, no measurement made.')
    sys.exit(0)

def digest(root):
    checksum = hashlib.sha256()
    for path in sorted(root.rglob('*')) if root.is_dir() else [root]:
        if path.is_file():
            checksum.update(str(path.relative_to(root)).encode() + b'\0')
            with path.open('rb') as stream:
                for block in iter(lambda: stream.read(1048576), b''):
                    checksum.update(block)
    return checksum.hexdigest()

out.mkdir(mode=0o700)
with (out / 'sources').open('x') as sources:
    for side, (tree, dist, programs) in zip(('before', 'after'), inputs):
        for key, item in [('cli', programs/'ycoding'), ('runtime', programs/'ycoding-runtime'), ('relay', tree/'infra/cloudflare/src'), ('shared', tree/'apps/shared/src'), ('web', dist)]:
            print(side, key, digest(item), file=sources)
PY
if [[ $1 == --check ]]; then exit 0; fi
out=$(cd "$2" && pwd -P)
failed=0
run() {
  local name=$1
  if ! bun "$here/measure.ts" "$2" "$3" "$4" "$out/$name" "$5" >"$out/$name.log" 2>&1; then
    printf '%s failed; see %s.log\n' "$name" "$name" >&2
    return 1
  fi
}
after() { run "after-$1" "$AFTER_TREE" "$AFTER_DIST" "$AFTER_BIN" "$2"; }
pair() {
  run "before-$1" "$BEFORE_TREE" "$BEFORE_DIST" "$BEFORE_BIN" "$2" &
  local before=$!
  after "$1" "$2" || failed=1
  wait "$before" || failed=1
}
pair a nobrowser:600,idle:600,background:600
pair s streaming:600,streamingbackground:600
pair c active:600
pair drops drops:600
pair delay delay:1
after cutshort cut:40 || failed=1
after break break:130 || failed=1
after midcut midcut:1 || failed=1
after isolation isolation:1 || failed=1
python3 -B "$here/final-table.py" "$out" | tee "$out/result.md"
exit "$failed"
