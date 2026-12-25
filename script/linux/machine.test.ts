import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"

const mine = "11111111-2222-4333-8444-555555555555"
const other = "99999999-2222-4333-8444-555555555555"
const born = "2026-12-25 01:00:00.5 +0700 +07"

const podman = `#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path

root = Path(os.environ["FAKE_ROOT"])
state = json.loads((root / "state.json").read_text())
args = sys.argv[1:]
with (root / "podman.log").open("a") as log:
    log.write(" ".join(args).replace("\\n", " ") + "\\n")

def done(output="", status=0):
    (root / "state.json").write_text(json.dumps(state))
    if output:
        print(output)
    sys.exit(status)

if args[:2] == ["machine", "inspect"]:
    if "{{.Created}}" in args:
        done(state["created"])
    done(state["machine"] if "--format" in args else "{}")
if args[:2] == ["machine", "start"]:
    if state.get("start") == "fail":
        state["machine"] = "starting"
        done(status=125)
    if state.get("start") == "slow":
        (root / "starting").write_text("")
        time.sleep(1.5)
    state["machine"] = "running"
    state["guest"] = state.get("boots", state["guest"])
    done()
if args[:2] == ["machine", "stop"]:
    state["machine"] = "stopped"
    done()
if args[:2] == ["machine", "ssh"]:
    if args[3].startswith("cat "):
        done(state["guest"], 0 if state["guest"] is not None else 255)
    done()
if args[0] == "--connection":
    if args[2] == "run":
        state.update(state.get("during", {}))
    done()
sys.exit(97)
`

type State = { machine: string; guest: string | null; created: string; start?: "fail" | "slow"; boots?: string; during?: { machine?: string; guest?: string | null } }
type Setup = { state?: Partial<State>; marker?: string | null; host?: string | null; lock?: string; stubs?: Record<string, string> }

async function world(setup: Setup = {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-machine-"))
  const data = path.join(root, "home/.ycoding/data")
  const logs = path.join(root, "logs")
  const lock = path.join(data, "ycoding-release-x64.lock")
  await fs.mkdir(data, { recursive: true })
  await fs.mkdir(logs)
  for (const [name, body] of Object.entries({ podman, ...setup.stubs })) {
    await Bun.write(path.join(root, "bin", name), body)
    await fs.chmod(path.join(root, "bin", name), 0o755)
  }
  await Bun.write(path.join(root, "state.json"), JSON.stringify({ machine: "stopped", guest: mine, created: born, ...setup.state }))
  if (setup.marker !== null) await Bun.write(path.join(data, "ycoding-release-x64.id"), `${setup.marker ?? mine}\n`)
  if (setup.host !== null) await Bun.write(path.join(data, "ycoding-release-x64.host"), `${setup.host ?? born}\n`)
  if (setup.lock !== undefined) await Bun.write(lock, setup.lock)
  const options = { env: { ...process.env, HOME: path.join(root, "home"), FAKE_ROOT: root, PATH: `${path.join(root, "bin")}:${process.env.PATH}` }, stdout: "pipe", stderr: "pipe" } as const
  const command = (...images: string[]) => ["bash", path.join(import.meta.dir, "public.sh"), root, "0.4.7", "a", "b", logs, ...images]
  return {
    root, data, logs, lock,
    run: (...images: string[]) => {
      const result = Bun.spawnSync(command(...images), options)
      return { code: result.exitCode, said: result.stdout.toString() + result.stderr.toString() }
    },
    start: (...images: string[]) => Bun.spawn(command(...images), options),
    machine: async () => (await Bun.file(path.join(root, "state.json")).json() as State).machine,
    calls: async () => (await Bun.file(path.join(root, "podman.log")).text().catch(() => "")).split("\n").filter(Boolean),
    ours: async () => (await fs.readdir(data)).filter((name) => name.startsWith("ycoding-release-x64.lock")).sort(),
    read: (name: string) => Bun.file(path.join(logs, name)).text().catch(() => undefined),
  }
}

const darwin = test.skipIf(process.platform !== "darwin")
const using = async (setup: Setup, body: (fixture: Awaited<ReturnType<typeof world>>) => Promise<void>) => {
  const fixture = await world(setup)
  try {
    await body(fixture)
  } finally {
    await fs.rm(fixture.root, { recursive: true, force: true })
  }
}
const gone = () => `${Bun.spawnSync(["true"]).pid}\n`
const stops = (calls: string[]) => calls.filter((call) => call.startsWith("machine stop"))
const starts = (calls: string[]) => calls.filter((call) => call.startsWith("machine start"))

darwin.each(["", "abc\n", "12 34\n", "123\n456\n", "0\n", "99999999999999999999\n"])("a lock holding %j is refused and left as it is", (content) => using({ lock: content }, async (fixture) => {
  const result = fixture.run()
  expect(result.code).not.toBe(0)
  expect(result.said).toContain(fixture.lock)
  expect(await Bun.file(fixture.lock).text()).toBe(content)
  expect(await fixture.ours()).toEqual(["ycoding-release-x64.lock"])
  expect(await fixture.calls()).toEqual([])
}))

darwin("an unreadable lock is refused and left as it is", () => using({ lock: gone() }, async (fixture) => {
  await fs.chmod(fixture.lock, 0o000)
  const result = fixture.run()
  expect(result.code).not.toBe(0)
  expect(result.said).toContain("could not be read")
  expect(await fixture.ours()).toEqual(["ycoding-release-x64.lock"])
  expect(await fixture.calls()).toEqual([])
}))

darwin("a process check that fails is not a proof that the holder is gone", () => using({ lock: gone(), stubs: { ps: "#!/bin/sh\nexit 1\n" } }, async (fixture) => {
  const before = await Bun.file(fixture.lock).text()
  const result = fixture.run()
  expect(result.code).not.toBe(0)
  expect(result.said).toContain("could not be checked")
  expect(await Bun.file(fixture.lock).text()).toBe(before)
  expect(await fixture.ours()).toEqual(["ycoding-release-x64.lock"])
}))

darwin("a living holder is busy and nothing of this attempt stays", () => using({ lock: `${process.pid}\n` }, async (fixture) => {
  expect(fixture.run().said).toContain("In use")
  expect(await Bun.file(fixture.lock).text()).toBe(`${process.pid}\n`)
  expect(await fixture.ours()).toEqual(["ycoding-release-x64.lock"])
}))

darwin("a holder that is gone is taken over and the lock is released at the end", () => using({ lock: gone() }, async (fixture) => {
  const result = fixture.run()
  expect(result.code, result.said).toBe(0)
  expect(await fixture.ours()).toEqual([])
}))

darwin("another attempt's takeover folder stays and nothing of this one does", () => using({ lock: gone() }, async (fixture) => {
  await fs.mkdir(`${fixture.lock}.takeover`)
  expect(fixture.run().code).not.toBe(0)
  expect(await fixture.ours()).toEqual(["ycoding-release-x64.lock", "ycoding-release-x64.lock.takeover"])
}))

darwin("a lock that changed during the takeover is refused and kept", () => using({ lock: gone(), stubs: { mkdir: `#!/bin/sh\ncase $1 in *.takeover) echo 424242 >"\${1%.takeover}" ;; esac\nexec /bin/mkdir "$@"\n` } }, async (fixture) => {
  const result = fixture.run()
  expect(result.code).not.toBe(0)
  expect(result.said).toContain("changed")
  expect(await Bun.file(fixture.lock).text()).toBe("424242\n")
  expect(await fixture.ours()).toEqual(["ycoding-release-x64.lock"])
}))

darwin("of two attempts at once on a stale lock exactly one runs", () => using({ lock: gone(), state: { start: "slow" } }, async (fixture) => {
  const attempts = [fixture.start(), fixture.start()]
  expect((await Promise.all(attempts.map((attempt) => attempt.exited))).filter((code) => code === 0)).toHaveLength(1)
  expect(starts(await fixture.calls())).toHaveLength(1)
  expect(await fixture.ours()).toEqual([])
}), 30_000)

darwin.each([
  ["no marker", { marker: null }],
  ["a marker that is not one ID", { marker: `${mine}\n${mine}` }],
  ["no recorded host identity", { host: null }],
  ["a machine created at another time", { state: { created: "2026-12-25 02:00:00 +0700 +07" } }],
  ["a machine that is starting", { state: { machine: "starting" } }],
])("%s: the machine is not started", (_, setup) => using(setup, async (fixture) => {
  expect(fixture.run().code).not.toBe(0)
  expect([...starts(await fixture.calls()), ...stops(await fixture.calls())]).toEqual([])
}))

darwin("a machine this check started is stopped again and the ID read inside is recorded", () => using({}, async (fixture) => {
  const result = fixture.run("x:1")
  expect(result.code, result.said).toBe(0)
  expect([await fixture.machine(), stops(await fixture.calls()).length]).toEqual(["stopped", 1])
  expect(await fixture.read("machine.id")).toBe(`${mine}\n`)
  expect(await fixture.read("cleanup.ok")).toBe("")
}))

darwin("a machine that ran before stays running", () => using({ state: { machine: "running" } }, async (fixture) => {
  const result = fixture.run("x:1")
  expect(result.code, result.said).toBe(0)
  expect([await fixture.machine(), stops(await fixture.calls()).length]).toEqual(["running", 0])
}))

darwin.each([
  ["a failed start", { state: { start: "fail" as const } }, "starting"],
  ["a start that brings up another machine", { state: { boots: other } }, "running"],
])("%s is never stopped and its state is named", (_, setup, left) => using(setup, async (fixture) => {
  const result = fixture.run("x:1")
  expect(result.code).not.toBe(0)
  expect(result.said).toContain(`was not stopped and is now ${left}`)
  expect([await fixture.machine(), stops(await fixture.calls()).length]).toEqual([left, 0])
  expect(await fixture.ours()).toEqual([])
}))

darwin("TERM during the start leaves the machine alone, says so and releases the lock", () => using({ state: { start: "slow" } }, async (fixture) => {
  const running = fixture.start("x:1")
  while (!(await Bun.file(path.join(fixture.root, "starting")).exists()) && running.exitCode === null) await Bun.sleep(20)
  running.kill("SIGTERM")
  expect(await running.exited).not.toBe(0)
  expect(await new Response(running.stderr as ReadableStream).text()).toContain("was not stopped and is now running")
  expect(stops(await fixture.calls())).toEqual([])
  expect(await fixture.ours()).toEqual([])
}), 30_000)

darwin.each([
  ["stopped meanwhile", "running", { machine: "stopped" }],
  ["answers with no ID at the end", "running", { guest: null }],
  ["answers with another ID at the end", "running", { guest: other }],
  ["answers with no ID at the end after this check started it", "stopped", { guest: null }],
  ["answers with a malformed ID at the end after this check started it", "stopped", { guest: "x" }],
  ["answers with another ID at the end after this check started it", "stopped", { guest: other }],
])("a machine that %s fails the check and is not stopped", (_, machine, during) => using({ state: { machine, during } }, async (fixture) => {
  expect(fixture.run("x:1").code).not.toBe(0)
  expect(stops(await fixture.calls())).toEqual([])
  expect(await fixture.read("cleanup.ok")).toBeUndefined()
}))

async function guestSystem(installer: string, libc = "glibc 2.36") {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-refusal-"))
  const stubs = {
    "apt-get": "#!/bin/sh\nexit 0\n",
    getconf: `#!/bin/sh\necho '${libc}'\n`,
    curl: `#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done\ncp "${root}/served" "$2"\n`,
    sha256sum: "#!/bin/sh\nexec /usr/bin/shasum -a 256 \"$@\"\n",
    cat: `#!/bin/sh\nif [ "$1" = /etc/os-release ]; then printf 'ID=debian\\nVERSION_ID="12"\\n'; else exec /bin/cat "$@"; fi\n`,
    uname: "#!/bin/sh\necho x86_64\n",
  }
  for (const [name, body] of Object.entries(stubs)) {
    await Bun.write(path.join(root, "bin", name), body)
    await fs.chmod(path.join(root, "bin", name), 0o755)
  }
  await Bun.write(path.join(root, "served"), installer)
  const sha = new Bun.CryptoHasher("sha256").update(installer).digest("hex")
  const result = Bun.spawnSync(["bash", path.join(import.meta.dir, "journey.sh"), "refusal"], { env: { ...process.env, PATH: `${path.join(root, "bin")}:${process.env.PATH}`, BUILD_VERSION: "0.4.7", INSTALLER_SHA256: sha, TMPDIR: root }, stdout: "pipe", stderr: "pipe" })
  await fs.rm(root, { recursive: true, force: true })
  return { code: result.exitCode, said: result.stdout.toString() + result.stderr.toString() }
}
const refusing = 'echo "YCoding for Linux needs glibc 2.38 or newer; this system has glibc 2.36." >&2\nexit 1\n'
const proofLine = "PASS public: a system with glibc 2.36 is refused by the published installer"

darwin("the published installer refusing on glibc 2.36 and leaving nothing is the proof", async () => {
  const result = await guestSystem(refusing)
  expect(result.code, result.said).toBe(0)
  expect(result.said).toContain(proofLine)
  expect(result.said).toContain("GUEST debian 12 x86_64\n")
})

darwin.each([
  ["installs a file", `mkdir -p "$HOME/.ycoding/bin"\n${refusing}`, "glibc 2.36"],
  ["leaves a temporary file", `mktemp "$TMPDIR/ycoding-install.XXXXXX" >/dev/null\n${refusing}`, "glibc 2.36"],
  ["exits 0", 'echo "YCoding for Linux needs glibc 2.38 or newer; this system has glibc 2.36."\n', "glibc 2.36"],
  ["names no version", 'echo "unsupported system" >&2\nexit 1\n', "glibc 2.36"],
  ["runs on a newer system", refusing, "glibc 2.38"],
])("an installer that %s gives no proof", async (_, installer, libc) => {
  const result = await guestSystem(installer, libc)
  expect(result.code).not.toBe(0)
  expect(result.said).not.toContain(proofLine)
})

darwin("the public check runs Debian 12 by digest as a refusal", () => using({}, async (fixture) => {
  const result = fixture.run("debian:12")
  expect(result.code, result.said).toBe(0)
  const run = (await fixture.calls()).find((call) => call.includes(" run "))!
  expect(run).toMatch(/docker\.io\/library\/debian@sha256:[0-9a-f]{64} bash \/source\/script\/linux\/journey\.sh refusal$/)
  expect(await fixture.read("linux-debian-12.exit")).toBe("0\n")
  expect(await fixture.read("linux-debian-12.log")).toEndWith("CLEANUP: this run's containers are gone and the machine is as it was found\n")
}))

darwin("a check that could not clean up writes no cleanup line", () => using({ state: { during: { guest: null } } }, async (fixture) => {
  expect(fixture.run("debian:12").code).not.toBe(0)
  expect(await fixture.read("linux-debian-12.log")).not.toContain("CLEANUP")
}))

const pidstart = path.join(import.meta.dir, "pidstart.py")
const python = Bun.which("python3")!

async function hypervisor(setup: { qemu?: string; journey?: number; changed?: number; unreadable?: boolean } = {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-vm-"))
  const output = path.join(root, "output")
  const source = path.join(root, "source")
  await Bun.write(path.join(source, "script/kept"), "x")
  for (const name of ["package-0.4.7", "fixture-0.4.8"]) await Bun.write(path.join(output, name, "kept"), "x")
  await Bun.write(path.join(output, "vm-debian-13/console.log"), "earlier evidence\n")
  const stubs: Record<string, string> = {
    "qemu-system-x86_64": `#!/bin/bash\nexec >/dev/null 2>&1\ntrap '${setup.qemu ?? ""}exit 0' TERM\n"${python}" -B "${pidstart}" start $$ >"${root}/qemu.start"\necho $$ >"${root}/qemu.pid"\nfor _ in $(seq 1 600); do sleep 0.1; done\n`,
    curl: `#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done\ncase $2 in *SUMS) printf '%s  debian-13-genericcloud-amd64.qcow2\\n' "$(printf image | shasum -a 512 | awk '{print $1}')" >"$2" ;; *) printf image >"$2" ;; esac\n`,
    hdiutil: "#!/bin/sh\nexit 0\n",
    "qemu-img": "#!/bin/sh\nexit 0\n",
    "ssh-keygen": "#!/bin/sh\nwhile [ \"$1\" != -f ]; do shift; done\necho key >\"$2\"\necho pub >\"$2.pub\"\n",
    ssh: `#!/bin/sh\ncat >/dev/null 2>&1\ncase "$*" in *journey.sh*) while [ ! -s "${root}/qemu.pid" ]; do sleep 0.05; done; exit ${setup.journey ?? 0} ;; esac\n`,
    python3: `#!/bin/bash
case "$3" in
  start) ${setup.unreadable ? "exit 2" : ":"} ;;
  signal) n=$(($(cat "${root}/signals" 2>/dev/null || echo 0) + 1)); echo $n >"${root}/signals"
    if [ "$n" = "${setup.changed ?? 0}" ]; then
      micro=$(printf %06d $(((10#\${5#*.} + 1) % 1000000)))
      exec "${python}" -B "$2" signal "$4" "\${5%.*}.$micro" "$6"
    fi ;;
esac
exec "${python}" "$@"
`,
  }
  for (const [name, body] of Object.entries(stubs)) {
    await Bun.write(path.join(root, "bin", name), body)
    await fs.chmod(path.join(root, "bin", name), 0o755)
  }
  const options = { env: { ...process.env, PATH: `${path.join(root, "bin")}:${process.env.PATH}` }, stdout: "pipe", stderr: "pipe" } as const
  return {
    root, output,
    run: () => {
      const result = Bun.spawnSync(["bash", path.join(import.meta.dir, "vm.sh"), source, output, "0.4.7", "debian-13"], options)
      return { code: result.exitCode, said: result.stdout.toString() + result.stderr.toString() }
    },
    folders: async () => (await fs.readdir(output)).filter((name) => name.startsWith("vm-")).sort(),
    qemu: async () => Number(await Bun.file(path.join(root, "qemu.pid")).text()),
    end: async () => {
      const [pid, started] = await Promise.all(["qemu.pid", "qemu.start"].map(async (name) => (await Bun.file(path.join(root, name)).text()).trim()))
      Bun.spawnSync([python, "-B", pidstart, "signal", pid!, started!, "KILL"])
    },
    disks: async () => Array.fromAsync(new Bun.Glob("vm-debian-13.*/disk.qcow2").scan({ cwd: output })),
  }
}
const alive = (pid: number) => Bun.spawnSync(["kill", "-0", String(pid)]).exitCode === 0

darwin("each run gets its own folder, keeps earlier evidence and ends its own QEMU", async () => {
  const fixture = await hypervisor()
  expect(fixture.run().code).toBe(0)
  const first = await fixture.qemu()
  expect(fixture.run().code).toBe(0)
  expect(await fixture.folders()).toHaveLength(3)
  expect(await Bun.file(path.join(fixture.output, "vm-debian-13/console.log")).text()).toBe("earlier evidence\n")
  expect([alive(first), alive(await fixture.qemu())]).toEqual([false, false])
  await fs.rm(fixture.root, { recursive: true, force: true })
}, 30_000)

darwin("a QEMU that ends late is waited for", async () => {
  const fixture = await hypervisor({ qemu: 'sleep 2; ' })
  expect(fixture.run().code).toBe(0)
  expect(alive(await fixture.qemu())).toBe(false)
  await fs.rm(fixture.root, { recursive: true, force: true })
}, 30_000)

darwin("a failed journey still ends QEMU", async () => {
  const fixture = await hypervisor({ journey: 1 })
  expect(fixture.run().code).not.toBe(0)
  expect(alive(await fixture.qemu())).toBe(false)
  await fs.rm(fixture.root, { recursive: true, force: true })
}, 30_000)

darwin.each([
  ["a process whose start differs only within the same second", { changed: 1 }],
  ["a process whose start cannot be read", { unreadable: true }],
  ["a process that changes between the first and the second signal", { changed: 2, qemu: "sleep 100; " }],
] as const)("%s is not signalled and the run fails", async (_, setup) => {
  const fixture = await hypervisor(setup)
  const result = fixture.run()
  while (!(await Bun.file(path.join(fixture.root, "qemu.pid")).exists())) await Bun.sleep(50)
  const pid = await fixture.qemu()
  const running = alive(pid)
  await fixture.end()
  expect(result.code).not.toBe(0)
  expect(result.said).toContain(`PID ${pid}`)
  expect(running).toBe(true)
  await fs.rm(fixture.root, { recursive: true, force: true })
}, 90_000)

darwin("a QEMU that ignores the first signal is checked again and ended", async () => {
  const fixture = await hypervisor({ qemu: "sleep 100; " })
  expect(fixture.run().code).toBe(0)
  expect(alive(await fixture.qemu())).toBe(false)
  await fs.rm(fixture.root, { recursive: true, force: true })
}, 90_000)

darwin("a start time is numeric to the microsecond and another one is refused", async () => {
  const child = Bun.spawn(["sleep", "30"])
  const ask = (...words: string[]) => Bun.spawnSync([python, "-B", pidstart, ...words])
  const started = ask("start", String(child.pid)).stdout.toString().trim()
  expect(started).toMatch(/^[0-9]+\.[0-9]{6}$/)
  const [seconds, micro] = started.split(".")
  const other = `${seconds}.${String((Number(micro) + 1) % 1_000_000).padStart(6, "0")}`
  expect([ask("signal", String(child.pid), other, "KILL").exitCode, alive(child.pid)]).toEqual([2, true])
  expect(ask("signal", String(child.pid), "", "KILL").exitCode).toBe(2)
  expect(ask("signal", String(child.pid), started, "KILL").exitCode).toBe(0)
  await child.exited
  expect(ask("signal", String(child.pid), started, "KILL").exitCode).toBe(1)
})
