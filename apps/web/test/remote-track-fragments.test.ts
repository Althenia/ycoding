import { expect, test } from "bun:test"
import {
  create,
  encodeStrict,
  EventBatchSchema,
  EventRecordSchema,
  FrameSchema,
  LedgerClass,
  SessionLogItemSchema,
  TrackEventFragmentSchema,
  WireLimit,
} from "../../shared/src/protocol/v5"
import { writeWireMessage } from "../src/remote/wire"
import { fixtureSnapshot, fixtureSourceEpoch, transportFixture } from "./wire-peer"

test.each(["tracks", "legacy"] as const)("%s rejects a foreign durable position without affecting a sibling or replacement", async (mode) => {
  const lost: string[] = []
  const f = transportFixture({
    mode,
    handlers: { onSubscriptionLost: (_, id) => lost.push(id) },
    handler(request, dispatch, peer) {
      if (request.operation === "event.subscribe") peer.result(dispatch, { subscription_id: `live-${dispatch.requestID}` })
      if (request.operation === "event.unsubscribe") peer.result(dispatch, { data: {} })
      if (request.operation === "session.snapshot") peer.result(dispatch, fixtureSnapshot(request.sessionID!))
    },
  })
  const socket = f.sockets[0]!
  const attach = async (sessionID: string) => {
    const result = await f.transport.request("event.subscribe", { sessionID })
    expect(result.status).toBe("ok")
    expect((await f.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
    if (result.status !== "ok" || !result.value || typeof result.value !== "object" ||
      !("subscription_id" in result.value) || typeof result.value.subscription_id !== "string") throw new Error("Subscription refused")
    return result.value.subscription_id
  }
  const renamed = (sessionID: string, aggregateID = sessionID) => ({
    type: "session.renamed", id: `evt_${sessionID}`, created: 1, sourceEpoch: fixtureSourceEpoch,
    durable: { aggregateID, seq: 4, version: 1 }, data: { sessionID, title: "updated" },
  })
  try {
    const previous = await attach("ses_a")
    await attach("ses_b")
    socket.events("ses_a", [renamed("ses_a", "ses_b")])
    f.advance(100)
    expect(f.batches).toEqual([])
    expect(lost).toEqual([previous])
    expect(await attach("ses_a")).not.toBe(previous)
    for (const id of ["ses_b", "ses_a"]) socket.events(id, [renamed(id)])
    f.advance(100)
    expect(f.batches.map((batch) => batch.sessionID)).toEqual(["ses_b", "ses_a"])
    expect(socket.closes).toEqual([])
    expect(f.sockets).toHaveLength(1)
  } finally { f.transport.close() }
})

test("a delayed snapshot for a cancelled blocked tail cannot hydrate its replacement", async () => {
  const fixture = transportFixture({ mode: "tracks", maxInFlight: 64 })
  const socket = fixture.sockets[0]!
  const held: (string | ArrayBuffer)[] = []
  const deliver = socket.message.bind(socket)
  socket.message = (data) => { held.push(data) }
  const sessionID = "ses_replaced"
  try {
    const earlier = Array.from({ length: 30 }, (_, index) =>
      fixture.transport.request("event.subscribe", { sessionID: "ses_initial_" + index }))
    const controller = new AbortController()
    const cancelled = fixture.transport.request("event.subscribe", { sessionID, signal: controller.signal })
    const stale = fixture.transport.request("session.snapshot", { sessionID })
    controller.abort()
    expect((await cancelled).status).toBe("unavailable")
    const replacement = fixture.transport.request("event.subscribe", { sessionID })
    expect(socket.trackRequestID(sessionID)).toBeUndefined()
    for (const item of held) deliver(item)
    socket.message = deliver
    expect((await replacement).status).toBe("ok")
    expect((await Promise.all(earlier)).every((item) => item.status === "ok")).toBe(true)
    socket.events(sessionID, [{ id: "deferred", created: 1, type: "session.status", sourceEpoch: fixtureSourceEpoch,
      data: { sessionID, status: { type: "busy" } } }])
    socket.result(socket.dispatches[0]!, fixtureSnapshot(sessionID))
    expect((await stale).status).toBe("ok")
    expect(fixture.batches).toHaveLength(0)
    const fresh = fixture.transport.request("session.snapshot", { sessionID })
    socket.result(socket.dispatches[1]!, fixtureSnapshot(sessionID))
    expect((await fresh).status).toBe("ok")
    expect(fixture.batches.map((batch) => batch.sessionID)).toEqual([sessionID])
    expect(socket.closes).toEqual([])
  } finally { fixture.transport.close() }
})

test.each([3900, 16100, 65000, WireLimit.BULK_PIECE_BYTES])("a browser applies only complete oversized events in %i byte pieces and keeps a sibling track after interruption", async (pieceBytes) => {
  const lost: string[] = []
  const fixture = transportFixture({
    mode: "tracks",
    handlers: { onSubscriptionLost: (sessionID) => lost.push(sessionID) },
    handler(request, dispatch, socket) {
      if (request.operation === "session.snapshot") socket.result(dispatch, fixtureSnapshot(request.sessionID!))
    },
  })
  const socket = fixture.sockets[0]!
  const title = "x".repeat(WireLimit.SERVER_FRAME_BYTES)
  const event = {
    id: "record", created: 1, type: "session.renamed", sourceEpoch: fixtureSourceEpoch,
    durable: { aggregateID: "ses_a", seq: 42, version: 1 }, data: { sessionID: "ses_a", title },
  }
  const bytes = encodeStrict(EventRecordSchema, create(EventRecordSchema, {
    eventId: event.id, createdMs: 1n, durable: { aggregateId: "ses_a", sequence: 42n, version: 1 },
    event: {
      typeName: SessionLogItemSchema.typeName,
      payload: encodeStrict(SessionLogItemSchema, writeWireMessage(SessionLogItemSchema, event)),
    },
  }))
  const send = (requestID: number, offset: number, ordinal: bigint) => {
    const payload = encodeStrict(TrackEventFragmentSchema, create(TrackEventFragmentSchema, {
      totalBytes: bytes.byteLength, offset, data: bytes.subarray(offset, offset + pieceBytes),
    }))
    socket.sendOnTrack(requestID, encodeStrict(FrameSchema, create(FrameSchema, {
      revision: 5, ledger: LedgerClass.EVENT, deliveryOrdinal: ordinal, connectionEpoch: socket.connection.connectionEpoch,
      body: { case: "eventBatch", value: create(EventBatchSchema, {
        scope: { target: { case: "session", value: "ses_a" } }, subscriptionId: `delivery:${requestID}`, sourceEpoch: fixtureSourceEpoch,
        events: [{ eventId: event.id, createdMs: 1n, event: { typeName: TrackEventFragmentSchema.typeName, payload } }],
      }) },
    })), { subgroup: 0, priority: 1 })
    fixture.advance(1)
  }
  try {
    for (const sessionID of ["ses_a", "ses_b"]) {
      expect((await fixture.transport.request("event.subscribe", { sessionID })).status).toBe("ok")
      expect((await fixture.transport.request("session.snapshot", { sessionID })).status).toBe("ok")
    }
    const requestID = socket.trackRequestID("ses_a")!
    expect(socket.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribe", requestID, receiptID: `delivery:${requestID}` }))
    expect(bytes.byteLength).toBeGreaterThan(WireLimit.SERVER_FRAME_BYTES)
    for (let offset = 0; offset < bytes.byteLength; offset += pieceBytes) {
      expect(fixture.batches).toEqual([])
      send(requestID, offset, BigInt(offset / pieceBytes + 1))
    }
    expect(fixture.batches).toEqual([{ sessionID: "ses_a", events: [event] }])
    fixture.advance(30)
    const credits = () => socket.sent.flatMap((frame) => frame.body.case === "control" && frame.body.value.kind.case === "credit" &&
      frame.body.value.kind.value.trackId === `delivery:${requestID}` ? [frame.body.value.kind.value.consumedThrough] : [])
    const through = BigInt(Math.ceil(bytes.byteLength / pieceBytes))
    expect(credits().at(-1)).toBe(through)
    send(requestID, 0, BigInt(Math.ceil(bytes.byteLength / pieceBytes) + 1))
    if (pieceBytes === WireLimit.BULK_PIECE_BYTES) socket.endEvents("ses_a")
    else send(requestID, pieceBytes, through + 3n)
    socket.events("ses_b", [{
      id: "sibling", created: 2, sourceEpoch: fixtureSourceEpoch, type: "session.status",
      data: { sessionID: "ses_b", status: { type: "busy" } },
    }])
    fixture.advance(30)
    expect(credits().every((ordinal) => ordinal <= through + 1n)).toBe(true)
    expect(lost).toEqual(["ses_a"])
    expect(fixture.batches.map((batch) => batch.sessionID)).toEqual(["ses_a", "ses_b"])
    expect(socket.closes).toEqual([])
  } finally { fixture.transport.close() }
})
