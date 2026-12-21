import { expect, test } from "bun:test"
import { QueryObserver } from "@tanstack/solid-query"
import {
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
} from "../../../shared/src/protocol/v5/moq"
import { Connector_ErrorSchema, create, encodeStrict, ResultSchema, Settlement, TypedPayloadSchema, WireLimit, type Decision } from "@ycoding-ai/remote"
import { writeWireMessage } from "./wire"
import { fixtureSession, fixtureSnapshot, fixtureSourceEpoch, type BinarySocket } from "../../test/wire-peer"
import { storeTracksFixture } from "../../test/tracks-store"
import { evidencePrompt } from "@ycoding-ai/remote/atelier"
import { promptReceipt } from "./view-model"
import { createRemoteQueries } from "./queries"

type Held = { readonly dispatch: Extract<Decision, { type: "dispatch" }>; readonly peer: BinarySocket }
const permission = (id: string) => ({ data: [{ id, sessionID: "ses_a", action: "bash", resources: [`echo ${id}`] }] })

const workspace = { id: "wsp_work", projectID: "prj_fixture", directory: "/work", name: "Work" }
const sessionPage = (...ids: string[]) => ({ data: { data: ids.map(fixtureSession), cursor: {} } })

function activeInventory() {
  const data = { title: "Before", job: "sh_before" }
  const held: Held[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation === "session.get" && request.sessionID?.startsWith("ses_busy_")) {
      held.push({ dispatch, peer })
      return true
    }
    if (request.operation === "coordination.list") {
      peer.result(dispatch, { data: [] })
      return true
    }
    if (request.operation === "coordination.settings") {
      peer.result(dispatch, { data: { enabled: false, categories: [], actions: [], resources: [] } })
      return true
    }
    if (request.operation === "usage.dashboard" && request.input?.refresh === false) {
      peer.result(dispatch, { data: { status: "preparing" } })
      return true
    }
    if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) {
      peer.result(dispatch, { data: [workspace] })
      return true
    }
    if (request.operation === "session.list" && request.input?.workspace === workspace.id) {
      peer.result(dispatch, { data: { data: [{ ...fixtureSession("ses_a"), title: data.title }], cursor: {} } })
      return true
    }
    if (request.sessionID !== "ses_a") return false
    if (request.operation === "session.subagent.list") {
      peer.result(dispatch, { data: { data: [], cursor: {}, summary: { total: 0, active: 0, running: 0, waiting: 0 } } })
      return true
    }
    if (request.operation !== "session.team.shell.list") return false
    peer.result(dispatch, { data: [{ id: data.job, ownerID: "ses_a", command: "check", status: "running", startedAt: 1 }], truncated: false })
    return true
  } })
  const scope = { deviceID: f.store.state().activeDeviceID!, generation: f.store.state().generation }
  const queries = createRemoteQueries(f.store.link, f.store.queryClient)
  const projects = new QueryObserver(f.store.queryClient, queries.coordination(scope, true))
  const close = projects.subscribe(() => {})
  return { ...f, data, scope, held, queries, projects, cleanup() { close(); f.cleanup() } }
}

test("sustained inventory notices update Sessions but coalesce Projects, Team, review, log and dashboard invalidation through the final change", async () => {
  const f = activeInventory()
  try {
    expect((await f.projects.refetch()).isSuccess).toBe(true)
    await f.advance(0)
    f.store.watchTeam(true)
    await f.store.selectSession("ses_a")
    await f.advance(0)
    expect(f.store.state().team?.shells.map(row => row.id)).toEqual([f.data.job])
    const socket = f.sockets[0]!
    const start = socket.dispatches.length
    const revision = f.store.state().inventoryRevision ?? 0
    const reads = (operation: string) => socket.requests().slice(start).filter(row => row.operation === operation).length
    for (let window = 1; window <= 10; window++) {
      f.data.title = `Revision ${window}`
      f.data.job = `sh_${window}`
      for (let n = 0; n < 8; n++) socket.control({ case: "inventoryInvalidated", value: {} })
      await f.advance(750)
      expect(f.store.state().sessions[0]?.title).toBe(f.data.title)
      if (window === 8) expect(f.store.state().team?.shells.map(row => row.id)).toEqual([f.data.job])
    }
    await f.advance(750)
    expect(f.store.state().team?.shells.map(row => row.id)).toEqual(["sh_10"])
    for (const operation of ["coordination.list", "coordination.settings", "session.team.shell.list", "session.review.list", "session.log.read"]) {
      expect(reads(operation)).toBeGreaterThan(1)
      expect(reads(operation)).toBeLessThanOrEqual(4)
    }
    expect((f.store.state().inventoryRevision ?? 0) - revision).toBeLessThanOrEqual(4)
    const settled = reads("session.team.shell.list")
    await f.advance(10_000)
    expect(reads("session.team.shell.list")).toBe(settled)
    expect(socket.failures).toEqual([])
  } finally { f.cleanup() }
})

test("a saturated Session inventory waits for returned RPC credit without reporting a relay limit or delaying interrupt", async () => {
  const f = activeInventory()
  try {
    expect((await f.projects.refetch()).isSuccess).toBe(true)
    await f.advance(0)
    f.store.watchTeam(true)
    await f.store.selectSession("ses_a")
    await f.advance(5_000)
    const capacity = WireLimit.PENDING_REQUESTS - 2 * Math.floor(WireLimit.PENDING_REQUESTS / 8)
    const busy = Array.from({ length: capacity }, (_, index) => f.store.link.request(f.scope, "session.get", { sessionID: `ses_busy_${index}` }))
    expect(f.held).toHaveLength(capacity)
    const socket = f.sockets[0]!
    const start = socket.dispatches.length
    const refused: string[] = []
    const unsubscribe = f.store.subscribe(() => {
      const state = f.store.state()
      for (const message of [state.sessionListNotice, state.notice]) if (message?.includes("request limit")) refused.push(message)
    })
    socket.control({ case: "inventoryInvalidated", value: {} })
    const dashboard = f.queries.loadUsageDashboard(f.scope, {}, "publication")
    await f.advance(0)
    expect((await f.store.link.request(f.scope, "session.interrupt", { sessionID: "ses_a" })).status).toBe("ok")
    expect(socket.requests().slice(start).map(row => row.operation)).toEqual(["session.interrupt"])
    for (const [index, read] of f.held.entries()) read.peer.result(read.dispatch, { data: fixtureSession(`ses_busy_${index}`) })
    await Promise.all(busy)
    await dashboard
    await f.advance(0)
    unsubscribe()
    expect(refused).toEqual([])
    expect(socket.requests().slice(start).filter(row => row.operation === "session.list").map(row => row.input?.status)).toEqual([undefined, "running", "idle"])
    expect(f.store.state().carouselStatus).toBe("ready")
    expect(f.store.state().team?.shellStatus).toBe("ready")
    expect(f.store.state().view?.review?.status).toBe("ready")
    expect(f.projects.getCurrentResult().isSuccess).toBe(true)
    expect(socket.requests().slice(start).filter(row => row.operation === "coordination.list")).toHaveLength(1)
    expect(socket.requests().slice(start).filter(row => row.operation === "usage.dashboard")).toHaveLength(1)
    expect(f.store.queryClient.getQueryData(f.queries.usageStage(f.scope).queryKey)).toMatchObject({ overview: { phase: "preparing" } })
    for (const operation of ["session.team.shell.list", "session.log.read", "session.review.list"]) {
      expect(socket.requests().slice(start).filter(row => row.operation === operation && row.sessionID === "ses_a")).toHaveLength(1)
    }
    expect(socket.failures).toEqual([])
  } finally { f.cleanup() }
})

test.each(["no new notice", "new permission error"])("a recovered running list clears only its own refusal: %s", async scenario => {
  let refuse = true
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) {
      peer.result(dispatch, { data: [workspace] })
      return true
    }
    if (request.operation === "session.permission.list" && request.sessionID === "ses_a") {
      peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", message: "Permissions busy" })
      return true
    }
    if (!refuse || request.operation !== "session.list" || request.input?.status !== "running") return false
    peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", message: "Inventory busy" })
    return true
  } })
  try {
    await f.advance(0)
    await f.advance(0)
    expect(f.store.state().notice).toContain("Inventory busy")
    expect(f.store.state().carouselStatus).toBe("error")
    refuse = false
    if (scenario === "new permission error") await f.store.selectSession("ses_a")
    f.store.refreshSessions()
    await f.advance(5_000)
    expect(f.store.state().carouselStatus).toBe("ready")
    expect(f.store.state().notice).toBe(scenario === "new permission error" ? "Session state: Permissions busy" : undefined)
  } finally { f.cleanup() }
})

function heldInventory() {
  const groups: Held[] = []
  const pages: (Held & { workspace: string; search: unknown })[] = []
  const reviews: string[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation === "session.review.list" && request.sessionID === "ses_a") reviews.push(dispatch.requestID)
    if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) {
      groups.push({ dispatch, peer })
      return true
    }
    if (request.operation !== "session.list") return false
    if (typeof request.input?.workspace !== "string") {
      peer.result(dispatch, sessionPage())
      return true
    }
    pages.push({ dispatch, peer, workspace: request.input.workspace, search: request.input.search })
    return true
  } })
  const discover = async (...items: (typeof workspace)[]) => {
    const read = groups.shift()!
    read.peer.result(read.dispatch, { data: items })
    await f.advance(0)
  }
  const list = async (group: typeof workspace, ...ids: string[]) => {
    const page = pages.shift()!
    expect(page.workspace).toBe(group.id)
    page.peer.result(page.dispatch, sessionPage(...ids))
    await f.advance(0)
  }
  return { ...f, pages, groups, reviews, discover, list }
}

test("continuous inventory notices supersede the old page once and publish the replacement before the next refresh", async () => {
  const f = heldInventory()
  const invalidate = async () => {
    for (let n = 0; n < 8; n++) f.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
    await f.advance(750)
  }
  try {
    await f.advance(0)
    await f.discover(workspace)
    const old = f.pages.shift()!
    await invalidate()
    expect(old.peer.cancelled.has(old.dispatch.requestID)).toBe(true)
    await f.discover(workspace)
    await invalidate()
    expect(f.pages).toHaveLength(1)
    expect(f.groups).toHaveLength(0)
    await f.list(workspace, "ses_current")
    expect(f.store.state().advertised).toEqual(["ses_current"])
    expect(f.store.state().sessionListStatus).toBe("ready")
    expect(f.groups).toHaveLength(1)
    await f.discover(workspace)
    await f.list(workspace, "ses_latest")
    await f.advance(6_000)
    expect(f.store.state().sessions.map(row => row.id)).toEqual(["ses_latest"])
    expect(f.groups).toHaveLength(0)
    expect(f.pages).toHaveLength(0)
  } finally { f.cleanup() }
})

test("a reopening Session coalesces inventory bursts while its first workspace read is stalled", async () => {
  const f = heldInventory()
  try {
    await f.store.selectSession("ses_a")
    await f.advance(0)
    const before = f.reviews.length
    for (let index = 0; index < 6; index++) {
      f.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
      await f.advance(100)
    }
    expect(f.reviews.length - before).toBe(1)
    await f.advance(150)
    expect(f.reviews.length - before).toBe(2)
    expect(f.groups).toHaveLength(1)
    await f.discover(workspace)
    await f.list(workspace, "ses_a")
    expect(f.store.state().sessionListStatus).toBe("ready")
    expect(f.groups).toHaveLength(1)
    await f.discover(workspace)
    await f.list(workspace, "ses_a")
    await f.advance(2_000)
    expect(f.groups).toHaveLength(0)
    expect(f.reviews.length - before).toBe(2)
  } finally { f.cleanup() }
})

test.each([100, 300])("search before the initial workspace reply at %ims reads the current query once and leaves loading", async delay => {
  const f = heldInventory()
  try {
    await f.advance(0)
    f.store.searchSessions("match")
    await f.advance(delay)
    expect(f.groups).toHaveLength(1)
    await f.discover(workspace)
    expect(f.pages.map(page => page.search)).toEqual(["match"])
    await f.list(workspace, "ses_match")
    await f.advance(500)
    expect(f.pages).toHaveLength(0)
    expect(f.store.state()).toMatchObject({ sessionListStatus: "ready", advertised: ["ses_match"] })
  } finally { f.cleanup() }
})

test("a reopened Session resolved before workspace discovery selects its own group instead of the first group", async () => {
  const other = { id: "wsp_other", projectID: "prj_other", directory: "/other", name: "Other" }
  const f = heldInventory()
  try {
    await f.store.selectSession("ses_a")
    expect(f.store.state().selectedSessionInfo?.directory).toBe(workspace.directory)
    await f.discover(other, workspace)
    expect(f.store.state().selectedWorkspaceID).toBe(workspace.id)
    await f.list(workspace, "ses_a", "ses_b")
    expect(f.store.state().advertised).toEqual(["ses_a", "ses_b"])
    f.store.selectWorkspace(other.id)
    await f.advance(0)
    await f.list(other)
    f.store.refreshSessions()
    await f.advance(0)
    await f.discover(other, workspace)
    await f.list(other)
    expect(f.store.state().selectedWorkspaceID).toBe(other.id)
    expect(f.store.state().sessions).toEqual([])
  } finally { f.cleanup() }
})

test("a status change during reconnect shares workspace reconciliation instead of racing a second list", async () => {
  const f = heldInventory()
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_a")
    f.sockets[0]!.drop()
    await f.advance(50)
    f.sockets[1]!.open()
    await f.advance(0)
    f.sockets[1]!.control({ case: "status", value: { running: ["ses_b"], attention: [] } })
    await f.advance(0)
    expect(f.store.state().sessionStatus?.running.has("ses_b")).toBe(true)
    expect(f.store.state().advertised).toEqual(["ses_a"])
    await f.discover(workspace)
    expect(f.pages).toHaveLength(1)
    await f.list(workspace, "ses_b")
    await f.advance(6_000)
    expect(f.store.state().sessions).toMatchObject([{ id: "ses_b", running: true }])
    expect(f.pages).toHaveLength(0)
  } finally { f.cleanup() }
})

test("a refused workspace refresh releases the superseded page and keeps confirmed rows available", async () => {
  const f = heldInventory()
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_a")
    f.sockets[0]!.control({ case: "status", value: { running: ["ses_a"], attention: [] } })
    await f.advance(0)
    expect(f.store.state().sessionPageLoading).toBe(true)
    f.store.refreshSessions()
    await f.advance(0)
    const read = f.groups.shift()!
    read.peer.error(read.dispatch, Connector_ErrorSchema.typeName, { code: "invalid_message", message: "Inventory unavailable" })
    await f.advance(0)
    expect(f.store.state().sessionListNotice).toContain("Inventory unavailable")
    expect(f.store.state().sessionPageLoading).toBe(false)
    expect(f.store.state().advertised).toEqual(["ses_a"])
  } finally { f.cleanup() }
})

test("opening Team reserves the verified family reads before scenarios and shows shells while the task list is pending", async () => {
  const reads: string[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.sessionID !== "ses_b") return false
    reads.push(request.operation)
    if (request.operation === "session.subagent.list") return true
    if (request.operation !== "session.team.shell.list") return false
    peer.result(dispatch, { data: [{ id: "sh_active", ownerID: "ses_b", command: "bun test", status: "running", startedAt: 1 }], truncated: false })
    return true
  } })
  try {
    f.store.watchTeam(true)
    await f.store.selectSession("ses_b")
    await f.advance(0)
    expect(f.store.state().team?.shells.map(row => row.id)).toEqual(["sh_active"])
    expect(f.store.state().team?.status).toBe("loading")
    expect(reads.filter(op => ["session.scenario.list", "session.subagent.list", "session.team.shell.list"].includes(op))).toEqual([
      "session.subagent.list", "session.team.shell.list", "session.scenario.list",
    ])
  } finally { f.cleanup() }
})

test("a confirmed archive survives status publication and an open-root refresh until explicit restore", async () => {
  const f = heldInventory()
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_b")
    await f.store.selectSession("ses_b")
    expect((await f.store.archiveSession("ses_b", true)).status).toBe("ok")
    const visible = () => f.store.state().sessions.filter(row => !row.archived).map(row => row.id)
    expect(visible()).toEqual([])
    f.sockets[0]!.control({ case: "status", value: { running: [], attention: [] } })
    await f.advance(0)
    expect(visible()).toEqual([])
    await f.discover(workspace)
    await f.list(workspace)
    expect(visible()).toEqual([])
    expect((await f.store.restoreSession("ses_b")).status).toBe("ok")
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_b")
    expect(visible()).toEqual(["ses_b"])
  } finally { f.cleanup() }
})

test("reviewed evidence holds an uncertain admission across recovery and refuses stale manual retry", async () => {
  const ref = { sessionID: "ses_a", messageID: "msg_test", eventID: "tool:check", label: "Tests", excerpt: "exit 1", source: "failed" }
  const text = (await evidencePrompt("ses_a", "Why?", [ref], [ref]))!
  const submitted: string[] = []
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation !== "session.prompt") return false
    expect(request.sessionID).toBe("ses_a")
    expect(request.input?.text).toBe(text)
    expect(typeof request.input?.id).toBe("string")
    submitted.push(String(request.input?.id))
    peer.body({ case: "result", value: create(ResultSchema, {
      requestId: dispatch.requestID, operationId: dispatch.operation.operationId, settlement: Settlement.COMPLETED,
      outcome: { case: "error", value: create(TypedPayloadSchema, {
        typeName: Connector_ErrorSchema.typeName,
        payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, { code: "outcome_unknown", message: "Receipt unavailable" })),
      }) },
    }) })
    return true
  } })
  try {
    await f.flushMicrotasks()
    const selecting = f.store.selectSession("ses_a")
    await f.advance(0)
    await selecting
    let current = true
    expect(await f.store.sendPrompt({ text, delivery: "steer", evidenceCurrent: () => current })).toBe(true)
    await f.advance(0)
    await f.advance(5000)
    expect(submitted).toHaveLength(1)
    const id = submitted[0]!
    const pending = () => f.store.state().mutations.find(entry => entry.id === id)
    expect(promptReceipt("pending", "steer", pending())).toMatchObject({ state: "unknown", detail: expect.stringContaining("Receipt unavailable") })
    f.sockets[0]!.drop()
    await f.advance(50)
    f.sockets[1]!.open()
    await f.advance(5000)
    expect(f.sockets.length).toBeGreaterThan(1)
    expect(f.store.state().live?.verified).toBe(true)
    expect(submitted).toEqual([id])
    current = false
    await f.store.retryMutation(id)
    await f.advance(0)
    expect(submitted).toEqual([id])
    expect(pending()?.detail).toContain("changed")
    f.store.dismissMutation(id)
    expect(pending()).toBeUndefined()
  } finally { f.cleanup() }
})

test("manual retry of a held evidence prompt settles prerequisite failures and admission drops out of sending without auto-replay", async () => {
  const ref = { sessionID: "ses_a", messageID: "msg_test", eventID: "tool:check", label: "Tests", excerpt: "exit 1", source: "failed" }
  const text = (await evidencePrompt("ses_a", "Why?", [ref], [ref]))!
  let promptCalls = 0
  let agentCalls = 0
  let agentMode: "ok" | "fail" = "ok"
  let promptMode: "unknown" | "drop" = "unknown"
  const submitted: string[] = []
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation === "session.switchAgent") {
      agentCalls += 1
      if (agentMode === "fail") {
        peer.body({ case: "result", value: create(ResultSchema, {
          requestId: dispatch.requestID, operationId: dispatch.operation.operationId, settlement: Settlement.COMPLETED,
          outcome: { case: "error", value: create(TypedPayloadSchema, {
            typeName: Connector_ErrorSchema.typeName,
            payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, { code: "agent_unavailable", message: "Agent busy" })),
          }) },
        }) })
      } else {
        peer.result(dispatch, { data: { ok: true } })
      }
      return true
    }
    if (request.operation !== "session.prompt") return false
    promptCalls += 1
    submitted.push(String(request.input?.id))
    if (promptMode === "drop") {
      peer.drop()
      return true
    }
    peer.body({ case: "result", value: create(ResultSchema, {
      requestId: dispatch.requestID, operationId: dispatch.operation.operationId, settlement: Settlement.COMPLETED,
      outcome: { case: "error", value: create(TypedPayloadSchema, {
        typeName: Connector_ErrorSchema.typeName,
        payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, { code: "outcome_unknown", message: "Receipt unavailable" })),
      }) },
    }) })
    return true
  } })
  try {
    await f.flushMicrotasks()
    const selecting = f.store.selectSession("ses_a")
    await f.advance(0)
    await selecting
    agentMode = "fail"
    expect(await f.store.sendPrompt({ text, delivery: "steer", agent: "build", evidenceCurrent: () => true })).toBe(true)
    await f.advance(0)
    await f.advance(2000)
    expect(agentCalls).toBe(1)
    expect(promptCalls).toBe(0)
    const id = f.store.state().mutations.find(entry => entry.kind === "prompt")?.id!
    const pending = () => f.store.state().mutations.find(entry => entry.id === id)
    expect(pending()?.state).toBe("failed")
    expect(pending()?.phase).toBe("evidence")
    await f.store.retryMutation(id)
    await f.advance(0)
    await f.advance(2000)
    expect(agentCalls).toBe(2)
    expect(pending()?.state).toBe("failed")
    expect(pending()?.phase).toBe("evidence")
    agentMode = "ok"
    promptMode = "drop"
    const retried = f.store.retryMutation(id)
    await f.advance(0)
    await retried
    await f.advance(50)
    f.sockets[1]!.open()
    await f.advance(5000)
    expect(promptCalls).toBe(1)
    expect(submitted).toEqual([id])
    expect(pending()?.state).toBe("unknown")
    expect(pending()?.phase).toBe("evidence")
  } finally { f.cleanup() }
})

test("open-connection unknown prompt admission holds in admitting without auto-replay until explicit retry", async () => {
  let unknown = true
  const submitted: string[] = []
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation !== "session.prompt") return false
    submitted.push(String(request.input?.id))
    if (unknown) {
      peer.body({ case: "result", value: create(ResultSchema, {
        requestId: dispatch.requestID, operationId: dispatch.operation.operationId, settlement: Settlement.COMPLETED,
        outcome: { case: "error", value: create(TypedPayloadSchema, {
          typeName: Connector_ErrorSchema.typeName,
          payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, { code: "outcome_unknown", message: "Receipt unavailable" })),
        }) },
      }) })
      return true
    }
    peer.result(dispatch, { data: { id: request.input?.id, sessionID: "ses_a", type: "user", delivery: "steer", admittedSeq: 2, timeCreated: 2 } })
    return true
  } })
  try {
    await f.flushMicrotasks()
    const selecting = f.store.selectSession("ses_a")
    await f.advance(0)
    await selecting
    expect(await f.store.sendPrompt({ text: "Uncertain once", delivery: "steer" })).toBe(true)
    await f.advance(0)
    await f.advance(5000)
    expect(submitted).toHaveLength(1)
    const id = submitted[0]!
    const pending = () => f.store.state().mutations.find(entry => entry.id === id)
    expect(pending()).toMatchObject({ id, state: "unknown", phase: "admitting" })
    expect(promptReceipt("pending", "steer", pending())).toMatchObject({ state: "unknown", label: "Outcome unknown", detail: expect.stringContaining("Receipt unavailable") })
    unknown = false
    await f.store.retryMutation(id)
    await f.advance(0)
    expect(submitted).toEqual([id, id])
    expect(pending()).toBeUndefined()
  } finally { f.cleanup() }
})

test("Session reads that settle before the first snapshot keep their requests and autonomy after it applies", async () => {
  const held: Held[] = []
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation === "session.snapshot" && request.sessionID === "ses_a") return held.push({ dispatch, peer }) > 0
    if (request.operation === "session.permission.list" && request.sessionID === "ses_a") return peer.result(dispatch, permission("per_first")), true
    return false
  } })
  try {
    await f.flushMicrotasks()
    const selected = f.store.selectSession("ses_a")
    await f.advance(0)
    expect(f.store.state().view?.requests.map((request) => request.id)).toEqual(["per_first"])
    expect(f.store.state().view?.autonomy).toBeDefined()
    expect(held).toHaveLength(1)
    held[0]!.peer.result(held[0]!.dispatch, fixtureSnapshot("ses_a"))
    await f.advance(0)
    await selected
    expect(f.store.state().view?.sourceEpoch).toBe(fixtureSourceEpoch)
    expect(f.store.state().view?.requests.map((request) => request.id)).toEqual(["per_first"])
    expect(f.store.state().view?.autonomy).toBeDefined()
  } finally {
    f.cleanup()
  }
})

test("a new source epoch carries read-owned requests until the following Session read replaces them", async () => {
  const restarted = "epoch_restarted"
  const heldReads: Held[] = []
  const sockets: BinarySocket[] = []
  const f = storeTracksFixture({
    sourceEpoch: (index) => index === 0 ? fixtureSourceEpoch : restarted,
    respond: (request, dispatch, peer) => {
      const second = sockets.indexOf(peer) > 0
      if (request.operation === "session.snapshot" && request.sessionID === "ses_a")
        return peer.result(dispatch, { data: { ...fixtureSnapshot("ses_a").data, sourceEpoch: second ? restarted : fixtureSourceEpoch } }), true
      if (request.operation === "session.permission.list" && request.sessionID === "ses_a" && !second) return peer.result(dispatch, permission("per_before")), true
      if (request.operation === "session.permission.list" && request.sessionID === "ses_a") return heldReads.push({ dispatch, peer }) > 0
      return false
    },
  })
  sockets.push(...f.sockets)
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.advance(0)
    expect(f.store.state().view?.requests.map((request) => request.id)).toEqual(["per_before"])
    f.sockets[0]!.drop()
    await f.advance(50)
    sockets.push(f.sockets[1]!)
    f.sockets[1]!.open()
    await f.advance(0)
    expect(f.store.state().view?.sourceEpoch).toBe(restarted)
    expect(heldReads).toHaveLength(1)
    expect(f.store.state().view?.requests.map((request) => request.id)).toEqual(["per_before"])
    heldReads[0]!.peer.result(heldReads[0]!.dispatch, permission("per_after"))
    await f.advance(0)
    expect(f.store.state().view?.requests.map((request) => request.id)).toEqual(["per_after"])
  } finally {
    f.cleanup()
  }
})

test.each([
  { reason: "encoder_fault", notice: "interrupted" },
  { reason: "event exceeds transfer bound", notice: "exceeded the transfer limit" },
])("PUBLISH_DONE(INTERNAL_ERROR: $reason) ends only the session track and resumes on the same connection", async ({ reason, notice }) => {
  const f = storeTracksFixture()
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    const socket = f.sockets[0]!
    expect(socket.carrier.mode).toBe("tracks")
    const firstReqID = socket.trackRequestID("ses_a")
    expect(firstReqID).toBeDefined()
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(1)
    expect(f.snapshotCounts.get("ses_a")).toBe(1)

    f.notices.length = 0
    f.transportKinds.length = 0
    f.connectionKinds.length = 0

    socket.publishDone(firstReqID!, MOQ_PUBLISH_DONE_INTERNAL_ERROR, reason)
    await f.flushMicrotasks()

    expect(f.sockets).toHaveLength(1)
    expect(socket.closes).toEqual([])
    expect(f.store.state().transport.kind).toBe("open")
    expect(f.store.state().connection.kind).toBe("connected")
    expect(f.transportKinds.every((kind) => kind === "open")).toBe(true)
    expect(f.connectionKinds.every((kind) => kind === "connected")).toBe(true)
    expect(f.notices.some((notice) => notice?.includes("Reconnecting") === true)).toBe(false)
    expect(f.store.state().notice).toContain(notice)
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)
    expect(f.snapshotCounts.get("ses_a")).toBe(2)

    const resumedReqID = socket.trackRequestID("ses_a")
    expect(resumedReqID).toBeDefined()
    expect(resumedReqID).not.toBe(firstReqID)
    socket.events("ses_a", [
      {
        id: "evt_after",
        type: "session.status",
        created: f.clock.now,
        sourceEpoch: fixtureSourceEpoch,
        data: { sessionID: "ses_a", status: { type: "busy" } },
      },
    ])
    await f.advance(10)
    expect(f.store.state().view?.status).toBe("running")
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)
    expect(f.snapshotCounts.get("ses_a")).toBe(2)
  } finally {
    f.cleanup()
  }
})

test("PUBLISH_DONE(TOO_FAR_BEHIND) backs off boundedly on repeated losses without flashing Reconnecting and resets after live events", async () => {
  const f = storeTracksFixture()
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    const socket = f.sockets[0]!
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(1)
    expect(f.snapshotCounts.get("ses_a")).toBe(1)

    f.notices.length = 0
    f.transportKinds.length = 0
    f.connectionKinds.length = 0

    // 1st TOO_FAR_BEHIND: immediate catch-up.
    socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)
    expect(f.snapshotCounts.get("ses_a")).toBe(2)
    expect(f.store.state().transport.kind).toBe("open")
    expect(f.store.state().connection.kind).toBe("connected")
    expect(f.notices.some((notice) => notice?.includes("Reconnecting") === true)).toBe(false)
    expect(f.notices.some((notice) => notice?.toLowerCase().includes("catching up") === true)).toBe(true)

    // Repeated TOO_FAR_BEHIND losses apply bounded backoff: 500ms -> 1s -> 2s -> 5s -> 5s cap.
    const expectedDelays = [500, 1_000, 2_000, 5_000, 5_000]
    let expectedSubscribes = 2
    for (const delayMs of expectedDelays) {
      const currentID = socket.trackRequestID("ses_a")!
      socket.publishDone(currentID, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
      await f.flushMicrotasks()
      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(expectedSubscribes)
      await f.advance(delayMs - 1)
      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(expectedSubscribes)
      await f.advance(1)
      expectedSubscribes += 1
      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(expectedSubscribes)
      expect(f.snapshotCounts.get("ses_a")).toBe(expectedSubscribes)
    }

    expect(f.sockets).toHaveLength(1)
    expect(socket.closes).toEqual([])
    expect(f.transportKinds.every((kind) => kind === "open")).toBe(true)
    expect(f.connectionKinds.every((kind) => kind === "connected")).toBe(true)
    expect(f.notices.some((notice) => notice?.includes("Reconnecting") === true)).toBe(false)

    // Live events reset consecutive retries so the next TOO_FAR_BEHIND recovers immediately.
    socket.events("ses_a", [
      {
        id: "evt_reset",
        type: "session.status",
        created: f.clock.now,
        sourceEpoch: fixtureSourceEpoch,
        data: { sessionID: "ses_a", status: { type: "busy" } },
      },
    ])
    await f.flushMicrotasks()

    socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(expectedSubscribes + 1)
    expect(f.snapshotCounts.get("ses_a")).toBe(expectedSubscribes + 1)
  } finally {
    f.cleanup()
  }
})

test("PUBLISH_DONE(TOO_FAR_BEHIND) defers resubscribe while hidden and cleans up listeners on visibility restore, switch, disconnect, and dispose", async () => {
  const f = storeTracksFixture()
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    const socket = f.sockets[0]!
    const baselineListeners = f.page.listeners.get("visibilitychange") ?? 0

    // Hide tab before TOO_FAR_BEHIND arrives.
    f.page.setHidden(true)
    socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.advance(10_000)

    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(1)
    expect(f.snapshotCounts.get("ses_a")).toBe(1)
    expect(f.store.state().transport.kind).toBe("open")
    expect(f.store.state().notice).not.toContain("Reconnecting")
    expect(f.page.listeners.get("visibilitychange")).toBe(baselineListeners + 1)

    // Restoring visibility resumes catch-up and removes the deferred listener.
    f.page.setHidden(false)
    await f.flushMicrotasks()
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)
    expect(f.snapshotCounts.get("ses_a")).toBe(2)
    expect(f.page.listeners.get("visibilitychange") ?? 0).toBe(baselineListeners)

    // Switching sessions while deferred cancels the visibility listener and prevents stale ses_a resubscribe.
    f.page.setHidden(true)
    socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.page.listeners.get("visibilitychange")).toBe(baselineListeners + 1)

    await f.store.selectSession("ses_b")
    await f.flushMicrotasks()
    expect(f.page.listeners.get("visibilitychange") ?? 0).toBe(baselineListeners)
    f.page.setHidden(false)
    await f.advance(1_000)
    expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)

    // Disconnecting while waiting on a TOO_FAR_BEHIND backoff timer cancels the pending resubscribe.
    socket.publishDone(socket.trackRequestID("ses_b")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(socket, "session/ses_b/live")).toHaveLength(2)
    socket.publishDone(socket.trackRequestID("ses_b")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    f.store.disconnect()
    await f.advance(5_000)
    expect(f.subscribes(socket, "session/ses_b/live")).toHaveLength(2)
    expect(f.page.listeners.get("visibilitychange") ?? 0).toBe(0)
  } finally {
    f.cleanup()
  }
})

test("dispose cleans up a deferred visibility listener and reconnect resets TOO_FAR_BEHIND backoff", async () => {
  const f = storeTracksFixture()
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    const firstSocket = f.sockets[0]!

    // 1st loss immediate, then drop and reconnect to reset consecutive retries.
    firstSocket.publishDone(firstSocket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(firstSocket, "session/ses_a/live")).toHaveLength(2)

    firstSocket.drop()
    await f.advance(50)
    const secondSocket = f.sockets[1]!
    secondSocket.open()
    await f.flushMicrotasks()
    expect(f.subscribes(secondSocket, "session/ses_a/live")).toHaveLength(1)

    // After reconnect, 1st TOO_FAR_BEHIND is immediate again (not 500ms).
    secondSocket.publishDone(secondSocket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    expect(f.subscribes(secondSocket, "session/ses_a/live")).toHaveLength(2)

    // Defer on hidden tab, then dispose and confirm listener removal and zero further subscribes.
    f.page.setHidden(true)
    secondSocket.publishDone(secondSocket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_TOO_FAR_BEHIND, "too far behind")
    await f.flushMicrotasks()
    f.store.dispose()
    expect(f.page.listeners.get("visibilitychange") ?? 0).toBe(0)
    f.page.setHidden(false)
    await f.advance(5_000)
    expect(f.subscribes(secondSocket, "session/ses_a/live")).toHaveLength(2)
  } finally {
    f.cleanup()
  }
})
