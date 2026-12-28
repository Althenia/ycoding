import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"

const harness = `
import hashlib, io, json, os, shutil, sys, tarfile
from pathlib import Path
sys.path.insert(0, sys.argv[1])
fault, mode = sys.argv[2], sys.argv[3]
root = Path(os.environ["FAKE_ROOT"])
sys.argv = ["journey.py", mode]
import journey

sha = lambda data: hashlib.sha256(data).hexdigest()
journey.PROC = root / "proc"
journey.RELEASES = root / "releases"
release = os.environ["BUILD_VERSION"]
stable = "0.4.2" if release == "0.4.3-alpha.3" else release
tag = "v" + release
fixture = "0.5.1" if release == "0.5.0" else "0.4.8"
initial = [{"tag_name": "v" + stable, "draft": False, "prerelease": False}]
journey.RELEASES.write_text("[]")
state = {"pid": 0, "next": 100, "version": release}

def contents(name, version):
    return f"{name} {version}"

def binaries(version):
    journey.BIN.mkdir(parents=True, exist_ok=True)
    for name in ["ycoding", "ycoding-runtime", "ycoding-chrome-host"]:
        (journey.BIN / f"{name}.new").write_text(contents(name, version) + (" altered" if fault == "wrong digest" else ""))
        (journey.BIN / f"{name}.new").chmod(0o755)
        os.replace(journey.BIN / f"{name}.new", journey.BIN / name)
    state["version"] = version

def archive(target, version):
    target.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(target, "w:gz") as packed:
        data = contents("ycoding-runtime", version).encode()
        member = tarfile.TarInfo("ycoding-runtime")
        member.size = len(data)
        packed.addfile(member, io.BytesIO(data))

def stop():
    if state["pid"]:
        shutil.rmtree(journey.PROC / str(state["pid"]))
    state["pid"] = 0

translated = fault.startswith("translated") or fault == "translator unmapped"

def stat(started):
    fields = ["S"] + ["0"] * 18 + [str(started)] + ["0"] * 10
    (journey.PROC / str(state["pid"]) / "stat").write_text(f"{state['pid']} (ycoding runtime) {' '.join(fields)}\\n")

def start():
    state["next"] += 1
    state["pid"] = state["next"]
    folder = journey.PROC / str(state["pid"])
    folder.mkdir(parents=True)
    stat(1000 + state["next"])
    runtime = journey.BIN / "ycoding-runtime"
    if translated:
        (root / "rosetta").write_text("translator")
        (folder / "exe").symlink_to(root / "rosetta")
    else:
        (folder / "exe").write_text("ycoding-runtime 0.0.1" if fault == "old bytes" else runtime.read_text())
    inode = runtime.stat().st_ino
    row = lambda inode, path: f"00400000-00500000 r-xp 00000000 00:2f {inode} {path}\\n"
    rows = {
        "translator unmapped": [row(7, root / "rosetta")],
        "two candidates": [row(inode, runtime), row(inode + 1, "/elsewhere/ycoding-runtime")],
        "translated two candidates": [row(inode, runtime), row(inode + 1, "/elsewhere/ycoding-runtime")],
        "deleted": [row(inode, f"{runtime} (deleted)")],
        "replaced": [row(inode + 1, runtime)],
    }.get(fault, [row(inode, runtime)])
    (folder / "maps").write_text("".join(rows))

def install(script=None, expect=0, **extra):
    listed = json.loads(journey.RELEASES.read_text())
    assert listed == ([] if mode == "public" else initial), "unexpected initial default"
    if extra.get("YCODING_VERSION") == "0.4.6":
        return "Linux x64 releases start at 0.4.3-alpha.2"
    if release == "0.4.3-alpha.3":
        assert extra["YCODING_VERSION"] == release, "alpha not pinned"
    if release == "0.5.0":
        expected = {"YCODING_VERSION": "0.5.0", "YCODING_EXPECTED_CLI_SHA256": os.environ["BUILT_SHA256"]} if mode == "public" else {}
        assert extra == expected, "the stable install used the wrong selection"
    binaries(release)
    journey.HOST_MANIFEST.parent.mkdir(parents=True, exist_ok=True)
    journey.HOST_MANIFEST.write_text(json.dumps({"path": str(journey.BIN / "ycoding-chrome-host")}))
    (journey.HOME / ".ycoding/extension").mkdir(parents=True, exist_ok=True)
    (journey.HOME / ".ycoding/extension/manifest.json").write_text("{}")
    return ""

def run(*args, **options):
    words = [str(a) for a in args]
    if words[0] == "curl":
        target = Path(words[words.index("-o") + 1])
        expected = f"https://raw.githubusercontent.com/Althenia/ycoding/{tag}/script/install.sh" if target.name == "install.sh" else f"https://github.com/Althenia/ycoding/releases/download/{tag}/{target.name}"
        assert words[-1] == expected, "wrong release URL"
        if target.name == "install.sh":
            target.write_bytes(b"installer")
        elif "checksums" in target.name:
            target.write_bytes(f"{os.environ['BUILT_SHA256']}  ycoding-{release}-linux-x64.tar.gz\\n".encode())
        else:
            target.write_bytes(built.read_bytes())
        return ""
    if words[0] in ("pgrep", "git"):
        return ""
    if words[0].startswith(str(journey.PROC)):
        return Path(words[0]).read_text()
    if words[1:] == ["--version"] and release in ("0.4.3-alpha.3", "0.5.0"):
        assert Path(words[0]).parent == journey.BIN, "version came from PATH instead of the installation"
        assert "YCODING_VERSION" not in options.get("env", journey.ENV), "version override present"
    if words[0].endswith("ycoding-runtime") and words[1:] == ["--version"]:
        if fault == "process replaced midway" and state["pid"]:
            state["asked"] = state.get("asked", 0) + 1
            stat(5000 + state["asked"])
        if fault == "wrong version" and state["pid"]:
            return "ycoding-runtime 0.4.8"
        if fault == "wrong return" and state.get("returning"):
            return "ycoding-runtime 0.4.3-alpha.30"
        return f"ycoding-runtime {state['version']}"
    if words[1:] == ["--version"]:
        return f"ycoding-tui {state['version']}"
    if words[1] == "service":
        if words[2] == "status":
            if not state["pid"]:
                return "Managed runtime already stopped"
            return f"Managed runtime already running at http://127.0.0.1:1 (PID {state['pid']})"
        if words[2] in ("stop", "restart"):
            if not (fault == "restart keeps the process" and words[2] == "restart"):
                stop()
        if words[2] in ("start", "restart") and not state["pid"] and fault != "started by the call":
            start()
        return ""
    if words[1] == "update":
        listed = json.loads(journey.RELEASES.read_text())
        if mode == "public" or state["version"] != release:
            assert words[2:] == ["--version", release], "release must be selected explicitly"
            if mode == "public":
                assert not listed, "public checks must not use the mirror"
        elif release == "0.4.3-alpha.3":
            assert listed == initial, "the private fixture became the default"
            assert words[2:] == ["--version", "0.4.8"], "private update must be explicit"
        else:
            assert not words[2:], "the stable update must use default selection"
            assert listed == [{"tag_name": "v" + fixture, "draft": False, "prerelease": False}]
        version = words[3] if "--version" in words else listed[0]["tag_name"].removeprefix("v")
        changed = version != state["version"]
        state["returning"] = changed and version == release
        if changed:
            binaries(version)
        if changed and fault != "update keeps the process" or not changed and fault == "no-op restarts":
            stop()
            start()
        return ""
    raise AssertionError(words)

def turn(prompt):
    if not state["pid"]:
        start()
    if "CALLS=" in prompt:
        target = journey.WORK / "undo-target.txt"
        target.write_text("to be undone\\n")
    return "ses_one", [{"type": "user", "text": "CALLS=", "id": "msg"}]

def api(operation, session=None, body=None, request=None):
    if operation == "session.revert.stage":
        (journey.WORK / "undo-target.txt").unlink()
    if operation == "session.list":
        return ["ses_one"]
    return [{"type": "user", "text": "CALLS=", "id": "msg"}]

journey.run, journey.turn, journey.api, journey.install, journey.sandbox = run, turn, api, install, lambda: None
journey.PACKAGES, journey.MIRROR = root / "packages", root / "mirror"
built = root / f"mirror/{tag}/ycoding-{release}-linux-x64.tar.gz"
archive(built, release)
archive(root / f"mirror/v{fixture}/ycoding-{fixture}-linux-x64.tar.gz", fixture)
os.environ["BUILT_SHA256"] = sha(built.read_bytes())
os.environ["INSTALLER_SHA256"] = sha(b"installer")
journey.main()
`

async function journey(mode: "public" | "full", fault = "none", version = "0.4.7", next = version === "0.5.0" ? "0.5.1" : "0.4.8") {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-journey-"))
  await fs.mkdir(path.join(root, "home"))
  const result = Bun.spawnSync(["python3", "-B", "-c", harness, import.meta.dir, fault, mode], { env: { PATH: process.env.PATH, HOME: path.join(root, "home"), FAKE_ROOT: root, BUILD_VERSION: version, NEXT_VERSION: next, YCODING_VERSION: "0.4.8" }, stdout: "pipe", stderr: "pipe", timeout: 30_000 })
  await fs.rm(root, { recursive: true, force: true })
  return { code: result.exitCode, said: result.stdout.toString() + result.stderr.toString() }
}

test.each(["public", "full"] as const)("a healthy %s journey passes on a running service whose process runs the installed runtime", async (mode) => {
  const result = await journey(mode)
  expect(result.code, result.said.slice(-2000)).toBe(0)
})

test.each(["public", "full"] as const)("stable 0.5.0 uses v0.5.0 for the %s journey and verifies the installed pair", async (mode) => {
  const result = await journey(mode, "none", "0.5.0")
  expect(result.code, result.said.slice(-2000)).toBe(0)
  const installed = `PASS ${mode}: installed ycoding-tui 0.5.0 and ycoding-runtime 0.5.0`
  expect(result.said.split("\n").filter((line) => line === installed)).toHaveLength(mode === "public" ? 1 : 2)
  if (mode === "public") {
    expect(result.said).toContain("PASS public: the installer at the release tag is the frozen one")
    expect(result.said).toContain("UNPROVEN public: this update proves only the no-change path")
    return
  }
  expect(result.said).toContain("PASS full: installed ycoding-tui 0.5.1 and ycoding-runtime 0.5.1")
  expect(result.said).toContain("PASS full: going back from the local fixture 0.5.1 keeps the Session")
})

test("stable 0.5.0 rejects a retired update fixture before it can install anything", async () => {
  const result = await journey("full", "none", "0.5.0", "0.4.8")
  expect(result.code).not.toBe(0)
  expect(result.said).toContain("Expected local update fixture 0.5.1")
  expect(result.said).not.toContain("PASS")
})

test("a stale alpha runtime cannot prove the return to stable 0.5.0", async () => {
  const result = await journey("full", "wrong return", "0.5.0")
  expect(result.code).not.toBe(0)
  expect(result.said).toContain("ycoding-runtime does not match 0.5.0")
  expect(result.said).not.toContain("PASS full: going back")
})

test.each(["public", "full"] as const)("the Mac-only alpha.4 is not a %s Linux installation target", async (mode) => {
  const result = await journey(mode, "none", "0.4.3-alpha.4")
  expect(result.code).not.toBe(0)
  expect(result.said).toContain("Expected a numeric release or one of: 0.4.3-alpha.2, 0.4.3-alpha.3")
  expect(result.said).not.toContain("PASS")
})

test.each(["public", "full"] as const)("the 0.4.3-alpha.3 %s journey checks the actual installed pair without a version override", async (mode) => {
  const result = await journey(mode, "none", "0.4.3-alpha.3")
  expect(result.code, result.said.slice(-2000)).toBe(0)
  expect(result.said).toContain(`PASS ${mode}: installed ycoding-tui 0.4.3-alpha.3 and ycoding-runtime 0.4.3-alpha.3`)
  if (mode === "public") {
    expect(result.said).not.toContain("no earlier Linux version exists")
    expect(result.said).toContain("UNPROVEN public: this update proves only the no-change path")
    return
  }
  expect(result.said).toContain("PASS full: installed ycoding-tui 0.4.8 and ycoding-runtime 0.4.8")
  expect(result.said).toContain("PASS full: going back from the local fixture 0.4.8 keeps the Session")
})

test("going back to 0.4.3-alpha.3 refuses a neighboring installed runtime and gives no recovery credit", async () => {
  const result = await journey("full", "wrong return", "0.4.3-alpha.3")
  expect(result.code).not.toBe(0)
  expect(result.said).toContain("ycoding-runtime does not match 0.4.3-alpha.3")
  expect(result.said).not.toContain("PASS full: going back")
})

test.each(["public", "full"] as const)("a healthy translated %s journey proves the mapped runtime and never runs the translator", async (mode) => {
  const result = await journey(mode, "translated")
  expect(result.code, result.said.slice(-2000)).toBe(0)
  expect(result.said).not.toContain("/exe --version")
})

test.each([
  ["public", "translator unmapped", "maps no ycoding-runtime"],
  ["public", "two candidates", "maps 2 ycoding-runtime files"],
  ["public", "translated two candidates", "maps 2 ycoding-runtime files"],
  ["public", "deleted", "deleted or replaced"],
  ["public", "replaced", "deleted or replaced"],
  ["full", "wrong digest", "is not the released runtime"],
  ["public", "wrong version", "is not the released runtime"],
  ["public", "process replaced midway", "changed while it was checked"],
  ["public", "started by the call", "is not running"],
  ["public", "old bytes", "is not the installed runtime"],
  ["public", "no-op restarts", "PID changed"],
  ["full", "update keeps the process", "is not the installed runtime"],
  ["full", "restart keeps the process", "PID did not change"],
] as const)("a %s journey where %s fails", async (mode, fault, message) => {
  const result = await journey(mode, fault)
  expect(result.code).not.toBe(0)
  expect(result.said).toContain(message)
})

const browserInstall = `
import subprocess, sys
from pathlib import Path
from unittest.mock import patch
sys.path.insert(0, sys.argv[1])
version, mismatch = sys.argv[2:]
sys.argv = ["journey.py", "browser"]
import journey

def command(args, **options):
    if args == ["sh"]:
        assert options["input"] == "mounted installer"
        print("installer selection:", options["env"].get("YCODING_VERSION", "stable"))
        return subprocess.CompletedProcess(args, 0, "", "")
    if args[1:] == ["--version"]:
        program = Path(args[0])
        assert program.parent == journey.BIN, args
        assert "YCODING_VERSION" not in options["env"]
        actual = "0.4.8" if program.name == mismatch else version
        name = "ycoding-tui" if program.name == "ycoding" else "ycoding-runtime"
        return subprocess.CompletedProcess(args, 0, f"{name} {actual}", "")
    assert args == ["ycoding", "service", "start"], args
    print("service requested")
    sys.exit(0)

with patch.object(journey, "forward"), patch.object(Path, "read_text", return_value="mounted installer"), patch.object(subprocess, "run", command):
    try:
        journey.browser()
    except AssertionError as error:
        print(error)
        sys.exit(1)
`

test.each([
  ["0.4.3-alpha.2", "0.4.3-alpha.2", "none"],
  ["0.4.3-alpha.3", "0.4.3-alpha.3", "none"],
  ["0.5.0", "stable", "none"],
  ["0.5.0", "stable", "ycoding"],
  ["0.5.0", "stable", "ycoding-runtime"],
  ["0.4.7", "stable", "none"],
  ["0.4.3-alpha.3", "0.4.3-alpha.3", "ycoding"],
  ["0.4.3-alpha.3", "0.4.3-alpha.3", "ycoding-runtime"],
] as const)("the browser journey for %s uses %s selection before starting the service (mismatch: %s)", (version, selection, mismatch) => {
  const result = Bun.spawnSync(["python3", "-B", "-c", browserInstall, import.meta.dir, version, mismatch], {
    env: { PATH: process.env.PATH, BUILD_VERSION: version, RELAY_PORT: "3000", YCODING_VERSION: "0.4.8" },
    stdout: "pipe", stderr: "pipe", timeout: 30_000,
  })
  const output = result.stdout.toString()
  expect(output).toContain(`installer selection: ${selection}\n`)
  expect(output.includes("service requested")).toBe(mismatch === "none")
  if (mismatch !== "none") expect(output).toContain(`${mismatch} does not match ${version}`)
  expect(result.exitCode, result.stderr.toString()).toBe(mismatch === "none" ? 0 : 1)
})

const secret = "planted-secret-7f3a"

test.each([
  ["a command", `journey.run("sh", str(root / "ycoding"), expect=None, cwd=root)`],
  ["a failed api call", `journey.WORK = root; journey.ENV = {**journey.ENV, "PATH": str(root)}; journey.api("session.list")`],
  ["an unexpected error", `journey.main = lambda: int("planted-secret-7f3a"); journey.entry()`],
] as const)("%s reports its status and facts and not what was printed", async (_, call) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-journey-"))
  await Bun.write(path.join(root, "ycoding"), `#!/bin/sh\necho ${secret} >&2\nexit 7\n`)
  await fs.chmod(path.join(root, "ycoding"), 0o755)
  const code = `import os, sys\nfrom pathlib import Path\nsys.path.insert(0, sys.argv[1])\nroot = Path(sys.argv[2])\nsys.argv = ["journey.py", "full"]\nimport journey\n${call}`
  const result = Bun.spawnSync(["python3", "-B", "-c", code, import.meta.dir, root], { env: { ...process.env, HOME: root, BUILD_VERSION: "0.4.7" }, stdout: "pipe", stderr: "pipe", timeout: 30_000 })
  await fs.rm(root, { recursive: true, force: true })
  const said = result.stdout.toString() + result.stderr.toString()
  expect(said).not.toContain(secret)
  expect(said).toMatch(/exit \d|ValueError/)
})

test.each([["0.4.7", "v0.4.7"], ["0.5.0", "v0.5.0"]] as const)("the %s refusal journey downloads the installer at %s and reports only its status", async (version, tag) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-refusal-"))
  const stubs = {
    "apt-get": `echo ${secret}; echo ${secret} >&2`,
    cat: `[ "$1" = /etc/os-release ] && { printf 'ID=debian\\nVERSION_ID="12"\\n'; exit; }; exec /bin/cat "$@"`,
    getconf: `echo "glibc 2.36"`,
    sha256sum: `echo "${"a".repeat(64)}  $1"`,
    curl: `while [ "$1" != -o ]; do shift; done; [ "$3" = "https://raw.githubusercontent.com/Althenia/ycoding/${tag}/script/install.sh" ] || exit 93; printf 'echo ${secret}; echo "needs glibc 2.38 or newer; this system has glibc 2.36."; exit 1\\n' >"$2"; echo ${secret} >&2`,
  }
  for (const [name, body] of Object.entries(stubs)) {
    await Bun.write(path.join(root, name), `#!/bin/sh\n${body}\n`)
    await fs.chmod(path.join(root, name), 0o755)
  }
  const result = Bun.spawnSync(["bash", path.join(import.meta.dir, "journey.sh"), "refusal"], { env: { PATH: `${root}:${process.env.PATH}`, BUILD_VERSION: version, INSTALLER_SHA256: "a".repeat(64), TMPDIR: root }, stdout: "pipe", stderr: "pipe", timeout: 30_000 })
  await fs.rm(root, { recursive: true, force: true })
  const said = result.stdout.toString() + result.stderr.toString()
  expect(said).not.toContain(secret)
  expect(result.exitCode, said).toBe(0)
  expect(said).toContain("installer exit 1")
  expect(said).toContain("PASS public: a system with glibc 2.36 is refused")
})
