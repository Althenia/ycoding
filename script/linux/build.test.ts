import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"

const podman = `#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path

root = Path(os.environ["FAKE_ROOT"])
state = json.loads((root / "state.json").read_text())
args = sys.argv[1:]
text = " ".join(args)
with (root / "seen.log").open("a") as seen:
    seen.write(f"podman {'compile-secret' in os.environ.values()} {text}".replace("\\n", " ") + "\\n")
with (root / "podman.log").open("a") as log:
    log.write(text.replace("\\n", " ") + "\\n")

def done(output="", status=0):
    (root / "state.json").write_text(json.dumps(state))
    if output:
        print(output)
    sys.exit(status)

machines = state["machines"]
if args[:2] == ["machine", "list"]:
    done("\\n".join(f"{name} {'true' if item['state'] == 'running' else 'false'}" for name, item in machines.items()))
if args[0] == "machine":
    action = args[1]
    name = args[3] if action == "rm" else args[2]
    if action == "inspect":
        if state.get("inspect_says"):
            print(state["inspect_says"], file=sys.stderr)
            done(status=125)
        if name not in machines:
            print(f"Error: {name}: VM does not exist", file=sys.stderr)
            done(status=125)
        if "{{.Created}}" in args:
            done("created " + name)
        done(machines[name]["state"] if "--format" in args else "{}")
    if action == "init":
        machines[name] = {"state": "stopped", "id": ""}
        done()
    if action == "start":
        if state.get("start_fails"):
            done(status=125)
        machines[name]["state"] = "running"
        done()
    if action == "stop":
        if state.get("stop_fails"):
            done(status=125)
        machines[name]["state"] = "stopped"
        done()
    if action == "rm":
        del machines[name]
        done()
    if action == "ssh":
        command = args[3]
        if command.startswith("cat /etc/ycoding-release-id"):
            done(machines[name]["id"], 255 if state.get("ssh_fails") else 0)
        if command.startswith("echo "):
            machines[name]["id"] = command.split()[1]
            done()
        if command.startswith("sudo sysctl"):
            state["namespaces"] = command.rsplit("=", 1)[1]
            done()
        if command.startswith("sysctl -n"):
            done(state["namespaces"])
        if command.startswith("test -e /proc/sys/fs/binfmt_misc/rosetta") or command.startswith("test -e /var/swapfile"):
            done()
elif args[:1] == ["--connection"]:
    command = args[2:]
    if command[0] == "ps":
        if state.get("ps_fails"):
            done(status=125)
        done("" if "-a" in command or "-aq" in command else state.get("running", ""))
    if command[0] == "build":
        done()
    if command[:2] == ["volume", "exists"]:
        done(status=0 if command[2] in state["volumes"] else 1)
    if command[:2] == ["volume", "inspect"]:
        done(state["volumes"][command[2]])
    if command[:2] == ["volume", "create"]:
        state["volumes"][command[4]] = command[3].split("=", 1)[1]
        done()
    if command[0] == "run":
        if "-i" in command:
            sys.stdin.buffer.read()
        out = next((value[:-5] for value in command if value.endswith(":/out")), "")
        if "cargo metadata" in text:
            folder = Path(out) / text.split(">/out/")[1].split("/")[0]
            packages = [{"name": f"ycoding-{name}", "manifest_path": f"/src/apps/{name}/Cargo.toml", "targets": [{"name": "case", "kind": ["test"], "test": True}]} for name in ["store", "core", "runtime", "tui"]]
            (folder / "metadata.json").write_text(json.dumps({"packages": packages}))
            done()
        if "suites.py run" in text:
            listing, logs, folder, _, digest, system, shown = command[-7:]
            host = lambda value: Path(out) / value[5:]
            messages = []
            for name in ["store", "core", "runtime", "tui"]:
                failed = state.get("suite_fails") == name
                summary = "test a_case ... FAILED\\ntest result: FAILED. 0 passed; 1 failed" if failed else "test result: ok. 1 passed; 0 failed"
                program = root / "programs" / name
                program.parent.mkdir(exist_ok=True)
                program.write_text(f"#!/bin/sh\\ncat <<'OUTPUT'\\nrunning 1 test\\n{summary}; 0 ignored; 0 measured; 0 filtered out\\nOUTPUT\\nexit {101 if failed else 0}\\n")
                program.chmod(0o755)
                messages.append(json.dumps({"reason": "compiler-artifact", "executable": str(program), "profile": {"test": True}, "target": {"name": "case"}, "manifest_path": str(root / "source/apps" / name / "Cargo.toml")}))
            host(listing).write_text("\\n".join(messages) + "\\n")
            sys.path.insert(0, str(root / "source/script/linux"))
            sys.dont_write_bytecode = True
            import suites
            suites.platform = lambda: {"os": system, "machine": "x86_64"}
            suites.run(host(listing), host(logs), host(folder), root / "source", digest, system, "-" if shown == "-" else host(shown))
            done()
        if "suites.py" in text or "bun install" in text or "mkdir -p target/tmp" in text:
            done()
        if "glibc.sh" in text:
            done("ycoding-native needs glibc 2.38\\nycoding-runtime needs glibc 2.38\\nycoding-chrome-host needs glibc 2.34")
        if "frozen.py" in text or "cargo build" in text or "find /src" in text:
            done()
        if "refusal.sh" in text:
            if state.get("refusal") == "fail":
                done("FAILED refused: install.sh succeeded", 1)
            done("PASS refused: install.sh on glibc 2.35 names glibc 2.38 and changes nothing\\nPASS refused: ycoding update on glibc 2.35 names GLIBC_2.38 and changes nothing")
        if "ubuntu:23.10" in text:
            version = (Path(next(word for word in command if word.endswith(":/programs:ro")).split(":")[0]) / "ycoding-native").read_text().split()[-1]
            done(f"ycoding-tui {version}\\nycoding-runtime {version}")
        def journey(mode):
            version = next(word.split("=")[1] for word in command if word.startswith("BUILD_VERSION="))
            return f"PASS {mode}: installed ycoding-tui {version} and ycoding-runtime {version}\\nPASS {mode}: removal leaves no process and keeps configuration"
        if "journey.sh full" in text:
            sandbox = "PASS full: a command runs inside bubblewrap and cannot write outside the workspace"
            if "debian:13" in text:
                sandbox = "UNPROVEN full: this bubblewrap cannot run under Rosetta emulation; the command did not run"
            done(sandbox + "\\n" + journey("full"))
        if "journey.sh restricted" in text:
            if state.get("restricted") == "fail":
                done(status=1)
            if state.get("restricted") == "wait":
                (root / "waiting").write_text("")
                time.sleep(2)
            done(journey("absent") + "\\n" + journey("restricted"))
print(f"unexpected podman {text}", file=sys.stderr)
sys.exit(97)
`

const stubs = {
  podman,
  bun: `#!/bin/sh
printf 'bun %s %s %s %s\\n' "$(env | grep -c '=compile-secret$')" "$(env | grep -c '=host-secret$')" "$HOME" "$*" >>"$(dirname "$0")/../seen.log"
case $1 in *browser.ts)
  echo "PASS browser: installed ycoding-tui $3 and ycoding-runtime $3"
  echo 'PASS browser: local Web app and local relay, built from the release source; the hosted ones were not tested' ;;
esac
case $2 in create)
  mkdir -p "$6" "$6.content"
  for name in ycoding-native ycoding-runtime ycoding-chrome-host; do echo "archived $name $4" >"$6.content/$name"; done
  tar -czf "$6/ycoding-$4-linux-x64.tar.gz" -C "$6.content" ycoding-native ycoding-runtime ycoding-chrome-host
  rm -rf "$6.content" ;;
esac
`,
  tee: `#!/bin/sh
case $1 in */"$FAKE_TEE_FAILS".log) cat; exit 1 ;; esac
exec /usr/bin/tee "$@"
`,
  df: `#!/bin/sh
printf 'Filesystem blocks Used Available\\ndisk 1000 1 500\\n'
`,
}

type State = {
  machines: Record<string, { state: string; id: string }>
  volumes: Record<string, string>
  namespaces: string
  start_fails?: boolean
  restricted?: "fail" | "wait"
  refusal?: string
  running?: string
  ps_fails?: boolean
  ssh_fails?: boolean
  suite_fails?: string
  inspect_says?: string
  stop_fails?: boolean
}

async function building(change: (state: State) => void = () => {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-linux-build-"))
  const frozen = path.join(root, "source")
  await fs.cp(import.meta.dir, path.join(frozen, "script/linux"), { recursive: true })
  for (const name of ["store", "core", "runtime", "tui"]) await Bun.write(path.join(frozen, `apps/${name}/Cargo.toml`), "[package]\n")
  await Bun.write(path.join(frozen, "script/linux/vm.sh"), "echo 'PASS full: a command runs inside bubblewrap and cannot write outside the workspace'\n")
  await Bun.write(`${frozen}.sha256`, Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "frozen.py"), "list", frozen]).stdout)
  for (const [name, body] of Object.entries(stubs)) {
    await Bun.write(path.join(root, "bin", name), body)
    await fs.chmod(path.join(root, "bin", name), 0o755)
  }
  const state: State = { machines: {}, volumes: {}, namespaces: "47657" }
  change(state)
  await Bun.write(path.join(root, "state.json"), JSON.stringify(state))
  const output = path.join(root, "output")
  const data = path.join(root, "home/.ycoding/data")
  await fs.mkdir(data, { recursive: true })
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("YCODING_ANTIGRAVITY_")))
  const identity = Object.fromEntries(["CLIENT_ID", "CLIENT_SECRET", "USER_AGENT", "X_GOOG_API_CLIENT"].map((name) => [`YCODING_ANTIGRAVITY_${name}`, "compile-secret"]))
  const options = {
    env: { ...environment, HOST_SENTINEL: "host-secret", HOME: path.join(root, "home"), FAKE_ROOT: root, PATH: `${path.join(root, "bin")}:${process.env.PATH}` },
    stdout: "pipe",
    stderr: "pipe",
  } as const
  const command = ["bash", path.join(import.meta.dir, "build.sh"), "0.4.7", frozen, output]
  return {
    root,
    frozen,

    buildWithTeeFailingFor: (step: string) => Bun.spawnSync(command, { ...options, env: { ...options.env, FAKE_TEE_FAILS: step } }),
    run: (target: string) => Bun.spawnSync([...command.slice(0, -1), target], options),
    output,
    data,
    build: () => Bun.spawnSync(command, options),
    buildWithRetiredInputs: () => Bun.spawnSync(command, { ...options, env: { ...options.env, ...identity } }),
    buildVersion: (version: string) => Bun.spawnSync([...command.slice(0, 2), version, frozen, output], options),
    start: () => Bun.spawn(command, options),
    state: async () => await Bun.file(path.join(root, "state.json")).json() as State,
    calls: async () => (await Bun.file(path.join(root, "podman.log")).text().catch(() => "")).split("\n").filter(Boolean),
  }
}

const darwin = test.skipIf(process.platform !== "darwin")
const text = (result: { stdout: Buffer; stderr: Buffer }) => result.stdout.toString() + result.stderr.toString()

async function using(change: (state: State) => void, body: (fixture: Awaited<ReturnType<typeof building>>) => Promise<void>) {
  const fixture = await building(change)
  try {
    await body(fixture)
  } finally {
    await fs.rm(fixture.root, { recursive: true, force: true })
  }
}

darwin("a clean build is Ready with one proof from its own machine and volumes, tests the archived bytes and reuses receipts", () => using(() => {}, async (fixture) => {
  const result = fixture.build()
  expect(result.exitCode, text(result)).toBe(0)
  expect((await fs.readdir(path.join(fixture.output, "package-0.4.7"))).sort()).toEqual(["ycoding-0.4.7-checksums.txt", "ycoding-0.4.7-linux-x64.tar.gz"])
  expect(await Bun.file(path.join(fixture.output, "shipped/ycoding-native")).text()).toBe("archived ycoding-native 0.4.7\n")
  expect(await Bun.file(path.join(fixture.output, "linux-proof-0.4.7.json")).exists()).toBe(true)
  expect(await Bun.file(path.join(fixture.output, "source.sha256")).text()).toBe(await Bun.file(`${fixture.frozen}.sha256`).text())
  expect(result.stdout.toString().split("Ready: ")[1]).not.toContain("0.4.8")
  const state = await fixture.state()
  expect(Object.keys(state.machines)).toEqual(["ycoding-release-x64"])
  expect(await Bun.file(path.join(fixture.data, "ycoding-release-x64.host")).text()).toBe("created ycoding-release-x64\n")
  expect(Object.keys(state.volumes).sort()).toEqual(["cache", "carry", "git", "registry", "src"].map((name) => `ycoding-release-${name}`))
  expect(state.namespaces).toBe("47657")
  const journeys = async () => (await fixture.calls()).filter((call) => call.includes("journey.sh")).length
  expect(await journeys()).toBe(4)
  await fs.rm(path.join(fixture.output, "done/oldest-glibc.json"))
  await Bun.write(path.join(fixture.output, "stage-0.4.7/ycoding-native"), "not shipped\n")
  expect(fixture.build().exitCode).toBe(0)
  expect(await Bun.file(path.join(fixture.output, "shipped/ycoding-native")).text()).toBe("archived ycoding-native 0.4.7\n")
  expect(await journeys()).toBe(4)
  expect((await fixture.calls()).filter((call) => call.startsWith("machine stop"))).toHaveLength(2)
  expect((await fixture.state()).machines["ycoding-release-x64"]!.state).toBe("stopped")
}))

darwin("stable 0.5.0 proves all 19 checks and keeps the update package private", () => using(() => {}, async (fixture) => {
  const result = fixture.buildVersion("0.5.0")
  expect(result.exitCode, text(result)).toBe(0)
  const seen = (await Bun.file(path.join(fixture.root, "seen.log")).text()).split("\n")
  const packages = seen.filter((line) => line.includes("cargo build") && line.includes("ycoding-runtime"))
  expect(packages).toHaveLength(2)
  expect(packages[0]).toStartWith("podman False ")
  expect(packages[0]).not.toContain("YCODING_ANTIGRAVITY_")
  expect(packages[0]).toContain("YCODING_CHANNEL=latest ")
  expect(packages[0]).toContain("YCODING_VERSION=0.5.0 ")
  expect(packages[1]).toStartWith("podman False ")
  expect(packages[1]).not.toContain("YCODING_ANTIGRAVITY_")
  expect(packages[1]).toContain("YCODING_CHANNEL=latest ")
  expect(packages[1]).toContain("YCODING_VERSION=0.5.1 ")
  const proof = await Bun.file(path.join(fixture.output, "linux-proof-0.5.0.json")).json()
  expect(proof.checks).toHaveLength(19)
  expect(proof.versions).toEqual(["ycoding-tui 0.5.0", "ycoding-runtime 0.5.0"])
  expect(proof.archive.name).toBe("ycoding-0.5.0-linux-x64.tar.gz")
  expect(proof.fixture.name).toBe("ycoding-0.5.1-linux-x64.tar.gz")
  expect((await fs.readdir(path.join(fixture.output, "package-0.5.0"))).sort()).toEqual(["ycoding-0.5.0-checksums.txt", "ycoding-0.5.0-linux-x64.tar.gz"])
  expect(result.stdout.toString().split("Ready: ")[1]).not.toContain("0.5.1")
}))

darwin("the Mac-only alpha.4 stops before a Linux build or machine access", () => using((state) => { state.inspect_says = "unexpected machine access" }, async (fixture) => {
  const result = fixture.buildVersion("0.4.3-alpha.4")
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain("Expected a numeric release or one of: 0.4.3-alpha.2, 0.4.3-alpha.3")
  expect(await fixture.calls()).toEqual([])
}))

darwin("the 0.4.3-alpha.3 build omits protected inputs, keeps 0.4.8 private and proves the shipped versions", () => using(() => {}, async (fixture) => {
  const version = "0.4.3-alpha.3"
  const result = fixture.buildVersion(version)
  expect(result.exitCode, text(result)).toBe(0)
  const seen = (await Bun.file(path.join(fixture.root, "seen.log")).text()).split("\n")
  expect(seen.filter((line) => line.startsWith("podman True") || line.includes("YCODING_ANTIGRAVITY_"))).toEqual([])
  const packages = seen.filter((line) => line.includes("cargo build") && line.includes("ycoding-runtime"))
  expect(packages).toHaveLength(2)
  for (const release of [version, "0.4.8"]) {
    const selected = packages.filter((line) => line.includes(`YCODING_VERSION=${release} `))
    expect(selected).toHaveLength(1)
    expect(selected[0]).toContain("YCODING_CHANNEL=latest ")
  }
  const proof = await Bun.file(path.join(fixture.output, `linux-proof-${version}.json`)).json()
  expect(proof.versions).toEqual([`ycoding-tui ${version}`, `ycoding-runtime ${version}`])
  expect(proof.fixture.name).toBe("ycoding-0.4.8-linux-x64.tar.gz")
  expect(proof.archive.name).toBe(`ycoding-${version}-linux-x64.tar.gz`)
  expect(result.stdout.toString().split("Ready: ")[1]).not.toContain("0.4.8")
}))

darwin.each(["0.4.3-alpha.3", "0.5.0"])("Linux %s refuses a frozen .env before it contacts the build machine", (version) => using((state) => { state.inspect_says = "unexpected machine access" }, async (fixture) => {
  await Bun.write(path.join(fixture.frozen, ".env"), "YCODING_ANTIGRAVITY_CLIENT_ID=do-not-embed\n")
  const list = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "frozen.py"), "list", fixture.frozen])
  expect(list.exitCode).toBe(0)
  await Bun.write(`${fixture.frozen}.sha256`, list.stdout)
  const result = fixture.buildVersion(version)
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain(".env")
  expect(text(result)).not.toContain("do-not-embed")
  expect(await fixture.calls()).toEqual([])
}))

darwin("packages compile into a folder the source copy wipes, apart from what was prepared for the test programs", () => using(() => {}, async (fixture) => {
  const built = fixture.build()
  expect(built.exitCode, text(built)).toBe(0)
  const calls = await fixture.calls()
  const packages = calls.filter((call) => call.includes("cargo build") && call.includes("--bin ycoding-runtime"))
  expect(packages).toHaveLength(2)
  packages.forEach((call) => expect(call).toContain("CARGO_TARGET_DIR=/src/package-target"))
  expect(calls.filter((call) => call.includes("suites.py link")).filter((call) => call.includes("CARGO_TARGET_DIR"))).toEqual([])
}))

darwin("a package an old glibc does not refuse gives no proof, and the refusal runs without a network", () => using((state) => { state.refusal = "fail" }, async (fixture) => {
  const failed = fixture.build()
  expect(failed.exitCode, text(failed)).not.toBe(0)
  expect(text(failed)).toContain("old-glibc-refusal: ")
  expect(await Bun.file(path.join(fixture.output, "linux-proof-0.4.7.json")).exists()).toBe(false)
  const refusals = (await fixture.calls()).filter((call) => call.includes("refusal.sh"))
  expect(refusals).toHaveLength(1)
  expect(refusals[0]).toContain("--network none")
  expect(refusals[0]).toContain("ubuntu:22.04")
  expect((await fixture.calls()).some((call) => call.includes("test -e /var/swapfile"))).toBe(true)
}))

darwin("no build step sees retired inputs and no Bun step sees a host value or the host home", () => using(() => {}, async (fixture) => {
  const built = fixture.buildWithRetiredInputs()
  expect(built.exitCode, text(built)).toBe(0)
  const seen = (await Bun.file(path.join(fixture.root, "seen.log")).text()).split("\n").filter(Boolean)
  const bun = seen.filter((line) => line.startsWith("bun "))
  expect(bun.filter((line) => line.includes("browser.ts"))).toHaveLength(2)
  for (const line of bun) {
    expect(line.split(" ").slice(1, 3)).toEqual(["0", "0"])
    expect(line.split(" ")[3]).toStartWith(await fs.realpath(fixture.output))
  }
  const podman = seen.filter((line) => line.startsWith("podman "))
  const cargo = (line: string) => / cargo (build|test) /.test(line)
  const suites = (line: string) => line.includes("/suites.py link sh -ec python3 -B /src/script/linux/suites.py compile ")
  expect(podman.filter((line) => line.includes("suites.py link") && cargo(line)).length).toBeGreaterThan(0)
  expect(podman.filter(suites).length).toBeGreaterThan(0)
  expect(podman.filter((line) => line.includes("cargo build") && line.includes("ycoding-runtime")).length).toBeGreaterThan(0)
  const fixtures = podman.filter((line) => line.includes("YCODING_VERSION=0.4.8 "))
  expect(fixtures).toHaveLength(1)
  for (const line of podman) {
    expect(line).toStartWith("podman False ")
    expect(line).not.toContain("YCODING_ANTIGRAVITY_")
    if (cargo(line) || suites(line)) expect(line).toContain("YCODING_CHANNEL=latest ")
  }
}))

const mine = "11111111-2222-4333-8444-555555555555"
const other = "99999999-2222-4333-8444-555555555555"

async function snapshot(directory: string): Promise<Record<string, string>> {
  const entries = await fs.readdir(directory, { recursive: true, withFileTypes: true }).catch(() => [])
  return Object.fromEntries(await Promise.all(entries.filter((entry) => !entry.isDirectory()).map(async (entry) => {
    const file = path.join(entry.parentPath, entry.name)
    return [path.relative(directory, file), Buffer.from(await Bun.file(file).arrayBuffer()).toString("base64")] as const
  })))
}

async function earlier(output: string) {
  await Bun.write(path.join(output, ".ycoding-release-output"), `${mine}\n`)
  await Bun.write(path.join(output, "linux-proof-0.4.7.json"), "earlier proof\n")
  await Bun.write(path.join(output, "source.txt"), "earlier source\n")
  await Bun.write(path.join(output, "source/kept"), "earlier tree\n")
  return snapshot(output)
}

const owned = (state: State, id = mine) => { state.machines["ycoding-release-x64"] = { state: "running", id } }

darwin.each([
  ["a machine without the marker file", (state: State) => owned(state, other), undefined, "it is not this release's machine"],
  ["a machine carrying another ID", (state: State) => owned(state, other), mine, "does not carry the ID"],
  ["an empty ID in the marker", (state: State) => owned(state), "", "does not carry the ID"],
  ["an empty ID on the machine", (state: State) => owned(state, ""), mine, "does not carry the ID"],
  ["an empty ID on both sides", (state: State) => owned(state, ""), "", "does not carry the ID"],
  ["the same non-UUID text on both sides", (state: State) => owned(state, "mine"), "mine", "does not carry the ID"],
  ["a failing machine ssh", (state: State) => { owned(state); state.ssh_fails = true }, mine, "could not be read"],
  ["a failing container list", (state: State) => { owned(state); state.ps_fails = true }, mine, "could not be listed"],
  ["a running container without a label", (state: State) => { owned(state); state.running = "abc123" }, mine, "a container is running"],
  ["a volume without the release label", (state: State) => { owned(state); state.volumes["ycoding-release-src"] = "<no value>" }, mine, "does not carry this release's label"],
  ["a foreign machine running while its own cannot start", (state: State) => {
    state.machines["ycoding-x64"] = { state: "running", id: "" }
    state.start_fails = true
  }, undefined, "running now: ycoding-x64"],
] as const)("%s is refused, and nothing is mounted, stopped, removed or changed in the output", (_, change, marker, message) => using(change, async (fixture) => {
  if (marker !== undefined) await Bun.write(path.join(fixture.data, "ycoding-release-x64.id"), `${marker}\n`)
  await Bun.write(path.join(fixture.data, "ycoding-release-x64.host"), "created ycoding-release-x64\n")
  const before = await earlier(fixture.output)
  const result = fixture.build()
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain(message)
  const calls = await fixture.calls()
  expect(calls.filter((call) => call.startsWith("machine stop") || call.includes(" run ") || call.includes(" rm "))).toEqual([])
  expect(calls.filter((call) => call.startsWith("machine") && call.includes("ycoding-x64") && !call.startsWith("machine list"))).toEqual([])
  expect(await snapshot(fixture.output)).toEqual(before)
  expect(await Bun.file(path.join(fixture.data, "ycoding-release-x64.lock")).exists()).toBe(false)
}))

darwin("a live lock is refused before the machine or the output is touched", () => using(() => {}, async (fixture) => {
  await Bun.write(path.join(fixture.data, "ycoding-release-x64.lock"), `${process.pid}\n`)
  const before = await earlier(fixture.output)
  const result = fixture.build()
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain("In use: another release build holds")
  expect(await fixture.calls()).toEqual([])
  expect(await snapshot(fixture.output)).toEqual(before)
  expect(await Bun.file(path.join(fixture.data, "ycoding-release-x64.lock")).text()).toBe(`${process.pid}\n`)
}))

darwin("a second run on the same or another output is refused while one runs, and the first still finishes", () => using((state) => { state.restricted = "wait" }, async (fixture) => {
  const running = fixture.start()
  while (!(await Bun.file(path.join(fixture.root, "waiting")).exists()) && running.exitCode === null) await Bun.sleep(50)
  const second = path.join(fixture.root, "second")
  const before = await earlier(second)
  for (const result of [fixture.build(), fixture.run(second)]) {
    expect(result.exitCode).not.toBe(0)
    expect(text(result)).toContain("In use: another release build holds")
  }
  expect(await snapshot(second)).toEqual(before)
  expect(await running.exited).toBe(0)
}), 90_000)

darwin.each(["filled", "linked", "home", "parent of the source"])("an output that is %s and not this build's is refused unchanged", (kind) => using(() => {}, async (fixture) => {
  const home = path.join(fixture.root, "home")
  const filled = path.join(fixture.root, "filled")
  await Bun.write(path.join(filled, "linux-proof-0.4.7.json"), "someone's file\n")
  await Bun.write(path.join(filled, "source/kept"), "someone's tree\n")
  await Bun.write(path.join(home, "notes"), "mine\n")
  if (kind === "linked") await fs.symlink(filled, path.join(fixture.root, "link"))
  const target = { filled, linked: path.join(fixture.root, "link"), home, "parent of the source": fixture.root }[kind]!
  const checked = kind === "linked" ? filled : target
  const before = await snapshot(checked)
  const result = fixture.run(target)
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain(kind === "home" ? "holds the home folder" : kind === "parent of the source" ? "holds the" : "was not written by this build")
  expect(await snapshot(checked)).toEqual(before)
  expect(await fixture.calls()).toEqual([])
}))

darwin("a running container with this output's own label stops the run and is left running", () => using(() => {}, async (fixture) => {
  expect(fixture.build().exitCode).toBe(0)
  const state = await fixture.state()
  await Bun.write(path.join(fixture.root, "state.json"), JSON.stringify({ ...state, running: "own123" }))
  const calls = (await fixture.calls()).length
  const before = await snapshot(fixture.output)
  const result = fixture.build()
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain("a container is running")
  expect((await fixture.calls()).slice(calls).filter((call) => call.includes(" rm ") || call.includes(" run "))).toEqual([])
  expect(await snapshot(fixture.output)).toEqual(before)
}))

darwin("a step whose log tee cannot write fails, names tee and leaves no receipt", () => using(() => {}, async (fixture) => {
  const result = fixture.buildWithTeeFailingFor("oldest-glibc")
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain("FAILED oldest-glibc: tee could not write")
  expect(await Bun.file(path.join(fixture.output, "done/oldest-glibc.json")).exists()).toBe(false)
  expect(await Bun.file(path.join(fixture.output, "linux-proof-0.4.7.json")).exists()).toBe(false)
}))

darwin("each suite container gets temporary folders that no other one shares", () => using(() => {}, async (fixture) => {
  const built = fixture.build()
  expect(built.exitCode, text(built)).toBe(0)
  const runs = (await fixture.calls()).filter((call) => call.includes("suites.py run"))
  expect(runs.length).toBeGreaterThan(1)
  for (const call of runs)
    for (const folder of ["/src/target/tmp", "/src/target/x86_64-unknown-linux-gnu/tmp", "/src/target/mcp-verification", "/src/infra/cloudflare/.cloudflare", "/src/infra/cloudflare/node_modules/.vite", "/src/infra/cloudflare/node_modules/.vite-temp", "/src/infra/cloudflare/node_modules/.mf"])
      expect(call).toContain(`--tmpfs ${folder}:rw,exec,mode=1777`)
}))

darwin("a resume with every record valid builds nothing for the suites", () => using(() => {}, async (fixture) => {
  const first = fixture.build()
  expect(first.exitCode, text(first)).toBe(0)
  const before = (await fixture.calls()).length
  const second = fixture.build()
  expect(second.exitCode, text(second)).toBe(0)
  expect((await fixture.calls()).slice(before).filter((call) => /suites\.py (run|link)|cargo (build|test|metadata)|bun install/.test(call))).toEqual([])
}))

darwin("a failing suite case without a named cause gives no proof, and naming it in the output does", () => using((state) => { state.suite_fails = "core" }, async (fixture) => {
  const first = fixture.build()
  expect(first.exitCode).not.toBe(0)
  expect(text(first)).toContain("suite-debian-13-core: debian-13/core-case::a_case: failed, no named cause")
  const cause = { class: "environment", evidence: "the clock file is absent in the test image" }
  const source = new Bun.CryptoHasher("sha256").update(await Bun.file(`${fixture.frozen}.sha256`).arrayBuffer()).digest("hex")
  const bound = await Promise.all(["ubuntu-24.04", "debian-13"].map(async (system) => {
    const log = await Bun.file(path.join(fixture.output, `suites-${source.slice(0, 12)}`, system, "core-case.1.log")).arrayBuffer()
    return [`${system}/core-case::a_case`, { ...cause, source, system, program: "core-case", attempt: 1, log: new Bun.CryptoHasher("sha256").update(log).digest("hex") }]
  }))
  await Bun.write(path.join(fixture.output, "suite-causes.json"), JSON.stringify(Object.fromEntries(bound)))
  const second = fixture.build()
  expect(second.exitCode, text(second)).toBe(0)
  expect((await fixture.calls()).filter((call) => call.includes("suites.py run")).length).toBe(2)
}))

darwin("a failing restricted journey leaves the earlier namespace value and no proof", () => using((state) => { state.restricted = "fail"; state.namespaces = "1234" }, async (fixture) => {
  const result = fixture.build()
  expect(result.exitCode).not.toBe(0)
  expect((await fixture.state()).namespaces).toBe("1234")
  expect((await fixture.calls()).some((call) => call.includes("max_user_namespaces=0"))).toBe(true)
  expect(await Bun.file(path.join(fixture.output, "linux-proof-0.4.7.json")).exists()).toBe(false)
}))

darwin("TERM during the restricted journey puts the namespace value back", () => using((state) => { state.restricted = "wait"; state.namespaces = "1234" }, async (fixture) => {
  const running = fixture.start()
  while (!(await Bun.file(path.join(fixture.root, "waiting")).exists()) && running.exitCode === null) await Bun.sleep(50)
  expect((await fixture.state()).namespaces).toBe("0")
  running.kill("SIGTERM")
  expect(await running.exited).not.toBe(0)
  expect((await fixture.state()).namespaces).toBe("1234")
  expect(await Bun.file(path.join(fixture.data, "ycoding-release-x64.lock")).exists()).toBe(false)
}), 60_000)

const machineCalls = async (fixture: { calls: () => Promise<string[]> }, verb: string) => (await fixture.calls()).filter((call) => call.startsWith(`machine ${verb}`))
const left = async (fixture: { state: () => Promise<State> }) => (await fixture.state()).machines["ycoding-release-x64"]?.state
const kept = (data: string, name: string) => Bun.file(path.join(data, `ycoding-release-x64.${name}`)).exists()

darwin.each(["Error: unable to connect to the podman socket", "Error: context deadline exceeded", "{ not json"])("an inspect that answers %j creates, starts and removes nothing", (answer) => using((state) => { state.inspect_says = answer }, async (fixture) => {
  const result = fixture.build()
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain("could not say whether")
  expect([...await machineCalls(fixture, "init"), ...await machineCalls(fixture, "start"), ...await machineCalls(fixture, "rm")]).toEqual([])
}))

darwin("a start that fails after creation removes nothing and the next run does not adopt the machine", () => using((state) => { state.start_fails = true }, async (fixture) => {
  const result = fixture.build()
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain("ycoding-release-x64.creating")
  expect([...await machineCalls(fixture, "rm"), ...await machineCalls(fixture, "stop")]).toEqual([])
  expect([await kept(fixture.data, "id"), await kept(fixture.data, "creating")]).toEqual([false, true])
  const again = fixture.build()
  expect(text(again)).toContain("is not adopted")
  expect(await machineCalls(fixture, "start")).toHaveLength(1)
}))

darwin("a new machine whose ID cannot be read back is not recorded, stopped or adopted", () => using((state) => { state.ssh_fails = true }, async (fixture) => {
  expect(fixture.build().exitCode).not.toBe(0)
  expect([await kept(fixture.data, "id"), await kept(fixture.data, "host"), await kept(fixture.data, "creating")]).toEqual([false, false, true])
  expect([await left(fixture), (await machineCalls(fixture, "stop")).length]).toEqual(["running", 0])
}))

darwin.each([
  ["a failed journey", (state: State) => { state.restricted = "fail" }],
  ["a failed suite", (state: State) => { state.suite_fails = "core" }],
  ["a running container found after the start", (state: State) => { state.machines["ycoding-release-x64"] = { state: "stopped", id: mine }; state.running = "abc123" }],
] as const)("%s still stops the machine this run started", (label, change) => using(change, async (fixture) => {
  if (label.startsWith("a running")) {
    await Bun.write(path.join(fixture.data, "ycoding-release-x64.id"), `${mine}\n`)
    await Bun.write(path.join(fixture.data, "ycoding-release-x64.host"), "created ycoding-release-x64\n")
  }
  expect(fixture.build().exitCode).not.toBe(0)
  expect([await left(fixture), (await machineCalls(fixture, "stop")).length]).toEqual(["stopped", 1])
}), 60_000)

darwin.each(["SIGTERM", "SIGHUP", "SIGINT"] as const)("%s during a journey stops the machine this run started", (signal) => using((state) => { state.restricted = "wait" }, async (fixture) => {
  const running = fixture.start()
  while (!(await Bun.file(path.join(fixture.root, "waiting")).exists()) && running.exitCode === null) await Bun.sleep(50)
  running.kill(signal)
  expect(await running.exited).not.toBe(0)
  expect(await left(fixture)).toBe("stopped")
}), 60_000)

darwin("a stop that cannot be verified fails the run", () => using((state) => { state.stop_fails = true }, async (fixture) => {
  const result = fixture.build()
  expect(result.exitCode).not.toBe(0)
  expect(text(result)).toContain("could not be stopped")
}), 60_000)

darwin("a machine found running is left running", () => using((state) => { owned(state) }, async (fixture) => {
  await Bun.write(path.join(fixture.data, "ycoding-release-x64.id"), `${mine}\n`)
  await Bun.write(path.join(fixture.data, "ycoding-release-x64.host"), "created ycoding-release-x64\n")
  const result = fixture.build()
  expect(result.exitCode, text(result)).toBe(0)
  expect([await left(fixture), (await machineCalls(fixture, "stop")).length]).toEqual(["running", 0])
}), 60_000)
