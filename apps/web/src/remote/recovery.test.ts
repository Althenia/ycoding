import { Session_Message_InfoSchema } from "../../../shared/src/protocol/generated/v5/ycoding/v5/session_pb"
import { describe, expect, test } from "bun:test"
import { create, encodeLossless, encodeStrict, isRemoteLatencySample, remotePayloadCodecs, ResultSchema, TypedPayloadSchema, type Decision } from "@ycoding-ai/remote"
import { writeWireMessage } from "@ycoding-ai/remote/wire"
import { Connector_Error_code, Connector_ErrorSchema } from "../../../shared/src/protocol/v5/index"
import { MOQ_PUBLISH_DONE_GOING_AWAY, MOQ_REQUEST_ERROR_DOES_NOT_EXIST } from "../../../shared/src/protocol/v5/moq"
import { storeTracksFixture, type TracksTask } from "../../test/tracks-store"
import { fixtureSession, fixtureSourceEpoch, type BinarySocket } from "../../test/wire-peer"
import type { RemoteStore } from "./store"
import { promptReceipt, transcriptPresentation } from "./view-model"

type Dispatch = Extract<Decision, { type: "dispatch" }>

const transcriptSamples = (store: RemoteStore) =>
  store.latency.snapshot().samples.flatMap((sample) => sample.kind === "client" && sample.metric === "transcript.load" ? [sample] : [])

test.each([true, false])("open and switch time one confirmed head each, with uploads gated by consent (%s)", async (enabled) => {
  const snapshots = new Map<string, () => void>()
  const uploaded: unknown[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation === "telemetry.consent.get") {
      peer.result(dispatch, { data: { noticeVersion: 1, consent: { enabled, noticeVersion: 1, decidedAt: 1 } } })
      return true
    }
    if (request.operation === "telemetry.append") {
      const samples = request.input?.samples
      if (!Array.isArray(samples)) throw new Error("Missing telemetry samples")
      uploaded.push(...samples)
      peer.result(dispatch, { accepted: samples.length })
      return true
    }
    if (request.operation !== "session.snapshot" || !request.sessionID || request.input?.before !== undefined) return false
    const sessionID = request.sessionID
    snapshots.set(sessionID, () => peer.result(dispatch, snapshot(sessionID, [], 0)))
    return true
  } })
  try {
    await f.flushMicrotasks()
    expect(f.store.state().telemetryConsent.status).toBe(enabled ? "enabled" : "disabled")
    const observed: number[] = []
    for (const [sessionID, elapsed] of [["ses_a", 17], ["ses_b", 37]] as const) {
      const opening = f.store.selectSession(sessionID)
      await f.flushMicrotasks()
      expect(snapshots.has(sessionID)).toBe(true)
      await f.advance(elapsed)
      expect(transcriptSamples(f.store).map((sample) => sample.durationMs)).toEqual(observed)
      snapshots.get(sessionID)!()
      await opening
      observed.push(elapsed)
      expect(f.store.state().live).toMatchObject({ sessionID, status: "live", verified: true })
      expect(transcriptSamples(f.store).map((sample) => sample.durationMs)).toEqual(observed)
    }
    const expectedSamples = transcriptSamples(f.store)
    await f.advance(40_000)
    expect(uploaded.filter(isRemoteLatencySample).filter((sample) => sample.kind === "client" && sample.metric === "transcript.load"))
      .toEqual(enabled ? expectedSamples : [])
    if (!enabled) expect(uploaded).toEqual([])
  } finally { f.cleanup() }
})

test("a failed watermark probe never turns inventory refresh into another head snapshot", async () => {
  let probes = 0
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.log.read" || request.input?.execution !== true) return false
    probes += 1
    if (probes === 1) return false
    peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", ref: "fixture", message: "Log temporarily unavailable" })
    return true
  } })
  try {
    await f.store.selectSession("ses_a")
    for (let i = 0; i < 3; i += 1) {
      f.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
      await f.advance(1_000)
    }
    expect(probes).toBeGreaterThan(1)
    expect(f.snapshotCounts.get("ses_a")).toBe(1)
    expect(f.store.state().live).toMatchObject({ sessionID: "ses_a", status: "live", verified: true })
  } finally { f.cleanup() }
})

test("inventory retries a failed snapshot at the same watermark and stops once it is covered", async () => {
  let watermark = 0
  let heads = 0
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation === "session.snapshot" && request.sessionID === "ses_a") {
      heads += 1
      if (heads === 2) peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", ref: "fixture", message: "Snapshot temporarily unavailable" })
      else peer.result(dispatch, snapshot("ses_a", [], watermark))
      return true
    }
    if (request.operation !== "session.log.read" || request.input?.execution !== true) return false
    peer.result(dispatch, { data: { items: [], watermark } })
    return true
  } })
  try {
    await f.store.selectSession("ses_a")
    await f.advance(1_000)
    watermark = 7
    for (let i = 0; i < 3; i += 1) {
      f.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
      await f.advance(1_000)
    }
    expect(heads).toBe(3)
    expect(f.store.state().view?.watermark).toBe(7)
    expect(transcriptSamples(f.store)).toHaveLength(2)
  } finally { f.cleanup() }
})

test.each([false, true])("switching Sessions cancels an obsolete head instead of letting it replace the selected history (conditional: %s)", async (conditional) => {
  let oldHead: string | undefined
  const requests: { sessionID: string; knownHead: unknown }[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.snapshot" || !request.sessionID) return false
    requests.push({ sessionID: request.sessionID, knownHead: request.input?.knownHead })
    if (request.sessionID !== "ses_a") return false
    if (conditional && requests.length === 1) {
      peer.result(dispatch, { data: { ...snapshot("ses_a", [userMessage("msg_old", "Obsolete")], 5).data, headToken: "head-a" } })
      return true
    }
    oldHead = dispatch.requestID
    peer.holdMessages = true
    peer.result(dispatch, conditional ? { data: { ...snapshot("ses_a", [], 10).data, headUnchanged: true } }
      : snapshot("ses_a", [userMessage("msg_old", "Obsolete")], 10))
    return true
  } })
  try {
    if (conditional) await f.store.selectSession("ses_a")
    const first = conditional ? f.store.reloadMessages() : f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    expect(oldHead).toBeDefined()
    expect(transcriptSamples(f.store)).toHaveLength(conditional ? 1 : 0)
    const peer = f.sockets[0]!
    const second = f.store.selectSession("ses_b")
    expect(peer.sent.flatMap(({ body }) => body.case === "control" && body.value.kind.case === "cancel" ? [body.value.kind.value.target] : []))
      .toContainEqual({ case: "requestId", value: oldHead! })
    peer.releaseMessages()
    await f.advance(1_100)
    await second
    await first
    expect(f.store.state().view).toMatchObject({ id: "ses_b" })
    expect(f.store.state().view?.messages.some((message) => message.id === "msg_old")).toBe(false)
    expect(f.store.state().live).toMatchObject({ sessionID: "ses_b", status: "live", verified: true })
    expect(f.snapshotCounts.get("ses_b")).toBe(1)
    expect(transcriptSamples(f.store)).toHaveLength(conditional ? 2 : 1)
    expect(requests).toEqual(conditional ? [{ sessionID: "ses_a", knownHead: "" }, { sessionID: "ses_a", knownHead: "head-a" }, { sessionID: "ses_b", knownHead: "" }]
      : [{ sessionID: "ses_a", knownHead: "" }, { sessionID: "ses_b", knownHead: "" }])
    expect(peer.failures).toEqual([])
  } finally { f.cleanup() }
})

const userMessage = (id: string, text: string) => ({ id, type: "user", text, files: [], agents: [], time: { created: 1 } })
const assistantMessage = (id: string, text: string) => ({ id, type: "assistant", agent: "build", model: { providerID: "openai", id: "gpt-5" },
  content: [{ type: "text", text }], time: { created: 2 } })

const snapshot = (sessionID: string, messages: readonly unknown[], seq: number, sourceEpoch = fixtureSourceEpoch, before?: string) => ({
  data: {
    sourceEpoch,
    session: fixtureSession(sessionID),
    messages,
    ...(before === undefined ? {} : { before }),
    watermark: { type: "log.synced", aggregateID: sessionID, seq },
  },
})

test("a segmented snapshot revalidates a changed older page without resending the head", async () => {
  const segment = async (id: string, text: string) => {
    const data = encodeStrict(Session_Message_InfoSchema, writeWireMessage(Session_Message_InfoSchema, userMessage(id, text)))
    const revision = Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", data.slice())), (byte) => byte.toString(16).padStart(2, "0")).join("")
    return { row: { messageID: id, revision, encodedBytes: data.length }, references: [revision], segment: { revision, data } }
  }
  const [head, older, changed] = await Promise.all([segment("msg_head", "head"), segment("msg_old", "old"), segment("msg_old", "revised")])
  const requests: unknown[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.snapshot" || request.sessionID !== "ses_a") return false
    requests.push(request.input?.transcript)
    const page = request.input?.before === undefined ? head : requests.length === 2 ? older : changed
    const unchanged = page === head && requests.length > 1
    peer.result(dispatch, { data: { ...snapshot("ses_a", [], 5, fixtureSourceEpoch, page === head ? "before_head" : undefined).data,
      transcript: { rows: [{ row: page.row, ...(unchanged ? {} : { references: page.references }) }], segments: unchanged ? [] : [page.segment] } } })
    return true
  } })
  try {
    await f.store.selectSession("ses_a")
    await f.store.loadOlderMessages()
    const mountedHead = f.store.state().view?.messages.find((row) => row.id === "msg_head")
    expect(mountedHead).toBeDefined()
    await f.store.reloadMessages()
    expect(f.store.state().view?.messages.find((row) => row.id === "msg_head")).toBe(mountedHead)
    expect(requests).toHaveLength(4)
    expect(requests[2]).toMatchObject({ sourceEpoch: fixtureSourceEpoch, rows: [head.row], segments: head.references })
    expect(requests[3]).toMatchObject({ sourceEpoch: fixtureSourceEpoch, rows: [older.row], segments: older.references })
    expect(f.store.state().view?.messages.map((m) => m.kind === "user" && m.text)).toEqual(["revised", "head"])
  } finally { f.cleanup() }
})

test("a matching head transfers only the header and watermark and retains the canonical window and older cursor", async () => {
  const headRequests: { knownHead: unknown; limit: unknown }[] = []
  const pageRequests: unknown[] = []
  const bytes: number[] = []
  const codec = remotePayloadCodecs.get("session.snapshot")!.result
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.snapshot" || request.sessionID !== "ses_a") return false
    if (request.input?.before !== undefined) {
      pageRequests.push(request.input.before)
      peer.result(dispatch, snapshot("ses_a", [userMessage("msg_1", "older")], 4, fixtureSourceEpoch, "before_older"))
      return true
    }
    headRequests.push({ knownHead: request.input?.knownHead, limit: request.input?.limit })
    const { data } = snapshot("ses_a", [], 9)
    const result = request.input?.knownHead === "head-1"
      ? { data: { ...data, session: { ...data.session, title: "New header" }, headUnchanged: true } }
      : { data: { ...snapshot("ses_a", [assistantMessage("msg_2", "canonical ".repeat(640))], 4, fixtureSourceEpoch, "before_head").data, headToken: "head-1" } }
    bytes.push(codec.encode(writeWireMessage(codec.schema, result)).byteLength)
    peer.result(dispatch, result)
    return true
  } })
  try {
    await f.store.selectSession("ses_a")
    await f.store.loadOlderMessages()
    const rows = f.store.state().view?.messages
    const visible: string[][] = []
    const unsubscribe = f.store.subscribe(() => visible.push(f.store.state().view?.messages.map((row) => row.id) ?? []))
    try { await f.store.reloadMessages() } finally { unsubscribe() }
    expect(headRequests.map((request) => request.knownHead)).toEqual(["", "head-1"])
    expect(headRequests[1]?.limit).toBe(headRequests[0]?.limit)
    expect(f.store.state().view).toMatchObject({ title: "New header", watermark: 9 })
    expect(f.store.state().selectedSessionInfo?.title).toBe("New header")
    expect(f.store.state().view?.messages).toBe(rows)
    expect(visible.every((ids) => ids.length === 2)).toBe(true)
    expect(f.store.state().history?.before).toBe("before_older")
    expect(bytes[1]).toBeGreaterThan(0)
    expect(bytes[1]).toBeLessThan(bytes[0]! / 4)
    await f.store.loadOlderMessages()
    expect(pageRequests).toEqual(["before_head", "before_older"])
  } finally { f.cleanup() }
})

test("a live mutation invalidates an in-flight match and the repair sends no stale validator", async () => {
  const requests: unknown[] = []
  let match: (() => void) | undefined
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.snapshot" || request.sessionID !== "ses_a") return false
    requests.push(request.input?.knownHead)
    if (request.input?.knownHead === "head-1") {
      match = () => peer.result(dispatch, { data: { ...snapshot("ses_a", [], 3).data, headUnchanged: true } })
    } else {
      const first = requests.length === 1
      peer.result(dispatch, { data: { ...snapshot("ses_a", [userMessage(first ? "msg_1" : "msg_2", "confirmed")], first ? 1 : 4).data,
        headToken: first ? "head-1" : "head-2" } })
    }
    return true
  } })
  try {
    await f.store.selectSession("ses_a")
    const reload = f.store.reloadMessages()
    await f.flushMicrotasks()
    expect(match).toBeDefined()
    f.sockets[0]!.events("ses_a", [{
      id: "evt_live_delta", created: f.clock.now, sourceEpoch: fixtureSourceEpoch, type: "session.text.delta",
      data: { sessionID: "ses_a", assistantMessageID: "msg_live", ordinal: 0, delta: "live" },
    }])
    await f.advance(5)
    expect(f.store.state().view?.messages.at(-1)?.id).toBe("msg_live")
    match!()
    await reload
    expect(requests).toEqual(["", "head-1", ""])
    expect(f.store.state().view?.messages.map((row) => row.id)).toEqual(["msg_2", "msg_live"])
    expect(f.store.state().view?.watermark).toBe(4)
  } finally { f.cleanup() }
})

test.each([fixtureSourceEpoch, "replacement"])("an unverifiable match repairs once and an old peer still returns ordinary heads (%s)", async (epoch) => {
  const requests: unknown[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.snapshot" || request.sessionID !== "ses_a") return false
    requests.push(request.input?.knownHead)
    if (requests.length === 1) peer.result(dispatch, { data: { ...snapshot("ses_a", [userMessage("msg_1", "old")], 5).data, headToken: "head-1" } })
    else if (requests.length === 2) peer.result(dispatch, { data: { ...snapshot("ses_a", [], 3, epoch).data, headUnchanged: true } })
    else peer.result(dispatch, snapshot("ses_a", [userMessage("msg_2", "full")], epoch === fixtureSourceEpoch ? 6 : 3, epoch))
    return true
  } })
  try {
    await f.store.selectSession("ses_a")
    await f.store.reloadMessages()
    expect(requests).toEqual(["", "head-1", ""])
    expect(f.store.state().view).toMatchObject({ sourceEpoch: epoch, watermark: epoch === fixtureSourceEpoch ? 6 : 3, messages: [{ id: "msg_2" }] })
    await f.store.reloadMessages()
    expect(requests).toEqual(["", "head-1", "", ""])
  } finally { f.cleanup() }
})

test("a sparse durable sequence advances the view without rereading the head", async () => {
  const f = storeTracksFixture()
  try {
    await f.store.selectSession("ses_a")
    f.sockets[0]!.events("ses_a", [1, 3].map((seq) => ({
      id: `evt_rename_${seq}`, type: "session.renamed", created: f.clock.now, sourceEpoch: fixtureSourceEpoch,
      durable: { aggregateID: "ses_a", seq, version: 1 }, data: { sessionID: "ses_a", title: `Title ${seq}` },
    })))
    await f.advance(10)
    expect(f.store.state().view).toMatchObject({ title: "Title 3", watermark: 3 })
    expect(f.snapshotCounts.get("ses_a")).toBe(1)
  } finally { f.cleanup() }
})

test.each([undefined, "before_older"])("a refreshed head preserves the joined history and its cursor (%s)", async (olderBefore) => {
  let head = 0
  const olderCursors: string[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.snapshot" || request.sessionID !== "ses_a") return false
    const cursor = request.input?.before
    if (typeof cursor === "string") {
      olderCursors.push(cursor)
      peer.result(dispatch, snapshot("ses_a", [userMessage(cursor === "before_head" ? "msg_1" : "msg_0", "older")], 3, fixtureSourceEpoch,
        cursor === "before_head" ? olderBefore : undefined))
      return true
    }
    head += 1
    peer.result(dispatch, head === 1
      ? snapshot("ses_a", [userMessage("msg_2", "keep"), userMessage("msg_3", "old")], 3, fixtureSourceEpoch, "before_head")
      : head === 2
        ? snapshot("ses_a", [userMessage("msg_3", "updated"), userMessage("msg_4", "new")], 4, fixtureSourceEpoch, "before_shifted")
        : snapshot("ses_a", [assistantMessage("msg_9", "disjoint")], 9, fixtureSourceEpoch, "before_disjoint"))
    return true
  } })
  try {
    await f.store.selectSession("ses_a")
    await f.store.loadOlderMessages()
    expect(transcriptSamples(f.store)).toHaveLength(1)
    await f.store.reloadMessages()
    expect(f.store.state().view?.messages).toMatchObject([
      { id: "msg_1" }, { id: "msg_2" }, { id: "msg_3", text: "updated" }, { id: "msg_4" },
    ])
    expect(f.store.state().history?.before).toBe(olderBefore)
    await f.store.loadOlderMessages()
    expect(transcriptSamples(f.store)).toHaveLength(2)
    expect(olderCursors).toEqual(olderBefore === undefined ? ["before_head"] : ["before_head", olderBefore])
    f.sockets[0]!.events("ses_a", [{
      id: "evt_unjoined_delta", created: f.clock.now, sourceEpoch: fixtureSourceEpoch, type: "session.text.delta",
      data: { sessionID: "ses_a", assistantMessageID: "msg_9", ordinal: 0, delta: "preview" },
    }])
    await f.advance(10)
    expect(f.store.state().view?.messages.at(-1)?.id).toBe("msg_9")
    f.store.readAt(undefined)
    await f.store.reloadMessages()
    expect(f.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_9"])
    expect(f.store.state().history?.before).toBe("before_disjoint")
    expect(transcriptSamples(f.store)).toHaveLength(3)
  } finally { f.cleanup() }
})

const busy = (sessionID: string, id: string, at: number) => ({
  id,
  type: "session.status",
  created: at,
  sourceEpoch: fixtureSourceEpoch,
  data: { sessionID, status: { type: "busy" } },
})

const presentation = (store: RemoteStore) => {
  const state = store.state()
  return transcriptPresentation({
    sessionID: state.activeSessionID,
    live: state.live,
    transport: state.transport.kind,
    connection: state.connection.kind,
    messages: state.view?.id === state.activeSessionID ? state.view?.messages.length ?? 0 : 0,
  })
}

/**
 * The relay's view of the machine's agent. While it is away, track SUBSCRIBEs are rejected with the given
 * reason and requests are held, as the relay does during its reconnect window; `restore` releases them.
 */
function machineAgent(reason: string) {
  const held: { readonly dispatch: Dispatch; readonly peer: BinarySocket; readonly answer: () => void }[] = []
  const agent = {
    online: true,
    reason,
    held,
    trackSubscribe: (requestID: number, track: string, socket: BinarySocket) => {
      if (agent.online) socket.acceptTrackSubscribe(requestID, track)
      else socket.rejectTrackSubscribe(requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, agent.reason)
    },
    hold: (dispatch: Dispatch, peer: BinarySocket, answer: () => void) => {
      if (agent.online) return false
      held.push({ dispatch, peer, answer })
      return true
    },
    restore: () => {
      agent.online = true
      for (const entry of held.splice(0)) entry.answer()
    },
  }
  return agent
}

describe("selected Session recovery", () => {
  test.each([
    ["the current relay", "agent-unavailable", "status"],
    ["the deployed relay", "agent offline", "inventoryInvalidated"],
  ] as const)("agent loss keeps the verified transcript and resumes automatically when the agent returns (%s)", async (_relay, reason, signal) => {
    const agent = machineAgent(reason)
    const snapshots: string[] = []
    const f = storeTracksFixture({
      trackSubscribe: agent.trackSubscribe,
      respond: (request, dispatch, peer) => {
        if (request.operation !== "session.snapshot" || request.sessionID !== "ses_a") return false
        const answer = () => {
          snapshots.push(request.sessionID!)
          peer.result(dispatch, snapshot("ses_a", [userMessage("msg_1", "before")], 1))
        }
        if (!agent.hold(dispatch, peer, answer)) answer()
        return true
      },
    })
    try {
      await f.flushMicrotasks()
      await f.store.selectSession("ses_a")
      await f.advance(10)
      const socket = f.sockets[0]!
      expect(f.store.state().live).toMatchObject({ sessionID: "ses_a", status: "live", verified: true })
      expect(presentation(f.store)).toEqual({ state: "ready" })
      expect(snapshots).toHaveLength(1)

      agent.online = false
      socket.publishDone(socket.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_GOING_AWAY, "agent-lost")
      await f.advance(10)

      expect(f.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1"])
      expect(f.store.state().live).toMatchObject({ sessionID: "ses_a", status: "recovering", verified: true })
      expect(f.store.state().live?.cause).toMatchObject({ code: "agent_unavailable", message: reason })
      expect(presentation(f.store)).toMatchObject({ state: "recovering", verified: true })
      expect(f.store.state().notice ?? "").not.toContain("could not be reopened")
      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)

      // Nothing polls while the agent is away.
      await f.advance(60_000)
      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(2)
      expect(f.sockets).toHaveLength(1)

      agent.restore()
      socket.control(signal === "status" ? { case: "status", value: { running: [], attention: [] } } : { case: "inventoryInvalidated", value: {} })
      await f.advance(10)

      expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(3)
      expect(snapshots).toHaveLength(2)
      expect(f.store.state().live).toMatchObject({ sessionID: "ses_a", status: "live", verified: true })
      expect(f.store.state().live?.cause).toBeUndefined()
      expect(f.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1"])
      expect(f.store.state().transport.kind).toBe("open")
      expect(f.sockets).toHaveLength(1)

      socket.events("ses_a", [busy("ses_a", "evt_after", f.clock.now)])
      await f.advance(10)
      expect(f.store.state().view?.status).toBe("running")
    } finally {
      f.cleanup()
    }
  })

  test("a subscribe refused without a subscription ID shows the cause, then retries on recovery", async () => {
    let refusals = 1
    const f = storeTracksFixture({
      trackSubscribe: (requestID, track, socket) => {
        if (track === "session/ses_b/live" && refusals > 0) {
          refusals -= 1
          socket.rejectTrackSubscribe(requestID, MOQ_REQUEST_ERROR_DOES_NOT_EXIST, "not found")
          return
        }
        socket.acceptTrackSubscribe(requestID, track)
      },
    })
    try {
      await f.flushMicrotasks()
      await f.store.selectSession("ses_b")
      await f.advance(10)
      const socket = f.sockets[0]!
      expect(f.store.state().activeSessionID).toBe("ses_b")
      expect(f.store.state().live).toMatchObject({ sessionID: "ses_b", status: "unavailable", verified: false })
      expect(f.store.state().live?.cause).toMatchObject({ stage: "subscribe", code: "not_found", message: "not found" })
      expect(presentation(f.store)).toMatchObject({ state: "unavailable" })
      expect(presentation(f.store)).not.toEqual({ state: "empty" })

      // A refusal that names the Session waits for the machine's inventory to change, not for every status frame.
      socket.control({ case: "status", value: { running: [], attention: [] } })
      await f.advance(10)
      expect(f.subscribes(socket, "session/ses_b/live")).toHaveLength(1)

      socket.control({ case: "inventoryInvalidated", value: {} })
      await f.advance(10)
      expect(f.subscribes(socket, "session/ses_b/live")).toHaveLength(2)
      expect(f.snapshotCounts.get("ses_b")).toBeGreaterThanOrEqual(1)
      expect(f.store.state().live).toMatchObject({ sessionID: "ses_b", status: "live", verified: true })
      expect(presentation(f.store)).toEqual({ state: "empty" })
    } finally {
      f.cleanup()
    }
  })

  test.each([3, 103])("a backend source change discards old rows, fragments, and cursors at watermark %d", async (newWatermark) => {
    const logs: { readonly socket: number; readonly after: unknown }[] = []
    const sockets: BinarySocket[] = []
    const assistant = assistantMessage("msg_reply", "")
    const f = storeTracksFixture({
      sourceEpoch: (index) => `source-${index}`,
      respond: (request, dispatch, peer) => {
        if (!sockets.includes(peer)) sockets.push(peer)
        const index = sockets.indexOf(peer)
        if (request.operation === "session.snapshot" && request.sessionID === "ses_a") {
          peer.result(dispatch, index === 0
            ? request.input?.before === "before_old"
              ? snapshot("ses_a", [userMessage("msg_paged", "older")], 100, "source-0")
              : snapshot("ses_a", [userMessage("msg_1", "before"), assistant], 100, "source-0", "before_old")
            : snapshot("ses_a", [userMessage("msg_2", "while away"), assistant], newWatermark, "source-1"))
          return true
        }
        if (request.operation === "session.log.read" && request.sessionID === "ses_a") {
          logs.push({ socket: index, after: request.input?.after })
          return false
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      await f.store.selectSession("ses_a")
      await f.store.loadOlderMessages()
      f.sockets[0]!.events("ses_a", [{
        id: "evt_old_delta", created: f.clock.now, sourceEpoch: "source-0", type: "session.text.delta",
        data: { sessionID: "ses_a", assistantMessageID: "msg_reply", ordinal: 0, delta: "old fragment" },
      }])
      await f.advance(10)
      expect(f.store.state().view?.watermark).toBe(100)
      expect(f.store.state().view?.messages.at(-1)).toMatchObject({ id: "msg_reply", parts: [{ text: "old fragment" }] })

      f.sockets[0]!.drop(1012, "EPOCH:source-epoch-changed")
      await f.advance(10)
      expect(f.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_paged", "msg_1", "msg_reply"])
      expect(presentation(f.store)).toMatchObject({ verified: true })
      expect(f.store.state().lastRelayDrop).toEqual({ code: 1012, reason: "EPOCH:source-epoch-changed" })

      await f.advance(100)
      f.sockets[1]!.open()
      await f.advance(10)

      expect(f.subscribes(f.sockets[1]!, "session/ses_a/live")).toHaveLength(1)
      expect(f.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_2", "msg_reply"])
      expect(f.store.state().view?.messages.at(-1)).toMatchObject({ id: "msg_reply", parts: [{ text: "" }] })
      expect(f.store.state().view?.watermark).toBe(newWatermark)
      expect(f.store.state().view?.sourceEpoch).toBe("source-1")
      expect(logs).toContainEqual({ socket: 0, after: 100 })
      expect(logs).not.toContainEqual({ socket: 1, after: 100 })
      expect(f.store.state().live).toMatchObject({ sessionID: "ses_a", status: "live", verified: true })
    } finally {
      f.cleanup()
    }
  })

  test("a connection drop re-issues an in-flight catalog read and settles an in-flight prompt once under its message ID", async () => {
    let first: BinarySocket | undefined
    let promptID: string | undefined
    const prompts: { readonly peer: BinarySocket; readonly id: unknown }[] = []
    const catalogs: BinarySocket[] = []
    const commandPeers: BinarySocket[] = []
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        first ??= peer
        if (request.operation === "session.prompt") {
          prompts.push({ peer, id: request.input?.id })
          if (peer !== first) peer.result(dispatch, { data: { id: request.input?.id } })
          return true
        }
        if (request.operation === "catalog.get") {
          if (request.input?.commandsOnly === true) commandPeers.push(peer)
          else catalogs.push(peer)
          if (peer !== first)
            peer.result(dispatch, { data: { agents: [{ id: "build", name: "Build", mode: "primary", hidden: false }], models: [], commands: [], skills: [], references: [], resources: [] } })
          return true
        }
        if (request.operation === "session.snapshot" && request.sessionID === "ses_a" && peer !== first) {
          peer.result(dispatch, snapshot("ses_a", promptID === undefined ? [] : [userMessage(promptID, "hello")], 2))
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      await f.store.selectSession("ses_a")
      await f.advance(10)
      void f.store.loadCatalog({ sessionID: "ses_a" })
      expect(await f.store.sendPrompt({ text: "hello", delivery: "steer" })).toBe(true)
      await f.advance(10)
      expect(prompts).toHaveLength(1)
      expect(catalogs).toHaveLength(1)
      expect(commandPeers).toEqual(catalogs)
      promptID = f.store.state().mutations.find((mutation) => mutation.kind === "prompt")?.id
      expect(promptID).toBeDefined()

      f.sockets[0]!.drop(1012, "EPOCH:agent-lost")
      await f.advance(10)
      const uncertain = f.store.state().mutations.find((mutation) => mutation.id === promptID)
      expect(uncertain).toBeDefined()
      expect(promptReceipt(undefined, "steer", uncertain).state).toBe("sending")
      expect(f.store.state().mutationToasts ?? []).toEqual([])
      expect(f.store.state().catalogs["session:ses_a"]?.status).not.toBe("error")

      await f.advance(100)
      f.sockets[1]!.open()
      await f.advance(10)

      expect(catalogs).toHaveLength(2)
      expect(catalogs[1]).toBe(f.sockets[1])
      expect(commandPeers).toEqual(catalogs)
      expect(f.store.state().catalogs["session:ses_a"]).toMatchObject({ status: "ready" })
      expect(prompts.length).toBeGreaterThanOrEqual(1)
      expect(prompts.every((prompt) => prompt.id === promptID)).toBe(true)
      expect(f.store.state().mutations.some((mutation) => mutation.id === promptID)).toBe(false)
      expect(f.store.state().mutationToasts ?? []).toEqual([])
      expect(f.store.state().view?.messages.map((message) => message.id)).toEqual([promptID!])
    } finally {
      f.cleanup()
    }
  })

  test("repeated drops reconnect with backoff, keep one live subscription per connection and leave no orphans", async () => {
    const f = storeTracksFixture()
    try {
      await f.flushMicrotasks()
      await f.store.selectSession("ses_a")
      await f.advance(10)
      for (let cycle = 0; cycle < 12; cycle++) {
        const socket = f.sockets.at(-1)!
        socket.drop(1012, cycle % 2 === 0 ? "EPOCH" : "EPOCH:agent-lost")
        let waited = 0
        while (f.sockets.length === cycle + 1 && waited < 30_000) {
          await f.advance(50)
          waited += 50
        }
        expect(f.sockets).toHaveLength(cycle + 2)
        expect(waited).toBeLessThan(30_000)
        f.sockets.at(-1)!.open()
        await f.advance(10)
        const next = f.sockets.at(-1)!
        for (let signal = 0; signal < 5; signal++) next.control({ case: "status", value: { running: [], attention: [] } })
        await f.advance(10)
        expect(f.subscribes(next, "session/ses_a/live")).toHaveLength(1)
        expect(f.store.state().live).toMatchObject({ sessionID: "ses_a", status: "live", verified: true })
      }
      for (const socket of f.sockets) expect(f.subscribes(socket, "session/ses_a/live")).toHaveLength(1)
      expect(f.sockets.slice(0, -1).every((socket) => socket.readyState === 3)).toBe(true)

      await f.store.selectSession("ses_b")
      await f.advance(10)
      const live = f.sockets.at(-1)!
      expect(live.trackEvents.filter((event) => event.type === "unsubscribe")).toHaveLength(1)
      expect(live.trackRequestID("ses_a")).toBeUndefined()
      expect(live.trackRequestID("ses_b")).toBeDefined()
    } finally {
      f.cleanup()
    }
  })

  test("two browser clients recover independently and one client's switch leaves the other's stream", async () => {
    const clock = { now: 1_000 }
    const tasks: TracksTask[] = []
    const agent = machineAgent("agent-unavailable")
    const options = { clock, tasks, trackSubscribe: agent.trackSubscribe }
    const one = storeTracksFixture({ ...options, deviceID: "dev_one" })
    const two = storeTracksFixture({ ...options, deviceID: "dev_two" })
    const advance = async (ms: number) => {
      await one.advance(ms)
      await two.advance(0)
    }
    try {
      await one.flushMicrotasks()
      await one.store.selectSession("ses_a")
      await two.store.selectSession("ses_a")
      await advance(10)
      for (const client of [one, two]) expect(client.store.state().live).toMatchObject({ status: "live", verified: true })

      agent.online = false
      for (const client of [one, two]) client.sockets[0]!.publishDone(client.sockets[0]!.trackRequestID("ses_a")!, MOQ_PUBLISH_DONE_GOING_AWAY, "agent-lost")
      await advance(10)
      for (const client of [one, two]) expect(client.store.state().live).toMatchObject({ status: "recovering", verified: true })

      agent.restore()
      for (const client of [one, two]) client.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
      await advance(10)
      for (const client of [one, two]) {
        expect(client.store.state().live).toMatchObject({ status: "live", verified: true })
        expect(client.subscribes(client.sockets[0]!, "session/ses_a/live")).toHaveLength(3)
      }

      await one.store.selectSession("ses_b")
      await advance(10)
      expect(one.sockets[0]!.trackRequestID("ses_a")).toBeUndefined()
      expect(two.sockets[0]!.trackRequestID("ses_a")).toBeDefined()
      two.sockets[0]!.events("ses_a", [busy("ses_a", "evt_two", clock.now)])
      await advance(10)
      expect(two.store.state().view?.status).toBe("running")
    } finally {
      one.cleanup()
      two.cleanup()
    }
  })
})

describe("transcript presentation", () => {
  const base = { sessionID: "ses_a", transport: "open", connection: "connected", messages: 0 } as const
  test.each([
    ["no live state yet", { ...base }, { state: "loading" }],
    ["opening, nothing verified", { ...base, live: { sessionID: "ses_a", status: "loading", verified: false } }, { state: "loading" }],
    ["live and verified with messages", { ...base, messages: 2, live: { sessionID: "ses_a", status: "live", verified: true } }, { state: "ready" }],
    ["live and verified without messages", { ...base, live: { sessionID: "ses_a", status: "live", verified: true } }, { state: "empty" }],
    ["live but the snapshot failed", { ...base, live: { sessionID: "ses_a", status: "live", verified: false, cause: { stage: "snapshot", code: "internal_error", message: "storage unavailable" } } },
      { state: "unavailable", detail: "storage unavailable (snapshot · internal_error)" }],
    ["recovering a verified transcript", { ...base, messages: 1, live: { sessionID: "ses_a", status: "recovering", verified: true, cause: { stage: "live-track", code: "GOING_AWAY", message: "agent-lost" } } },
      { state: "recovering", verified: true, detail: "agent-lost (live-track · GOING_AWAY)" }],
    ["recovering before anything was verified", { ...base, live: { sessionID: "ses_a", status: "recovering", verified: false } },
      { state: "recovering", verified: false }],
    ["refused after verification", { ...base, messages: 1, live: { sessionID: "ses_a", status: "unavailable", verified: true, cause: { stage: "subscribe", code: "forbidden", message: "Session access revoked" } } },
      { state: "stale", detail: "Session access revoked (subscribe · forbidden)" }],
    ["refused before verification", { ...base, live: { sessionID: "ses_a", status: "unavailable", verified: false, cause: { stage: "subscribe", code: "not_found", message: "not found" } } },
      { state: "unavailable", detail: "not found (subscribe · not_found)" }],
    ["disconnected after verification", { ...base, transport: "reconnecting", connection: "connecting", messages: 1, live: { sessionID: "ses_a", status: "recovering", verified: true } },
      { state: "disconnected", verified: true }],
    ["disconnected before verification", { ...base, transport: "closed", connection: "error", live: { sessionID: "ses_a", status: "loading", verified: false } },
      { state: "disconnected", verified: false }],
    ["machine offline before verification", { ...base, transport: "idle", connection: "offline", live: { sessionID: "ses_a", status: "recovering", verified: false } },
      { state: "disconnected", verified: false }],
    ["live state of another Session", { ...base, messages: 3, live: { sessionID: "ses_b", status: "live", verified: true } }, { state: "loading" }],
  ] as const)("%s", (_name, input, expected) => {
    expect(transcriptPresentation(input as Parameters<typeof transcriptPresentation>[0])).toEqual(expected as ReturnType<typeof transcriptPresentation>)
  })
})

test.each(["source", "location"])("instant slash replaces a delayed catalog on a same-Session %s change", async change => {
  let directory = "/work"
  let epoch = fixtureSourceEpoch
  const full: Array<(name: string) => void> = []
  const replies: Array<(name: string) => void> = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.sessionID !== "ses_a") return false
    if (request.operation === "session.snapshot") {
      const head = snapshot("ses_a", [], 1, epoch)
      head.data.session.location.directory = directory
      peer.result(dispatch, head)
      return true
    }
    if (request.operation !== "catalog.get") return false
    const lane = request.input?.commandsOnly === true ? replies : full
    lane.push(name => peer.result(dispatch, { data: { commands: [{ name }], models: [], skills: [], agents: [], resources: [], references: [] } }))
    return true
  } })
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    void f.store.loadCatalog({ sessionID: "ses_a" })
    await f.advance(10)
    expect(replies).toHaveLength(1)
    expect(full).toHaveLength(1)
    if (change === "location") directory = "/work-other"
    else epoch = "epoch_new"
    await f.store.reloadMessages()
    await f.advance(10)
    expect(f.store.state().view?.sourceEpoch).toBe(epoch)
    expect(f.store.state().selectedSessionInfo?.directory).toBe(directory)
    expect(replies).toHaveLength(2)
    expect(full).toHaveLength(2)
    replies[1]!("dev:new")
    await f.advance(10)
    expect(f.store.state().catalogs["session:ses_a"]).toMatchObject({ status: "loading", commandStatus: "ready", commands: [{ name: "dev:new" }] })
    replies[0]!("dev:old")
    full[0]!("dev:stale")
    await f.advance(10)
    expect(f.store.state().catalogs["session:ses_a"]?.commands).toEqual([{ name: "dev:new" }])
    full[1]!("dev:new")
    await f.advance(10)
    expect(f.store.state().catalogs["session:ses_a"]).toMatchObject({ status: "ready", commands: [{ name: "dev:new" }] })
  } finally { f.cleanup() }
})

const catalogFailure = (peer: BinarySocket, dispatch: Dispatch, code: Connector_Error_code, message: string) =>
  peer.body({
    case: "result",
    value: create(ResultSchema, {
      requestId: dispatch.requestID,
      operationId: dispatch.operation.operationId,
      settlement: dispatch.operation.settlement,
      outcome: {
        case: "error",
        value: create(TypedPayloadSchema, {
          typeName: Connector_ErrorSchema.typeName,
          payload: encodeStrict(Connector_ErrorSchema, create(Connector_ErrorSchema, { code, message: encodeLossless(message) })),
        }),
      },
    }),
  })

const listedCatalog = { data: { agents: [], models: [{ providerID: "fixture", id: "scripted", name: "Scripted fixture", variants: [] }], commands: [], skills: [], references: [], resources: [] } }

function failingCatalog(answer: (read: number) => "lost" | "refused" | "listed" | "silent") {
  const reads: number[] = []
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "catalog.get") return false
    if (request.input?.commandsOnly === true) {
      peer.result(dispatch, listedCatalog)
      return true
    }
    reads.push(f.clock.now)
    const outcome = answer(reads.length)
    if (outcome === "listed") peer.result(dispatch, listedCatalog)
    if (outcome === "lost") catalogFailure(peer, dispatch, Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, "agent-lost: The machine could not take this request")
    if (outcome === "refused") catalogFailure(peer, dispatch, Connector_Error_code.CONNECTOR_ERROR_CODE_FORBIDDEN, "You do not have permission to read this catalog")
    return true
  } })
  return { f, reads, catalog: () => f.store.state().catalogs["session:ses_a"] }
}

test("a model list lost with the machine appears by itself once the machine answers, on the same socket", async () => {
  const { f, reads, catalog } = failingCatalog((read) => read === 1 ? "lost" : "listed")
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    void f.store.loadCatalog({ sessionID: "ses_a" })
    await f.advance(10)
    expect(catalog()).toMatchObject({ status: "error", message: "Catalog: agent-lost: The machine could not take this request" })
    await f.advance(1_000)
    expect(reads).toHaveLength(2)
    expect(catalog()).toMatchObject({ status: "ready", models: [{ id: "scripted" }] })
    expect(f.sockets).toHaveLength(1)
  } finally { f.cleanup() }
})

test("a model list that keeps failing is read after 1, 2, 4, 8 and then every 15 seconds, with the error still shown", async () => {
  const { f, reads, catalog } = failingCatalog(() => "lost")
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    void f.store.loadCatalog({ sessionID: "ses_a" })
    await f.advance(10)
    for (const [wait, count] of [[900, 1], [200, 2], [2_000, 3], [4_000, 4], [8_000, 5], [15_000, 6], [15_000, 7]] as const) {
      await f.advance(wait)
      expect(reads).toHaveLength(count)
      expect(catalog()?.status).toBe("error")
    }
  } finally { f.cleanup() }
})

test.each([
  ["a refused read", "refused", false],
  ["leaving the machine", "lost", true],
] as const)("%s ends the automatic model list reads", async (_name, outcome, leave) => {
  const { f, reads } = failingCatalog(() => outcome)
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    void f.store.loadCatalog({ sessionID: "ses_a" })
    await f.advance(10)
    if (leave) f.store.disconnect()
    await f.advance(60_000)
    expect(reads).toHaveLength(1)
  } finally { f.cleanup() }
})

test("a machine that stays away ends the automatic model list reads until it reports its lists again", async () => {
  let back = false
  const { f, reads, catalog } = failingCatalog(() => back ? "listed" : "lost")
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    void f.store.loadCatalog({ sessionID: "ses_a" })
    await f.advance(10)
    for (let second = 0; second < 300; second++) await f.advance(1_000)
    expect(reads).toHaveLength(13)
    expect(catalog()).toMatchObject({ status: "error", message: "Catalog: agent-lost: The machine could not take this request" })
    back = true
    f.sockets[0]!.control({ case: "inventoryInvalidated", value: {} })
    await f.advance(1_000)
    expect(reads).toHaveLength(14)
    expect(catalog()).toMatchObject({ status: "ready", models: [{ id: "scripted" }] })
    expect(f.sockets).toHaveLength(1)
  } finally { f.cleanup() }
})

test("an unanswered automatic read is the only model list read in flight", async () => {
  const { f, reads } = failingCatalog((read) => read === 1 ? "lost" : "silent")
  try {
    await f.flushMicrotasks()
    await f.store.selectSession("ses_a")
    void f.store.loadCatalog({ sessionID: "ses_a" })
    await f.advance(9_000)
    expect(reads).toHaveLength(2)
  } finally { f.cleanup() }
})
