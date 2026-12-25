import hashlib
import os
import shutil
import stat
import sys
from pathlib import Path


def entries(folder, ignored=()):
    found = {}
    for current, folders, files in os.walk(folder):
        if current == folder:
            folders[:] = [name for name in folders if name not in ignored]
        links = [name for name in folders if os.path.islink(os.path.join(current, name))]
        for name in files + links:
            full = os.path.join(current, name)
            path = os.path.relpath(full, folder)
            if os.path.islink(full):
                mode, data = "120000", os.fsencode(os.readlink(full))
            elif stat.S_ISREG(os.lstat(full).st_mode):
                mode, data = "100755" if os.lstat(full).st_mode & stat.S_IXUSR else "100644", Path(full).read_bytes()
            else:
                sys.exit(f"{path} is not a file or a link")
            found[path] = f"{mode} {hashlib.sha256(data).hexdigest()}  {path}"
    return found


def sync(new, folder, kept):
    wanted = entries(new)
    present = entries(folder, kept)
    for path in present.keys() - wanted.keys():
        os.remove(os.path.join(folder, path))
    changed = [path for path in wanted if wanted[path] != present.get(path)]
    for path in changed:
        target = os.path.join(folder, path)
        os.makedirs(os.path.dirname(target), exist_ok=True)
        if os.path.lexists(target):
            os.remove(target)
        shutil.copy(os.path.join(new, path), target, follow_symlinks=False)
    print(f"{len(changed)} files written, {len(present.keys() - wanted.keys())} removed")


def main():
    command, folder, *rest = sys.argv[1:]
    if command == "sync":
        sync(folder, rest[0], rest[1:])
        return
    if command == "list":
        found = entries(folder)
        print("".join(found[path] + "\n" for path in sorted(found)), end="")
        return
    if command != "check":
        sys.exit("usage: frozen.py list <folder> | check <folder> <list|-> [ignored top folder]...")
    listed, *ignored = rest
    text = sys.stdin.read() if listed == "-" else Path(listed).read_text()
    expected = {line.split("  ", 1)[1]: line for line in text.splitlines()}
    found = entries(folder, ignored)
    wrong = [f"changed: {path}" for path in sorted(expected.keys() & found.keys()) if expected[path] != found[path]]
    wrong += [f"missing: {path}" for path in sorted(expected.keys() - found.keys())]
    wrong += [f"extra: {path}" for path in sorted(found.keys() - expected.keys())]
    print(f"{len(expected)} files listed, {len(wrong)} differ")
    print("".join(line + "\n" for line in wrong[:20]), end="")
    sys.exit(1 if wrong or not expected else 0)


main()
