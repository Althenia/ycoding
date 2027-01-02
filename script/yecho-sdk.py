import argparse
import hashlib
import io
import json
import os
import re
import stat
import struct
import tarfile
import zlib
from pathlib import Path, PurePosixPath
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


def check_helper_binary_arch(path, target):
    with path.open("rb") as f:
        header = f.read(64)
        if target == "darwin-arm64":
            if len(header) < 8:
                raise ValueError(f"Discord helper binary too short: {path.name}")
            magic, cputype = struct.unpack_from("<II", header, 0)
            if magic != 0xFEEDFACF or cputype != 0x0100000C:
                raise ValueError(f"Discord helper binary is not arm64 Mach-O: {path.name}")
        elif target == "linux-x64":
            if len(header) < 20 or header[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<H", header, 18)[0] != 0x3E:
                raise ValueError(f"Discord helper binary is not x86-64 ELF: {path.name}")
        elif target == "win32-x64":
            if len(header) < 64 or header[:2] != b"MZ":
                raise ValueError(f"Discord helper binary is not x86-64 PE: {path.name}")
            pe_offset = struct.unpack_from("<I", header, 60)[0]
            f.seek(pe_offset)
            pe = f.read(6)
            if len(pe) < 6 or pe[:4] != b"PE\x00\x00" or struct.unpack_from("<H", pe, 4)[0] != 0x8664:
                raise ValueError(f"Discord helper binary is not x86-64 PE: {path.name}")


def check_helper(root, target):
    root_info = root.lstat()
    if root_info.st_uid not in (0, os.getuid()) or (root_info.st_mode & 0o022) != 0:
        raise ValueError(f"Untrusted Discord helper directory: {root}")
    files = inventory(root)
    if "SHA256SUMS.json" not in files:
        raise ValueError(f"Discord helper manifest missing: {root / 'SHA256SUMS.json'}")
    manifest_path = root / "SHA256SUMS.json"
    manifest_info = manifest_path.lstat()
    if (not stat.S_ISREG(manifest_info.st_mode) or manifest_info.st_uid not in (0, os.getuid())
            or manifest_info.st_nlink != 1 or (manifest_info.st_mode & 0o022) != 0):
        raise ValueError("Untrusted Discord helper manifest")
    if manifest_info.st_size > 1_048_576:
        raise ValueError("Discord helper manifest exceeds size limit")
    manifest = manifest_path.read_bytes()
    pins = json.loads((ROOT / "extensions/discord-voice/platforms.json").read_bytes(), object_pairs_hook=unique_fields)
    if target not in pins:
        raise ValueError(f"Unsupported Discord helper target: {target}")
    pin = pins[target]
    if (not isinstance(pin.get("manifest_sha256"), str) or not re.fullmatch("[0-9a-f]{64}", pin["manifest_sha256"])
            or not isinstance(pin.get("sha256"), str) or not re.fullmatch("[0-9a-f]{64}", pin["sha256"])
            or not isinstance(pin.get("archive"), str) or not pin["archive"]
            or not isinstance(pin.get("native"), str) or not pin["native"]):
        raise ValueError(f"Invalid Discord helper platform pin: {target}")
    manifest_digest = sha(manifest)
    if manifest_digest != pin["manifest_sha256"]:
        raise ValueError("Discord helper manifest does not match the pinned platform")
    entries = json.loads(manifest, object_pairs_hook=unique_fields)
    if not isinstance(entries, dict) or not entries:
        raise ValueError("Invalid Discord helper manifest")
    seen = set()
    for name, digest in entries.items():
        if not isinstance(name, str) or not name or re.search(r"[\\\x00-\x1f\x7f*?\[\]]", name) or name == "SHA256SUMS.json":
            raise ValueError(f"Unsafe Discord helper manifest path: {name!r}")
        rel = PurePosixPath(name)
        key = name.casefold()
        if rel.is_absolute() or ".." in rel.parts or not rel.parts or str(rel) != name or key in seen:
            raise ValueError(f"Unsafe or duplicate Discord helper manifest path: {name!r}")
        if not isinstance(digest, str) or not re.fullmatch("[0-9a-f]{64}", digest):
            raise ValueError(f"Invalid Discord helper manifest digest: {name}")
        seen.add(key)
    node_name = "node.exe" if target == "win32-x64" else "node"
    required = {node_name, "src/cli.ts", "package.json"}
    if not required.issubset(entries):
        missing = ", ".join(sorted(required - set(entries)))
        raise ValueError(f"Discord helper missing required entries: {missing}")
    if files != set(entries) | {"SHA256SUMS.json"}:
        raise ValueError("Unexpected Discord helper inventory")
    native_binaries = 0
    for name, digest in entries.items():
        file_path = root / name
        info = file_path.lstat()
        if (not stat.S_ISREG(info.st_mode) or info.st_uid not in (0, os.getuid())
                or (info.st_mode & 0o022) != 0):
            raise ValueError(f"Unsafe Discord helper file type or permissions: {name}")
        if target != "win32-x64" and name == node_name and (info.st_mode & 0o7122) != 0o100:
            raise ValueError("Discord helper runtime is not executable with a safe mode")
        with file_path.open("rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != digest:
                raise ValueError(f"Discord helper digest mismatch: {name}")
        is_native = (name == node_name or name.endswith((".node", ".dylib", ".dll", ".so"))
                     or ".so." in PurePosixPath(name).name)
        if is_native:
            check_helper_binary_arch(file_path, target)
            native_binaries += 1
    if (root / "src/cli.ts").stat().st_size == 0:
        raise ValueError("Discord helper entry script is empty")
    pkg = json.loads((root / "package.json").read_bytes(), object_pairs_hook=unique_fields)
    if not isinstance(pkg, dict):
        raise ValueError("Invalid Discord helper package.json")
    pkg_version = pkg.get("version")
    pkg_license = pkg.get("license")
    engines = pkg.get("engines")
    node_engine = engines.get("node") if isinstance(engines, dict) else None
    if (pkg.get("name") != "@yecho/discord-voice"
            or not isinstance(pkg_version, str) or not pkg_version
            or pkg_license != "AGPL-3.0-only"
            or not isinstance(node_engine, str) or not node_engine
            or not pin["archive"].startswith(f"node-v{node_engine}-")):
        raise ValueError("Discord helper package.json does not match pinned YEcho metadata")
    print(f"Discord helper {target}: {len(entries)} files; manifest {manifest_digest}")
    print(
        f"Discord helper provenance: sdk=2.0.0 tree={TREE} archive={pin['archive']} "
        f"native={pin['native']} package_version={pkg_version} license={pkg_license} "
        f"native_binaries={native_binaries} arch=verified"
    )


def check_relative(executable, target):
    if not os.path.lexists(executable):
        raise FileNotFoundError(f"Missing executable for Discord helper relative lookup: {executable}")
    exe = executable.resolve(strict=True)
    sibling = exe.with_name("discord-voice")
    helper_dir = sibling
    if (target == "darwin-arm64" and not os.path.lexists(sibling)
            and exe.parent.name == "MacOS" and exe.parent.parent.name == "Contents"
            and exe.parent.parent.parent.suffix == ".app"):
        helper_dir = exe.parent.parent / "Resources" / "discord-voice"
    if not os.path.lexists(helper_dir):
        raise FileNotFoundError(
            f"Discord voice route unavailable (discord_helper): missing helper at {helper_dir} "
            f"relative to {exe}. Google Meet tab and Attendee routes are unaffected."
        )
    check_helper(helper_dir, target)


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


def trusted_bytes(path, maximum):
    if not path.is_absolute() or path.resolve(strict=True) != path:
        raise ValueError("Expected absolute, unredirected YEcho input")
    for parent in path.parents:
        info = parent.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid not in (0, os.getuid()) or info.st_mode & 0o022:
            raise ValueError("Untrusted YEcho directory")
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as source:
        info = os.fstat(source.fileno())
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or info.st_nlink != 1 or info.st_mode & 0o022 or info.st_size > maximum):
            raise ValueError("Untrusted YEcho input")
        data = source.read(maximum + 1)
        if len(data) != info.st_size:
            raise ValueError("YEcho input changed during read")
        return data


def unique_fields(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("Duplicate YEcho receipt field")
    return result


def check_exchange():
    root_env = os.environ.get("YECHO_HANDOFF_DIR")
    if root_env is not None and not root_env:
        raise ValueError("YECHO_HANDOFF_DIR must not be empty")
    root = Path(root_env) if root_env is not None else Path.home() / ".local/share/yecho-handoff/v2"
    producer = root / "producer"
    current = json.loads(trusted_bytes(producer / "current.json", 65536), object_pairs_hook=unique_fields)
    if not isinstance(current, dict):
        raise ValueError("Invalid YEcho current pointer")
    digest = current.get("sha256")
    if not isinstance(digest, str) or not re.fullmatch("[0-9a-f]{64}", digest):
        raise ValueError("Invalid YEcho archive digest")
    receipt_path = Path.home() / ".local/state/yecho/v2/producer-receipts" / f"{digest}.json"
    receipt = json.loads(trusted_bytes(receipt_path, 1 << 20), object_pairs_hook=unique_fields)
    if not isinstance(receipt, dict):
        raise ValueError("Invalid YEcho producer receipt")
    expected_provenance = json.loads((ROOT / "PROVENANCE.json").read_bytes(), object_pairs_hook=unique_fields)
    if not isinstance(expected_provenance, dict):
        raise ValueError("Invalid YEcho SDK provenance")
    expected = expected_provenance | {"sha256": digest}
    if set(current) != set(expected) | {"archive"}:
        raise ValueError("Unexpected YEcho pointer fields")
    for record in (current, receipt):
        if any(
            key not in record or type(record[key]) is not type(value) or record[key] != value
            for key, value in expected.items()
        ):
            raise ValueError("Inconsistent YEcho provenance")
    features = receipt.get("features")
    if (receipt.get("verified") is not True or receipt.get("verification_status") != "passed"
            or type(receipt.get("producer_exit")) is not int or receipt.get("producer_exit") != 0
            or receipt.get("working_tree") != "modified"
            or not isinstance(features, list) or not all(isinstance(item, str) for item in features)
            or len(features) != 2 or set(features) != {"meet", "discord"}):
        raise ValueError("Producer verification incomplete")
    name = f"{expected['sdk_version']}/{digest}/yecho-sdk.tar.gz"
    if current.get("archive") != name:
        raise ValueError("Unexpected YEcho archive location")
    compressed = trusted_bytes(producer / name, 32 << 20)
    if sha(compressed) != digest:
        raise ValueError("Wrong YEcho archive digest")
    decompressor = zlib.decompressobj(16 + zlib.MAX_WBITS)
    data = decompressor.decompress(compressed, (64 << 20) + 1)
    if not decompressor.eof or decompressor.unconsumed_tail or len(data) > 64 << 20:
        raise ValueError("YEcho archive expansion exceeds limit or is truncated")
    if decompressor.unused_data:
        raise ValueError("Trailing data after YEcho gzip archive")
    data += decompressor.flush()
    if len(data) > 64 << 20:
        raise ValueError("YEcho archive expansion exceeds limit")
    with TemporaryDirectory() as tmp, tarfile.open(fileobj=io.BytesIO(data), mode="r:") as archive:
        seen = set()
        size = 0
        for member in archive:
            if (member.size < 0 or not member.isfile() or member.issparse()
                    or re.search(r"[\x00-\x1f\x7f\\]", member.name)):
                raise ValueError("Unsafe or duplicate YEcho archive member")
            path = PurePosixPath(member.name)
            key = member.name.casefold()
            size += member.size
            if (len(seen) >= 500 or key in seen or size > 64 << 20
                    or path.is_absolute() or ".." in path.parts
                    or not path.parts or str(path) != member.name):
                raise ValueError("Unsafe or duplicate YEcho archive member")
            seen.add(key)
            output = Path(tmp) / path
            output.parent.mkdir(parents=True, exist_ok=True)
            source = archive.extractfile(member)
            if source is None:
                raise ValueError("Unreadable YEcho archive member")
            with source, output.open("xb") as file:
                extracted = source.read(member.size + 1)
                if len(extracted) != member.size:
                    raise ValueError("YEcho archive member size mismatch")
                file.write(extracted)
        checked(Path(tmp), importing=True)
        print(f"YEcho exchange: {len(seen)} files, {size} payload bytes, sha256 {digest}, modified inputs")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Check or import the pinned YEcho Rust sources")
    parser.add_argument("--verified-export", type=Path)
    parser.add_argument("--check-exchange", action="store_true")
    parser.add_argument("--check-helper", type=Path)
    parser.add_argument("--check-relative", type=Path)
    parser.add_argument("--target", choices=["darwin-arm64", "linux-x64", "win32-x64"])
    args = parser.parse_args()
    if bool(args.check_helper or args.check_relative) != bool(args.target):
        parser.error("--target must be specified with --check-helper or --check-relative")
    if args.check_helper and args.check_relative:
        parser.error("Use --check-helper or --check-relative separately")
    source = args.verified_export
    if source and (args.check_exchange or args.check_helper or args.check_relative):
        parser.error("Check the exchange or helper independently of importing")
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
    if args.check_relative:
        check_relative(args.check_relative, args.target)
    if args.check_exchange:
        check_exchange()
