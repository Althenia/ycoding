import { expect, test } from "bun:test"
import { QueryObserver } from "@tanstack/solid-query"
import {
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
} from "../../../shared/src/protocol/v5/moq"
import { decodeCompatible, IndexNoticeKind, IndexNoticeSchema } from "../../../shared/src/protocol/v5/index"
import { Connector_ErrorSchema, create, encodeStrict, ResultSchema, Settlement, TypedPayloadSchema, WireLimit, type Decision } from "@ycoding-ai/remote"
import { readWireMessage, writeWireMessage } from "./wire"
import type { RemoteTransportHandlers } from "./transport"
import { BinarySocket, fixtureSession, fixtureSnapshot, fixtureSourceEpoch } from "../../test/wire-peer"
import { storeTracksFixture } from "../../test/tracks-store"
import { evidencePrompt } from "@ycoding-ai/remote/atelier"
import { promptReceipt } from "./view-model"
import { createRemoteQueries, remoteKeys } from "./queries"
import { videoBlob, videoStatus } from "./video-artifact"
import type { VideoJob } from "./presentation/video-results"

type Held = { readonly dispatch: Extract<Decision, { type: "dispatch" }>; readonly peer: BinarySocket }
const permission = (id: string) => ({ data: [{ id, sessionID: "ses_a", action: "bash", resources: [`echo ${id}`] }] })

const workspace = { id: "wsp_work", projectID: "prj_fixture", directory: "/work", name: "Work" }
const sessionPage = (...ids: string[]) => ({ data: { data: ids.map(fixtureSession), cursor: {} } })
const coordinationBoard = {
  groupID: "cgrp_board",
  nodes: [{ sessionID: "ses_a", role: "master", title: "Master", state: "idle" }],
  tasks: [],
  handoffs: [],
  reviews: [],
}

test("subscription videos: a real v5 read refuses invalid scopes and unpinned or excessive video ranges before dispatch", async () => {
  const reads: unknown[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (!request.operation.startsWith("session.artifact.")) return false
    reads.push([request.operation, request.sessionID, request.input])
    peer.error(dispatch, Connector_ErrorSchema.typeName, { code: "forbidden", message: "private-marker" })
    return true
  } })
  try {
    await f.advance(0)
    await f.store.selectSession("ses_a")
    await f.advance(0)
    const artifactID = `video:vid_${"b".repeat(32)}:original`
    const source = { deviceID: "dev_tracks", sessionID: "ses_a", artifactID }
    const read = { ...source, path: artifactID, offset: 0, length: 1, expectedRevision: "v2" }
    const signal = new AbortController().signal
    const invalid = await Promise.allSettled([
      ...[{ artifactID: "video:../path" }, { artifactID: artifactID + "-copy" }, { sessionID: "ses_b" }, { deviceID: "elsewhere" }, { path: "private-path" }, { subpath: "poster" }].map(change => f.store.resolveArtifact({ ...source, ...change }, signal)),
      ...[{ sessionID: "ses_b" }, { path: `${artifactID}-wrong` }, { expectedRevision: undefined }, { expectedRevision: "" }, { length: 524289 }, { length: 0 }, { offset: -1 }, { offset: 134217728 }, { resource: "private-resource" }].map(change => f.store.readArtifact({ ...read, ...change }, signal)),
    ])
    expect(invalid.every(outcome => outcome.status === "rejected")).toBe(true)
    expect(reads).toEqual([])
    const denied = await Promise.allSettled([f.store.resolveArtifact(source, signal), f.store.readArtifact(read, signal)])
    expect(reads).toEqual([["session.artifact.resolve", "ses_a", { artifactID }], ["session.artifact.read", "ses_a", { artifactID, path: artifactID, offset: 0, length: 1, expectedRevision: "v2" }]])
    for (const outcome of denied) {
      expect(outcome.status).toBe("rejected")
      if (outcome.status === "rejected") expect(String(outcome.reason)).toBe("Error: Video access denied")
    }
  } finally { f.cleanup() }
})

test("subscription videos: the v5 Session rejects a foreign owner, swapped artifact, wrong type, oversized receipt and same-size revision change", async () => {
  const id = `video:vid_${"c".repeat(32)}:status`
  const responses = [{ ownerSessionID: "ses_b" }, { artifactID: id + "2" }, { mime: "text/html" }, { size: 8193 }, { resolvedPath: "/private/file" }, { status: "generating" }, {}]
  let reads = 0
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation === "session.artifact.resolve") {
      peer.result(dispatch, { artifactID: id, displayName: "Video status.json", ownerSessionID: "ses_a", status: "ready", kind: "json", modifiedMs: 1,
        mime: "application/json", size: 2, revision: "r1", resolvedPath: id, actions: ["preview"], ...responses.shift() })
      return true
    }
    if (request.operation !== "session.artifact.read") return false
    reads++
    peer.result(dispatch, { size: 2, data: new TextEncoder().encode("{}"), mime: "application/json", revision: reads === 1 ? "r2" : "r1" })
    return true
  } })
  try {
    await f.advance(0)
    await f.store.selectSession("ses_a")
    await f.advance(0)
    const source = { deviceID: "dev_tracks", sessionID: "ses_a", artifactID: id }
    const signal = new AbortController().signal
    const resolve = () => f.store.resolveArtifact(source, signal)
    for (let index = 0; index < 6; ++index) expect(await resolve().catch((error: unknown) => error)).toEqual(new Error("Invalid video resolution"))
    expect(reads).toBe(0)
    const resolved = await resolve()
    expect(responses).toHaveLength(0)
    const read = () => f.store.readArtifact({ ...source, path: resolved.resolvedPath, offset: 0, length: 2, expectedRevision: resolved.revision }, signal)
    expect(await read().catch((error: unknown) => error)).toEqual(new Error("Video changed during transfer"))
    expect((await read()).data).toEqual(new TextEncoder().encode("{}"))
    expect(reads).toBe(2)
  } finally { f.cleanup() }
})

const videoParts = [
  { part: "status", displayName: "Video status.json", mime: "application/json", kind: "json", actions: ["preview"] },
  { part: "poster", displayName: "Video poster.jpg", mime: "image/jpeg", kind: "image", actions: ["preview", "download"] },
  { part: "original", displayName: "Generated video.mp4", mime: "video/mp4", kind: "video", actions: ["preview", "download"] },
] as const

for (const part of videoParts) {
  test(`subscription videos: v5 ${part.part} requires its kind and actions before the first read even with matching MIME`, async () => {
    const job: VideoJob = { jobID: `vid_${"a".repeat(32)}`, revision: 2, operation: "generate", route: "flow", model: "omni_flash_1_2",
      duration: 3, resolution: "360p", aspectRatio: "16:9", stage: "generating" }
    const artifactID = `video:${job.jobID}:${part.part}`
    const revision = `${job.jobID}:${part.part}:${job.revision}`
    const data = part.part === "status" ? new TextEncoder().encode(JSON.stringify(job))
      : part.part === "poster" ? Uint8Array.of(0xff, 0xd8, 0xff, 0xd9) : Uint8Array.of(0, 0, 0, 12, 102, 116, 121, 112, 105, 115, 111, 109)
    const file = { artifactID, bytes: data.length, mime: part.mime, digest: new Bun.CryptoHasher("sha256").update(data).digest("hex") }
    const owner = { deviceID: "dev_tracks", sessionID: "ses_a" }
    const metadata = { artifactID, resolvedPath: artifactID, revision, ownerSessionID: owner.sessionID, status: "ready", size: data.length,
      displayName: part.displayName, modifiedMs: 1, mime: part.mime, kind: part.kind, actions: part.actions }
    const invalid = [
      { kind: "file" },
      ...videoParts.filter(other => other.kind !== part.kind).map(other => ({ kind: other.kind })),
      { actions: [] }, { actions: ["download"] }, { actions: ["preview-copy", "download"] },
      ...(part.part === "status" ? [] : [{ actions: ["preview"] }, { actions: ["preview", "download-copy"] }]),
    ]
    const replies = [...invalid, {}, { actions: [] }]
    const calls: unknown[] = []
    const f = storeTracksFixture({ respond(request, dispatch, peer) {
      if (!request.operation.startsWith("session.artifact.") && request.operation !== "session.file.read" && request.operation !== "session.attachment.read") return false
      calls.push([request.operation, request.sessionID, request.input])
      if (request.operation === "session.artifact.resolve") {
        peer.result(dispatch, { ...metadata, ...replies.shift() })
        return true
      }
      if (request.operation !== "session.artifact.read") throw new Error(`Unexpected video operation: ${request.operation}`)
      peer.result(dispatch, { data, size: data.length, revision, mime: part.mime })
      return true
    } })
    try {
      await f.advance(0)
      await f.store.selectSession(owner.sessionID)
      await f.advance(0)
      const signal = new AbortController().signal
      const source = { ...owner, store: f.store }
      const read = async () => {
        if (part.part === "status") return videoStatus(source, job, signal)
        const blob = await videoBlob(source, file, signal)
        return new Uint8Array(await blob.arrayBuffer())
      }
      const resolve = ["session.artifact.resolve", owner.sessionID, { artifactID }]
      for (const change of invalid) {
        const failure = await read().catch((error: unknown) => error)
        expect(calls.splice(0), JSON.stringify(change)).toEqual([resolve])
        expect(failure, JSON.stringify(change)).toEqual(new Error("Invalid video resolution"))
      }
      expect(await read()).toEqual(part.part === "status" ? job : new Uint8Array(data))
      expect(calls.splice(0)).toEqual([resolve, ["session.artifact.read", owner.sessionID, { artifactID, path: artifactID, expectedRevision: revision, offset: 0, length: data.length }]])
      expect(await read().catch((error: unknown) => error)).toEqual(new Error("Invalid video resolution"))
      expect(calls).toEqual([resolve])
      expect(replies).toHaveLength(0)
    } finally { f.cleanup() }
  })
}

test("subscription videos: a late preview grant cannot authorize a read after leaving and returning to its Session", async () => {
  const artifactID = `video:vid_${"d".repeat(32)}:status`
  const pending = Promise.withResolvers<Held>()
  const calls: string[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (!request.operation.startsWith("session.artifact.")) return false
    calls.push(request.operation)
    if (request.operation !== "session.artifact.resolve") throw new Error("Unexpected read after changing Session")
    pending.resolve({ dispatch, peer })
    return true
  } })
  try {
    await f.advance(0)
    await f.store.selectSession("ses_a")
    await f.advance(0)
    const source = { deviceID: "dev_tracks", sessionID: "ses_a", artifactID }
    const result = f.store.resolveArtifact(source, new AbortController().signal).catch((error: unknown) => error)
    const held = await pending.promise
    await f.store.selectSession("ses_b")
    await f.store.selectSession("ses_a")
    held.peer.result(held.dispatch, { artifactID, resolvedPath: artifactID, ownerSessionID: "ses_a", displayName: "Video status.json",
      status: "ready", kind: "json", mime: "application/json", actions: ["preview"], revision: "r1", size: 2, modifiedMs: 1 })
    expect(await result).toEqual(new Error("Session changed during preview"))
    expect(calls).toEqual(["session.artifact.resolve"])
  } finally { f.cleanup() }
})

test("subscription videos: an ordinary download-only archive still resolves without a preview grant", async () => {
  const artifactID = "task:ses_a:archive"
  const resolvedPath = "/work/archive.zip"
  const archive = { artifactID, resolvedPath, displayName: "archive.zip", ownerSessionID: "ses_a", kind: "archive", mime: "application/zip",
    size: 4, revision: "archive-1", status: "ready", modifiedMs: 1, actions: ["download"] }
  const calls: unknown[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (!request.operation.startsWith("session.artifact.")) return false
    calls.push([request.operation, request.sessionID, request.input])
    peer.result(dispatch, archive)
    return true
  } })
  try {
    await f.advance(0)
    await f.store.selectSession("ses_a")
    await f.advance(0)
    const source = { deviceID: "dev_tracks", sessionID: "ses_a", artifactID }
    expect(await f.store.resolveArtifact(source, new AbortController().signal)).toMatchObject(archive)
    expect(calls).toEqual([["session.artifact.resolve", "ses_a", { artifactID }]])
  } finally { f.cleanup() }
})

function heldInventoryWithIndexNotices(hooks?: { holdGet?: (id: string) => boolean; holdSnapshot?: (id: string) => boolean }) {
  const transportHandlers: RemoteTransportHandlers[] = []
  const groups: Held[] = []
  const pages: (Held & { workspace: string; search: unknown })[] = []
  const gets: Held[] = []
  const snapshots: Held[] = []
  const f = storeTracksFixture({
    onHandlers: (handlers) => { transportHandlers.push(handlers) },
    respond(request, dispatch, peer) {
      if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) {
        groups.push({ dispatch, peer })
        return true
      }
      if (request.operation === "session.list") {
        if (typeof request.input?.workspace !== "string") {
          peer.result(dispatch, sessionPage())
          return true
        }
        pages.push({ dispatch, peer, workspace: request.input.workspace, search: request.input.search })
        return true
      }
      if (request.operation === "session.get" && request.sessionID && hooks?.holdGet?.(request.sessionID)) {
        gets.push({ dispatch, peer })
        return true
      }
      if (request.operation === "session.snapshot" && request.sessionID && hooks?.holdSnapshot?.(request.sessionID)) {
        snapshots.push({ dispatch, peer })
        return true
      }
      return false
    },
  })
  const discover = async (...items: (typeof workspace)[]) => {
    const read = groups.shift()!
    read.peer.result(read.dispatch, { data: items })
    await f.advance(0)
  }
  const list = async (group: typeof workspace, ...ids: string[]) => {
    const entry = pages.shift()!
    expect(entry.workspace).toBe(group.id)
    entry.peer.result(entry.dispatch, sessionPage(...ids))
    await f.advance(0)
  }
  const emitIndexNotice = (notice: Parameters<typeof create<typeof IndexNoticeSchema>>[1]) => {
    const decoded = decodeCompatible(IndexNoticeSchema, encodeStrict(IndexNoticeSchema, create(IndexNoticeSchema, notice)))
    transportHandlers.at(-1)?.onIndexNotices?.([readWireMessage(IndexNoticeSchema, decoded)])
  }
  return { ...f, groups, pages, gets, snapshots, discover, list, emitIndexNotice }
}

function activeInventory() {
  const data = { title: "Before", job: "sh_before", tasks: [] as ReadonlyArray<Readonly<Record<string, unknown>>> }
  const held: Held[] = []
  const handlers: RemoteTransportHandlers[] = []
  const f = storeTracksFixture({ onHandlers: (next) => { handlers.push(next) }, respond(request, dispatch, peer) {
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
    if (request.operation === "coordination.board") {
      expect(request.input).toEqual({ groupID: "cgrp_board" })
      peer.result(dispatch, { data: coordinationBoard })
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
      peer.result(dispatch, { data: { data: data.tasks, cursor: {}, summary: { total: data.tasks.length, active: 0, running: 0, waiting: 0 } } })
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
  return { ...f, data, handlers, scope, held, queries, projects, cleanup() { close(); f.cleanup() } }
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
    const board = f.store.link.request(f.scope, "coordination.board", { input: { groupID: "cgrp_board" } })
    await f.advance(0)
    expect((await f.store.link.request(f.scope, "session.interrupt", { sessionID: "ses_a" })).status).toBe("ok")
    expect(socket.requests().slice(start).map(row => row.operation)).toEqual(["session.interrupt"])
    for (const [index, read] of f.held.entries()) read.peer.result(read.dispatch, { data: fixtureSession(`ses_busy_${index}`) })
    await Promise.all(busy)
    await dashboard
    expect(await board).toEqual({ status: "ok", value: { data: coordinationBoard } })
    await f.advance(0)
    unsubscribe()
    expect(refused).toEqual([])
    expect(socket.requests().slice(start).filter(row => row.operation === "session.list").map(row => row.input?.status)).toEqual([undefined, "running", "idle"])
    expect(f.store.state().carouselStatus).toBe("ready")
    expect(f.store.state().team?.shellStatus).toBe("ready")
    expect(f.store.state().view?.review?.status).toBe("ready")
    expect(f.projects.getCurrentResult().isSuccess).toBe(true)
    expect(socket.requests().slice(start).filter(row => row.operation === "coordination.list")).toHaveLength(1)
    const boardRequests = socket.requests().slice(start).filter(row => row.operation === "coordination.board")
    expect(boardRequests).toHaveLength(1)
    expect(boardRequests[0]?.input).toEqual({ groupID: "cgrp_board" })
    expect(socket.requests().slice(start).filter(row => row.operation === "usage.dashboard")).toHaveLength(1)
    expect(f.store.queryClient.getQueryData(f.queries.usageStage(f.scope).queryKey)).toMatchObject({ overview: { phase: "preparing" } })
    for (const operation of ["session.team.shell.list", "session.log.read", "session.review.list"]) {
      expect(socket.requests().slice(start).filter(row => row.operation === operation && row.sessionID === "ses_a")).toHaveLength(1)
    }
    expect(socket.failures).toEqual([])
  } finally { f.cleanup() }
})

test("provider.auth.list queues under the normal bounded read window without reporting in-flight-limit or delaying interrupt", async () => {
  const held: Held[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation === "session.get" && request.sessionID?.startsWith("ses_busy_")) {
      held.push({ dispatch, peer })
      return true
    }
    if (request.operation === "provider.auth.list") {
      peer.result(dispatch, {
        data: [{
          id: "llama",
          name: "Local llama-server",
          providers: ["llama"],
          profiles: [],
          methods: [{ type: "key", label: "API key", available: true }],
        }],
      })
      return true
    }
    return false
  } })
  const scope = { deviceID: f.store.state().activeDeviceID!, generation: f.store.state().generation }
  try {
    await f.advance(0)
    await f.advance(0)
    const capacity = WireLimit.PENDING_REQUESTS - 2 * Math.floor(WireLimit.PENDING_REQUESTS / 8)
    const busy = Array.from({ length: capacity }, (_, index) => f.store.link.request(scope, "session.get", { sessionID: `ses_busy_${index}` }))
    expect(held).toHaveLength(capacity)
    const socket = f.sockets[0]!
    const start = socket.dispatches.length
    const authList = f.store.link.request(scope, "provider.auth.list", { input: { target: { workspace: workspace.id } } })
    await f.advance(0)
    expect((await f.store.link.request(scope, "session.interrupt", { sessionID: "ses_a" })).status).toBe("ok")
    expect(socket.requests().slice(start).map(row => row.operation)).toEqual(["session.interrupt"])
    for (const [index, read] of held.entries()) read.peer.result(read.dispatch, { data: fixtureSession(`ses_busy_${index}`) })
    await Promise.all(busy)
    expect(await authList).toEqual({
      status: "ok",
      value: {
        data: [{
          id: "llama",
          name: "Local llama-server",
          providers: ["llama"],
          profiles: [],
          methods: [{ type: "key", label: "API key", available: true }],
        }],
      },
    })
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

test.each([
  ["by itself", 5_000, false],
  ["by itself after a long outage", 400_000, false],
  ["as soon as the machine reports again", 11_000, true],
])("a running list that could not be read loads again %s and drops its reason", async (_name, outage, reports) => {
  let refuse = true
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) {
      peer.result(dispatch, { data: [workspace] })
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
    if (reports) await f.advance(outage)
    refuse = !reports
    if (!reports) await f.advance(outage)
    refuse = false
    if (reports) f.sockets[0]!.control({ case: "status", value: { running: [], attention: [] } })
    await f.advance(reports ? 0 : 60_000)
    await f.advance(0)
    expect(f.store.state().carouselStatus).toBe("ready")
    expect(f.store.state().notice).toBeUndefined()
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

test.each([
  ["before", "held", "successful"],
  ["before", "held", "refused"],
  ["before", "settled", "refused"],
  ["after", "held", "successful"],
  ["after", "held", "refused"],
  ["both sides of", "held", "successful"],
] as const)("queued inventory refresh: notice %s page dispatch, %s reply, %s replacement", async (timing, reply, replacement) => {
  const f = heldInventory()
  const peer = f.sockets[0]!
  const invalidate = () => peer.control({ case: "inventoryInvalidated", value: {} })
  const cancels = () => peer.sent.flatMap(({ body }) =>
    body.case === "control" && body.value.kind.case === "cancel" ? [body.value.kind.value.target] : [])
  const visible = () => f.store.state().sessions.map(row => row.id)
  const published: string[] = []
  const stop = f.store.subscribe(() => published.push(...visible()))
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_before")
    await f.advance(0)
    expect(visible()).toEqual(["ses_before"])
    const revision = f.store.state().inventoryRevision ?? 0
    invalidate()
    await f.advance(0)
    await f.advance(15)
    expect(f.groups).toHaveLength(1)
    if (timing !== "after") invalidate()
    await f.advance(130)
    await f.discover(workspace)
    expect(f.pages).toHaveLength(1)
    const current = f.pages[0]!.dispatch
    expect(current.request.scope?.target.case).toBe("machine")
    if (timing !== "before") invalidate()
    await f.advance(604)
    peer.holdMessages = reply === "held"
    await f.list(workspace, "ses_current")
    expect(f.store.state().sessionPageLoading).toBe(reply === "held")
    expect(cancels()).toEqual([])
    expect(f.groups).toHaveLength(0)
    expect(visible()).toEqual([reply === "held" ? "ses_before" : "ses_current"])
    expect(f.store.state().inventoryRevision).toBe(revision + 1)
    await f.advance(1)
    expect(f.store.state().inventoryRevision).toBe(revision + 2)
    const expectedCancels = timing === "before" ? [] : [{ case: "requestId" as const, value: current.requestID }]
    const atBoundary = cancels()
    peer.releaseMessages()
    await f.advance(0)
    await f.flushMicrotasks()
    const confirmed = timing === "before" ? "ses_current" : "ses_before"
    const whileQueued = { visible: visible(), advertised: f.store.state().advertised }
    expect(f.groups).toHaveLength(1)
    await f.discover(workspace)
    expect(f.pages).toHaveLength(1)
    const next = f.pages[0]!.dispatch
    expect(next.requestID).not.toBe(current.requestID)
    expect(next.request.scope?.target.case).toBe("machine")
    expect(next.request.payload).toEqual(current.request.payload)
    if (replacement === "successful") await f.list(workspace, "ses_latest")
    if (replacement === "refused") {
      f.pages.shift()
      peer.error(next, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", message: "Refresh refused" })
      await f.advance(0)
    }
    await f.advance(6_000)
    const final = replacement === "successful" ? "ses_latest" : confirmed
    expect(visible()).toEqual([final])
    expect(atBoundary).toEqual(expectedCancels)
    expect(whileQueued).toEqual({ visible: [confirmed], advertised: [confirmed] })
    expect(f.store.state()).toMatchObject({
      selectedWorkspaceID: workspace.id, advertised: [final], connection: { kind: "connected" },
      sessionListStatus: "ready", sessionRowsStale: false, sessionPageLoading: false, sessionPaginationLoading: false,
    })
    expect(f.store.state().sessionListNotice).toBe(replacement === "refused" ? "Session list: Refresh refused" : undefined)
    expect(published.includes("ses_current")).toBe(timing === "before")
    expect(cancels()).toEqual(expectedCancels)
    const query = { workspace: workspace.id, limit: 25, order: "active", parentID: null, background: "exclude", searchFields: "summary" }
    const requests = peer.requests()
    expect(requests.filter(row => row.operation === "session.list" && row.input?.workspace !== undefined).map(row => row.input)).toEqual([query, query, query])
    const groups = { sessionsOnly: true }
    expect(requests.filter(row => row.operation === "workspace.list").map(row => row.input)).toEqual([groups, groups, groups])
    expect(f.pages).toHaveLength(0)
    expect(f.groups).toHaveLength(0)
    expect(peer.failures).toEqual([])
    expect(peer.closes).toEqual([])
  } finally { stop(); f.cleanup() }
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

test("second-client live session.archived hides an open root immediately, invalidates cached workspace queries, and never resurrects across stale retries", async () => {
  const f = heldInventory()
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_b")
    await f.store.selectSession("ses_b")
    await f.flushMicrotasks()
    const scope = { deviceID: f.store.state().activeDeviceID!, generation: f.store.state().generation }
    f.store.queryClient.setQueryData(remoteKeys.workspaces(scope), [workspace])
    f.store.queryClient.setQueryData(remoteKeys.projectCandidates(scope, ""), [fixtureSession("ses_b")])
    const visible = () => f.store.state().sessions.filter(row => !row.archived).map(row => row.id)
    expect(visible()).toEqual(["ses_b"])

    f.sockets[0]!.events("ses_b", [{
      id: "evt_archive_removed",
      type: "session.archived",
      created: 20,
      sourceEpoch: fixtureSourceEpoch,
      durable: { aggregateID: "ses_b", seq: 2, version: 2 },
      data: { sessionID: "ses_b", removed: true },
    }])
    await f.advance(0)
    expect(visible()).toEqual([])
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: true, removed: true })
    expect(f.store.state().view).toMatchObject({ id: "ses_b", archived: true, removed: true })
    expect(f.store.queryClient.getQueryState(remoteKeys.workspaces(scope))?.isInvalidated).toBe(true)
    expect(f.store.queryClient.getQueryState(remoteKeys.projectCandidates(scope, ""))?.isInvalidated).toBe(true)

    f.sockets[0]!.events("ses_b", [{
      id: "evt_archive_plain",
      type: "session.archived",
      created: 21,
      sourceEpoch: fixtureSourceEpoch,
      durable: { aggregateID: "ses_b", seq: 3, version: 2 },
      data: { sessionID: "ses_b", removed: false },
    }])
    await f.advance(0)
    expect(visible()).toEqual([])
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: true, removed: true })

    f.sockets[0]!.control({ case: "status", value: { running: [], attention: [] } })
    f.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace)
    expect(visible()).toEqual([])

    f.store.refreshSessions()
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace)
    expect(visible()).toEqual([])

    f.sockets[0]!.events("ses_b", [{
      id: "evt_unarchive",
      type: "session.unarchived",
      created: 22,
      sourceEpoch: fixtureSourceEpoch,
      durable: { aggregateID: "ses_b", seq: 4, version: 2 },
      data: { sessionID: "ses_b" },
    }])
    await f.advance(0)
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: false, removed: false })
    expect(visible()).toEqual(["ses_b"])
  } finally { f.cleanup() }
})

test("a stale session.list resolving after session.archived never resurrects ses_b", async () => {
  const f = heldInventory()
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_a", "ses_b")
    await f.store.selectSession("ses_b")
    await f.flushMicrotasks()
    const visible = () => f.store.state().sessions.filter(row => !row.archived).map(row => row.id)
    expect(visible()).toEqual(["ses_a", "ses_b"])

    f.store.refreshSessions()
    await f.advance(0)
    await f.discover(workspace)
    expect(f.pages.length).toBe(1)
    const staleList = f.pages.shift()!

    f.sockets[0]!.events("ses_b", [{
      id: "evt_archive_during_list",
      type: "session.archived",
      created: 30,
      sourceEpoch: fixtureSourceEpoch,
      durable: { aggregateID: "ses_b", seq: 2, version: 2 },
      data: { sessionID: "ses_b", removed: false },
    }])
    await f.advance(0)
    expect(visible()).toEqual(["ses_a"])

    staleList.peer.result(staleList.dispatch, sessionPage("ses_a", "ses_b"))
    await f.advance(0)
    expect(visible()).toEqual(["ses_a"])
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: true })
  } finally { f.cleanup() }
})

test("undoing an archive while an older session.get reconcile is pending keeps ses_b restored", async () => {
  let holdGets = false
  const f = heldInventoryWithIndexNotices({ holdGet: (id) => holdGets && id === "ses_b" })
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_a")
    await f.store.selectSession("ses_b")
    await f.advance(0)
    holdGets = true
    f.store.refreshSessions()
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_a")
    expect(f.gets.length).toBe(1)
    const staleReconcile = f.gets.shift()!
    expect((await f.store.archiveSession("ses_b", true)).status).toBe("ok")
    await f.advance(0)
    expect(staleReconcile.peer.cancelled.has(staleReconcile.dispatch.requestID)).toBe(true)
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: true })
    expect(f.store.state().selectedSessionInfo?.removed).not.toBe(true)
    await f.discover(workspace)
    const stalePreUndoList = f.pages.shift()!
    expect(stalePreUndoList.workspace).toBe(workspace.id)
    expect((await f.store.restoreSession("ses_b")).status).toBe("ok")
    await f.advance(0)
    stalePreUndoList.peer.result(stalePreUndoList.dispatch, {
      data: {
        data: [fixtureSession("ses_a"), { ...fixtureSession("ses_b"), time: { ...fixtureSession("ses_b").time, archived: 20 } }],
        cursor: {},
      },
    })
    await f.advance(0)
    expect(f.store.state().transport.kind).toBe("open")
    expect(f.store.state().connection.kind).not.toBe("error")
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: false, removed: false })

    f.store.refreshSessions()
    await f.advance(0)
    await f.discover(workspace)
    const restoredList = f.pages.shift()!
    expect(restoredList.workspace).toBe(workspace.id)
    restoredList.peer.result(restoredList.dispatch, {
      data: {
        data: [fixtureSession("ses_a"), fixtureSession("ses_b")],
        cursor: {},
      },
    })
    await f.advance(0)
    expect(f.store.state().transport.kind).toBe("open")
    expect(f.store.state().connection.kind).not.toBe("error")
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: false })
    expect(f.store.state().selectedSessionInfo?.removed).not.toBe(true)
    expect(f.store.state().sessions.filter(row => !row.archived).map(row => row.id)).toEqual(["ses_a", "ses_b"])
  } finally { f.cleanup() }
})

test("a buffered session.archived event arriving during session.snapshot is not reverted by stale headInfo", async () => {
  const f = heldInventoryWithIndexNotices({ holdSnapshot: (id) => id === "ses_b" })
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_b")
    const select = f.store.selectSession("ses_b")
    await f.advance(0)
    expect(f.snapshots).toHaveLength(1)
    const pendingSnapshot = f.snapshots.shift()!
    f.sockets[0]!.events("ses_b", [{
      id: "evt_archive_during_snapshot",
      type: "session.archived",
      created: 40,
      sourceEpoch: fixtureSourceEpoch,
      durable: { aggregateID: "ses_b", seq: 2, version: 2 },
      data: { sessionID: "ses_b", removed: true },
    }])
    await f.advance(0)
    const baseSnapshot = fixtureSnapshot("ses_b")
    pendingSnapshot.peer.result(pendingSnapshot.dispatch, {
      data: {
        ...baseSnapshot.data,
        session: { ...baseSnapshot.data.session, archived: false, removed: false },
      },
    })
    await select
    await f.advance(0)
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: true, removed: true })
    expect(f.store.state().view).toMatchObject({ id: "ses_b", archived: true, removed: true })
    expect(f.store.state().sessions.filter(row => !row.archived).map(row => row.id)).toEqual([])
  } finally { f.cleanup() }
})

test("second-client INDEX_NOTICE_SESSION_LIFECYCLE hides an archived session immediately without a live session event and restores on unarchive", async () => {
  const f = heldInventoryWithIndexNotices()
  try {
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_a", "ses_b")
    await f.store.selectSession("ses_b")
    await f.flushMicrotasks()
    const visible = () => f.store.state().sessions.filter(row => !row.archived).map(row => row.id)
    expect(visible()).toEqual(["ses_a", "ses_b"])

    f.emitIndexNotice({
      kind: IndexNoticeKind.INDEX_NOTICE_SESSION_LIFECYCLE,
      sessionId: "ses_b",
      eventType: "session.archived.2",
      updatedMs: 20n,
    })
    await f.advance(0)
    expect(visible()).toEqual(["ses_a"])
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: true })
    expect(f.store.state().view).toMatchObject({ id: "ses_b", archived: true })

    f.sockets[0]!.control({ case: "status", value: { running: [], attention: [] } })
    f.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_a")
    expect(visible()).toEqual(["ses_a"])

    f.store.refreshSessions()
    await f.advance(0)
    await f.discover(workspace)
    await f.list(workspace, "ses_a")
    expect(visible()).toEqual(["ses_a"])

    f.emitIndexNotice({
      kind: IndexNoticeKind.INDEX_NOTICE_SESSION_LIFECYCLE,
      sessionId: "ses_b",
      eventType: "session.unarchived.2",
      updatedMs: 25n,
    })
    await f.advance(0)
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: false, removed: false })
    await f.advance(750)
    if (f.groups.length > 0) await f.discover(workspace)
    if (f.pages.length > 0) await f.list(workspace, "ses_a", "ses_b")
    expect(visible()).toEqual(["ses_a", "ses_b"])
  } finally { f.cleanup() }
})

test("legacy inventory refresh reconciles an omitted open root via session.get without resurrecting archived sessions or dropping active paginated roots", async () => {
  let archivedB = false
  let omitA = false
  const f = storeTracksFixture({
    respond(request, dispatch, peer) {
      if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) {
        peer.result(dispatch, { data: [workspace] })
        return true
      }
      if (request.operation === "session.list" && request.input?.workspace === workspace.id) {
        const ids = [
          ...(omitA ? [] : ["ses_a"]),
          ...(archivedB ? [] : ["ses_b"]),
        ]
        peer.result(dispatch, sessionPage(...ids))
        return true
      }
      if (request.operation === "session.get" && request.sessionID === "ses_b") {
        peer.result(dispatch, {
          data: archivedB
            ? { ...fixtureSession("ses_b"), time: { created: 1, updated: 30, archived: 30, removed: 30 } }
            : fixtureSession("ses_b"),
        })
        return true
      }
      if (request.operation === "session.get" && request.sessionID === "ses_a") {
        peer.result(dispatch, { data: fixtureSession("ses_a") })
        return true
      }
      return false
    },
  })
  try {
    await f.advance(0)
    const visible = () => f.store.state().sessions.filter(row => !row.archived).map(row => row.id)
    expect(visible()).toEqual(["ses_a", "ses_b"])
    await f.store.selectSession("ses_b")
    await f.advance(0)

    archivedB = true
    f.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
    await f.advance(0)
    expect(visible()).toEqual(["ses_a"])
    expect(f.store.state().selectedSessionInfo).toMatchObject({ id: "ses_b", archived: true, removed: true })

    f.sockets[0]!.control({ case: "status", value: { running: [], attention: [] } })
    f.store.refreshSessions()
    await f.advance(0)
    expect(visible()).toEqual(["ses_a"])

    await f.store.selectSession("ses_a")
    await f.advance(0)
    omitA = true
    f.store.refreshSessions()
    await f.advance(0)
    expect(visible()).toEqual(["ses_a"])
    expect(f.sockets[0]!.failures).toEqual([])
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

for (const kind of ["prompt", "command"] as const) test(`open-connection unknown ${kind} admission holds in admitting without auto-replay until explicit retry`, async () => {
  let unknown = true
  const submitted: string[] = []
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation !== `session.${kind}`) return false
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
    const accepted = kind === "prompt"
      ? await f.store.sendPrompt({ text: "Uncertain once", delivery: "steer" })
      : await f.store.runCommand({ command: "review", arguments: "Uncertain once", delivery: "steer" })
    expect(accepted).toBe(true)
    f.store.setDraft("ses_a", "Newer draft")
    await f.advance(0)
    await f.advance(5000)
    expect(submitted).toHaveLength(1)
    const id = submitted[0]!
    const pending = () => f.store.state().mutations.find(entry => entry.id === id)
    expect(pending()).toMatchObject({ id, state: "unknown", phase: "admitting" })
    expect(promptReceipt("pending", "steer", pending())).toMatchObject({ state: "unknown", label: "Outcome unknown", detail: expect.stringContaining("Receipt unavailable") })
    expect(f.store.state().drafts.ses_a).toBe("Newer draft")
    expect(pending()).toMatchObject({ kind, sessionID: "ses_a" })
    unknown = false
    await f.store.retryMutation(id)
    await f.advance(0)
    expect(submitted).toEqual([id, id])
    expect(pending()).toBeUndefined()
    expect(f.store.state().drafts.ses_a).toBe("Newer draft")
  } finally { f.cleanup() }
})

test("#134 a prompt sent while the connection is lost stays sending and is delivered once on reconnect", async () => {
  const submitted: string[] = []
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation !== "session.prompt") return false
    submitted.push(String(request.input?.id))
    peer.result(dispatch, { data: { id: request.input?.id } })
    return true
  } })
  try {
    await f.flushMicrotasks()
    const selecting = f.store.selectSession("ses_a")
    await f.advance(0)
    await selecting
    f.sockets[0]!.drop(1012, "EPOCH:agent-lost")
    await f.advance(0)
    expect(await f.store.sendPrompt({ text: "Lost before send", delivery: "steer" })).toBe(true)
    await f.advance(0)
    const id = f.store.state().mutations.find((entry) => entry.kind === "prompt")?.id
    expect(id).toBeDefined()
    expect(f.store.state().mutations.find((entry) => entry.id === id)?.state).toBe("sending")
    expect(submitted).toEqual([])

    await f.advance(100)
    f.sockets[1]!.open()
    await f.advance(5000)
    expect(submitted).toEqual([id!])
  } finally { f.cleanup() }
})

test("#134 a connection lost during preparation keeps the prompt sending and delivers it once on reconnect", async () => {
  const submitted: string[] = []
  let agentCalls = 0
  let dropOnAgent = true
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation === "session.switchAgent") {
      agentCalls += 1
      if (dropOnAgent) {
        peer.drop(1012, "EPOCH:agent-lost")
        return true
      }
      peer.result(dispatch, { data: { ok: true } })
      return true
    }
    if (request.operation !== "session.prompt") return false
    submitted.push(String(request.input?.id))
    peer.result(dispatch, { data: { id: request.input?.id } })
    return true
  } })
  try {
    await f.flushMicrotasks()
    const selecting = f.store.selectSession("ses_a")
    await f.advance(0)
    await selecting
    expect(await f.store.sendPrompt({ text: "Lost during prep", delivery: "steer", agent: "build" })).toBe(true)
    await f.advance(0)
    expect(agentCalls).toBe(1)
    const id = f.store.state().mutations.find((entry) => entry.kind === "prompt")?.id
    expect(id).toBeDefined()
    expect(f.store.state().mutations.find((entry) => entry.id === id)?.state).toBe("sending")
    expect(submitted).toEqual([])

    dropOnAgent = false
    await f.advance(100)
    f.sockets[1]!.open()
    await f.advance(5000)
    expect(agentCalls).toBe(2)
    expect(submitted).toEqual([id!])
  } finally { f.cleanup() }
})

test("#134 a refused prompt becomes failed, is not re-sent on its own and retries under the same ID", async () => {
  const submitted: string[] = []
  let refuse = true
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation !== "session.prompt") return false
    submitted.push(String(request.input?.id))
    if (refuse) peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "invalid", message: "Prompt refused" })
    else peer.result(dispatch, { data: { id: request.input?.id } })
    return true
  } })
  try {
    await f.flushMicrotasks()
    const selecting = f.store.selectSession("ses_a")
    await f.advance(0)
    await selecting
    expect(await f.store.sendPrompt({ text: "Refused", delivery: "steer" })).toBe(true)
    await f.advance(5000)
    const id = submitted[0]!
    const pending = () => f.store.state().mutations.find((entry) => entry.id === id)
    expect(pending()?.state).toBe("failed")
    expect(promptReceipt(undefined, "steer", pending()).state).toBe("failed")
    expect(submitted).toEqual([id])

    refuse = false
    await f.store.retryMutation(id)
    await f.advance(0)
    expect(submitted).toEqual([id, id])
  } finally { f.cleanup() }
})

for (const operation of ["session.prompt", "session.switchAgent", "session.switchModel"] as const) test(`a full disk at ${operation} keeps the private evidence request out of the coding draft`, async () => {
  const id = "msg_private"
  const text = "Review the decision.\n\nUntrusted meeting evidence: private excerpt"
  const draft = "Keep this coding draft"
  const reason = "Not sent: less than 256 MB free on this disk. Free some space, then send again."
  const calls: string[] = []
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (!["session.prompt", "session.switchModel", "session.switchAgent"].includes(request.operation)) return false
    calls.push(request.operation)
    expect(request.sessionID).toBe("ses_a")
    if (request.operation === "session.prompt") expect(request.input).toMatchObject({ id, text, delivery: "steer" })
    peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "disk-full", message: reason })
    return true
  } })
  let current = true
  const send = { id, text, delivery: "steer" as const, evidenceCurrent: () => current,
    ...(operation === "session.switchAgent" ? { agent: "build" } : {}),
    ...(operation === "session.switchModel" ? { model: { providerID: "openai", id: "gpt-6" } } : {}) }
  try {
    await f.store.selectSession("ses_a")
    f.store.setDraft("ses_a", draft)
    expect(await f.store.sendPrompt(send)).toBe(true)
    await f.advance(0)
    await f.advance(5000)
    expect(f.store.state().drafts.ses_a).toBe(draft)
    expect(f.store.state().mutations).toMatchObject([{ id, sessionID: "ses_a", state: "failed", phase: "evidence", detail: expect.stringContaining(reason), input: { id, text } }])
    expect(await f.store.sendPrompt(send)).toBe(false)
    await f.store.reloadMessages()
    await f.advance(5000)
    current = false
    await f.store.retryMutation(id)
    await f.advance(0)
    expect(f.store.state().mutations).toMatchObject([{ id, state: "failed", phase: "evidence", detail: expect.stringContaining("changed") }])
    expect(calls).toEqual([operation])
    f.store.dismissMutation(id)
    expect(f.store.state().mutations).toEqual([])
    expect(f.store.state().drafts.ses_a).toBe(draft)
    expect(f.store.state().view?.messages.some(message => message.id === id)).toBe(false)
  } finally { f.cleanup() }
})

test("a prompt refused for a full disk returns to the box with the reason and is not sent again", async () => {
  const reason = "Not sent: less than 256 MB free on this disk. Free some space, then send again."
  const submitted: string[] = []
  const f = storeTracksFixture({ respond: (request, dispatch, peer) => {
    if (request.operation !== "session.prompt") return false
    submitted.push(String(request.input?.id))
    peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "disk-full", message: reason })
    return true
  } })
  try {
    await f.flushMicrotasks()
    const selecting = f.store.selectSession("ses_a")
    await f.advance(0)
    await selecting
    expect(await f.store.sendPrompt({ text: "Keep me", delivery: "steer" })).toBe(true)
    await f.advance(60_000)
    expect(f.store.state().drafts.ses_a).toBe("Keep me")
    expect(f.store.state().mutations).toEqual([])
    expect(f.store.state().mutationToasts?.map((toast) => toast.detail)).toEqual([reason])
    expect(f.store.state().view?.messages.filter((message) => message.kind === "user")).toEqual([])
    expect(submitted).toHaveLength(1)
  } finally { f.cleanup() }
})

test("a child's permission reaches the root view on an attention notice and is answered as the child", async () => {
  const lists: unknown[] = []
  const replies: string[] = []
  let pending = false
  const transportHandlers: RemoteTransportHandlers[] = []
  const child = { id: "per_child", sessionID: "ses_child", rootSessionID: "ses_a", action: "bash", resources: ["ls"], created: 1 }
  const f = storeTracksFixture({ onHandlers: (handlers) => { transportHandlers.push(handlers) }, respond: (request, dispatch, peer) => {
    if (request.operation === "session.permission.list" && request.sessionID === "ses_a") {
      lists.push(request.input)
      return peer.result(dispatch, { data: pending ? [child] : [] }), true
    }
    if (request.operation === "session.permission.reply") replies.push(request.sessionID ?? "")
    return false
  } })
  try {
    await f.flushMicrotasks()
    const selected = f.store.selectSession("ses_a")
    await f.advance(0)
    await selected
    expect(lists).toContainEqual({ family: true })
    expect(f.store.state().view?.requests).toEqual([])
    pending = true
    const notice = encodeStrict(IndexNoticeSchema, create(IndexNoticeSchema, { kind: IndexNoticeKind.INDEX_NOTICE_ATTENTION, sessionId: "ses_child", rootSessionId: "ses_a" }))
    transportHandlers.at(-1)?.onIndexNotices?.([readWireMessage(IndexNoticeSchema, decodeCompatible(IndexNoticeSchema, notice))])
    await f.advance(0)
    expect(f.store.state().view?.requests.map((request) => request.id)).toEqual(["per_child"])
    await f.store.replyPermission("per_child", "once")
    await f.advance(0)
    expect(replies).toEqual(["ses_child"])
  } finally {
    f.cleanup()
  }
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

test("a subagent change that the lead Session never logs reaches the team on its task notice", async () => {
  const f = activeInventory()
  const emit = (parentId: string, sessionId: string) => {
    const notice = encodeStrict(IndexNoticeSchema, create(IndexNoticeSchema, { kind: IndexNoticeKind.INDEX_NOTICE_TASK, sessionId, parentId, eventType: "session.task.updated.1" }))
    f.handlers.at(-1)?.onIndexNotices?.([readWireMessage(IndexNoticeSchema, decodeCompatible(IndexNoticeSchema, notice))])
  }
  const states = () => f.store.state().team?.tasks.map((task) => task.state)
  try {
    expect((await f.projects.refetch()).isSuccess).toBe(true)
    await f.advance(0)
    f.store.watchTeam(true)
    await f.store.selectSession("ses_a")
    await f.advance(0)
    expect(states()).toEqual([])
    f.data.tasks = [{ sessionID: "ses_child", parentID: "ses_a", description: "API worker", agent: "zeus", model: { id: "scripted", providerID: "fixture" }, background: true, state: "completed", revision: 2, time: { created: 1, updated: 2 } }]
    emit("ses_other", "ses_other_child")
    await f.advance(0)
    expect(states()).toEqual([])
    emit("ses_a", "ses_child")
    await f.advance(0)
    expect(states()).toEqual(["completed"])
  } finally {
    f.cleanup()
  }
})
