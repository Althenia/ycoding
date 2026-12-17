import { readStatus, until, type Api, type Status } from "./live-control"
import type { Mode } from "./planner-proxy"

export type Fact = { kind: string, generation: string, intent: number, time: number, outcome?: string, reason?: string, scope?: string }
export type Stats = { requests: number, completed: number, aborted: number, refused: number }

function isFact(value: unknown): value is Fact {
  return typeof value === "object" && value !== null && "kind" in value && typeof value.kind === "string"
    && "intent" in value && typeof value.intent === "number"
}

function liveControl(event: unknown) {
  if (typeof event !== "object" || event === null || !("type" in event) || event.type !== "session.synthetic") return null
  if (!("data" in event) || typeof event.data !== "object" || event.data === null) return null
  const metadata = "metadata" in event.data ? event.data.metadata : null
  if (typeof metadata !== "object" || metadata === null || !("liveControl" in metadata)) return null
  return isFact(metadata.liveControl) ? metadata.liveControl : null
}

function parsed(line: string): unknown {
  const text = line.startsWith("data: ") ? line.slice(6) : line
  if (!text.startsWith("{")) return null
  return JSON.parse(text)
}

export function facts(log: string) {
  return log.split("\n").map((line) => parsed(line.trim()))
    .map(liveControl)
    .filter((fact) => fact !== null)
}

function outcomes(found: Fact[], intent: number) {
  return found.filter((fact) => fact.kind === "outcome" && fact.intent === intent).map((fact) => fact.outcome ?? "-")
}

export function judgeCorrection(before: Status, after: Status, found: Fact[], stats: Stats) {
  const start = before.task?.intent ?? 0
  const stale = start + 1
  const problems: string[] = []
  if (after.task?.intent !== start + 2) problems.push(`intent ${start} -> ${after.task?.intent ?? "-"}, expected ${start + 2}`)
  problems.push(...outcomes(found, stale).map((outcome) => `stale intent ${stale} produced outcome ${outcome}`))
  if (stats.aborted < 1) problems.push(`planner request for intent ${stale} was not cancelled`)
  return problems
}

export function judgeOffline(paused: Status, takeover: Status, stopped: Status, found: Fact[]) {
  const problems: string[] = []
  if (paused.state !== "paused" || paused.reason !== "planner_offline") {
    problems.push(`offline planner left state ${paused.state}${paused.reason ? ` ${paused.reason}` : ""}, expected paused planner_offline`)
  }
  problems.push(...found.filter((fact) => fact.kind === "outcome").map((fact) => `offline planner produced outcome ${fact.outcome ?? "-"}`))
  if (takeover.reason !== "user_takeover") problems.push(`takeover reason ${takeover.reason ?? "-"}, expected user_takeover`)
  if (stopped.state !== "stopped") problems.push(`Stop control left state ${stopped.state}`)
  return problems
}

export type Harness = {
  api: Api
  log: (sessionID: string) => Promise<string>
  proxy: string
  canned: string
}

async function proxyMode(proxy: string, mode: Mode) {
  await fetch(`${proxy}/__proxy/mode`, { method: "POST", body: JSON.stringify(mode) })
}

async function proxyStats(proxy: string): Promise<Stats> {
  return await (await fetch(`${proxy}/__proxy/stats`)).json()
}

function since(found: Fact[], intent: number) {
  return found.filter((fact) => fact.intent > intent)
}

export async function delayedCorrection(harness: Harness, sessionID: string, generation: string) {
  const read = () => readStatus(harness.api, sessionID)
  const before = await read()
  const opening = await proxyStats(harness.proxy)
  await proxyMode(harness.proxy, { kind: "delay", milliseconds: 4_000, text: harness.canned })
  const steer = (text: string) => harness.api("session.interaction.control", sessionID, { generation, action: "steer", text, source: "typed" })
  await steer("Find the build settings and change the parallel jobs to 8.")
  await Bun.sleep(1_000)
  const correction = await steer("Actually, just show me where it is.")
  await Bun.sleep(1_000)
  await proxyMode(harness.proxy, { kind: "reply", text: harness.canned })
  const after = await until(read, (current) => current.task?.outcome !== undefined, 60_000)
  const closing = await proxyStats(harness.proxy)
  const stats = { requests: closing.requests - opening.requests, completed: closing.completed - opening.completed,
    aborted: closing.aborted - opening.aborted, refused: closing.refused - opening.refused }
  const found = since(facts(await harness.log(sessionID)), before.task?.intent ?? 0)
  return { before, after, stats, facts: found, correctionMilliseconds: Math.round(correction.milliseconds),
    problems: judgeCorrection(before, after, found, stats) }
}

export async function offlinePlanner(harness: Harness, sessionID: string, generation: string) {
  const read = () => readStatus(harness.api, sessionID)
  const before = await read()
  await proxyMode(harness.proxy, { kind: "offline" })
  await harness.api("session.interaction.control", sessionID, { generation, action: "steer", text: "Show me where to change the parallel jobs.", source: "typed" })
  const paused = await until(read, (current) => current.state === "paused", 60_000)
  const takeover = await harness.api("session.interaction.control", sessionID, { generation, action: "pause" })
  const afterTakeover = await read()
  const stop = await harness.api("session.interaction.stop", sessionID, { generation })
  const stopped = await read()
  await proxyMode(harness.proxy, { kind: "reply", text: harness.canned })
  const found = since(facts(await harness.log(sessionID)), before.task?.intent ?? 0)
  return { paused, afterTakeover, stopped, facts: found, takeoverMilliseconds: Math.round(takeover.milliseconds),
    stopMilliseconds: Math.round(stop.milliseconds), problems: judgeOffline(paused, afterTakeover, stopped, found) }
}
