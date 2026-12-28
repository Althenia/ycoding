import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { sha } from "./suite-fixture"

const source = "a".repeat(64)
const ok = "running 1 test\ntest a_case ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s"
const bad = "running 1 test\ntest a_case ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s"
const inner = "running 1 test\nrunning 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s"
const summed = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s"
const childOnly = `running 1 test\nchild| running 1 test\nchild| test a_case ... ok\nchild| ${summed}`
const prefixed = `${childOnly}\nchild| test a_case ... FAILED\ntest a_case ... ok\n${summed}`

type Fixture = Awaited<ReturnType<typeof suite>>

async function suite(root: string) {
  const folder = path.join(root, "suites")
  const logs = path.join(folder, "debian-13")
  for (const name of ["store", "core", "runtime", "tui"]) await Bun.write(path.join(root, `source/apps/${name}/Cargo.toml`), "[package]\n")
  const metadata = (targets: string[]) => Bun.write(path.join(folder, "metadata.json"), JSON.stringify({ packages: [{ name: "ycoding-store", manifest_path: "/src/apps/store/Cargo.toml", targets: targets.map((name) => ({ name, kind: ["test"], test: true })) }] }))
  await metadata(["one", "two"])
  const program = async (name: string, output: string, exit = 0) => {
    const file = path.join(root, name)
    await Bun.write(file, `#!/bin/sh\ncat <<'OUTPUT'\n${output}\nOUTPUT\nexit ${exit}\n`)
    await fs.chmod(file, 0o755)
    return file
  }
  for (const name of ["one", "two"]) await program(name, ok)
  await fs.mkdir(path.join(root, "source/apps/store"), { recursive: true })
  const listing = path.join(root, "listing.json")
  await Bun.write(listing, ["one", "two"].map((name) => JSON.stringify({ reason: "compiler-artifact", executable: path.join(root, name), profile: { test: true }, target: { name }, manifest_path: path.join(root, "source/apps/store/Cargo.toml") })).join("\n") + "\n")
  const call = (code: string, ...args: string[]) => Bun.spawnSync(["python3", "-B", "-c", `import sys; sys.path.insert(0, ${JSON.stringify(import.meta.dir)}); import suites; suites.platform = lambda: {"os": sys.argv[1], "machine": "x86_64"}; ${code}`, ...args], { env: { ...process.env, TEST_TIMEOUT: "5" }, stdout: "pipe", stderr: "pipe" })
  return {
    root, folder, logs, metadata, program,
    run: (rerun: string[] = [], digest = source, system = "debian-13") => {
      const list = rerun.length ? path.join(root, "rerun.txt") : "-"
      if (rerun.length) Bun.spawnSync(["sh", "-c", 'printf "%s\\n" "$@" >"$0"', list, ...rerun.map((name) => `debian-13 ${name}`)])
      const result = call("suites.run(*map(suites.Path, sys.argv[2:6]), sys.argv[6], 'debian-13', sys.argv[7])", system, listing, logs, folder, path.join(root, "source"), digest, list)
      expect(result.exitCode, result.stderr.toString()).toBe(0)
      return result.stdout.toString().split("\n").filter(Boolean)
    },
    report: async (digest = source) => {
      const result = call("suites.report(suites.Path(sys.argv[2]), suites.Path(sys.argv[3]), sys.argv[4])", "debian-13", root, folder, digest)
      expect(result.exitCode, result.stderr.toString()).toBe(0)
      return { open: result.stdout.toString(), lines: await Bun.file(path.join(root, "suite-debian-13-store.log")).text() }
    },
    checkRerun: (rerun: string) => {
      const list = path.join(root, "check.txt")
      Bun.spawnSync(["sh", "-c", 'printf "%s\\n" "$1" >"$0"', list, rerun])
      return call("suites.check_rerun(suites.Path(sys.argv[2]), suites.Path(sys.argv[3]), sys.argv[4], sys.argv[5])", "debian-13", root, folder, source, list)
    },
    cause: async (key: string, kind: string, evidence = "seen in the log") => {
      const program = key.split("::")[0]!
      const attempt = Math.max(...(await fs.readdir(logs)).flatMap((file) => file.startsWith(`${program}.`) && file.endsWith(".log") ? [Number(file.split(".").at(-2))] : []))
      const log = new Bun.CryptoHasher("sha256").update(await Bun.file(path.join(logs, `${program}.${attempt}.log`)).arrayBuffer()).digest("hex")
      await Bun.write(path.join(root, "suite-causes.json"), JSON.stringify({ [`debian-13/${key}`]: { class: kind, evidence, source, system: "debian-13", program, attempt, log } }))
    },
  }
}

function using(name: string, body: (fixture: Fixture) => Promise<void>) {
  test(name, async () => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-suites-"))
    try {
      await body(await suite(root))
    } finally {
      await fs.rm(root, { recursive: true, force: true })
    }
  }, 30_000)
}

using("a later source with the same inputs carries every passed program over, even a rebuilt one, and says from where and why", async (fixture) => {
  const inputs = (value: string) => Object.assign(process.env, { SUITE_CARRY: path.join(fixture.root, "carry"), SUITE_INPUTS: value })
  const input = `100644 ${sha("[package]\n")}  apps/store/Cargo.toml\n`
  inputs(sha(input))
  try {
    expect(fixture.run()).toEqual(["store-one attempt 1", "store-two attempt 1"])
    await fs.rm(fixture.logs, { recursive: true })
    await fixture.program("two", `${ok}\n`)
    const list = `${input}100644 ${"e".repeat(64)}  docs/guide.md\n`
    await Bun.write(path.join(fixture.root, "source.sha256"), list)
    const later = sha(list)
    expect(fixture.run([], later)).toEqual(["one", "two"].map((name) => `store-${name} carried over from source ${source.slice(0, 12)}`))
    const report = await fixture.report(later)
    expect(report.lines).toContain(`CARRIED store-one from source=${source}: it passed there, and its Rust code, tests, fixtures, Cargo files and compiler are the same here (inputs=${sha(input).slice(0, 12)})`)
    expect(report.lines).toContain("CLOSED 2 of 2 programs")
    await fs.rm(fixture.logs, { recursive: true })
    inputs("changed")
    expect(fixture.run([], "c".repeat(64))).toEqual(["store-one attempt 1", "store-two attempt 1"])
  } finally {
    delete process.env.SUITE_CARRY
    delete process.env.SUITE_INPUTS
  }
})

function supervised(fixture: Fixture, setup: string) {
  const code = `import json, os, signal, sys, time; sys.path.insert(0, ${JSON.stringify(import.meta.dir)}); import suites
suites.platform = lambda: {"os": "debian-13", "machine": "x86_64"}
signals = sys.argv[6]
real = os.kill, os.killpg
def kill(pid, number):
    if number:
        with open(signals, "a") as file: file.write(f"{pid}\\n")
    else: real[0](pid, number)
${setup}
began = time.monotonic()
try:
    suites.run(*map(suites.Path, sys.argv[1:5]), sys.argv[5], "debian-13", "-")
    ended = None
except SystemExit as error:
    ended = str(error)
print(json.dumps({"sent": len(open(signals).read().split()) if os.path.exists(signals) else 0, "ended": ended, "seconds": time.monotonic() - began}))`
  const result = Bun.spawnSync(["python3", "-B", "-c", code, path.join(fixture.root, "listing.json"), fixture.logs, fixture.folder, path.join(fixture.root, "source"), source, path.join(fixture.root, "signals")], { env: { ...process.env, TEST_TIMEOUT: "5", END_TIMEOUT: "1" }, stdout: "pipe", stderr: "pipe" })
  expect(result.exitCode, result.stderr.toString()).toBe(0)
  return JSON.parse(result.stdout.toString().trim().split("\n").at(-1)!) as { sent: number; ended: string | null; seconds: number }
}

using("a program that left nothing behind is never signalled", async (fixture) => {
  expect(supervised(fixture, "os.kill, os.killpg = kill, kill")).toMatchObject({ sent: 0, ended: null })
})

using("a process that will not end stops the run within its limit, with the log kept and no record", async (fixture) => {
  await fixture.program("one", `\nOUTPUT\nsleep 5 &\ncat <<'OUTPUT'\n`)
  const result = supervised(fixture, "os.kill, os.killpg = kill, kill")
  expect(result.ended).toContain("did not end")
  expect(result.ended).toContain(fixture.logs)
  expect(result.seconds).toBeLessThan(10)
  expect(await Bun.file(path.join(fixture.logs, "store-one.1.log")).exists()).toBe(true)
  expect(await Bun.file(path.join(fixture.logs, "store-one.1.json")).exists()).toBe(false)
})

test("a PID that now belongs to a later process is not signalled", () => {
  const code = `import os, sys; sys.path.insert(0, ${JSON.stringify(import.meta.dir)}); import owned
sent = []
os.kill = lambda pid, number: sent.append(pid)
now = owned.info(os.getpid())
print(owned.send(os.getpid(), now.started - 1), owned.send(os.getpid(), now.started), len(sent))`
  const result = Bun.spawnSync(["python3", "-B", "-c", code], { stdout: "pipe", stderr: "pipe" })
  expect(result.exitCode, result.stderr.toString()).toBe(0)
  expect(result.stdout.toString().trim()).toBe("False True 1")
})

const verdict = (lines: string, name: string) => new RegExp(`^PROGRAM ${name} verdict=(\\S+)`, "m").exec(lines)?.[1]

using("a run that passed is reused and reported closed", async (fixture) => {
  expect(fixture.run()).toEqual(["store-one attempt 1", "store-two attempt 1"])
  expect(fixture.run()).toEqual([])
  const report = await fixture.report()
  expect([verdict(report.lines, "store-one"), verdict(report.lines, "store-two")]).toEqual(["passed", "passed"])
  expect(report.lines).toContain("CLOSED 2 of 2 programs")
  expect(report.lines).not.toContain("FAILURE")
})

for (const [change, apply, digest] of [
  ["source", async () => {}, "b".repeat(64)],
  ["inventory", (fixture: Fixture) => fixture.metadata(["one", "two", "three"]), source],
  ["log", (fixture: Fixture) => fs.appendFile(path.join(fixture.logs, "store-one.1.log"), "later\n"), source],
  ["missing log", (fixture: Fixture) => fs.rm(path.join(fixture.logs, "store-one.1.log")), source],
] as const)
  using(`a record with another ${change} is stale and is not reused`, async (fixture) => {
    fixture.run()
    await apply(fixture)
    const report = await fixture.report(digest)
    expect(verdict(report.lines, "store-one")).toBe("stale")
    expect(report.open).toContain("debian-13/store-one: stale")
    expect(fixture.run([], digest)).toContain("store-one attempt 2")
    expect(await Bun.file(path.join(fixture.logs, "store-one.1.json")).exists()).toBe(true)
  })

using("a record of another platform is stale", async (fixture) => {
  fixture.run([], source, "ubuntu-24.04")
  expect(verdict((await fixture.report()).lines, "store-one")).toBe("stale")
})

using("a changed executable runs again as the next attempt", async (fixture) => {
  fixture.run()
  await fixture.program("one", `${ok}\n`)
  expect(fixture.run()).toEqual(["store-one attempt 2"])
})

using("a record whose exit was edited leaves the program open", async (fixture) => {
  fixture.run()
  const file = path.join(fixture.logs, "store-one.1.json")
  await Bun.write(file, JSON.stringify({ ...await Bun.file(file).json(), exit: 101 }))
  expect(verdict((await fixture.report()).lines, "store-one")).toBe("contradiction")
})

for (const [shape, output, exit, expected] of [
  ["an inner summary with the same count and no outer one", inner, 0, "no-summary"],
  ["a prefixed child beside the outer summary", prefixed, 0, "passed"],
  ["a summary only a prefixed child printed", childOnly, 0, "no-summary"],
  ["text after the last summary", `${ok}\nrunning 1 test`, 0, "no-summary"],
  ["exit 0 with a failure", bad, 0, "contradiction"],
  ["exit 101 without a failure", ok, 101, "contradiction"],
] as const)
  using(`a log with ${shape} is open`, async (fixture) => {
    await fixture.program("one", output, exit)
    fixture.run()
    const report = await fixture.report()
    expect(verdict(report.lines, "store-one")).toBe(expected)
    expect(report.open.includes("debian-13/store-one")).toBe(expected !== "passed")
  })

using("a duplicated record and an unknown record are open", async (fixture) => {
  fixture.run()
  for (const end of ["json", "log"]) await fs.copyFile(path.join(fixture.logs, `store-one.1.${end}`), path.join(fixture.logs, `store-one.2.${end}`))
  await fs.copyFile(path.join(fixture.logs, "store-two.1.json"), path.join(fixture.logs, "store-ghost.1.json"))
  const report = await fixture.report()
  expect(verdict(report.lines, "store-one")).toBe("stale")
  expect(report.lines).toContain("UNKNOWN store-ghost.1.json")
  expect(report.open).toContain("debian-13/store-ghost.1.json: unknown record")
})

using("a product fault stays open with its full cause and a test assumption with evidence does not", async (fixture) => {
  await fixture.program("one", bad, 101)
  fixture.run()
  await fixture.cause("store-one::a_case", "product fault")
  expect((await fixture.report()).open).toContain("store-one::a_case: product fault, blocked")
  await fixture.cause("store-one::a_case", "test assumption")
  const report = await fixture.report()
  expect(report.lines).toContain("CAUSE store-one::a_case test assumption: seen in the log")
  expect(report.open).not.toContain("debian-13/store-one")
})

using("only a named open program with a recorded cause runs again, and the first attempt stays", async (fixture) => {
  await fixture.program("one", bad, 101)
  await fixture.program("two", bad, 101)
  fixture.run()
  expect(fixture.run()).toEqual([])
  expect(fixture.checkRerun("debian-13 store-one").stderr.toString()).toContain("no recorded cause")
  expect(fixture.checkRerun("debian-13 store-three").stderr.toString()).toContain("unknown program")
  await fixture.cause("store-one::a_case", "product fault")
  expect(fixture.checkRerun("debian-13 store-one").stderr.toString()).toContain("needs a fix in the source")
  await fixture.cause("store-one::a_case", "environment")
  expect(fixture.checkRerun("debian-13 store-one").exitCode).toBe(0)
  await fixture.program("one", ok)
  expect(fixture.run(["store-one"])).toEqual(["store-one attempt 2"])
  const report = await fixture.report()
  expect(verdict(report.lines, "store-one")).toBe("passed")
  expect(report.lines).toMatch(/^RECORD store-one 1 record=[0-9a-f]{64} log=[0-9a-f]{64}$/m)
  expect(report.lines).toMatch(/^RECORD store-one 2 record=/m)
  expect(fixture.run(["store-one"])).toEqual([])
})

using("a run records the timeout and ends what a program left behind", async (fixture) => {
  await fixture.program("one", `\nOUTPUT\nsleep 30 & echo $! >"${fixture.root}/child"\ncat <<'OUTPUT'\n`, 3)
  await fixture.program("two", "\nOUTPUT\nsleep 30\ncat <<'OUTPUT'\n")
  fixture.run()
  expect((await Bun.file(path.join(fixture.logs, "store-one.1.json")).json()).exit).toBe(3)
  expect((await Bun.file(path.join(fixture.logs, "store-two.1.json")).json()).exit).toBe("timeout")
  const child = Number(await Bun.file(path.join(fixture.root, "child")).text())
  await Bun.sleep(200)
  expect(() => process.kill(child, 0)).toThrow()
})

test("the Linux process record is read for a command name that holds spaces and parentheses", () => {
  const code = `import builtins, io, sys; sys.path.insert(0, ${JSON.stringify(import.meta.dir)}); import owned
fields = ["Z", "7", "9"] + ["0"] * 16 + ["4242", "0"]
builtins.open = lambda *_: io.BytesIO(("12 (a ) (b) " + " ".join(fields)).encode())
sys.platform = "linux"
print(*owned.info(12))`
  const result = Bun.spawnSync(["python3", "-B", "-c", code], { stdout: "pipe", stderr: "pipe" })
  expect(result.exitCode, result.stderr.toString()).toBe(0)
  expect(result.stdout.toString().trim()).toBe("7 9 4242 True")
})

using("a test program sees none of the caller's other values", async (fixture) => {
  await fixture.program("one", `${ok}\nOUTPUT\necho "seen=\${HOST_SENTINEL:-absent}"\ncat <<'OUTPUT'`)
  process.env.HOST_SENTINEL = "host-secret"
  try {
    fixture.run()
  } finally {
    delete process.env.HOST_SENTINEL
  }
  expect(await Bun.file(path.join(fixture.logs, "store-one.1.log")).text()).toContain("seen=absent")
})

using("a silent program ends at its time limit and a sentinel process beside the run survives", async (fixture) => {
  await fixture.program("one", "\nOUTPUT\nexec sleep 30\ncat <<'OUTPUT'\n")
  const code = `import subprocess, sys; sys.path.insert(0, ${JSON.stringify(import.meta.dir)}); import suites
suites.platform = lambda: {"os": "debian-13", "machine": "x86_64"}
sentinel = subprocess.Popen(["sleep", "30"])
try:
    suites.run(*map(suites.Path, sys.argv[1:5]), sys.argv[5], "debian-13", "-")
    print("sentinel", sentinel.poll())
finally:
    sentinel.kill()
    sentinel.wait()`
  const result = Bun.spawnSync(["python3", "-B", "-c", code, path.join(fixture.root, "listing.json"), fixture.logs, fixture.folder, path.join(fixture.root, "source"), source], { env: { ...process.env, TEST_TIMEOUT: "1", END_TIMEOUT: "2" }, stdout: "pipe", stderr: "pipe" })
  expect(result.exitCode, result.stderr.toString()).toBe(0)
  expect(result.stdout.toString()).toContain("sentinel None")
  expect((await Bun.file(path.join(fixture.logs, "store-one.1.json")).json()).exit).toBe("timeout")
})

function world(setup: string) {
  const code = `import os, sys; sys.path.insert(0, ${JSON.stringify(import.meta.dir)}); import owned
processes, lost, sent = {}, set(), []
def add(pid, parent, group, started, ended=False): processes[pid] = owned.Process(parent, group, started, ended)
recycle = {}
def kill(pid, number):
    if pid not in processes: raise ProcessLookupError
    if number:
        sent.append(pid)
        del processes[pid]
        for other, change in recycle.pop(pid, {}).items(): add(other, *change)
def waitpid(*_): raise ChildProcessError
def missing(*_): raise ChildProcessError
owned.info = lambda pid: None if pid in lost else processes.get(pid)
owned.listed = lambda: list(processes)
owned.children = lambda parent: [pid for pid, one in processes.items() if one.parent == parent]
owned.members = lambda group: [pid for pid, one in processes.items() if one.group == group]
os.kill, os.waitpid, os.getpid = kill, waitpid, lambda: 1
os.waitid = lambda _, pid, __: None if pid in processes and not processes[pid].ended else True
${setup}
try:
    owned.end(10, 0.3)
    ended = "ended"
except owned.Uncertain as error:
    ended = "uncertain"
print(ended, *sorted(sent))`
  const result = Bun.spawnSync(["python3", "-B", "-c", code], { stdout: "pipe", stderr: "pipe" })
  expect(result.exitCode, result.stderr.toString()).toBe(0)
  return result.stdout.toString().trim()
}

test("an unrelated sibling of the launched child is not signalled", () => {
  expect(world(`add(10, 1, 10, 5, True); add(20, 1, 20, 6)`)).toBe("ended")
})

test("a child of a PID that was recycled after it was tracked is not signalled, nor is the new holder", () => {
  expect(world(`add(10, 1, 10, 5, True); add(30, 10, 10, 6)
recycle[30] = {30: (7, 7, 99), 40: (30, 7, 100)}`)).toBe("ended 30")
})

test("a launched child whose identity cannot be read while it runs is uncertain and not signalled", () => {
  expect(world(`add(10, 1, 10, 5); lost.add(10)`)).toBe("uncertain")
})

test("a batch with one test file that does not compile still lists every other program", async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "suites-compile-"))
  await Bun.write(path.join(root, "cargo"), '#!/bin/sh\nstatus=0\nfor word in "$@"; do case $word in broken|--test=broken) status=101 ;; esac; done\n[ $status = 0 ] || exit $status\nfor word in "$@"; do case $word in --test=*) printf "%s\\n" "${word#--test=}" ;; --lib|--bins) printf "%s\\n" "${word#--}" ;; esac; done\n')
  await fs.chmod(path.join(root, "cargo"), 0o755)
  const compile = async (batch: string) => {
    const result = Bun.spawnSync(["python3", "-B", path.join(import.meta.dir, "suites.py"), "compile", path.join(root, "listing"), "x86_64-unknown-linux-gnu", batch], { env: { ...process.env, PATH: `${root}:${process.env.PATH}` }, stdout: "pipe", stderr: "pipe" })
    return { exit: result.exitCode, listed: (await Bun.file(path.join(root, "listing")).text()).split("\n").filter(Boolean), said: result.stdout.toString() }
  }
  const whole = await compile("--test one --test two")
  expect(whole.exit, "a batch that compiles").toBe(0)
  const broken = await compile("--test one --test broken --test two")
  expect(broken.listed).toEqual(["one", "two"])
  expect(broken.said).toContain("not compiled: --test=broken")
  expect(broken.exit).toBe(0)
  await fs.rm(root, { recursive: true })
})

test("changed Web pages run again only the programs that read them", () => {
  const code = 'import sys, os; sys.path.insert(0, sys.argv[1]); import suites; os.environ.update(SUITE_INPUTS="i", SUITE_WEB=sys.argv[2]); print([suites.carry_key(name) for name in ("runtime-connector_relay", "runtime-combined_pressure", "core-acp_runner")])'
  const keys = (web: string) => Bun.spawnSync(["python3", "-B", "-c", code, import.meta.dir, web], { stdout: "pipe" }).stdout.toString()
  expect(keys("one")).toBe("[{'inputs': 'i', 'web': 'one'}, {'inputs': 'i', 'web': 'one'}, {'inputs': 'i'}]\n")
  expect(keys("")).toBe("[None, None, {'inputs': 'i'}]\n")
  expect(keys("two")).toBe("[{'inputs': 'i', 'web': 'two'}, {'inputs': 'i', 'web': 'two'}, {'inputs': 'i'}]\n")
})
