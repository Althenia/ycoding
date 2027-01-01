import argparse
import hashlib
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory


TREE = "db766d2c49eb22ac342d93b358a7ea0d09987eb5300d52bf3a371a1629b075c0"
BASE = "a8650811cf0d12f296581c40473db5e2cac5b209c78c92bc7e0e12d7ea2bee4c"
ROOT = Path(__file__).resolve().parents[1] / "vendor" / "yecho-v2"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def inventory(root):
    if root.is_symlink() or not root.is_dir():
        raise ValueError("Missing or redirected YEcho SDK directory")
    paths = list(root.rglob("*"))
    if any(p.is_symlink() or not (p.is_file() or p.is_dir()) for p in paths):
        raise ValueError("Unexpected file type in YEcho SDK")
    return {p.relative_to(root).as_posix() for p in paths if p.is_file()}


def check_helper(root, target):
    files = inventory(root)
    manifest = (root / "SHA256SUMS.json").read_bytes()
    pins = json.loads((ROOT / "extensions/discord-voice/platforms.json").read_bytes())
    if sha(manifest) != pins[target]["manifest_sha256"]:
        raise ValueError("Discord helper manifest does not match the pinned platform")
    entries = json.loads(manifest)
    if files != set(entries) | {"SHA256SUMS.json"}:
        raise ValueError("Unexpected Discord helper inventory")
    for name, digest in entries.items():
        with (root / name).open("rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != digest:
                raise ValueError(f"Discord helper digest mismatch: {name}")
    if target != "win32-x64" and not os.access(root / "node", os.X_OK):
        raise ValueError("Discord helper runtime is not executable")
    print(f"Discord helper {target}: {len(entries)} files; manifest {sha(manifest)}")


def checked(root, importing=False):
    files = inventory(root)
    manifest = (root / "SHA256SUMS").read_bytes()
    if sha(manifest) != TREE:
        raise ValueError("Wrong YEcho SDK source tree")
    pins = dict(reversed(line.split("  ", 1)) for line in manifest.decode().splitlines())
    provenance = (root / "PROVENANCE.json").read_bytes()
    expected_provenance = {
        "contract_major": 2,
        "sdk_version": "2.0.0",
        "yecho_base_sha": BASE,
        "source_revision": None,
        "source_tree_sha256": TREE,
    }
    if provenance != (json.dumps(expected_provenance, indent=2, sort_keys=True) + "\n").encode():
        raise ValueError("Wrong YEcho SDK provenance")
    payload = {"SHA256SUMS": manifest, "PROVENANCE.json": provenance}
    for name, digest in pins.items():
        keep = name.startswith("apps/") or name in {
            "LICENSE", "NOTICE", "extensions/discord-voice/platforms.json"
        }
        if keep or importing:
            data = (root / name).read_bytes()
            if sha(data) != digest:
                raise ValueError(f"YEcho SDK digest mismatch: {name}")
            if keep:
                payload[name] = data
    expected = set(payload) | (set(pins) if importing else set())
    if expected != files:
        raise ValueError("Unexpected YEcho SDK inventory")
    return payload


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Check or import the pinned YEcho Rust sources")
    parser.add_argument("--verified-export", type=Path)
    parser.add_argument("--check-helper", type=Path)
    parser.add_argument("--target", choices=["darwin-arm64", "linux-x64", "win32-x64"])
    args = parser.parse_args()
    if bool(args.check_helper) != bool(args.target):
        parser.error("--check-helper and --target must be specified together")
    source = args.verified_export
    if source:
        payload = checked(source, importing=True)
        if ROOT.exists() or ROOT.is_symlink() or ROOT.parent.is_symlink():
            raise FileExistsError("Refusing to replace the vendor directory")
        with TemporaryDirectory(dir=ROOT.parent) as tmp:
            stage = Path(tmp) / ROOT.name
            for name, data in payload.items():
                file = stage / name
                file.parent.mkdir(parents=True, exist_ok=True)
                with file.open("xb") as output:
                    output.write(data)
            checked(stage)
            stage.rename(ROOT)
    print(f"YEcho SDK 2.0.0: {len(checked(ROOT))} verified files; tree {TREE}")
    if args.check_helper:
        check_helper(args.check_helper, args.target)
