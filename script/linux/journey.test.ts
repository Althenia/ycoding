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
state = {"pid": 0, "next": 100, "version": "0.4.7"}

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
    if extra.get("YCODING_VERSION") == "0.4.6":
        return "Linux x64 releases start at 0.4.3-alpha.2"
    binaries("0.4.7")
    journey.HOST_MANIFEST.parent.mkdir(parents=True, exist_ok=True)
    journey.HOST_MANIFEST.write_text(json.dumps({"path": str(journey.BIN / "ycoding-chrome-host")}))
    (journey.HOME / ".ycoding/extension").mkdir(parents=True, exist_ok=True)
    (journey.HOME / ".ycoding/extension/manifest.json").write_text("{}")
    return ""

def run(*args, **options):
    words = [str(a) for a in args]
    if words[0] == "curl":
        target = Path(words[words.index("-o") + 1])
        archive = b"archive"
        if target.name == "install.sh":
            target.write_bytes(b"installer")
        elif "checksums" in target.name:
            target.write_bytes(f"{os.environ['BUILT_SHA256']}  ycoding-0.4.7-linux-x64.tar.gz\\n".encode())
        else:
            target.write_bytes(built.read_bytes())
        return ""
    if words[0] in ("pgrep", "git"):
        return ""
    if words[0].startswith(str(journey.PROC)):
        return Path(words[0]).read_text()
    if words[0].endswith("ycoding-runtime") and words[1:] == ["--version"]:
        if fault == "process replaced midway" and state["pid"]:
            state["asked"] = state.get("asked", 0) + 1
            stat(5000 + state["asked"])
        return f"ycoding-runtime {'0.4.8' if fault == 'wrong version' and words[0] != 'ycoding-runtime' else state['version']}"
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
        version = words[3] if "--version" in words else "0.4.8"
        changed = version != state["version"]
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
built = root / "mirror/v0.4.7/ycoding-0.4.7-linux-x64.tar.gz"
archive(built, "0.4.7")
archive(root / "mirror/v0.4.8/ycoding-0.4.8-linux-x64.tar.gz", "0.4.8")
os.environ["BUILT_SHA256"] = sha(built.read_bytes())
os.environ["INSTALLER_SHA256"] = sha(b"installer")
journey.main()
`

async function journey(mode: "public" | "full", fault = "none") {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-journey-"))
  await fs.mkdir(path.join(root, "home"))
  const result = Bun.spawnSync(["python3", "-B", "-c", harness, import.meta.dir, fault, mode], { env: { ...process.env, HOME: path.join(root, "home"), FAKE_ROOT: root, BUILD_VERSION: "0.4.7", NEXT_VERSION: "0.4.8" }, stdout: "pipe", stderr: "pipe", timeout: 30_000 })
  await fs.rm(root, { recursive: true, force: true })
  return { code: result.exitCode, said: result.stdout.toString() + result.stderr.toString() }
}

test.each(["public", "full"] as const)("a healthy %s journey passes on a running service whose process runs the installed runtime", async (mode) => {
  const result = await journey(mode)
  expect(result.code, result.said.slice(-2000)).toBe(0)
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
    if args in (["ycoding", "--version"], ["ycoding-runtime", "--version"]):
        actual = "0.4.8" if args[0] == mismatch else version
        name = "ycoding-tui" if args[0] == "ycoding" else "ycoding-runtime"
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

test("the refusal journey reports the installer's status and not what it or the system tools printed", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-refusal-"))
  const stubs = {
    "apt-get": `echo ${secret}; echo ${secret} >&2`,
    cat: `[ "$1" = /etc/os-release ] && { printf 'ID=debian\\nVERSION_ID="12"\\n'; exit; }; exec /bin/cat "$@"`,
    getconf: `echo "glibc 2.36"`,
    sha256sum: `echo "${"a".repeat(64)}  $1"`,
    curl: `while [ "$1" != -o ]; do shift; done; printf 'echo ${secret}; echo "needs glibc 2.38 or newer; this system has glibc 2.36."; exit 1\\n' >"$2"; echo ${secret} >&2`,
  }
  for (const [name, body] of Object.entries(stubs)) {
    await Bun.write(path.join(root, name), `#!/bin/sh\n${body}\n`)
    await fs.chmod(path.join(root, name), 0o755)
  }
  const result = Bun.spawnSync(["bash", path.join(import.meta.dir, "journey.sh"), "refusal"], { env: { PATH: `${root}:${process.env.PATH}`, BUILD_VERSION: "0.4.7", INSTALLER_SHA256: "a".repeat(64), TMPDIR: root }, stdout: "pipe", stderr: "pipe", timeout: 30_000 })
  await fs.rm(root, { recursive: true, force: true })
  const said = result.stdout.toString() + result.stderr.toString()
  expect(said).not.toContain(secret)
  expect(result.exitCode, said).toBe(0)
  expect(said).toContain("installer exit 1")
  expect(said).toContain("PASS public: a system with glibc 2.36 is refused")
})
