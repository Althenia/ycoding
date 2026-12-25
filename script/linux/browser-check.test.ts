import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { check, type Input, type Relay, type Workspace } from "./browser-check"

const podman = `#!/bin/sh
echo "$*" >>"$FAKE_PODMAN_LOG"
echo "\${HOST_SENTINEL:-absent} $HOME" >>"$FAKE_PODMAN_LOG.env"
case "$3" in
  run) [ -n "$FAKE_PODMAN_TAKEN" ] && exit 125
    previous=; for word in "$@"; do
      [ "$previous" = --cidfile ] && printf c0ffee >"$word"
      case $word in ycoding.release.browser=*) echo "\${word#*=}" >"$FAKE_PODMAN_LOG.label" ;; esac
      previous=$word
    done
    [ "$FAKE_PODMAN_READ" = silent ] && exec sleep 30; echo "BROWSER ses_1 dev_1"; cat >/dev/null
    [ "$FAKE_PODMAN_READ" = endless ] && while :; do echo talking; sleep 0.05; done
    [ "$FAKE_PODMAN_READ" = finishing ] && for line in 1 2 3; do echo "finishing $line"; sleep 0.05; done
    exit 0 ;;
  container) exit "\${FAKE_PODMAN_EXISTS:-0}" ;;
  inspect) echo "\${FAKE_PODMAN_ID:-c0ffee}|\${FAKE_PODMAN_LABEL:-$(cat "$FAKE_PODMAN_LOG.label" 2>/dev/null)}" ;;
  rm) [ -n "$FAKE_PODMAN_HANG" ] && { echo $$ >"$FAKE_PODMAN_LOG.hung"; exec sleep 8; }
    exit "\${FAKE_PODMAN_REMOVE:-0}" ;;
  *) echo "unexpected podman $*" >&2; exit 97 ;;
esac
`

function alive(pid: number) {
  try {
    process.kill(pid, 0)
    return true
  } catch {
    return false
  }
}

async function run(environment: Record<string, string>, browser?: Input["browser"], signal = new AbortController().signal, during?: (scratch: string, root: string) => Promise<void>, fail: { relay?: boolean; browser?: boolean } = {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-browser-check-"))
  await Bun.write(path.join(root, "podman"), podman)
  await fs.chmod(path.join(root, "podman"), 0o755)
  const log = path.join(root, "podman.log")
  const saved = { ...process.env }
  const passed = { PATH: `${root}:${saved.PATH}`, FAKE_PODMAN_LOG: log, ...environment }
  Object.assign(process.env, passed, { HOST_SENTINEL: "host-secret" })
  const done: string[] = []
  const replies = [1, 1, 2]
  const relay: Relay = {
    port: 1,
    enroll: async () => ({ enrollmentID: "enr", code: "code" }),
    online: async () => true,
    stop: async () => {
      const hung = Number(await Bun.file(`${log}.hung`).text().catch(() => ""))
      if (hung) done.push(alive(hung) ? "removal still running" : "removal ended")
      if (fail.relay) throw new Error("the relay did not end")
      done.push("relay")
    },
  }
  const workspace: Workspace = {
    show: async () => {},
    replies: async () => replies.shift() ?? 2,
    send: async () => {},
    screenshot: async () => {},
    close: async () => {
      if (fail.browser) throw new Error("Chrome did not end")
      done.push("browser")
    },
  }
  let made = ""
  const failure = await check({
    environment: passed,
    source: root,
    output: root,
    version: "0.4.7",
    image: "debian:13",
    machine: "ycoding-release-x64",
    owner: "ycoding.release.output=x",
    scratch: path.join(root, "scratch"),
    relay: async (scratch) => {
      await fs.mkdir(scratch, { recursive: true })
      made = scratch
      return relay
    },
    browser: browser ?? (async () => {
      await during?.(made, root)
      return workspace
    }),
    limits: { connect: 2_000, step: 2_000, cleanup: 2_000 },
    signal,
  }).then(() => undefined, (error: Error) => error.message)
  const calls = (await Bun.file(log).text().catch(() => "")).split("\n").filter(Boolean)
  const scratch = (await fs.readdir(root)).some((name) => name.startsWith("scratch"))
  const victim = await Bun.file(path.join(root, "victim/kept")).exists()
  const seen = (await Bun.file(`${log}.env`).text().catch(() => "")).split("\n").filter(Boolean)
  Object.assign(process.env, saved)
  delete process.env.HOST_SENTINEL
  delete process.env.FAKE_PODMAN_READ
  for (const name of ["HANG", "REMOVE", "TAKEN", "EXISTS", "ID", "LABEL"]) delete process.env[`FAKE_PODMAN_${name}`]
  await fs.rm(root, { recursive: true, force: true })
  return { failure, calls, scratch, done, victim, seen, root, home: saved.HOME }
}

const removed = (calls: string[]) => expect(calls).toContain("--connection ycoding-release-x64-root rm -f --ignore c0ffee")
const untouched = (calls: string[]) => expect(calls.filter((call) => call.includes(" rm "))).toEqual([])

test("a passing check removes its container by recorded ID, the browser, the relay and its scratch folder", async () => {
  const result = await run({})
  expect(result.failure).toBeUndefined()
  removed(result.calls)
  expect(result.done).toEqual(["browser", "relay"])
  expect(result.scratch).toBe(false)
})

test("a reader that never answers ends at the limit and everything is removed", async () => {
  const result = await run({ FAKE_PODMAN_READ: "silent" })
  expect(result.failure).toContain("Timed out waiting for the installed package to connect")
  removed(result.calls)
  expect(result.done).toEqual(["relay"])
  expect(result.scratch).toBe(false)
})

test("a container that finishes talking within the limit passes", async () => {
  const result = await run({ FAKE_PODMAN_READ: "finishing" })
  expect(result.failure).toBeUndefined()
  removed(result.calls)
  expect(result.done).toEqual(["browser", "relay"])
})

test("a container that never stops talking ends at one limit and everything is removed", async () => {
  const result = await run({ FAKE_PODMAN_READ: "endless" })
  expect(result.failure).toBe("Timed out waiting for the package container to finish")
  removed(result.calls)
  expect(result.done).toEqual(["browser", "relay"])
  expect(result.scratch).toBe(false)
}, 15_000)

test("Chrome failing to start reports that error, also when the container removal fails too", async () => {
  const result = await run({ FAKE_PODMAN_REMOVE: "1" }, async () => {
    throw new Error("Chrome did not start")
  })
  expect(result.failure).toBe("Chrome did not start")
  removed(result.calls)
  expect(result.done).toEqual(["relay"])
})

test("an interrupt during the check removes the container and the relay", async () => {
  const interrupted = new AbortController()
  const result = await run({}, async () => {
    interrupted.abort()
    return new Promise<Workspace>(() => {})
  }, interrupted.signal)
  expect(result.failure).toContain("Interrupted while waiting for Chrome to start")
  removed(result.calls)
  expect(result.done).toEqual(["relay"])
})

test("a foreign container that holds the name is refused and left alone", async () => {
  const result = await run({ FAKE_PODMAN_TAKEN: "1" })
  expect(result.failure).toContain("ended before it connected")
  untouched(result.calls)
  expect(result.scratch).toBe(false)
})

test.each([
  ["another ID", { FAKE_PODMAN_ID: "deadbeef" }],
  ["another run's label", { FAKE_PODMAN_LABEL: "other" }],
] as const)("a container with %s is refused and left alone", async (_, environment) => {
  const result = await run(environment)
  expect(result.failure).toContain("is not the one this run started")
  untouched(result.calls)
})

test("a container that is already gone needs no removal", async () => {
  const result = await run({ FAKE_PODMAN_EXISTS: "1" })
  expect(result.failure).toBeUndefined()
  untouched(result.calls)
})

test.each([
  ["a symlink", async (scratch: string, root: string) => {
    await fs.rm(scratch, { recursive: true })
    await fs.symlink(path.join(root, "victim"), scratch)
  }],
  ["another folder", async (scratch: string) => {
    await fs.rename(scratch, `${scratch}-moved`)
    await fs.mkdir(scratch)
  }],
] as const)("a scratch folder replaced by %s is left alone and the check fails", async (_, replace) => {
  const result = await run({}, undefined, undefined, async (scratch, root) => {
    await Bun.write(path.join(root, "victim/kept"), "x")
    await replace(scratch, root)
  })
  expect(result.failure).toContain("scratch folder")
  expect([result.scratch, result.victim]).toEqual([true, true])
})

test("a scratch folder that was already there stays", async () => {
  const result = await run({}, undefined, undefined, async (_, root) => {
    await Bun.write(path.join(root, "scratch/kept"), "x")
  })
  expect(result.failure).toBeUndefined()
  expect(result.scratch).toBe(true)
})

test("podman gets no value of the caller's environment and a home inside the scratch folder", async () => {
  const result = await run({})
  expect(result.failure).toBeUndefined()
  expect(result.seen.length).toBeGreaterThan(0)
  for (const line of result.seen) {
    expect(line.split(" ")[0]).toBe("absent")
    expect(line.split(" ")[1]).toStartWith(path.join(result.root, "scratch-"))
  }
})

test.each(["relay", "browser"] as const)("a %s whose end is not confirmed keeps the scratch folder, names it and fails", async (part) => {
  const result = await run({}, undefined, undefined, undefined, { [part]: true })
  expect(result.failure).toContain("did not end")
  expect(result.failure).toContain(`kept ${path.join(result.root, "scratch-")}`)
  expect(result.scratch).toBe(true)
})

test("a Chrome that failed to start and may still run keeps the scratch folder", async () => {
  const result = await run({}, async () => {
    throw Object.assign(new Error("Chrome (PID 1) did not end"), { name: "Uncertain" })
  })
  expect(result.failure).toContain("did not end")
  expect(result.scratch).toBe(true)
})

test("a podman command that never ends is ended at the limit before anything else is cleaned, and the folder stays", async () => {
  const result = await run({ FAKE_PODMAN_HANG: "1" })
  expect(result.done).toEqual(["browser", "removal ended", "relay"])
  expect(result.failure).toContain("kept")
  expect(result.scratch).toBe(true)
}, 30_000)
