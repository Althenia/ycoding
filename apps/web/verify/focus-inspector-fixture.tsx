import { RouterProvider, createRootRoute, createRouter } from "@tanstack/solid-router"
import { noticePageValue, type RemoteCapturedChangesPage } from "@ycoding-ai/remote"
import { render } from "solid-js/web"
import { App } from "../src/app"
import { RemoteProvider } from "../src/remote/context"
import { createRemoteStore } from "../src/remote/store"
import type { RemoteRequestOutcome, RemoteTransport, RemoteTransportHandlers, RemoteTransportStatus } from "../src/remote/transport"
import { ATELIER_VIEW_KEY, createAtelierView } from "../src/remote/ui/atelier-view"
import { ReaderPanels, createReadingRoom } from "../src/remote/ui/reading-room"
import { ThemeProvider } from "../src/theme/theme-store"
import { accountedTask } from "../test/usage-fixture"
import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/styles/remote.css"

const params = new URLSearchParams(location.search)
const isolated = params.has("mounted")
const scenario = params.get("scenario")
const empty = scenario === "empty"
const unavailable = scenario === "unavailable"
const width = params.get("width")
if (width !== "320" && width !== "440") throw new Error("Specify inspector width")
document.documentElement.style.setProperty("--fixture-width", `${width}px`)
Object.keys(localStorage).filter(key => key.startsWith("ycoding.workbench")).forEach(key => localStorage.removeItem(key))
localStorage.setItem(ATELIER_VIEW_KEY, "focus")
localStorage.setItem("ycoding.theme", "dark")

const sessionID = "ses_guide"
const devices = [{ id: "dev_guide", name: "Synthetic studio", createdAt: 1, status: "active", online: true }] as const
const workspace = { id: "wsp_guide", projectID: "prj_guide", directory: "/fixture/guide", name: "Guide" }
const time = { created: Date.now() - 120_000, updated: Date.now() - 1_000 }
const model = { id: "illustration", providerID: "synthetic" }
const session = { id: sessionID, title: "Synthetic field guide", projectID: workspace.projectID, location: { directory: workspace.directory }, agent: "Editor", model, time, running: true }
const metrics = { tokens: { input: 8_000, output: 620, reasoning: 120, cache: { read: 24_000, write: 0 } }, metadata: { "ycoding.contextUsed": 32_000 },
  diagnostics: { contextLimit: 80_000, providerCache: { readReported: true, writeReported: true }, contextBreakdown: { system: 3_000, tools: 6_000, user: 4_500, assistant: 9_000, reasoning: 1_500, toolCalls: 4_500, other: 1_500 } } }
const files = ["credits.md", "index.md", "illustrated-guide/cover-and-inside-panel-captions-for-every-translated-edition.md"]
const messages = files.flatMap((path, index) => {
  const created = time.created + index * 20_000
  return [
    { id: `msg_prompt_${index}`, type: "user", text: `Proofread ${path}`, time: { created, consumed: created } },
    { id: `msg_reply_${index}`, type: "assistant", agent: "Editor", model: scenario === "stale" ? { ...model, id: "previous" } : model,
      content: [{ type: "text", text: `Checked ${path}.` }], time: { created: created + 1, completed: created + 10_000 }, ...(!empty && !unavailable && index === 2 ? metrics : {}) },
  ]
})
const changes: RemoteCapturedChangesPage["data"] = files.map((path, index) => {
  const counts = { path, status: "modified" as const, additions: unavailable ? 0 : 1, deletions: unavailable ? 0 : 1 }
  const diff = index === 2 ? "@@ -14 +14 @@\n-Winter garden\n+Winter garden at dawn" : `@@ -1 +1 @@\n-Old heading\n+Updated ${path}`
  return { ...counts, placementMessageID: `msg_reply_${index}`, files: [unavailable ? { ...counts, diff: "", unavailable: true } : { ...counts, diff }] }
})
const tasks = [
  { sessionID: "ses_proof", description: "Proof captions for the illustrated field guide across all translated editions", state: "running" },
  { sessionID: "ses_contrast", description: "Check contrast", state: "waiting", question: { id: "qst_caption", text: "Which caption should lead?", deferred: true } },
  { sessionID: "ses_spacing", description: "Compare the printed field guide against the revised illustrated index and correct the caption spacing", state: "completed" },
  { sessionID: "ses_cover", description: "Export cover proof", state: "failed" },
  { sessionID: "ses_older", description: "Validate earlier illustrations", state: "completed" },
].map(task => ({ ...task, parentID: sessionID, agent: "Editor", background: true, time, revision: 1 }))
const reviews = [
  { itemID: "rvw_cover", kind: "permission", sessionTitle: "Cover study", reason: "refused", origin: { requestID: "per_cover" },
    payload: { type: "permission", action: "Generate a print preview of the folded field guide with alternate captions?", resources: ["Print preview"], requestID: "per_cover" } },
  { itemID: "rvw_caption", kind: "question", sessionTitle: "Index proof", reason: "free_text", origin: { messageID: "msg_reply_2", callID: "call_caption" },
    payload: { type: "form", title: "Which caption should lead?", fields: [{ key: "caption", type: "string", title: "Caption" }] } },
].map(item => ({ ...item, created: time.created, sessionID, rootSessionID: sessionID }))
const loading = Promise.withResolvers<void>()
const decision = Promise.withResolvers<RemoteRequestOutcome>()
const calls: { operation: string; id?: string; input?: Readonly<Record<string, unknown>> }[] = []
const unexpected: string[] = []
const settled = new Set<string>()
const status = { online: true, failed: scenario === "error", running: true, sequence: 42, subscriptions: 0 }
const listeners: { current?: RemoteTransportHandlers } = {}
const ok = (value: unknown): RemoteRequestOutcome => ({ status: "ok", value })
const data = (value: unknown) => ok({ data: value })
const failed: RemoteRequestOutcome = { status: "failed", error: { code: "internal_error", message: "Connection lost" } }
const unsupported: RemoteRequestOutcome = { status: "failed", error: { code: "unknown_operation", message: "Unavailable" } }
const reject = (name: string) => { unexpected.push(name); return failed }
const request: RemoteTransport["request"] = async (operation, request) => {
  const id = request?.sessionID
  const input = request?.input
  calls.push({ operation, id, input })
  if (!status.online) return { status: "unavailable", reason: "not-connected" }
  if (["session.capturedChanges.list", "session.review.list", "session.subagent.list", "session.usageReport"].includes(operation)) {
    if (id !== sessionID) return reject(operation)
    if (scenario === "loading") await loading.promise
    if (status.failed) return failed
  }
  switch (operation) {
    case "keepAwake.get": return id === undefined && input === undefined && request?.timeoutMs === 5_000 ? unsupported : reject(operation)
    case "session.status": return ok({ running: status.running ? [sessionID] : [], attention: [], failed: [], lost: [] })
    case "session.list": return data({ data: input?.status && input.status !== "running" ? [] : [session], cursor: {} })
    case "session.get": return id === sessionID ? data(session) : reject(operation)
    case "session.snapshot": return id !== sessionID ? reject(operation) : data({ session, messages: status.sequence === 44 ? [...messages, { type: "assistant", id: "msg_live", agent: "Editor", model, content: [{ type: "text", text: "Proofreading the final captions" }], time: { created: time.updated } }] : messages, sourceEpoch: "epoch_guide", watermark: { type: "log.synced", aggregateID: sessionID, seq: status.sequence } })
    case "session.log.read": return data({ items: [], watermark: status.sequence })
    case "event.subscribe": {
      if (scenario === "opening") await loading.promise
      return ok({ subscription_id: `sub_guide_${++status.subscriptions}` })
    }
    case "event.unsubscribe": return ok(null)
    case "session.capturedChanges.list": {
      if (empty) return data([])
      if (input === undefined) return ok({ data: changes.slice(0, 2), cursor: { next: "last" } })
      return input.cursor === "last" && Object.keys(input).length === 1 ? data(changes.slice(2)) : reject(operation)
    }
    case "session.review.list": return data(empty ? [] : reviews.filter(item => !settled.has(item.itemID)))
    case "session.review.decide": {
      if (id !== sessionID || input?.itemID !== "rvw_cover" || settled.has(input.itemID)) return reject(operation)
      const result = await decision.promise
      if (result.status === "ok") settled.add(input.itemID)
      return result
    }
    case "session.todo.list": return data(empty || unavailable ? [] : [
      { content: "Gather captions", status: "completed", priority: "high" },
      { content: "Check every foldout against the illustrated index and print edition", status: "in_progress", priority: "high" },
      { content: "Export proof", status: "pending", priority: "medium" },
    ])
    case "session.usageReport": return unavailable || empty ? unsupported : data({ group: "model", scope: "session", rows: [], rowCount: 1,
      total: { cost: 1.2, costCoverage: { pricedRequests: 2, unpricedRequests: 1 }, costProvenance: "recorded", logical: 3, physical: 3, continued: 0, helpers: 0, fallback: 0, tokens: { input: 90_000, output: 9_000, reasoning: 1_000, cache: { read: 24_000, write: 0 } } } })
    case "session.subagent.list": {
      if (input && input.cursor !== "older") return reject(operation)
      const rows = empty ? [] : input?.cursor ? tasks.slice(4) : tasks.slice(0, 4)
      return data({ data: rows.map(row => row.state === "running" && !status.running ? { ...row, state: "completed", revision: 2 } : row), summary: { total: empty ? 0 : tasks.length, active: empty ? 0 : status.running ? 2 : 1 }, cursor: empty || input ? {} : { next: "older" } })
    }
    case "session.team.shell.list": return unavailable ? unsupported : data(empty ? [] : [
      { id: "sh_proof", ownerID: sessionID, command: "Build print preview", status: "exited", startedAt: time.created, completedAt: time.updated },
      { id: "sh_live", ownerID: sessionID, command: "Verify typesetting", status: status.running ? "running" : "exited", startedAt: time.updated },
    ])
    case "shell.output": {
      if (id !== sessionID || (input?.id !== "sh_proof" && input?.id !== "sh_live") || typeof input.cursor !== "number") return reject(operation)
      const text = input.id === "sh_live" ? "Checking captions\n" : "Missing cover artwork\n"
      return ok({ status: input.id === "sh_live" ? "running" : "exited", data: { output: text.slice(input.cursor), cursor: text.length, size: text.length, truncated: false } })
    }
    case "session.taskCosts": {
      const task = accountedTask("ses_spacing")
      return data({ history: "retained", tasks: [task], total: task.total })
    }
    case "session.family.activity": return data([{ sessionID, executing: status.running }, ...(Array.isArray(input?.sessionIDs) ? input.sessionIDs.map(id => ({ sessionID: id, executing: id === "ses_proof" && status.running })) : [])])
    case "session.autonomy.get": {
      if (id !== sessionID || input !== undefined) return reject(operation)
      const modes = { permissions: "manual", guardrails: "manual", answers: "manual" }
      return data({ mode: "normal", ...modes, effective: { ...modes, inherited: {}, deferred: false, guardrailsEnabled: true, execution: "sandboxed" } })
    }
    case "session.form.list": return ok([])
    case "session.scenario.list": {
      if (id !== sessionID) return reject(operation)
      if (input !== undefined && (Object.keys(input).some(key => key !== "messageID" && key !== "limit") || (input.messageID !== undefined && typeof input.messageID !== "string") || (input.limit !== undefined && typeof input.limit !== "number"))) return reject(operation)
      return data({ blocks: [], truncated: false })
    }
    case "meeting.capabilities": return id === undefined && input?.include_voice_routes === true && Object.keys(input).length === 1 && request?.workspaceID === workspace.id ? unsupported : reject(operation)
    case "session.permission.list": case "session.guardrail.request.list": case "session.pending.list": case "session.compaction.list":
    case "session.team.economics": case "session.side-chat.list": case "coordination.list": return data([])
    case "workspace.list": return data([workspace])
    case "notice.subscribe": case "notice.list": return ok(noticePageValue({ notices: [], total: 0, unavailable: false }))
    case "telemetry.consent.get": case "coordination.settings": case "session.interaction.status": case "session.guardrail.status": return unsupported
    case "catalog.get": return ok({ agents: [{ id: "Editor", name: "Editor", mode: "primary", hidden: false }], models: [], commands: [], skills: [], references: [], resources: [] })
    default: return reject(operation)
  }
}
const unexpectedHttp = async (): Promise<never> => { throw new Error("Unexpected synthetic account mutation") }
const store = createRemoteStore({
  http: {
    me: async () => ({ ok: true, value: { user: { id: "user_guide" }, session: { expiresAt: Date.now() + 600_000 }, devices } }),
    devices: async () => ({ ok: true, value: devices }),
    createEnrollment: unexpectedHttp, revokeEnrollment: unexpectedHttp, enrollments: unexpectedHttp, revokeDevice: unexpectedHttp, setDeviceAlias: unexpectedHttp, removeRevokedDevices: unexpectedHttp, logout: unexpectedHttp,
  },
  createTransport: (deviceID, handlers) => {
    if (deviceID !== devices[0].id) throw new Error("Unexpected synthetic device")
    listeners.current = handlers
    const current = (): RemoteTransportStatus => status.online ? { kind: "open" } : { kind: "connecting", attempt: 1 }
    return { request, status: current, connect: () => handlers.onStatus?.(current()), close: () => {}, setPriority: () => {}, hasMatchingContract: () => true }
  },
})
const emit = (type: string, data: object) => listeners.current?.onEvents?.(sessionID, [{ type, data: { ...data, sessionID } }])
Object.assign(window, { inspectorFixture: {
  calls, unexpected, state: store.state,
  release: () => { status.failed = false; loading.resolve() },
  settle: (result: string) => decision.resolve(result === "ok" ? ok(null) : result === "failed" ? failed : { status: "unknown", error: { code: "outcome_unknown", message: "Awaiting result" } }),
  start: () => {
    emit("session.status", { status: { type: "busy" } })
    listeners.current?.onEvents?.(sessionID, ["session.step.started", "session.text.started"].map(type => ({ type, durable: { aggregateID: sessionID, seq: ++status.sequence, version: 1 }, data: { sessionID, assistantMessageID: "msg_live", agent: "Editor", model, ordinal: 0 } })))
    emit("session.text.delta", { assistantMessageID: "msg_live", ordinal: 0, delta: "Proofreading the final captions" })
  },
  finish: () => {
    status.running = false
    listeners.current?.onSessionStatus?.({ running: [], attention: [] })
    listeners.current?.onEvents?.(sessionID, [{ type: "session.synthetic", id: "evt_proof", durable: { aggregateID: sessionID, seq: ++status.sequence, version: 1 },
      data: { sessionID, messageID: "msg_done", text: "Captions checked", metadata: { source: "subagent_notification", childID: "ses_proof", type: "completed", revision: 2 } } }])
    emit("session.status", { status: { type: "idle" } })
  },
  disconnect: () => {
    status.online = false
    listeners.current?.onStatus?.({ kind: "closed", code: 1006, reason: "Synthetic disconnect", retryable: true })
    listeners.current?.onStatus?.({ kind: "connecting", attempt: 1 })
  },
  reconnect: () => {
    status.online = true
    listeners.current?.onStatus?.({ kind: "open" })
    listeners.current?.onReconnect?.()
  },
} })

function MountedInspector() {
  const atelier = createAtelierView(() => false, null)
  atelier.set("focus")
  const room = createReadingRoom(atelier, () => true, () => false)
  Object.assign(window, { openInspectorGraph: () => { if (!room.changes()) room.toggle("changes") } })
  return <main class="workspace"><div class="workspace__main" style={{ height: "100dvh" }}>
    <ReaderPanels room={{ ...room, opened: side => side === "changes" }} sessions={() => null} newChat={() => null} />
  </div></main>
}
const root = document.getElementById("app")!
if (isolated) {
  history.replaceState(null, "", "/")
  const router = createRouter({ routeTree: createRootRoute({ component: () => <RemoteProvider createStore={() => store}><MountedInspector /></RemoteProvider> }) })
  render(() => <ThemeProvider><RouterProvider router={router} /></ThemeProvider>, root)
  await store.load()
  store.watchTeam(true)
  await store.selectSession(sessionID)
} else {
  history.replaceState(null, "", `/remote/session?session_id=${sessionID}&device_id=${devices[0].id}`)
  render(() => <ThemeProvider><App createRemoteStore={() => store} /></ThemeProvider>, root)
}
