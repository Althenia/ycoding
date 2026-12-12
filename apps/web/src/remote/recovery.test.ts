import { describe, expect, test } from "bun:test"
import type { Decision } from "@ycoding-ai/remote"
import { MOQ_PUBLISH_DONE_GOING_AWAY, MOQ_REQUEST_ERROR_DOES_NOT_EXIST } from "../../../shared/src/protocol/v5/moq"
import { storeTracksFixture, type TracksTask } from "../../test/tracks-store"
import { fixtureSession, fixtureSourceEpoch, type BinarySocket } from "../../test/wire-peer"
import type { RemoteStore } from "./store"
import { promptReceipt, transcriptPresentation } from "./view-model"

type Dispatch = Extract<Decision, { type: "dispatch" }>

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

test("an inventory probe repairs a confirmed newer watermark only once while it is unchanged", async () => {
  let watermark = 0
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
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
    expect(f.snapshotCounts.get("ses_a")).toBe(2)
    expect(f.store.state().view?.watermark).toBe(0)
  } finally { f.cleanup() }
})

test("switching Sessions cancels an obsolete head instead of letting it replace the selected history", async () => {
  let oldHead: string | undefined
  const f = storeTracksFixture({ respond(request, dispatch, peer) {
    if (request.operation !== "session.snapshot" || request.sessionID !== "ses_a") return false
    oldHead = dispatch.requestID
    peer.holdMessages = true
    peer.result(dispatch, snapshot("ses_a", [userMessage("msg_old", "Obsolete")], 10))
    return true
  } })
  try {
    const first = f.store.selectSession("ses_a")
    await f.flushMicrotasks()
    expect(oldHead).toBeDefined()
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
    expect(peer.failures).toEqual([])
  } finally { f.cleanup() }
})

const userMessage = (id: string, text: string) => ({ id, type: "user", text, files: [], agents: [], time: { created: 1 } })

const snapshot = (sessionID: string, messages: readonly unknown[], seq: number, sourceEpoch = fixtureSourceEpoch) => ({
  data: {
    sourceEpoch,
    session: fixtureSession(sessionID),
    messages,
    watermark: { type: "log.synced", aggregateID: sessionID, seq },
  },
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

  test("a backend source change resynchronizes from the new snapshot and the previous watermark", async () => {
    const logs: { readonly socket: number; readonly after: unknown }[] = []
    const sockets: BinarySocket[] = []
    const f = storeTracksFixture({
      sourceEpoch: (index) => `source-${index}`,
      respond: (request, dispatch, peer) => {
        if (!sockets.includes(peer)) sockets.push(peer)
        const index = sockets.indexOf(peer)
        if (request.operation === "session.snapshot" && request.sessionID === "ses_a") {
          peer.result(dispatch, index === 0
            ? snapshot("ses_a", [userMessage("msg_1", "before")], 1, "source-0")
            : snapshot("ses_a", [userMessage("msg_1", "before"), userMessage("msg_2", "while away")], 3, "source-1"))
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
      await f.advance(10)
      expect(f.store.state().view?.watermark).toBe(1)

      f.sockets[0]!.drop(1012, "EPOCH:source-epoch-changed")
      await f.advance(10)
      expect(f.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1"])
      expect(presentation(f.store)).toMatchObject({ verified: true })
      expect(f.store.state().lastRelayDrop).toEqual({ code: 1012, reason: "EPOCH:source-epoch-changed" })

      await f.advance(100)
      f.sockets[1]!.open()
      await f.advance(10)

      expect(f.subscribes(f.sockets[1]!, "session/ses_a/live")).toHaveLength(1)
      expect(f.store.state().view?.messages.map((message) => message.id)).toEqual(["msg_1", "msg_2"])
      expect(f.store.state().view?.watermark).toBe(3)
      expect(f.store.state().view?.sourceEpoch).toBe("source-1")
      expect(logs).toContainEqual({ socket: 1, after: 1 })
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
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        first ??= peer
        if (request.operation === "session.prompt") {
          prompts.push({ peer, id: request.input?.id })
          if (peer !== first) peer.result(dispatch, { data: { id: request.input?.id } })
          return true
        }
        if (request.operation === "catalog.get") {
          catalogs.push(peer)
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
