import { expect, test } from "bun:test"
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises"
import { createHash } from "node:crypto"
import { homedir } from "node:os"
import path from "node:path"
import { InstallationVersion } from "@ycoding-ai/core/installation/version"
import type { EventSubscribeOutput, SessionLogOutput } from "@ycoding-ai/client/promise"
import type { FollowState } from "../src/commands/handlers/decision/follow-state"
import { sessionFixture, v5Server } from "./fixture/v5-server"

for (const [args, expected] of [
  [["--follow"], "--follow requires --family"],
  [["--state", "synthetic-state.json"], "--state requires --follow"],
  [["--family", "--follow", "--input", "msg_synthetic"], "--follow cannot use --input, --after or --checkpoint"],
  [["--deliver", "thr_root"], "--deliver requires --follow"],
  [["--max-readers", "2"], "--max-readers and --max-pages require --follow"],
  [["--max-pages", "2"], "--max-readers and --max-pages require --follow"],
  [["--family", "--follow", "--max-readers", "0"], "--max-readers must be between 1 and 64"],
  [["--family", "--follow", "--max-readers", "65"], "--max-readers must be between 1 and 64"],
  [["--family", "--follow", "--max-pages", "0"], "--max-pages must be between 1 and 32768"],
  [["--family", "--follow", "--max-pages", "32769"], "--max-pages must be between 1 and 32768"],
  [["--family", "--follow", "--deliver", " "], "--deliver requires a Dot thread ID"],
] as const) {
  test(`installed decision watch validates ${args.join(" ")} before connecting`, async () => {
    const child = Bun.spawn([process.execPath, new URL("../src/tui.ts", import.meta.url).pathname,
      "decision", "watch", "ses_synthetic", ...args, "--server", "http://127.0.0.1:1"],
    { stdin: "ignore", stdout: "pipe", stderr: "pipe" })
    const [stdout, stderr, exit] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited])
    expect(exit).toBe(1)
    expect(stdout).toBe("")
    expect(stderr).toContain(expected)
  }, 30_000)
}

test("installed decision watch help advertises continuous follow, state and heartbeat semantics", async () => {
  const child = Bun.spawn([process.execPath, new URL("../src/tui.ts", import.meta.url).pathname, "decision", "watch", "--help"], { stdin: "ignore", stdout: "pipe", stderr: "pipe" })
  const [stdout, exit] = await Promise.all([new Response(child.stdout).text(), child.exited])
  expect(exit).toBe(0)
  for (const value of ["--follow", "--state", "follow heartbeats", "IDs-only JSON", "--deliver", "Dot thread", "--max-readers", "--max-pages", "retained replay"]) expect(stdout).toContain(value)
}, 30_000)

type Stream<T> = { send: (...values: T[]) => void; end: () => void }
type Sent = Record<string, unknown> & { threadID: string }
type FollowRoutes = { threads?: () => object; message?: (threadID: string, body: Record<string, unknown>) => object; decisions?: () => object[];
  family?: { id: string; parentID: string; agent?: string }[]; watermark?: number; version?: string;
  snapshotEpoch?: string; read?: (name: string, value: Record<string, unknown>) => unknown }
type DeliveryRoutes = FollowRoutes & { state?: (server: string) => FollowState; flags?: string[]; serverPassword?: string; clientPassword?: string }

const sourceEpoch = "source-1"
const created = Date.UTC(2026, 10, 28, 12)
const record = (value: unknown): Record<string, unknown> => typeof value === "object" && value !== null ? Object.fromEntries(Object.entries(value)) : {}
const guardrailAsked = (id: string, action = "bash") => ({ id, rootSessionID: "ses_root", sessionID: "ses_root", action, resources: [], ruleIDs: [], reason: "synthetic", standard: true })
const sessionInfo = (id: string, extra: object = {}) => ({ ...sessionFixture(id, "/synthetic"), scope: "bound", projectID: "prj_synthetic", time: { created, updated: created }, ...extra })

function followServer(routes: FollowRoutes = {}, options: { password?: string } = {}) {
  const logs = new Map<string, Set<Stream<SessionLogOutput>>>()
  const events = new Set<Stream<EventSubscribeOutput>>()
  const sent: Sent[] = []
  const requests: string[] = []
  const synced = (id: string) => ({ type: "log.synced" as const, aggregateID: id, sourceEpoch: sourceEpoch,
    ...(routes.watermark !== undefined && id === "ses_root" ? { seq: routes.watermark } : {}) })
  const handle = (name: string, value: unknown) => {
    const { params = {}, query = {}, payload: body = {} } = Object.fromEntries(Object.entries(record(value)).map(([key, item]) => [key, record(item)]))
    if (name !== "health.get") requests.push(name)
    const override = routes.read?.(name, { params, query, body })
    if (override !== undefined) return override
    const id = String(params.sessionID ?? "")
    switch (name) {
      case "health.get": return { data: { healthy: true, version: routes.version ?? InstallationVersion, pid: process.pid } }
      case "session.get": return { data: sessionInfo(id, { title: "Synthetic" }) }
      case "session.todo.list": return { data: [] }
      case "session.snapshot": return { data: { sourceEpoch: routes.snapshotEpoch ?? sourceEpoch, session: sessionInfo(id, { title: "Synthetic" }), messages: [], watermark: synced(id) } }
      case "session.active": return { data: {} }
      case "session.outstanding": return { data: [], running: [], failed: [], lost: [] }
      case "session.subagent.list": return { data: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 },
        cursor: routes.family && query.cursor === undefined ? { next: "tail" } : {} } }
      case "session.list": {
        const children = routes.family?.filter((child) => child.parentID === query.parentID) ?? []
        const offset = Number(query.cursor ?? 0)
        return { data: { data: children.slice(offset, offset + 8).map((child) => sessionInfo(child.id, { parentID: child.parentID, ...(child.agent ? { agent: child.agent } : {}) })),
          cursor: offset + 8 < children.length ? { next: String(offset + 8) } : {} } }
      }
      case "coordination.list": return { data: [] }
      case "decision.list": return { data: routes.decisions?.() ?? [] }
      case "dots.threads": return { data: routes.threads?.() ?? { dotID: "dot_synthetic", rootThreadID: "thr_root", threads: [{ threadID: "thr_root", kind: "root", status: "idle" }], tasks: [] } }
      case "dots.thread.send": {
        const threadID = String(params.threadID)
        sent.push({ ...body, threadID })
        return routes.message?.(threadID, body) ?? { data: { admission: "started" } }
      }
      default: return new Error(`Unexpected follow operation: ${name}`)
    }
  }
  const httpRequests: string[] = []
  const server = v5Server(handle, {
    httpRequests,
    ...(options.password === undefined ? {} : { http: (request: Request) => request.headers.get("authorization") === `Basic ${btoa(`ycoding:${options.password}`)}`
      ? undefined : new Response("Unauthorized", { status: 401 }) }),
    stream(name, value, stream) {
      requests.push(name)
      const { params = {}, query = {} } = Object.fromEntries(Object.entries(record(value)).map(([key, item]) => [key, record(item)]))
      if (name === "event.subscribe") {
        events.add(stream as Stream<EventSubscribeOutput>)
        return () => events.delete(stream as Stream<EventSubscribeOutput>)
      }
      if (name !== "session.log") throw new Error(`Unexpected follow stream: ${name}`)
      const id = String(params.sessionID)
      stream.send(synced(id))
      if (query.follow === false) { stream.end(); return () => {} }
      const attached = logs.get(id) ?? new Set<Stream<SessionLogOutput>>()
      logs.set(id, attached)
      attached.add(stream as Stream<SessionLogOutput>)
      return () => attached.delete(stream as Stream<SessionLogOutput>)
    },
  })
  const stamp = (value: Record<string, unknown>) => ({ created, ...value, ...(value.durable === undefined ? {} : { durable: { version: 1, ...record(value.durable) } }) })
  return { ...server, sent, requests, httpRequests, hasLogStream: (id: string) => (logs.get(id)?.size ?? 0) > 0,
    log: (value: Record<string, unknown>) => { for (const stream of logs.get("ses_root") ?? []) stream.send(stamp(value) as SessionLogOutput) },
    event: (value: Record<string, unknown>) => { for (const stream of events) stream.send(stamp(value) as EventSubscribeOutput) } }
}

function rejectingHealth() {
  const server = Bun.serve({ port: 0, fetch: () => new Response("NEVER-OUTPUT private health response", { status: 500 }) })
  return { url: server.url.toString(), close: () => server.stop(true) }
}

async function deliveryFixture(routes: DeliveryRoutes, deliver: string[]) {
  const scratch = path.join(homedir(), ".local/share/ycoding/tasks")
  await mkdir(scratch, { recursive: true })
  const dir = await realpath(await mkdtemp(path.join(scratch, "decision-follow-deliver-")))
  const filename = path.join(dir, "state.json")
  const server = followServer({ ...routes, ...(routes.state ? { watermark: 24860 } : {}) }, { password: routes.serverPassword })
  if (routes.state) await writeFile(filename, JSON.stringify(routes.state(createHash("sha256").update(server.url).digest("hex"))) + "\n", { mode: 0o600 })
  const child = Bun.spawn([process.execPath, new URL("../src/tui.ts", import.meta.url).pathname, "decision", "watch", "ses_root", "--family", "--follow", "--state", filename, ...(routes.flags ?? []),
    ...deliver.flatMap((target) => ["--deliver", target]), "--server", server.url],
    { stdin: "ignore", stdout: "pipe", stderr: "pipe", env: { ...process.env, YCODING_PASSWORD: routes.clientPassword ?? "" } })
  const lines: Record<string, unknown>[] = []
  const reading = (async () => {
    let buffer = ""
    for await (const bytes of child.stdout) {
      buffer += new TextDecoder().decode(bytes)
      const rows = buffer.split("\n")
      buffer = rows.pop()!
      for (const row of rows) lines.push(JSON.parse(row) as Record<string, unknown>)
    }
  })()
  const until = async (predicate: () => boolean | Promise<boolean>, label: string, limit = 8000) => {
    for (const started = Date.now(); !(await predicate());) {
      if (Date.now() - started > limit) throw new Error(`Missing installed delivery ${label}`)
      await new Promise((resolve) => setTimeout(resolve, 20))
    }
  }
  let finished: Promise<{ exit: number; stderr: string }> | undefined
  const finish = () => finished ??= (async () => {
    child.kill("SIGINT")
    const exit = await child.exited
    await reading
    const stderr = await new Response(child.stderr).text()
    server.close()
    return { exit, stderr }
  })()
  return { dir, filename, server, sent: server.sent, lines, until, log: server.log, event: server.event, finish, child,
    async state() { return JSON.parse(await readFile(filename, "utf8")) as Record<string, any> },
    async cleanup() { await rm(dir, { recursive: true, force: true }) } }
}

test("source CLI explains a saved endpoint mismatch without observing or delivering", async () => {
  const state: FollowState = { version: 1, rootSessionID: "ses_root", server: "b".repeat(64), sourceEpoch,
    cursors: [{ sessionID: "ses_root", after: 24860 }, ...Array.from({ length: 63 }, (_, index) => ({ sessionID: `ses_compaction_${index}`, after: index }))],
    pending: [], seen: [], requestSeen: [], terminalSeen: [],
    delivery: { announced: [], targets: [{ target: "thr_synthetic_only", outbox: [{ sessionID: "ses_root", id: "evt_retained", seq: 24860, type: "session.execution.interrupted" }] }] } }
  const f = await deliveryFixture({ state: () => state, message: () => ({ data: { admission: "started" } }) }, ["thr_synthetic_only"])
  try {
    await f.child.exited
    const result = await f.finish()
    expect(result.exit).toBe(1)
    expect(result.stderr).toContain("[state-invalid]")
    expect(result.stderr).toContain("selected native endpoint does not match the saved server identity")
    expect(result.stderr).toContain("retain the state and select its original endpoint")
    expect(result.stderr).not.toContain(state.server)
    expect(result.stderr).not.toContain(f.dir)
    expect(f.lines).toEqual([])
    expect(f.sent).toEqual([])
    expect(await f.state()).toEqual(state)
    const lockError = await readFile(`${f.filename}.lock`).then(() => undefined, (failure: unknown) => failure)
    expect(lockError).toMatchObject({ code: "ENOENT" })
  } finally { await f.finish(); await f.cleanup() }
}, 30_000)

for (const exhausted of [false, true]) {
  test(`source CLI ${exhausted ? "retains state on configured page exhaustion" : "resumes a complete paginated 68-Session family and sole pending delivery"}`, async () => {
    const family = [...Array.from({ length: 32 }, (_, index) => ({ id: `ses_child_${index}`, parentID: "ses_root" })),
      ...Array.from({ length: 35 }, (_, index) => ({ id: `ses_compaction_${index}`, parentID: "ses_child_31", agent: "compaction" }))]
    const state = (server: string): FollowState => ({ version: 1, rootSessionID: "ses_root", server, sourceEpoch, cursors: [{ sessionID: "ses_root", after: 24860 }],
      pending: [], seen: [], requestSeen: [], terminalSeen: [], delivery: { announced: [], targets: [{ target: "thr_synthetic_only", outbox: [{ sessionID: "ses_root", id: "evt_retained", seq: 24860, type: "session.execution.interrupted" }] }] } })
    const f = await deliveryFixture({ family, state, flags: ["--max-readers", "2", "--max-pages", exhausted ? "1" : "512"],
      threads: () => ({ dotID: "dot_synthetic", rootThreadID: "thr_synthetic_only", threads: [{ threadID: "thr_synthetic_only", kind: "root", status: "idle" }], tasks: [] }),
      message: () => ({ data: { admission: "duplicate" } }),
    }, ["thr_synthetic_only"])
    try {
      if (exhausted) {
        await f.child.exited
        const result = await f.finish()
        expect(result.exit).toBe(1)
        expect(result.stderr).toContain("discovery exceeds --max-pages 1")
        expect(f.lines).toEqual([])
        expect(f.sent).toEqual([])
        const saved = await f.state()
        expect(saved).toEqual(state(saved.server))
      } else {
        await f.until(() => f.lines.some((value) => value.kind === "delivery" && (value.events as { id: string }[]).some((event) => event.id === "evt_retained")), "retained delivery acknowledgement", 60_000)
        await f.until(() => f.lines.some((value) => value.kind === "delivery" && (value.events as { type: string }[]).some((event) => event.type === "watch.reconciliation")), "idle reconciliation acknowledgement", 60_000)
        expect(f.lines.findIndex((value) => value.kind === "ready")).toBeLessThan(f.lines.findIndex((value) => value.kind === "delivery"))
        expect(f.lines.find((value) => value.kind === "ready")).toMatchObject({ rootActive: false, activity: "idle" })
        const deliveries = f.lines.filter((value) => value.kind === "delivery")
        expect(deliveries.filter((value) => (value.events as { id: string }[]).some((event) => event.id === "evt_retained"))).toHaveLength(1)
        expect(f.sent.length).toBeGreaterThan(0)
        expect(f.sent.every((value) => value.threadID === "thr_synthetic_only")).toBe(true)
        expect(deliveries.every((value) => value.outcome === "delivered" && value.admission === "duplicate")).toBe(true)
        expect((await f.finish()).stderr).toBe("")
        const saved = await f.state()
        expect(saved.cursors).toHaveLength(68)
        expect(saved.cursors.find((cursor: { sessionID: string }) => cursor.sessionID === "ses_root")).toEqual({ sessionID: "ses_root", after: 24860 })
        expect(saved.delivery.targets).toEqual([{ target: "thr_synthetic_only", outbox: [] }])
        await expect(readFile(`${f.filename}.lock`)).rejects.toThrow()
      }
    } finally { await f.finish(); await f.cleanup() }
  }, 120_000)
}

test("installed follow delivers reconciliation and decisions without routine lifecycle messages and records delivery in its state", async () => {
  let asked = false
  const decide = ["ycoding", "api", "session.guardrail.request.reply", "--param", "sessionID=ses_root", "--param", "requestID=grq_synthetic", "--data", "{\"reply\":\"once\"}"]
  const f = await deliveryFixture({
    decisions: () => !asked ? [] : [{ kind: "guardrail", sessionID: "ses_root", sessionTitle: "Synthetic", directory: "/synthetic", id: "grq_synthetic", summary: "bash: synthetic", decide: [{ label: "once", argv: decide }] }],
    message: () => ({ data: { admission: "started", turnID: "turn_synthetic" } }),
  }, ["thr_root"])
  const { sent, lines, until } = f
  try {
    await until(() => lines.some((value) => value.kind === "ready"), "ready")
    await until(() => lines.some((value) => value.kind === "delivery" && (value.events as { type: string }[]).some((event) => event.type === "watch.reconciliation")), "idle reconciliation")
    f.log({ type: "session.execution.started", id: "evt_started", sourceEpoch, durable: { aggregateID: "ses_root", seq: 1 }, data: { sessionID: "ses_root" } })
    f.log({ type: "session.execution.succeeded", id: "evt_succeeded", sourceEpoch, durable: { aggregateID: "ses_root", seq: 2 }, data: { sessionID: "ses_root" } })
    await until(() => lines.some((value) => value.kind === "durable" && value.id === "evt_succeeded"), "routine lifecycle receipt")
    asked = true
    f.event({ type: "guardrail.asked", id: "evt_ask", sourceEpoch, data: guardrailAsked("grq_synthetic", "NEVER-OUTPUT") })
    await until(() => lines.some((value) => value.kind === "delivery" && (value.events as { id: string }[]).some((event) => event.id === "grq_synthetic")), "guardrail delivery")
    expect(sent[0]).toMatchObject({ threadID: "thr_root", mode: "send", clientMessageID: expect.stringMatching(/^[0-9a-f]{8}-[0-9a-f]{4}-8[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/) })
    expect(String(sent[0]!.text)).toContain("unfinished-idle")
    const decision = sent.find((value) => String(value.text).includes("guardrail grq_synthetic pending in ses_root."))
    expect(decision).toMatchObject({ threadID: "thr_root", mode: "send" })
    expect(String(decision!.text)).toContain("once: ycoding api session.guardrail.request.reply --param sessionID=ses_root --param requestID=grq_synthetic --data '{\"reply\":\"once\"}'")
    const deliveries = lines.filter((value) => value.kind === "delivery")
    expect(deliveries.every((value) => value.threadID === "thr_root" && value.outcome === "delivered" && value.admission === "started")).toBe(true)
    expect(deliveries.flatMap((value) => value.events as { type?: string }[]).some((event) => event.type === "session.execution.started" || event.type === "session.execution.succeeded")).toBe(false)
    expect(JSON.stringify(sent)).not.toContain("evt_started")
    expect(JSON.stringify(sent)).not.toContain("evt_succeeded")
    expect(JSON.stringify(sent)).not.toContain("NEVER-OUTPUT")
    expect(JSON.stringify(lines)).not.toContain("NEVER-OUTPUT")
  } finally {
    expect((await f.finish()).stderr).toBe("")
  }
  try {
    expect((await f.state()).delivery).toEqual({ announced: ["guardrail\0ses_root\0grq_synthetic"], targets: [{ target: "thr_root", outbox: [] }] })
  } finally { await f.cleanup() }
}, 30_000)

test("installed follow delivers to dot at the Dot's current root, follows a root rotation and persists the dot target", async () => {
  let root = "thr_root_one"
  let asked = false
  const f = await deliveryFixture({
    decisions: () => asked ? [{ kind: "guardrail", sessionID: "ses_root", sessionTitle: "Synthetic", directory: "/synthetic", id: "grq_rotated", summary: "synthetic", decide: [] }] : [],
    threads: () => ({ dotID: "dot_synthetic", rootThreadID: root, threads: [{ threadID: root, kind: "root" }, { threadID: "thr_task", kind: "task", status: "active" }], tasks: [] }),
    message: () => ({ data: { admission: "started", turnID: "turn_synthetic" } }),
  }, ["dot"])
  try {
    await f.until(() => f.lines.some((value) => value.kind === "ready"), "ready")
    await f.until(() => f.lines.filter((value) => value.kind === "delivery").length === 1, "first delivery")
    expect(String(f.sent[0]!.text)).toContain("unfinished-idle")
    root = "thr_root_two"
    asked = true
    f.event({ type: "guardrail.asked", id: "evt_rotated", sourceEpoch, data: guardrailAsked("grq_rotated") })
    await f.until(() => f.lines.some((value) => value.kind === "delivery" && (value.events as { id: string }[]).some((event) => event.id === "grq_rotated")), "rotated decision delivery")
    await f.until(() => f.lines.some((value) => value.kind === "delivery" && Array.isArray(value.events) &&
      value.events.some((event: unknown) => typeof event === "object" && event !== null &&
        "type" in event && event.type === "watch.reconciliation" && "reason" in event && event.reason === "open-questions")),
      "open-questions reconciliation delivery")
    await f.until(async () => {
      const delivery: FollowState["delivery"] = (await f.state()).delivery
      return delivery?.targets.some((target) => target.target === "dot" && target.outbox.length === 0 && target.inflight === undefined) ?? false
    }, "saved empty Dot delivery ledger")
    expect(f.sent[0]).toMatchObject({ threadID: "thr_root_one", mode: "send" })
    const rotated = f.sent.filter((value) => String(value.text).includes("guardrail grq_rotated pending in ses_root."))
    expect(rotated).toHaveLength(1)
    expect(rotated[0]).toMatchObject({ threadID: "thr_root_two", mode: "send" })
    expect(f.sent.slice(1).every((value) => value.threadID === "thr_root_two" && value.mode === "send")).toBe(true)
    const deliveries = f.lines.filter((value) => value.kind === "delivery")
    expect(deliveries[0]).toMatchObject({ target: "dot", threadID: "thr_root_one", mode: "send", outcome: "delivered" })
    expect(deliveries.slice(1).every((value) => value.target === "dot" && value.threadID === "thr_root_two" && value.mode === "send" && value.outcome === "delivered")).toBe(true)
    expect((await f.finish()).stderr).toBe("")
    expect((await f.state()).delivery).toEqual({ announced: ["guardrail\0ses_root\0grq_rotated"], targets: [{ target: "dot", outbox: [] }] })
  } finally { await f.finish().finally(() => f.cleanup()) }
}, 30_000)

for (const accepted of [true, false]) {
  test(`installed follow ${accepted ? "authenticates and follows" : "rejects a wrong password on"} a password-protected native v5 server`, async () => {
    const f = await deliveryFixture({ serverPassword: "synthetic-follow-password", clientPassword: accepted ? "synthetic-follow-password" : "wrong-password",
      message: () => ({ data: { admission: "started" } }) }, accepted ? ["thr_root"] : [])
    try {
      if (accepted) {
        await f.until(() => f.lines.some((value) => value.kind === "ready"), "ready")
        await f.until(() => f.lines.some((value) => value.kind === "delivery" && value.outcome === "delivered"), "delivery")
        expect(f.server.authorizations).toEqual([`Basic ${btoa("ycoding:synthetic-follow-password")}`])
        expect(f.server.httpRequests).toEqual(["GET /api/health"])
        expect(f.server.requests).toContain("session.log")
        expect((await f.finish()).stderr).toBe("")
      } else {
        await f.child.exited
        const result = await f.finish()
        expect(result.exit).toBe(1)
        expect(result.stderr).toContain("[observer-failed]")
        expect(result.stderr).not.toContain("wrong-password")
        expect(f.lines).toEqual([])
        expect(f.server.authorizations).toEqual([])
        expect(f.server.requests).toEqual([])
        expect(f.sent).toEqual([])
      }
    } finally { await f.finish(); await f.cleanup() }
  }, 30_000)
}

test("installed follow names the upstream rejection code and message in the failed delivery record and its stderr line", async () => {
  const f = await deliveryFixture({
    message: () => ({ _tag: "InvalidRequestError", message: "ChatGPT refused the request.", rejection: { code: -32602, message: "queue\u001b[2Jnot accepted" } }),
  }, ["thr_root"])
  try {
    await f.until(() => f.lines.some((value) => value.kind === "ready"), "ready")
    await f.child.exited
    const { exit, stderr } = await f.finish()
    expect(exit).toBe(1)
    expect(f.lines.find((value) => value.kind === "delivery")).toMatchObject({ threadID: "thr_root", outcome: "failed", rejection: { code: -32602, message: "queue [2Jnot accepted" } })
    expect(stderr).toBe("ycoding: [delivery-failed] Dot delivery failed; undelivered events stay in the follow state and resume on restart; verify Dots access and the --deliver threads; thr_root: ChatGPT refused the request. ChatGPT rejection code -32602: queue [2Jnot accepted\n")
    expect((await f.state()).delivery.targets[0].inflight.events).toHaveLength(1)
    expect((await f.state()).delivery.targets[0].inflight.events[0]).toMatchObject({ type: "watch.reconciliation", reason: "unfinished-idle" })
  } finally {
    await f.finish()
    await f.cleanup()
  }
}, 30_000)

test("installed follow uses native read operations, streams categories after completion and releases storage on cancellation", async () => {
  const scratch = path.join(homedir(), ".local/share/ycoding/tasks")
  await mkdir(scratch, { recursive: true })
  const dir = await realpath(await mkdtemp(path.join(scratch, "decision-follow-command-")))
  const filename = path.join(dir, "state.json")
  const server = followServer({ read: (name) => name === "session.get" ? { data: sessionInfo("ses_root", { title: "NEVER-OUTPUT" }) } : undefined })
  const child = Bun.spawn([process.execPath, new URL("../src/tui.ts", import.meta.url).pathname, "decision", "watch", "ses_root", "--family", "--follow", "--state", filename, "--timeout", "1", "--server", server.url], { stdin: "ignore", stdout: "pipe", stderr: "pipe" })
  const lines: Record<string, unknown>[] = []
  const waiters: { kind: string; resolve(): void }[] = []
  const reading = (async () => {
    let buffer = ""
    for await (const bytes of child.stdout) {
      buffer += new TextDecoder().decode(bytes)
      const rows = buffer.split("\n")
      buffer = rows.pop()!
      for (const row of rows) {
        const receipt = JSON.parse(row) as Record<string, unknown>
        lines.push(receipt)
        for (const waiter of [...waiters]) if (receipt.kind === waiter.kind) { waiters.splice(waiters.indexOf(waiter), 1); waiter.resolve() }
      }
    }
  })()
  const wait = (kind: string) => lines.some((value) => value.kind === kind) ? Promise.resolve() : new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`Missing installed follow ${kind}`)), 5000)
    waiters.push({ kind, resolve() { clearTimeout(timer); resolve() } })
  })
  try {
    await wait("ready")
    server.log({ type: "session.work.completed", id: "evt_complete", sourceEpoch, durable: { aggregateID: "ses_root", seq: 1 }, data: { sessionID: "ses_root", inputID: "msg_synthetic", assistantMessageID: "msg_assistant" } })
    await wait("durable")
    server.event({ type: "guardrail.asked", id: "evt_ask", sourceEpoch, data: guardrailAsked("grq_synthetic", "NEVER-OUTPUT") })
    await wait("request-observed")
    server.event({ type: "guardrail.replied", id: "evt_reply", sourceEpoch, data: { rootSessionID: "ses_root", sessionID: "ses_root", requestID: "grq_synthetic", reply: "once" } })
    await wait("reply-observed")
    await wait("heartbeat")
    expect(lines.find((value) => value.kind === "request-observed")).toMatchObject({ requestKind: "guardrail", id: "grq_synthetic" })
    expect(server.requests.every((value) => /^(session\.(get|todo\.list|snapshot|active|outstanding|subagent\.list|list|log)|coordination\.list|decision\.list|event\.subscribe)$/.test(value))).toBe(true)
    expect(server.httpRequests).toEqual(["GET /api/health"])
    expect(server.requests).toContain("session.log")
    expect(server.requests).toContain("event.subscribe")
    expect(JSON.stringify(lines)).not.toContain("NEVER-OUTPUT")
  } finally {
    child.kill("SIGINT")
    await child.exited
    await reading
    expect(await new Response(child.stderr).text()).toBe("")
    server.close()
  }
  try {
    const saved = JSON.parse(await readFile(filename, "utf8"))
    expect(saved.sourceEpoch).toBe(sourceEpoch)
    expect(saved.terminalSeen).toEqual(["guardrail\0ses_root\0grq_synthetic"])
    await expect(readFile(`${filename}.lock`)).rejects.toThrow()
  } finally { await rm(dir, { recursive: true, force: true }) }
}, 20_000)

for (const [scenario, code] of [["epoch", "epoch-mismatch"], ["lock", "state-lock-held"], ["invalid", "state-invalid"], ["cursor", "cursor-ahead"], ["native", "observer-failed"], ["connection", "observer-failed"]] as const) {
  test(`installed follow classifies ${scenario} failure without exposing native or private state content`, async () => {
    const scratch = path.join(homedir(), ".local/share/ycoding/tasks")
    await mkdir(scratch, { recursive: true })
    const dir = await realpath(await mkdtemp(path.join(scratch, "decision-follow-errors-")))
    const filename = path.join(dir, "state.json")
    const server = scenario === "connection" ? rejectingHealth() : followServer({ ...(scenario === "epoch" ? { snapshotEpoch: "epoch_inconsistent" } : {}), watermark: scenario === "cursor" ? 1 : undefined,
      read: (name) => {
        if (name === "session.get" && scenario === "native") return new Error("NEVER-OUTPUT native credential-like content")
        return undefined
      } })
    const data = scenario === "invalid" ? "NEVER-OUTPUT invalid private state" : JSON.stringify({ version: 1, rootSessionID: "ses_root",
      server: createHash("sha256").update(server.url).digest("hex"), sourceEpoch: scenario === "epoch" ? "epoch_previous" : sourceEpoch,
      cursors: [{ sessionID: "ses_root", ...(scenario === "cursor" ? { after: 2 } : {}) }], pending: [], seen: [], requestSeen: [], terminalSeen: [] })
    try {
      await writeFile(filename, data, { mode: 0o600 })
      if (scenario === "lock") await writeFile(`${filename}.lock`, "NEVER-OUTPUT existing lock owner", { mode: 0o600 })
      const child = Bun.spawn([process.execPath, new URL("../src/tui.ts", import.meta.url).pathname, "decision", "watch", "ses_root", "--family", "--follow", "--state", filename, "--server", server.url], { stdin: "ignore", stdout: "pipe", stderr: "pipe" })
      const [stdout, stderr, exit] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited])
      expect(exit).toBe(1)
      expect(stdout).toBe("")
      expect(stderr).toContain(`[${code}]`)
      for (const privateValue of ["NEVER-OUTPUT", filename, dir, homedir(), server.url]) expect(stderr).not.toContain(privateValue)
      expect(await readFile(filename, "utf8")).toBe(data)
      if (scenario === "lock") expect(await readFile(`${filename}.lock`, "utf8")).toBe("NEVER-OUTPUT existing lock owner")
    } finally { server.close(); await rm(dir, { recursive: true, force: true }) }
  }, 20_000)
}

for (const follow of [true, false]) {
  test(`installed ${follow ? "follow sanitizes" : "one-shot preserves"} a version mismatch warning and preserves native health resolution`, async () => {
    const scratch = path.join(homedir(), ".local/share/ycoding/tasks")
    await mkdir(scratch, { recursive: true })
    const dir = await realpath(await mkdtemp(path.join(scratch, "decision-follow-version-")))
    const filename = path.join(dir, "state.json")
    const server = followServer({ version: "NEVER-OUTPUT-native-version", read: (name) => name === "health.get" ? undefined : new Error("NEVER-OUTPUT native failure") })
    try {
      const child = Bun.spawn([process.execPath, new URL("../src/tui.ts", import.meta.url).pathname, "decision", "watch", "ses_root", ...(follow ? ["--family", "--follow", "--state", filename] : []), "--server", server.url], { stdin: "ignore", stdout: "pipe", stderr: "pipe" })
      const [stdout, stderr, exit] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited])
      expect(exit).toBe(1)
      expect(stdout).toBe("")
      if (follow) {
        expect(stderr).toContain("[server-version-mismatch]")
        expect(stderr).toContain("[observer-failed]")
        for (const value of ["NEVER-OUTPUT", server.url, dir, homedir()]) expect(stderr).not.toContain(value)
      } else expect(stderr).toContain(`Warning: Server at ${server.url} has version NEVER-OUTPUT-native-version; this client is ${InstallationVersion}. Continuing anyway.`)
      expect(server.authorizations).toHaveLength(1)
      expect(server.requests.length).toBeGreaterThan(0)
    } finally { server.close(); await rm(dir, { recursive: true, force: true }) }
  }, 20_000)
}
