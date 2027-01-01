import { requireIsolatedMac } from "./isolation"
import { snapshot, summarize, window } from "./resources"

export type Status = {
  state: string
  generation?: string
  control?: string
  reason?: string
  cleanup?: string
  task?: { intent: number, outcome?: string, pendingDecisions: number, step?: string }
}

export function isStatus(value: unknown): value is Status {
  return typeof value === "object" && value !== null && "state" in value && typeof value.state === "string"
}

export type Action = "steer" | "pause" | "resume" | "stop_action" | "stop"

const expectedState: Record<Action, (before: Status) => string> = {
  steer: (before) => before.state,
  pause: () => "paused",
  resume: () => "active",
  stop_action: () => "active",
  stop: () => "stopped",
}

const bumps: Record<Action, number | null> = { steer: 1, pause: 1, resume: 0, stop_action: 1, stop: null }

export function violations(before: Status, action: Action, after: Status) {
  const found: string[] = []
  if (after.generation !== before.generation) found.push(`${action}: generation changed`)
  const state = expectedState[action](before)
  if (after.state !== state) found.push(`${action}: state ${after.state}, expected ${state}`)
  const bump = bumps[action]
  const was = before.task?.intent
  const now = after.task?.intent
  if (bump !== null && was !== undefined && now !== was + bump) {
    found.push(`${action}: intent ${was} -> ${now ?? "-"}, expected ${was + bump}`)
  }
  if (action === "pause" && after.reason !== "user_takeover") found.push(`pause: reason ${after.reason}, expected user_takeover`)
  if (after.task?.outcome === "verified" && before.task?.outcome !== "verified") {
    found.push(`${action}: outcome ${before.task?.outcome ?? "-"} -> verified without a new observation`)
  }
  return found
}

export function cycleViolations(cycle: number, previous: string | undefined, started: Status, stopped: Status) {
  return [
    ...(started.state !== "active" ? [`cycle ${cycle} start: state ${started.state}, expected active`] : []),
    ...(started.state === "active" && started.control !== "attended" ? [`cycle ${cycle} start: control ${started.control ?? "background"}, expected attended`] : []),
    ...(previous !== undefined && started.generation === previous ? [`cycle ${cycle} start: generation reused`] : []),
    ...(stopped.state !== "stopped" ? [`cycle ${cycle} stop: state ${stopped.state}, expected stopped`] : []),
  ]
}

type Footprint = { threads: number, fds: number, sockets: number, rssKiB: number }

const allowance: [keyof Footprint, number][] = [["threads", 2], ["fds", 4], ["sockets", 2], ["rssKiB", 32_768]]

export function retained(idle: Footprint, after: Footprint) {
  return allowance.filter(([key, limit]) => after[key] - idle[key] > limit)
    .map(([key]) => `${key} ${idle[key]} -> ${after[key]}`)
}

export type Api = (operation: string, sessionID: string, body?: object) => Promise<{ ok: boolean, value: unknown, milliseconds: number }>

export function cliApi(cli: string, server: string, env: Record<string, string>): Api {
  return async (operation, sessionID, body) => {
    const started = performance.now()
    const child = Bun.spawn([cli, "api", ...(server ? ["--server", server] : []), "--param", `sessionID=${sessionID}`, ...(body ? ["-d", JSON.stringify(body)] : []), operation],
      { env, stdout: "pipe", stderr: "pipe" })
    const output = await new Response(child.stdout).text()
    const ok = (await child.exited) === 0
    const parsed: unknown = ok ? JSON.parse(output) : { data: (await new Response(child.stderr).text()).trim() }
    const value = typeof parsed === "object" && parsed !== null && "data" in parsed ? parsed.data : parsed
    return { ok, value, milliseconds: performance.now() - started }
  }
}

export async function readStatus(api: Api, sessionID: string): Promise<Status> {
  const value = (await api("session.interaction.status", sessionID)).value
  return isStatus(value) ? value : { state: "invalid" }
}

export async function until(read: () => Promise<Status>, done: (status: Status) => boolean, milliseconds: number): Promise<Status> {
  const current = await read()
  if (done(current) || milliseconds <= 0) return current
  await Bun.sleep(100)
  return until(read, done, milliseconds - 100)
}

async function act(api: Api, sessionID: string, generation: string, action: Action, text?: string) {
  if (action === "resume") return api("session.interaction.resume", sessionID, { generation })
  if (action === "stop") return api("session.interaction.stop", sessionID, { generation })
  return api("session.interaction.control", sessionID, { generation, action, ...(text ? { text, source: "typed" } : {}) })
}

export async function endurance(api: Api, sessionID: string, generation: string, cycles: number, pids: number[]) {
  const sample = () => Promise.all(pids.map((pid) => window(pid, 5)))
  const idle = await sample()
  const latency: Record<string, number[]> = {}
  const broken: string[] = []
  const status = () => readStatus(api, sessionID)
  for (const cycle of Array.from({ length: cycles }, (_, index) => index + 1)) {
    for (const [action, text] of plan) {
      const before = await status()
      const result = await act(api, sessionID, generation, action, text)
      latency[action] = [...latency[action] ?? [], result.milliseconds]
      const after = await status()
      const found = result.ok ? violations(before, action, after) : [`${action}: refused ${JSON.stringify(result.value)}`]
      broken.push(...found.map((line) => `cycle ${cycle} ${line}`))
    }
  }
  const active = await sample()
  const stop = await act(api, sessionID, generation, "stop")
  await Bun.sleep(5_000)
  const stopped = await sample()
  const after = await status()
  return {
    cycles,
    violations: broken,
    latency: Object.fromEntries(Object.entries(latency).map(([action, values]) => [action, summarize(values.map(Math.round))])),
    stop: { ok: stop.ok, milliseconds: Math.round(stop.milliseconds), state: after.state },
    resources: { idle, active, stopped, live: pids.map((pid) => snapshot(pid) !== null) },
  }
}

const plan: [Action, string?][] = [["steer", "Find the build settings and show me where to change the parallel jobs."],
  ["steer", "Actually, just show me where it is."], ["pause"], ["resume"], ["stop_action"]]

export async function cycles(api: Api, sessionID: string, count: number, request: object) {
  const read = () => readStatus(api, sessionID)
  const latency: Record<string, number[]> = {}
  const record = (action: string, milliseconds: number) => { latency[action] = [...latency[action] ?? [], milliseconds] }
  const broken: string[] = []
  const generations = new Set<string>()
  const run = async (cycle: number, previous: string | undefined): Promise<void> => {
    if (cycle > count) return
    const requested = performance.now()
    await api("session.interaction.request", sessionID, request)
    const started = await until(read, (current) => !["pending", "invalid"].includes(current.state), 20_000)
    record("start", performance.now() - requested)
    const generation = started.generation ?? ""
    const steps = started.state === "active" ? plan : []
    for (const [action, text] of steps) {
      const before = await read()
      const result = await act(api, sessionID, generation, action, text)
      record(action, result.milliseconds)
      const after = await read()
      broken.push(...(result.ok ? violations(before, action, after) : [`${action}: refused ${JSON.stringify(result.value)}`]).map((line) => `cycle ${cycle} ${line}`))
    }
    const stop = await act(api, sessionID, generation, "stop")
    record("stop", stop.milliseconds)
    const stopped = isStatus(stop.value) ? stop.value : { state: "invalid" }
    broken.push(...cycleViolations(cycle, previous, started, stopped))
    if (generation) generations.add(generation)
    return run(cycle + 1, started.generation)
  }
  await run(1, undefined)
  return {
    cycles: count,
    generations: generations.size,
    violations: broken,
    latency: Object.fromEntries(Object.entries(latency).map(([action, values]) => [action, summarize(values.map(Math.round))])),
  }
}

export async function sustained(api: Api, sessionID: string, generation: string, seconds: number) {
  const read = () => readStatus(api, sessionID)
  const deadline = performance.now() + seconds * 1000
  const latency: number[] = []
  const broken: string[] = []
  const step = async (index: number): Promise<number> => {
    if (performance.now() >= deadline) return index
    const before = await read()
    const result = await act(api, sessionID, generation, "steer", `Synthetic steer ${index}: show me the parallel jobs.`)
    latency.push(result.milliseconds)
    const after = await read()
    broken.push(...(result.ok ? violations(before, "steer", after) : [`steer: refused ${JSON.stringify(result.value)}`]).map((line) => `steer ${index} ${line}`))
    return step(index + 1)
  }
  const steers = await step(1) - 1
  return { seconds, steers, violations: broken, latency: summarize(latency.map(Math.round)) }
}

if (import.meta.main) {
  requireIsolatedMac()
  const [server, sessionID, generation, cycles, ...pids] = process.argv.slice(2)
  const cli = process.env.YCODING_LIVE_CLI
  if (!cli || !server || !sessionID || !generation) {
    throw new Error("Usage: YCODING_LIVE_CLI=<ycoding> YCODING_PASSWORD=<password> live-control.ts <server> <sessionID> <generation> [cycles] [pid...]")
  }
  const env = Object.fromEntries(Object.entries(process.env).flatMap(([key, value]) => value === undefined ? [] : [[key, value]]))
  console.log(JSON.stringify(await endurance(cliApi(cli, server, env), sessionID, generation, Number(cycles ?? 100), pids.map(Number))))
}
