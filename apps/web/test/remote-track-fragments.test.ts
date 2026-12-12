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

test("a browser applies only complete oversized events and keeps a sibling track after interruption", async () => {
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
      totalBytes: bytes.byteLength, offset, data: bytes.subarray(offset, offset + WireLimit.BULK_PIECE_BYTES),
    }))
    socket.sendOnTrack(requestID, encodeStrict(FrameSchema, create(FrameSchema, {
      revision: 5, ledger: LedgerClass.EVENT, deliveryOrdinal: ordinal,
      body: { case: "eventBatch", value: create(EventBatchSchema, {
        scope: { target: { case: "session", value: "ses_a" } }, subscriptionId: "live", sourceEpoch: fixtureSourceEpoch,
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
    expect(bytes.byteLength).toBeGreaterThan(WireLimit.SERVER_FRAME_BYTES)
    for (let offset = 0; offset < bytes.byteLength; offset += WireLimit.BULK_PIECE_BYTES) {
      expect(fixture.batches).toEqual([])
      send(requestID, offset, BigInt(offset / WireLimit.BULK_PIECE_BYTES + 1))
    }
    expect(fixture.batches).toEqual([{ sessionID: "ses_a", events: [event] }])
    send(requestID, 0, BigInt(Math.ceil(bytes.byteLength / WireLimit.BULK_PIECE_BYTES) + 1))
    socket.endEvents("ses_a")
    socket.events("ses_b", [{
      id: "sibling", created: 2, sourceEpoch: fixtureSourceEpoch, type: "session.status",
      data: { sessionID: "ses_b", status: { type: "busy" } },
    }])
    fixture.advance(1)
    expect(lost).toEqual(["ses_a"])
    expect(fixture.batches.map((batch) => batch.sessionID)).toEqual(["ses_a", "ses_b"])
    expect(socket.closes).toEqual([])
  } finally { fixture.transport.close() }
})
