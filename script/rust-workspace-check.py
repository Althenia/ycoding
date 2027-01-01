import json
import re
import subprocess
import sys
from pathlib import Path

from rust_test_layout import inspect_layout

root = Path(__file__).resolve().parents[1]
manifest = root / "Cargo.toml"
subprocess.run([sys.executable, "-B", str(root / "script/yecho-sdk.py")], check=True)
metadata = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", str(manifest)],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
)
packages = {package["id"]: package for package in metadata["packages"]}
by_name = {package["name"]: package for package in packages.values()}
workspace_ids = set(metadata["workspace_members"])
workspace_nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}

expected = {
    "ycoding-schema": set(),
    "ycoding-protocol": set(),
    "ycoding-crash": set(),
    "ycoding-store": {"ycoding-schema"},
    "ycoding-ai": {"ycoding-schema"},
    "ycoding-core": {"ycoding-ai", "ycoding-crash", "ycoding-jsonc", "ycoding-schema", "ycoding-store", "yecho-sdk"},
    "yecho-sdk": {"yecho-core"},
    "yecho-core": set(),
    "ycoding-runtime": {"ycoding-core", "ycoding-moq", "ycoding-protocol"},
}
expected_dev = {"ycoding-runtime": {"ycoding-client"}}
test_layout, errors = inspect_layout(root)
for name, allowed in expected.items():
    package = by_name.get(name)
    if package is None or package["id"] not in workspace_ids:
        errors.append(f"missing workspace crate {name}")
        continue
    dependencies = workspace_nodes[package["id"]]["deps"]
    if name == "yecho-sdk" and not {"meet", "discord"}.issubset(workspace_nodes[package["id"]]["features"]):
        errors.append("yecho-sdk requires both meet and discord")
    for kind, expected_edges in (
        (None, allowed),
        ("dev", expected_dev.get(name, set())),
        ("build", set()),
    ):
        actual = {
            packages[dependency["pkg"]]["name"]
            for dependency in dependencies
            if dependency["pkg"] in workspace_ids
            and any(edge["kind"] == kind for edge in dependency["dep_kinds"])
        }
        unexpected = actual - expected_edges
        missing = expected_edges - actual
        label = kind or "normal"
        if unexpected:
            errors.append(f"{name} has forbidden {label} workspace dependencies: {', '.join(sorted(unexpected))}")
        if missing:
            errors.append(f"{name} is missing required {label} workspace dependencies: {', '.join(sorted(missing))}")

forbidden_direct_deps = {
    "tokio",
    "tokio-util",
    "tokio-rustls",
    "tokio-openssl",
    "tokio-tungstenite",
    "reqwest",
    "rmcp",
    "qmux",
    "web-transport-moq",
    "web-transport-trait",
    "moq-noq",
}
apps_root = (root / "apps").resolve()
for package_id in sorted(workspace_ids):
    package = packages[package_id]
    manifest_dir = Path(package["manifest_path"]).resolve().parent
    if not manifest_dir.is_relative_to(apps_root):
        continue
    found_by_kind = {}
    for dependency in package.get("dependencies", []):
        dep_name = dependency["name"]
        if dep_name in forbidden_direct_deps:
            label = dependency.get("kind") or "normal"
            found_by_kind.setdefault(label, set()).add(dep_name)
    for label, names in sorted(found_by_kind.items()):
        errors.append(
            f"{package['name']} has forbidden direct {label} dependencies: {', '.join(sorted(names))}"
        )

browser_roots = ("apps/web/src", "extensions/chrome")
for name in ("ycoding-core", "ycoding-store"):
    package = by_name.get(name)
    if package is None:
        continue
    source = Path(package["manifest_path"]).parent
    for file in [*source.rglob("*.rs"), source / "Cargo.toml"]:
        text = file.read_text(encoding="utf-8")
        for browser_root in browser_roots:
            if browser_root in text:
                errors.append(f"{name} reaches browser-facing TypeScript path {browser_root} in {file.relative_to(root)}")

allowed_licenses = {
    "0BSD", "AGPL-3.0-only", "AGPL-3.0-or-later", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause",
    "BSL-1.0", "CC0-1.0", "CDLA-Permissive-2.0", "ISC", "MIT", "MIT-0", "MPL-2.0", "NCSA", "OpenSSL",
    "Unicode-3.0", "Unlicense", "Zlib",
}
license_ids = set()
license_failures = []

def license_expression_allowed(expression):
    expression = expression.replace("/", " OR ")
    tokens = re.findall(r"[A-Za-z0-9][A-Za-z0-9.+-]*|[()]", expression)
    position = 0

    def parse_or():
        nonlocal position
        values = [parse_and()]
        while position < len(tokens) and tokens[position] == "OR":
            position += 1
            values.append(parse_and())
        return any(values)

    def parse_and():
        nonlocal position
        values = [parse_atom()]
        while position < len(tokens) and tokens[position] == "AND":
            position += 1
            values.append(parse_atom())
        return all(values)

    def parse_atom():
        nonlocal position
        if position >= len(tokens):
            raise ValueError("incomplete SPDX expression")
        if tokens[position] == "(":
            position += 1
            value = parse_or()
            if position >= len(tokens) or tokens[position] != ")":
                raise ValueError("unmatched SPDX parenthesis")
            position += 1
            return value
        identifier = tokens[position]
        position += 1
        if position < len(tokens) and tokens[position] == "WITH":
            position += 1
            if position >= len(tokens) or tokens[position] in {"AND", "OR", ")"}:
                raise ValueError("missing SPDX exception")
            position += 1
        return identifier in allowed_licenses

    try:
        result = parse_or()
        if position != len(tokens):
            raise ValueError("unexpected SPDX expression token")
        return result
    except ValueError:
        return False

for package in sorted(packages.values(), key=lambda item: item["name"]):
    expression = package.get("license")
    if not expression:
        license_failures.append(f"{package['name']} {package['version']}: missing SPDX license")
        continue
    identifiers = re.findall(r"[A-Za-z0-9][A-Za-z0-9.+-]*", expression)
    license_ids.update(identifier for identifier in identifiers if identifier not in {"AND", "OR", "WITH"})
    if not license_expression_allowed(expression):
        license_failures.append(f"{package['name']} {package['version']}: {expression}")

print("Transitive Cargo license expressions:")
for package in sorted(packages.values(), key=lambda item: item["name"]):
    print(f"  {package['name']} {package['version']}: {package.get('license') or 'MISSING'}")
print("License identifiers: " + (", ".join(sorted(license_ids)) if license_ids else "none"))
duckdb_package = by_name.get("libduckdb-sys")
if duckdb_package is None:
    errors.append("missing locked libduckdb-sys package for the bundled DuckDB runtime")
else:
    duckdb_license = Path(duckdb_package["manifest_path"]).parent / "LICENSE"
    if not duckdb_license.is_file():
        errors.append(f"missing upstream DuckDB license file: {duckdb_license}")
    elif duckdb_license.read_text(encoding="utf-8").strip() not in (root / "NOTICE").read_text(encoding="utf-8"):
        errors.append("root NOTICE does not contain the locked libduckdb-sys LICENSE text")
print("Bundled native notices: root NOTICE must retain the locked libduckdb-sys LICENSE verbatim. DuckDB also bundles C++/third_party source not enumerated by Cargo metadata. rusqlite/libsqlite3-sys wrappers are MIT; bundled SQLite 3.53.2 C source is public domain.")
if license_failures:
    errors.extend(f"incompatible or unverified license: {failure}" for failure in license_failures)
if errors:
    print("Rust workspace boundary check failed:", file=sys.stderr)
    for error in errors:
        print(f"  {error}", file=sys.stderr)
    raise SystemExit(1)
print(f"Rust integration sources registered exactly once: {sum(len(sources) for sources in test_layout['packages'].values())}")
print("Rust workspace dependency direction and license closure passed.")
