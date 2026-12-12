import { expect, test } from "bun:test"
import {
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
} from "../../../shared/src/protocol/v5/moq"
import type { Decision } from "@ycoding-ai/remote"
import { fixtureSnapshot, fixtureSourceEpoch, type BinarySocket } from "../../test/wire-peer"
import { storeTracksFixture } from "../../test/tracks-store"

type Held = { readonly dispatch: Extract<Decision, { type: "dispatch" }>; readonly peer: BinarySocket }
const permission = (id: string) => ({ data: [{ id, sessionID: "ses_a", action: "bash", resources: [`echo ${id}`] }] })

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
