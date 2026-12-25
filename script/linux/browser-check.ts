import fs from "node:fs/promises"
import path from "node:path"

export const statement = "local Web app and local relay, built from the release source; the hosted ones were not tested"
export const reply = "Fixture reply from the local test provider."

export type Workspace = {
  show(session: string, device: string): Promise<void>
  replies(): Promise<number>
  send(text: string): Promise<void>
  screenshot(): Promise<void>
  close(): Promise<void>
}

export type Relay = {
  port: number
  enroll(): Promise<{ enrollmentID: string; code: string }>
  online(device: string): Promise<boolean>
  stop(): Promise<void>
}

export type Input = {
  source: string
  output: string
  version: string
  image: string
  machine: string
  owner: string
  scratch: string
  environment: Record<string, string>
  relay: (scratch: string) => Promise<Relay>
  browser: (relay: Relay, scratch: string) => Promise<Workspace>
  limits: { connect: number; step: number; cleanup: number }
  signal: AbortSignal
}

export async function check(input: Input) {
  const run = crypto.randomUUID()
  const name = `ycoding-release-browser-${input.image.replace(":", "-")}-${run.slice(0, 8)}`
  const pod = [Bun.which("podman", { PATH: process.env.PATH }) ?? "podman", "--connection", `${input.machine}-root`]
  const cleanups: { label: string; run: () => Promise<unknown> }[] = []
  const asking = new Set<Bun.Subprocess>()
  let environment = input.environment
  let refused = false

  const within = <T>(what: string, milliseconds: number, work: Promise<T>) => {
    const timer = Promise.withResolvers<never>()
    const stop = () => timer.reject(new Error(`Interrupted while waiting for ${what}`))
    const deadline = setTimeout(() => timer.reject(new Error(`Timed out waiting for ${what}`)), milliseconds)
    input.signal.addEventListener("abort", stop, { once: true })
    if (input.signal.aborted) stop()
    return Promise.race([work, timer.promise]).finally(() => {
      clearTimeout(deadline)
      input.signal.removeEventListener("abort", stop)
    })
  }

  const left = (what: string, deadline: number) => {
    const milliseconds = deadline - Date.now()
    if (milliseconds <= 0) throw new Error(`Timed out waiting for ${what}`)
    return milliseconds
  }

  const until = async (what: string, ready: () => Promise<boolean>) => {
    const deadline = Date.now() + input.limits.step
    while (Date.now() < deadline) {
      if (await within(what, deadline - Date.now(), ready())) return
      await within(what, input.limits.step, Bun.sleep(100))
    }
    throw new Error(`Timed out waiting for ${what}`)
  }

  const ask = async (...args: string[]) => {
    const asked = Bun.spawn([...pod, ...args], { stdout: "pipe", stderr: "inherit", env: environment })
    asking.add(asked)
    const reader = asked.stdout.pipeThrough(new TextDecoderStream()).getReader()
    const collect = async () => {
      let said = ""
      while (true) {
        const chunk = await reader.read()
        if (chunk.done) return { code: await asked.exited, said: said.trim() }
        said = (said + chunk.value).slice(-65_536)
      }
    }
    const late = Promise.withResolvers<never>()
    const timer = setTimeout(() => late.reject(new Error(`podman ${args[0]} did not end within ${input.limits.cleanup}ms`)), input.limits.cleanup * 0.8)
    return await Promise.race([collect(), late.promise]).then(
      (answer) => {
        asking.delete(asked)
        return answer
      },
      async (error: unknown) => {
        asked.kill("SIGKILL")
        const ended = await Promise.race([asked.exited.then(() => true), Bun.sleep(input.limits.cleanup * 0.1).then(() => false)])
        if (ended) asking.delete(asked)
        void reader.cancel()
        throw Object.assign(new Error(`${error instanceof Error ? error.message : String(error)}${ended ? "" : `, and PID ${asked.pid} may still run`}`), { name: "Uncertain" })
      },
    ).finally(() => clearTimeout(timer))
  }

  const exists = async (container: string) => {
    const code = (await ask("container", "exists", container)).code
    if (code !== 0 && code !== 1) throw new Error(`podman could not say whether ${container} exists (exit ${code})`)
    return code === 0
  }

  const removeContainer = async (scratch: string) => {
    const id = (await Bun.file(path.join(scratch, "container.id")).text().catch(() => "")).trim()
    if (!await exists(id || name)) return
    if (!id) throw Object.assign(new Error(`${name} exists but this run recorded no ID for it, so it was not removed`), { name: refused ? "Foreign" : "Error" })
    const found = await ask("inspect", id, "--format", `{{.Id}}|{{index .Config.Labels "ycoding.release.browser"}}`)
    if (found.code !== 0 || found.said !== `${id}|${run}`) throw new Error(`Container ${id} is not the one this run started, so it was not removed`)
    if ((await ask("rm", "-f", "--ignore", id)).code !== 0) throw new Error(`podman rm of ${name} failed`)
  }

  const flow = async () => {
    const scratch = await fs.mkdtemp(`${input.scratch}-`)
    const made = await fs.lstat(scratch)
    cleanups.push({ label: "scratch folder", run: async () => {
      if (uncertain || asking.size) throw new Error(`kept ${scratch}, because an earlier end is not confirmed`)
      const now = await fs.lstat(scratch)
      if (!now.isDirectory() || now.dev !== made.dev || now.ino !== made.ino) throw new Error(`${scratch} was replaced, so it was not removed`)
      await fs.rm(scratch, { recursive: true })
    } })
    const home = path.join(scratch, "home")
    const temporary = path.join(scratch, "tmp")
    await fs.mkdir(home)
    await fs.mkdir(temporary)
    environment = { ...input.environment, HOME: home, TMPDIR: temporary }
    const starting = input.relay(scratch)
    const unlessUncertain = (error: unknown) => {
      if (error instanceof Error && error.name === "Uncertain") throw error
    }
    cleanups.push({ label: "local relay", run: () => starting.then((relay) => relay.stop(), unlessUncertain) })
    const relay = await within("the local relay to start", input.limits.connect, starting)
    const enrollment = await within("the enrollment", input.limits.step, relay.enroll())
    cleanups.push({ label: `container ${name}`, run: () => removeContainer(scratch) })
    const container = Bun.spawn([...pod, "run", "--rm", "-i", "--name", name, "--label", input.owner, "--label", `ycoding.release.browser=${run}`, "--cidfile", path.join(scratch, "container.id"), "--init", "--platform", "linux/amd64",
      "--add-host", "github.com:127.0.0.1", "--add-host", "api.github.com:127.0.0.1",
      "-v", `${input.source}:/source:ro`, "-v", `${input.output}:/packages:ro`,
      "-e", `BUILD_VERSION=${input.version}`, "-e", `RELAY_PORT=${relay.port}`, "-e", `ENROLLMENT_ID=${enrollment.enrollmentID}`, "-e", `ENROLLMENT_CODE=${enrollment.code}`,
      `docker.io/library/${input.image}`, "bash", "/source/script/linux/journey.sh", "browser"], { stdin: "pipe", stdout: "pipe", stderr: "inherit", env: environment })
    cleanups.push({ label: "podman client", run: async () => {
      container.kill("SIGKILL")
      refused = await container.exited === 125
    } })
    const reader = container.stdout.pipeThrough(new TextDecoderStream()).getReader()
    cleanups.push({ label: "container output", run: () => reader.cancel() })
    const connected = async () => {
      const what = "the installed package to connect"
      const deadline = Date.now() + input.limits.connect
      let seen = ""
      while (true) {
        const chunk = await within(what, left(what, deadline), reader.read())
        if (chunk.done) throw new Error("The package container ended before it connected")
        process.stdout.write(chunk.value)
        seen = (seen + chunk.value).slice(-65536)
        const found = /^BROWSER (\S+) (\S+)$/m.exec(seen)
        if (found) return found
      }
    }
    const [, session, device] = await connected()
    await until("the relay to report the device online", () => relay.online(device!))
    const opening = input.browser(relay, scratch)
    cleanups.push({ label: "browser", run: () => opening.then((workspace) => workspace.close(), unlessUncertain) })
    const workspace = await within("Chrome to start", input.limits.step, opening)
    await within("the workspace page", input.limits.step, workspace.show(session!, device!))
    await until("the Session from the journey in the workspace", async () => await workspace.replies() > 0)
    const before = await within("the reply count", input.limits.step, workspace.replies())
    await within("sending the message", input.limits.step, workspace.send("Say hello from the browser."))
    await until("the reply to the message sent in the browser", async () => await workspace.replies() > before)
    await within("the screenshot", input.limits.step, workspace.screenshot())
    container.stdin.end()
    const drain = async () => {
      const what = "the package container to finish"
      const deadline = Date.now() + input.limits.connect
      while (true) {
        const chunk = await within(what, left(what, deadline), reader.read())
        if (chunk.done) return
        process.stdout.write(chunk.value)
      }
    }
    await drain()
    if (await within("the package container to exit", input.limits.step, container.exited) !== 0) throw new Error("The package container failed")
  }

  const leftovers: string[] = []
  let uncertain = false
  const failure = await flow().then(() => undefined, (error: unknown) => error)
  for (const cleanup of cleanups.reverse()) {
    const timer = Promise.withResolvers<never>()
    const deadline = setTimeout(() => timer.reject(new Error("timed out")), input.limits.cleanup)
    await Promise.race([cleanup.run(), timer.promise]).catch((error: unknown) => {
      uncertain ||= !(error instanceof Error && error.name === "Foreign")
      leftovers.push(`${cleanup.label}: ${error instanceof Error ? error.message : String(error)}`)
    })
    clearTimeout(deadline)
  }
  for (const leftover of leftovers) console.error(`Cleanup failed: ${leftover}`)
  if (failure !== undefined) throw failure
  if (leftovers.length) throw new Error(`Cleanup failed: ${leftovers.join("; ")}`)
}
