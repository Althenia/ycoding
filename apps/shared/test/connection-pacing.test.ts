import { expect, test } from "bun:test"
import {
  BulkEndSchema,
  BulkPieceSchema,
  BulkStartSchema,
  ContentKind,
  ControlSchema,
  create,
  FailureCategory,
  encodeLossless,
  encodeStrict,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
  FrameSchema,
  LedgerClass,
  operations,
  PeerRole,
  PongSchema,
  ResultSchema,
  ScopeSchema,
  StreamEndSchema,
  session_attachment_read_RequestSchema,
  session_attachment_read_ResultSchema,
  session_interrupt_RequestSchema,
  session_interrupt_ResultSchema,
  session_todo_list_RequestSchema,
  session_todo_list_ResultSchema,
  TypedPayloadSchema,
} from "../src/protocol/v5"
import type { Frame } from "../src/protocol/v5"
import type { Decision } from "../src/protocol/v5/connection"
import { Connection, defaultBudgets } from "../src/protocol/v5/connection"
import { MoqCarrier } from "../src/protocol/v5/moq"

function makePair(
  now = 0,
  tracks = false,
  tinyCount: number = defaultBudgets.tinyCount,
  eventWindowBytes: number = defaultBudgets.eventWindowBytes,
  local = false,
) {
  const sender = local ? PeerRole.LOCAL_CLIENT : PeerRole.REMOTE_CLIENT
  const receiver = local ? PeerRole.SERVER : PeerRole.RELAY
  const client = new Connection({
    role: sender,
    peer: receiver,
    operations,
    eventTypes: [],
    now,
    tracks,
    budgets: { tinyCount, eventWindowBytes },
  })
  const relay = new Connection({
    role: receiver,
    peer: sender,
    operations,
    eventTypes: [],
    epoch: "conn-epoch",
    sourceEpoch: "source-epoch",
    now,
    tracks,
    budgets: { tinyCount },
  })
  client.start(now)
  exchange(client, relay, now)
  expect(client.state).toBe("established")
  expect(relay.state).toBe("established")
  return { client, relay }
}

function receive(peer: Connection, frame: Frame, now: number) {
  const bytes = encodeStrict(FrameSchema, frame)
  const token = peer.admitIncoming(bytes.byteLength)
  expect(token).toBeDefined()
  const decisions = peer.acceptIncoming(token!, frame, now)
  const closed = decisions.find((decision) => decision.type === "closed")
  expect(closed).toBeUndefined()
  return { decisions, bytes: bytes.byteLength }
}

function handoff(from: Connection, now: number): Frame | undefined {
  const prepared = from.prepareHandoff(now)
  expect(from.takeDecisions().find((decision) => decision.type === "closed")).toBeUndefined()
  if (!prepared) return undefined
  const bytes = encodeStrict(FrameSchema, prepared.frame)
  const decisions = from.handoff(prepared, bytes.byteLength, now)
  expect(decisions.find((decision) => decision.type === "closed")).toBeUndefined()
  return prepared.frame
}

function drain(from: Connection, to: Connection, now: number): { sent: Frame[]; decisions: Decision[] } {
  const sent: Frame[] = []
  const decisions: Decision[] = []
  for (;;) {
    const frame = handoff(from, now)
    if (!frame) return { sent, decisions }
    sent.push(frame)
    const received = receive(to, frame, now)
    if (
      frame.ledger === LedgerClass.NORMAL &&
      (frame.body.case === "result" || frame.body.case === "control") &&
      !received.decisions.some((decision) => decision.type === "resync" || decision.type === "assetMetadata")
    )
      to.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, now)
    decisions.push(...received.decisions)
  }
}

function exchange(a: Connection, b: Connection, now: number) {
  for (let round = 0; round < 6; round++) {
    const first = drain(a, b, now)
    const second = drain(b, a, now)
    if (!first.sent.length && !second.sent.length) return
  }
}

function nextWake(now: number, peers: readonly Connection[]) {
  const deadlines = peers.map((peer) => peer.nextDeadline()).filter((value): value is number => value !== undefined)
  return deadlines.length ? Math.max(now + 1, Math.min(...deadlines)) : now + 1
}

function pairWithQueuedStreamEnd(window = 4096, fillFirst = false) {
  const pair = makePair(0, true, defaultBudgets.tinyCount, window)
  const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_flow" } })
  const input = encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope }))
  const request = pair.client.request(operation.operationId, scope, input, 1024, 1)
  const id = request.requestID!
  const sent = handoff(pair.client, 1)!
  receive(pair.relay, sent, 1)
  pair.relay.consume(LedgerClass.NORMAL, sent.deliveryOrdinal, 1)
  const payload = encodeStrict(event_subscribe_ResultSchema, create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless("ordinary") }))
  pair.relay.enqueue({ case: "result", value: create(ResultSchema, {
    requestId: id, operationId: operation.operationId, settlement: operation.settlement,
    outcome: { case: "success", value: { typeName: operation.resultType, payload } },
  }) }, 1024, 1)
  receive(pair.client, handoff(pair.relay, 1)!, 1)
  pair.relay.acceptSubscription(id, "ordinary", scope, 1, "send", "source-epoch")
  pair.client.acceptSubscription(id, "ordinary", scope, 1)
  if (fillFirst) expect(pair.relay.reserveDynamicSend(window)).toBe(true)
  pair.relay.enqueue({ case: "streamEnd", value: create(StreamEndSchema, { subscriptionId: "ordinary" }) }, 512, 1)
  expect(pair.relay.state).toBe("established")
  return pair
}

test("a full dynamic window blocks rather than closes the relay when ordinary work queues", () => {
  const window = defaultBudgets.eventWindowBytes
  const pair = pairWithQueuedStreamEnd(window, true)
  expect(pair.relay.prepareHandoff(1)).toBeUndefined()
  pair.relay.releaseDynamicSend(window)
  expect(handoff(pair.relay, 1)?.body.case).toBe("streamEnd")
})

test("a cumulative dynamic grant frees only its admitted prefix across sibling tracks", () => {
  const pair = makePair(0, true, defaultBudgets.tinyCount, 4096)
  for (const ordinal of [1n, 2n, 3n]) expect(pair.client.admitDynamicEvent("delivery:4", ordinal, 1024)).toBe(true)
  expect(pair.client.admitDynamicEvent("delivery:6", 1n, 1024)).toBe(true)
  expect(pair.client.admitDynamicEvent("delivery:6", 3n, 1)).toBe(false)
  pair.client.consumeTrack("delivery:4", LedgerClass.EVENT, 2n, 1, 2048)
  expect(pair.client.admitDynamicEvent("delivery:6", 2n, 1)).toBe(false)
  const due = 1 + defaultBudgets.creditDelayMs
  const credit = handoff(pair.client, due)!
  expect(credit.body.case === "control" && credit.body.value.kind.case === "credit" && credit.body.value.kind.value.consumedThrough).toBe(2n)
  expect(pair.client.admitDynamicEvent("delivery:6", 2n, 2049)).toBe(false)
  expect(pair.client.admitDynamicEvent("delivery:6", 2n, 2048)).toBe(true)
  pair.client.consumeTrack("delivery:4", LedgerClass.EVENT, 2n, due, 2048)
  expect(handoff(pair.client, due * 2)).toBeUndefined()
  expect(pair.client.admitDynamicEvent("delivery:6", 3n, 1)).toBe(false)
})

test("a consumed dynamic EVENT leaves no room for an ordinary stream end until credit handoff", () => {
  const pair = pairWithQueuedStreamEnd()
  const frame = handoff(pair.relay, 1)!
  expect(frame.body.case).toBe("streamEnd")
  pair.client.consumeTrack("delivery:4", LedgerClass.EVENT, 1n, 1, 4096)
  expect(pair.client.state).toBe("established")
  const token = pair.client.admitIncoming(encodeStrict(FrameSchema, frame).byteLength)!
  expect(pair.client.acceptIncoming(token, frame, 1)).toContainEqual(expect.objectContaining({ type: "closed", category: FailureCategory.LIMIT }))
})

test("ordinary and dynamic EVENTs share the negotiated send and receive windows until handoff", () => {
  const pair = pairWithQueuedStreamEnd()
  expect(pair.relay.reserveDynamicSend(4096)).toBe(true)
  expect(pair.relay.prepareHandoff(1)).toBeUndefined()
  pair.relay.releaseDynamicSend(4096)
  const prepared = pair.relay.prepareHandoff(1)!
  expect(prepared.frame.body.case).toBe("streamEnd")
  expect(pair.relay.reserveDynamicSend(4096)).toBe(false)
  pair.relay.abortPrepared(prepared)
  const frame = handoff(pair.relay, 1)!
  const bytes = receive(pair.client, frame, 1).bytes
  const remaining = 4096 - bytes
  expect(pair.relay.reserveDynamicSend(remaining + 1)).toBe(false)
  expect(pair.relay.reserveDynamicSend(remaining)).toBe(true)
  expect(pair.client.admitDynamicEvent("delivery:4", 1n, remaining + 1)).toBe(false)
  expect(pair.client.admitDynamicEvent("delivery:4", 1n, remaining)).toBe(true)
  pair.client.consumeTrack("delivery:4", LedgerClass.EVENT, 1n, 1, remaining)
  expect(pair.client.admitDynamicEvent("delivery:6", 1n, 1)).toBe(false)
  const due = 1 + defaultBudgets.creditDelayMs
  const grant = pair.client.prepareHandoff(due)!
  pair.client.abortPrepared(grant)
  expect(pair.client.admitDynamicEvent("delivery:6", 1n, 1)).toBe(false)
  drain(pair.client, pair.relay, due)
  pair.relay.releaseDynamicSend(remaining)
  expect(pair.relay.reserveDynamicSend(4096)).toBe(true)
  expect(pair.client.admitDynamicEvent("delivery:6", 1n, 4096)).toBe(true)
  pair.client.resetTrack("delivery:6", due)
  expect(pair.client.admitDynamicEvent("delivery:4", 2n, 4096)).toBe(true)
})

test("receive capacity remains charged until the credit is handed off", () => {
  const pair = makePair(0, true)
  const operation = operations.find((item) => item.diagnosticName === "session.todo.list")!
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_flow" } })
  const payload = encodeStrict(session_todo_list_RequestSchema, create(session_todo_list_RequestSchema, {
    params: { sessionID: encodeLossless("ses_flow") },
  }))
  pair.client.request(operation.operationId, scope, payload, 1024, 1)
  const frame = handoff(pair.client, 1)!
  const received = receive(pair.relay, frame, 1)
  pair.relay.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, 1)
  expect(pair.relay.ledger(LedgerClass.NORMAL).receivedBytes).toBe(0)
  expect(pair.relay.ledger(LedgerClass.NORMAL).outstandingBytes).toBe(received.bytes)
  const now = 1 + defaultBudgets.creditDelayMs
  const prepared = pair.relay.prepareHandoff(now)!
  pair.relay.abortPrepared(prepared)
  expect(pair.relay.ledger(LedgerClass.NORMAL).outstandingBytes).toBe(received.bytes)
  expect(handoff(pair.relay, now)?.body.case).toBe("control")
  expect(pair.relay.ledger(LedgerClass.NORMAL).outstandingBytes).toBe(0)
})

function carrierPair() {
  const client = MoqCarrier.create({ side: "initiator", maxIncomingFrameBytes: 64 })
  const server = MoqCarrier.create({ side: "responder", maxIncomingFrameBytes: 64 })
  const exchangeRecords = (a: MoqCarrier, b: MoqCarrier, records: readonly Uint8Array[]) => {
    for (const record of records) {
      const incoming = b.receive(record)
      expect(incoming.failure).toBeUndefined()
      exchangeRecords(b, a, incoming.send)
    }
  }
  const start = server.start()
  exchangeRecords(client, server, client.start())
  exchangeRecords(server, client, start)
  return { client, server, exchangeRecords }
}

test("reset revokes a prepared dynamic receipt and releases only its reservation", () => {
  const pair = makePair(0, true)
  const connection = pair.client
  const before = connection.retainedBytes
  connection.consumeTrack("delivery:4", LedgerClass.EVENT, 1n, 1, 65536)
  connection.consumeTrack("delivery:6", LedgerClass.EVENT, 1n, 1, 65536)
  const prepared = connection.prepareHandoff(1)!
  expect(prepared.frame.body.case).toBe("control")
  connection.resetTrack("delivery:4", 1)
  expect(connection.retainedBytes).toBe(before + prepared.reservedBytes)
  const next = handoff(connection, 1)
  expect(next?.body.case === "control" && next.body.value.kind.case === "credit" && next.body.value.kind.value.trackId).toBe("delivery:6")
})

test("cancelling blocked subscriptions does not consume the next request grant", () => {
  const pair = carrierPair()
  const grant = Array.from({ length: 30 }, (_, index) => pair.client.subscribe("session/ses_" + index + "/live"))
    .flatMap((entry) => entry.send.flatMap((record) => pair.server.receive(record).send))
  for (let index = 0; index < 70; index++) {
    const blocked = pair.client.subscribe("index")
    for (const record of blocked.send) grant.push(...pair.server.receive(record).send)
    expect(pair.client.unsubscribe(blocked.requestID)).toHaveLength(0)
  }
  const next = pair.client.subscribe("session/ses_new/live", true)
  expect(next.requestID).toBe(204)
  const requests = grant.flatMap((record) => pair.client.receive(record).send)
    .flatMap((record) => pair.server.receive(record).events)
  expect(requests).toContainEqual(expect.objectContaining({ type: "subscribe", requestID: 64, receiptID: "delivery:64" }))
  const reply = pair.server.acceptSubscribe(64).flatMap((record) => pair.client.receive(record).events)
  expect(reply).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: next.requestID }))
})

test.each([0, 1])("a second stream for the base alias on subgroup %i is a connection fault", (subgroup) => {
  const pair = carrierPair()
  const duplicate = Uint8Array.of(0x0a, 7, 5, 0x14, 2, 0, subgroup, 0)
  expect(pair.client.receive(duplicate).failure).toBe("protocol")
  expect(pair.client.ended).toBe(true)
})

test("a dynamic oversize stays on its subgroup and control survives", () => {
  const { client, server, exchangeRecords } = carrierPair()
  const sub = client.subscribe("session/ses_flow/live")
  exchangeRecords(client, server, sub.send)
  exchangeRecords(server, client, server.acceptSubscribe(sub.requestID))
  const bad = server.sendOnTrack(sub.requestID, new Uint8Array(65), { subgroup: 1 })
  const failed = bad.map((record) => client.receive(record))
  expect(client.ended).toBe(false)
  expect(failed.flatMap((entry) => entry.events)).toContainEqual(expect.objectContaining({ type: "subgroupReset", subgroup: 1 }))
  const good = server.sendOnTrack(sub.requestID, new Uint8Array([7]))
  expect(good.flatMap((record) => client.receive(record).trackFrames)).toHaveLength(1)
  expect(server.send(new Uint8Array([8])).flatMap((record) => client.receive(record).frames)).toHaveLength(1)
})

test("a queued survivor takes the first grant after non-tail cancellations without changing its handle", () => {
  const pair = carrierPair()
  const grants = Array.from({ length: 30 }, (_, index) => pair.client.subscribe("session/ses_" + index + "/live"))
    .flatMap((entry) => entry.send.flatMap((record) => pair.server.receive(record).send))
  const cancelled = Array.from({ length: 70 }, () => pair.client.subscribe("index"))
  for (const queued of cancelled) for (const record of queued.send) grants.push(...pair.server.receive(record).send)
  const survivor = pair.client.subscribe("session/ses_survivor/live", true)
  for (const queued of cancelled) expect(pair.client.unsubscribe(queued.requestID)).toHaveLength(0)
  const accepted = grants.flatMap((record) => pair.client.receive(record).send)
    .flatMap((record) => pair.server.receive(record).events)
  expect(accepted).toEqual([expect.objectContaining({ type: "subscribe", requestID: 64, receiptID: "delivery:64" })])
  const replies = pair.server.acceptSubscribe(64).flatMap((record) => pair.client.receive(record).events)
  expect(replies).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: survivor.requestID }))
  for (let id = 4; id < 64; id += 2) pair.exchangeRecords(pair.server, pair.client, pair.server.acceptSubscribe(id))
  const restored = MoqCarrier.restore(pair.client.snapshot(), { maxIncomingFrameBytes: 64 })
  const frame = pair.server.sendOnTrack(64, Uint8Array.of(7)).flatMap((record) => restored.receive(record).trackFrames)
  expect(frame).toContainEqual(expect.objectContaining({ requestID: survivor.requestID, wireRequestID: 64 }))
  const ended = restored.unsubscribe(survivor.requestID).flatMap((record) => pair.server.receive(record).events)
  expect(ended).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: 64 }))
})

test("an oversized object arriving ahead of its alias fails only that subscription", () => {
  const pair = carrierPair()
  const sub = pair.client.subscribe("session/ses_pending/live")
  pair.exchangeRecords(pair.client, pair.server, sub.send)
  const accepted = pair.server.acceptSubscribe(sub.requestID)
  const bad = pair.server.sendOnTrack(sub.requestID, new Uint8Array(65))
  for (const record of bad) expect(pair.client.receive(record).failure).toBeUndefined()
  const events = accepted.flatMap((record) => pair.client.receive(record).events)
  expect(events).toContainEqual(expect.objectContaining({ type: "trackFailed", requestID: sub.requestID }))
  expect(pair.server.send(Uint8Array.of(5)).flatMap((record) => pair.client.receive(record).frames)).toHaveLength(1)
})

test("small repeated connection grants rotate equally ready dynamic streams", () => {
  const pair = carrierPair()
  const subscriptions = Array.from({ length: 4 }, (_, index) => {
    const sub = pair.client.subscribe("session/ses_" + index + "/live")
    pair.exchangeRecords(pair.client, pair.server, sub.send)
    pair.exchangeRecords(pair.server, pair.client, pair.server.acceptSubscribe(sub.requestID, 1))
    return sub.requestID
  })
  for (const id of subscriptions) pair.server.sendOnTrack(id, new Uint8Array(2 * 1024 * 1024))
  const last = subscriptions.at(-1)!
  const before = pair.server.trackQueuedBytes(last)
  for (let index = 1; index <= 3; index++) {
    const record = Uint8Array.of(0x10, 0x80, 0x40, 0, index * 32)
    expect(pair.server.receive(record).failure).toBeUndefined()
  }
  expect(pair.server.trackQueuedBytes(last)).toBeLessThan(before)
})

test("QMux gives control the next grant and shares seven further grants across replay, delta and bulk", () => {
  const pair = carrierPair()
  const streams = [1, 1, 1, 2, 3].map((priority, index) => {
    const sub = pair.client.subscribe(priority === 3 ? "bulk/fixture" : `session/ses_${index}/live`)
    pair.exchangeRecords(pair.client, pair.server, sub.send)
    pair.exchangeRecords(pair.server, pair.client, pair.server.acceptSubscribe(sub.requestID, priority))
    return sub.requestID
  })
  for (const id of streams.slice(0, 2)) pair.server.sendOnTrack(id, new Uint8Array(2 * 1024 * 1024 - 64))
  const active = streams.slice(2)
  for (const id of active) pair.server.sendOnTrack(id, new Uint8Array(4096))
  expect(pair.server.send(new Uint8Array(512))).toHaveLength(0)
  const sizes = () => active.map((id) => pair.server.trackQueuedBytes(id))
  const before = sizes()
  const grant = (count: number) => {
    const received = pair.server.receive(Uint8Array.of(0x10, 0x80, 0x40, count >> 8, count & 255))
    expect(received.failure).toBeUndefined()
    expect(received.send.length).toBeGreaterThan(0)
  }
  grant(512)
  expect(sizes()).toEqual(before)
  grant(1024)
  const turns = [0, 0, 0]
  for (let i = 1; i <= 7; i++) {
    const start = sizes()
    grant(1024 + i * 64)
    const spent = sizes().map((bytes, index) => start[index]! - bytes)
    expect(spent.reduce((total, bytes) => total + bytes, 0)).toBe(64)
    const selected = spent.indexOf(64)
    expect(selected).toBeGreaterThanOrEqual(0)
    turns[selected] = turns[selected]! + 1
  }
  expect(turns).toEqual([4, 2, 1])
})

test("a cancelled stream that wrote no header is not advertised in clean completion", () => {
  const pair = carrierPair()
  const first = pair.client.subscribe("session/ses_one/live")
  const second = pair.client.subscribe("session/ses_two/live")
  const survivor = pair.client.subscribe("session/ses_survivor/live")
  for (const sub of [first, second, survivor]) {
    pair.exchangeRecords(pair.client, pair.server, sub.send)
    pair.exchangeRecords(pair.server, pair.client, pair.server.acceptSubscribe(sub.requestID, 1))
  }
  for (const id of [first.requestID, second.requestID]) pair.server.sendOnTrack(id, new Uint8Array(2 * 1024 * 1024))
  expect(pair.server.sendOnTrack(survivor.requestID, Uint8Array.of(1), { subgroup: 1 })).toHaveLength(0)
  expect(pair.server.resetSubgroup(survivor.requestID, 1)).toHaveLength(0)
  pair.server.publishDone(survivor.requestID, 2, "complete")
  const grant = pair.server.receive(Uint8Array.of(0x10, 0x80, 0x40, 1, 0))
  const events = grant.send.flatMap((record) => pair.client.receive(record).events)
  expect(events).toContainEqual(expect.objectContaining({ type: "publishDone", requestID: survivor.requestID, streamCount: 0 }))
})

test("idle relay accepts traffic after its trailing Pong is unacknowledged for thirty seconds", () => {
  const { relay } = makePair()
  expect(relay.ledger(LedgerClass.TINY).handedCount).toBe(1)
  const now = defaultBudgets.deliveryTimeoutMs + 1
  expect(relay.advance(now)).toEqual([])
  receive(
    relay,
    create(FrameSchema, {
      revision: 5,
      connectionEpoch: "conn-epoch",
      ledger: LedgerClass.TINY,
      deliveryOrdinal: 2n,
      body: {
        case: "control",
        value: create(ControlSchema, { kind: { case: "pong", value: create(PongSchema, { id: 99n }) } }),
      },
    }),
    now,
  )
  expect(relay.state).toBe("established")
  expect(relay.prepareHandoff(now)).toBeUndefined()
})

test("a handed heartbeat waits for its matching Pong, not its cumulative receipt", () => {
  const { client, relay } = makePair()
  const probe = drain(client, relay, defaultBudgets.pingIntervalMs).sent[0]!
  const deadline = defaultBudgets.pingIntervalMs + defaultBudgets.deliveryTimeoutMs
  const reply = create(FrameSchema, {
    revision: 5,
    connectionEpoch: "conn-epoch",
    ledger: LedgerClass.TINY,
    deliveryOrdinal: 2n,
    tinyConsumedThrough: probe.deliveryOrdinal,
    body: {
      case: "control",
      value: create(ControlSchema, { kind: { case: "pong", value: create(PongSchema, { id: 99n }) } }),
    },
  })
  receive(client, reply, deadline - 1)
  expect(client.ledger(LedgerClass.TINY).handedCount).toBe(0)
  expect(client.nextDeadline()).toBe(deadline)
  expect(client.advance(deadline)).toContainEqual(
    expect.objectContaining({ type: "closed", category: FailureCategory.LIMIT }),
  )
})

test("a matching Pong already available at the probe deadline keeps the peer connected", () => {
  const { client, relay } = makePair()
  const now = defaultBudgets.pingIntervalMs
  drain(client, relay, now)
  const prepared = relay.prepareHandoff(now)!
  expect(prepared.frame.body).toMatchObject({ case: "control", value: { kind: { case: "pong" } } })
  relay.handoff(prepared, encodeStrict(FrameSchema, prepared.frame).byteLength, now)
  const deadline = now + defaultBudgets.deliveryTimeoutMs
  receive(client, prepared.frame, deadline)
  expect(client.state).toBe("established")
  expect(client.prepareHandoff(deadline)?.frame.body).toMatchObject({
    case: "control",
    value: { kind: { case: "ping" } },
  })
})

test("simultaneous Tiny credit bursts reserve room for both probe replies", () => {
  const { client, relay } = makePair(0, false, 4)
  const operation = operations.find((item) => item.diagnosticName === "session.todo.list")!
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_flow" } })
  const payload = encodeStrict(
    session_todo_list_RequestSchema,
    create(session_todo_list_RequestSchema, {
      params: { sessionID: encodeLossless("ses_flow") },
    }),
  )
  const result = encodeStrict(
    session_todo_list_ResultSchema,
    create(session_todo_list_ResultSchema, { data: { items: [] } }),
  )
  const credits = { client: [] as Frame[], relay: [] as Frame[] }
  for (const now of [1, 27]) {
    const { requestID } = client.request(operation.operationId, scope, payload, 1024, now)
    const request = drain(client, relay, now).sent[0]!
    expect(request.body.case).toBe("request")
    relay.consume(LedgerClass.NORMAL, request.deliveryOrdinal, now)
    relay.enqueue(
      {
        case: "result",
        value: create(ResultSchema, {
          requestId: requestID!,
          operationId: operation.operationId,
          settlement: operation.settlement,
          outcome: {
            case: "success",
            value: create(TypedPayloadSchema, { typeName: operation.resultType, payload: result }),
          },
        }),
      },
      1024,
      now,
    )
    expect(drain(relay, client, now).decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID }))
    const due = now + defaultBudgets.creditDelayMs
    credits.client.push(handoff(client, due)!)
    credits.relay.push(handoff(relay, due)!)
  }
  const now = 27 + defaultBudgets.creditDelayMs
  expect(client.nextDeadline()).toBe(now)
  expect(relay.nextDeadline()).toBe(now)
  for (const [from, pending] of [
    [client, credits.client],
    [relay, credits.relay],
  ] as const) {
    const probe = handoff(from, now)!
    expect(probe.body).toMatchObject({ case: "control", value: { kind: { case: "ping" } } })
    pending.push(probe)
  }
  for (const frame of credits.client) receive(relay, frame, now + 1)
  for (const frame of credits.relay) receive(client, frame, now + 1)
  const clientPong = handoff(client, now + 1)!
  const relayPong = handoff(relay, now + 1)!
  for (const [peer, pong] of [
    [client, relayPong],
    [relay, clientPong],
  ] as const) {
    expect(pong.body).toMatchObject({ case: "control", value: { kind: { case: "pong" } } })
    receive(peer, pong, now + 2)
    expect(peer.ledger(LedgerClass.TINY).handedCount).toBe(1)
    expect(handoff(peer, now + 2)).toBeUndefined()
  }
})

test("an older peer's reordered track receipt is harmless, but an unsent receipt is refused", () => {
  const { client } = makePair(0, true)
  const delayed = create(FrameSchema, {
    revision: 5,
    connectionEpoch: "conn-epoch",
    ledger: LedgerClass.BULK,
    deliveryOrdinal: 1n,
    tinyConsumedThrough: 0n,
    body: {
      case: "bulkPiece",
      value: create(BulkPieceSchema, { transferId: "finished", index: 0, offset: 0n, data: new Uint8Array([1]) }),
    },
  })
  expect(receive(client, delayed, 1).decisions).toContainEqual({ type: "dropped", reason: "late" })
  expect(client.ledger(LedgerClass.TINY).handedCount).toBe(0)
  delayed.deliveryOrdinal = 2n
  delayed.tinyConsumedThrough = 2n
  const bytes = encodeStrict(FrameSchema, delayed)
  const token = client.admitIncoming(bytes.byteLength)!
  expect(client.acceptIncoming(token, delayed, 2)).toContainEqual(
    expect.objectContaining({ type: "closed", category: FailureCategory.MALFORMED }),
  )
})

function requestBurst(local: boolean) {
  const { client, relay } = makePair(0, local, undefined, undefined, local)
  const operation = operations.find((item) => item.diagnosticName === "session.todo.list")!
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_pace" } })
  const payload = encodeStrict(
    session_todo_list_RequestSchema,
    create(session_todo_list_RequestSchema, { params: { sessionID: encodeLossless("ses_pace") } }),
  )
  const answerPayload = encodeStrict(
    session_todo_list_ResultSchema,
    create(session_todo_list_ResultSchema, { data: { items: [] } }),
  )
  const cap = defaultBudgets.clientRate
  const window = defaultBudgets.rateWindowMs
  let now = 10
  const handed: number[] = []

  for (let index = 0; index < 2 * cap + 10; index++) {
    const admitted = client.request(operation.operationId, scope, payload, payload.byteLength + 512, now)
    expect(admitted.requestID).toBeDefined()
    const requestID = admitted.requestID!
    let requestFrame: Frame | undefined
    while (!requestFrame) {
      const step = drain(client, relay, now)
      requestFrame = step.sent.find((frame) => frame.body.case === "request")
      if (!requestFrame) {
        const wake = client.nextDeadline()
        expect(wake).toBeDefined()
        expect(wake!).toBeGreaterThan(now)
        now = wake!
      }
    }
    handed.push(now)
    relay.consume(LedgerClass.NORMAL, requestFrame.deliveryOrdinal, now)
    const queued = relay.enqueue(
      {
        case: "result",
        value: create(ResultSchema, {
          requestId: requestID,
          operationId: operation.operationId,
          settlement: operation.settlement,
          outcome: {
            case: "success",
            value: create(TypedPayloadSchema, { typeName: operation.resultType, payload: answerPayload }),
          },
        }),
      },
      answerPayload.byteLength + 512,
      now,
    )
    expect(queued.find((decision) => decision.type === "closed")).toBeUndefined()
    const reply = drain(relay, client, now)
    expect(reply.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID, status: "success" }))
    exchange(client, relay, now)
    now += 10
  }

  expect(handed).toHaveLength(2 * cap + 10)
  const sendWindow = window + Math.floor(window / 4)
  for (let i = 0; i <= handed.length - cap - 1; i++)
    expect(handed[i + cap]! - handed[i]!).toBeGreaterThanOrEqual(sendWindow)
  return handed
}

test("request bursts pace within the rate window instead of closing the connection", () => {
  const handed = requestBurst(false)
  expect(handed[defaultBudgets.clientRate - 1]! - handed[0]!).toBe(10 * (defaultBudgets.clientRate - 1))
})

test("local traffic keeps a startup burst and spreads subsequent requests across rolling windows", () => {
  const handed = requestBurst(true)
  const burst = defaultBudgets.pendingRequests
  expect(handed[burst - 1]! - handed[0]!).toBe(10 * (burst - 1))
  expect(Math.max(...handed.slice(1).map((time, i) => time - handed[i]!))).toBeLessThan(500)
  expect(handed[2 * defaultBudgets.clientRate]! - handed[0]!).toBeLessThanOrEqual(2.5 * defaultBudgets.rateWindowMs + 500)
})

test("healthy bulk delivery paces credits within the peer tiny rate", () => {
  const { client, relay } = makePair(0)
  const operation = operations.find((item) => item.diagnosticName === "session.attachment.read")!
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_bulk" } })
  const payload = encodeStrict(
    session_attachment_read_RequestSchema,
    create(session_attachment_read_RequestSchema, {
      params: { sessionID: encodeLossless("ses_bulk"), digest: encodeLossless("a".repeat(64)) },
    }),
  )
  const length = 16 * 1024 * 1024
  const chunkCount = Math.ceil(length / 65536)
  let now = 5
  const admitted = client.request(operation.operationId, scope, payload, payload.byteLength + 512, now)
  const requestID = admitted.requestID!
  const sent = drain(client, relay, now)
  const reqFrame = sent.sent.find((frame) => frame.body.case === "request")!
  relay.consume(LedgerClass.NORMAL, reqFrame.deliveryOrdinal, now)

  const metadataPayload = encodeStrict(
    session_attachment_read_ResultSchema,
    create(session_attachment_read_ResultSchema, {
      data: { mime: encodeLossless("application/octet-stream"), bytes: BigInt(length) },
    }),
  )
  const metadata = {
    case: "result" as const,
    value: create(ResultSchema, {
      requestId: requestID,
      operationId: operation.operationId,
      settlement: operation.settlement,
      outcome: {
        case: "assetMetadata" as const,
        value: {
          mime: encodeLossless("application/octet-stream"),
          byteCount: BigInt(length),
          metadata: create(TypedPayloadSchema, { typeName: operation.resultType, payload: metadataPayload }),
        },
      },
    }),
  }
  expect(relay.enqueue(metadata, 1024, now).find((d) => d.type === "closed")).toBeUndefined()
  const start = {
    case: "bulkStart" as const,
    value: create(BulkStartSchema, {
      requestId: requestID,
      transferId: "asset-1",
      operationId: operation.operationId,
      typeName: operation.resultType,
      contentKind: ContentKind.ASSET,
      byteCount: BigInt(length),
      chunkCount,
    }),
  }
  expect(relay.enqueue(start, 1024, now).find((d) => d.type === "closed")).toBeUndefined()

  const pieceData = new Uint8Array(65536)
  pieceData.fill(0xab)
  let pieceIndex = 0
  let ended = false
  let completed = false
  let wakes = 0

  while (!completed) {
    wakes++
    expect(wakes).toBeLessThan(20_000)
    while (
      pieceIndex < chunkCount &&
      relay.retainedBytes + pieceData.byteLength + 256 <= defaultBudgets.bulkWindowBytes
    ) {
      const piece = {
        case: "bulkPiece" as const,
        value: create(BulkPieceSchema, {
          transferId: "asset-1",
          index: pieceIndex,
          offset: BigInt(pieceIndex * 65536),
          data: pieceData,
        }),
      }
      const queued = relay.enqueue(piece, pieceData.byteLength + 256, now)
      if (queued.some((decision) => decision.type === "closed")) throw new Error("unexpected close while queueing bulk")
      pieceIndex++
    }
    if (pieceIndex === chunkCount && !ended) {
      const queued = relay.enqueue(
        {
          case: "bulkEnd",
          value: create(BulkEndSchema, {
            transferId: "asset-1",
            byteCount: BigInt(length),
            outcome: { case: "success", value: {} },
          }),
        },
        512,
        now,
      )
      expect(queued.find((d) => d.type === "closed")).toBeUndefined()
      ended = true
    }
    const fromRelay = drain(relay, client, now)
    if (fromRelay.decisions.some((decision) => decision.type === "bulkComplete")) completed = true
    const fromClient = drain(client, relay, now)
    if (!fromRelay.sent.length && !fromClient.sent.length && !completed) now = nextWake(now, [client, relay])
  }

  expect(client.state).toBe("established")
  expect(relay.state).toBe("established")
  expect(now).toBeLessThan(60_000)
})

test("max bulk transfer coalesces credits without hitting tiny rate stall", () => {
  const operation = operations.find((item) => item.diagnosticName === "session.attachment.read")!
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_bulk_max" } })
  const payload = encodeStrict(
    session_attachment_read_RequestSchema,
    create(session_attachment_read_RequestSchema, {
      params: { sessionID: encodeLossless("ses_bulk_max"), digest: encodeLossless("b".repeat(64)) },
    }),
  )
  const chunkCount = defaultBudgets.pieces
  const length = chunkCount * defaultBudgets.pieceBytes
  const pieceData = new Uint8Array(defaultBudgets.pieceBytes)
  pieceData.fill(0xcd)

  for (const tracks of [true, false]) {
    const { client, relay } = makePair(0, tracks)
    const now = 5
    const admitted = client.request(operation.operationId, scope, payload, payload.byteLength + 512, now)
    const requestID = admitted.requestID!
    const sent = drain(client, relay, now)
    const reqFrame = sent.sent.find((frame) => frame.body.case === "request")!
    relay.consume(LedgerClass.NORMAL, reqFrame.deliveryOrdinal, now)

    const metadataPayload = encodeStrict(
      session_attachment_read_ResultSchema,
      create(session_attachment_read_ResultSchema, {
        data: { mime: encodeLossless("application/octet-stream"), bytes: BigInt(length) },
      }),
    )
    expect(
      relay
        .enqueue(
          {
            case: "result",
            value: create(ResultSchema, {
              requestId: requestID,
              operationId: operation.operationId,
              settlement: operation.settlement,
              outcome: {
                case: "assetMetadata",
                value: {
                  mime: encodeLossless("application/octet-stream"),
                  byteCount: BigInt(length),
                  metadata: create(TypedPayloadSchema, { typeName: operation.resultType, payload: metadataPayload }),
                },
              },
            }),
          },
          1024,
          now,
        )
        .find((d) => d.type === "closed"),
    ).toBeUndefined()
    expect(
      relay
        .enqueue(
          {
            case: "bulkStart",
            value: create(BulkStartSchema, {
              requestId: requestID,
              transferId: "asset-max",
              operationId: operation.operationId,
              typeName: operation.resultType,
              contentKind: ContentKind.ASSET,
              byteCount: BigInt(length),
              chunkCount,
            }),
          },
          1024,
          now,
        )
        .find((d) => d.type === "closed"),
    ).toBeUndefined()

    const state = { pieceIndex: 0, ended: false, completed: false, bulkCredits: 0 }
    while (!state.completed) {
      while (
        state.pieceIndex < chunkCount &&
        relay.retainedBytes + pieceData.byteLength + 256 <= defaultBudgets.bulkWindowBytes
      ) {
        const queued = relay.enqueue(
          {
            case: "bulkPiece",
            value: create(BulkPieceSchema, {
              transferId: "asset-max",
              index: state.pieceIndex,
              offset: BigInt(state.pieceIndex * defaultBudgets.pieceBytes),
              data: pieceData,
            }),
          },
          pieceData.byteLength + 256,
          now,
        )
        if (queued.some((decision) => decision.type === "closed")) throw new Error("unexpected close")
        state.pieceIndex++
      }
      if (state.pieceIndex === chunkCount && !state.ended) {
        const queued = relay.enqueue(
          {
            case: "bulkEnd",
            value: create(BulkEndSchema, {
              transferId: "asset-max",
              byteCount: BigInt(length),
              outcome: { case: "success", value: {} },
            }),
          },
          512,
          now,
        )
        expect(queued.find((d) => d.type === "closed")).toBeUndefined()
        state.ended = true
      }

      const progress = { moved: false }
      const fromRelay = handoff(relay, now)
      if (fromRelay) {
        progress.moved = true
        const delivered = receive(client, fromRelay, now)
        if (delivered.decisions.some((decision) => decision.type === "bulkComplete")) state.completed = true
      }
      const fromClient = drain(client, relay, now)
      if (fromClient.sent.length) progress.moved = true
      for (const frame of fromClient.sent) {
        if (
          frame.body.case === "control" &&
          frame.body.value.kind.case === "credit" &&
          frame.body.value.kind.value.ledger === LedgerClass.BULK
        ) {
          state.bulkCredits++
        }
      }
      if (!progress.moved) {
        throw new Error(
          `tracks=${tracks} stalled at piece=${state.pieceIndex}/${chunkCount} credits=${state.bulkCredits} clientDeadline=${client.nextDeadline()} relayDeadline=${relay.nextDeadline()} retained=${relay.retainedBytes}`,
        )
      }
    }

    expect(client.state).toBe("established")
    expect(relay.state).toBe("established")
    expect(state.bulkCredits).toBeLessThan(Math.floor((defaultBudgets.tinyRate * 3) / 4))
  }
})

const transportRead = operations.find((item) => item.diagnosticName === "session.todo.list")!
const transportWrite = operations.find((item) => item.diagnosticName === "session.interrupt")!
const transportScope = create(ScopeSchema, { target: { case: "session", value: "ses_flow" } })
const transportQuery = encodeStrict(
  session_todo_list_RequestSchema,
  create(session_todo_list_RequestSchema, { params: { sessionID: encodeLossless("ses_flow") } }),
)
const transportInterrupt = encodeStrict(
  session_interrupt_RequestSchema,
  create(session_interrupt_RequestSchema, { params: { sessionID: encodeLossless("ses_flow") } }),
)

for (const tracks of [false, true]) {
  test(`transport audit: retain each wire slot until Cancel handoff under Tiny pressure (tracks=${tracks})`, () => {
    const pair = makePair(0, tracks, 4)
    const ids = Array.from({ length: 5 }, () =>
      pair.client.request(transportRead.operationId, transportScope, transportQuery, 512, 1).requestID!,
    )
    const requests = drain(pair.client, pair.relay, 1).sent
    expect(requests).toHaveLength(ids.length)
    for (const request of requests) pair.relay.consume(LedgerClass.NORMAL, request.deliveryOrdinal, 1)
    for (const id of ids)
      expect(pair.client.cancel(id, 2)).toContainEqual({ type: "settled", requestID: id, status: "unknown" })
    const token = pair.client.prepareHandoff(2)!
    expect(token.frame.body).toMatchObject({ case: "control", value: { kind: { case: "cancel" } } })
    pair.client.abortPrepared(token)
    expect(pair.client.requestSlots).toBe(defaultBudgets.pendingRequests - ids.length)
    const cancellations = [3, 4, 5, 6].flatMap((now) => {
      const sent = drain(pair.client, pair.relay, now)
      drain(pair.relay, pair.client, now)
      return sent.decisions.flatMap((item) => (item.type === "cancelled" ? [item.requestID] : []))
    })
    expect(cancellations).toEqual(ids)
    expect(pair.client.requestSlots).toBe(defaultBudgets.pendingRequests)
    expect(pair.relay.state).toBe("established")
  })

  test(`transport audit: decisions take four turns before an ordinary request and retain order (tracks=${tracks})`, () => {
    const pair = makePair(0, tracks)
    const writes = Array.from({ length: 6 }, () =>
      pair.client.request(transportWrite.operationId, transportScope, transportInterrupt, 512, 1).requestID!,
    )
    const reads = Array.from({ length: 12 }, () =>
      pair.client.request(transportRead.operationId, transportScope, transportQuery, 512, 1).requestID!,
    )
    const dispatched = drain(pair.client, pair.relay, 2).decisions.flatMap((item) =>
      item.type === "dispatch" ? [item.requestID] : [],
    )
    expect(dispatched).toEqual([...writes.slice(0, 4), reads[0], ...writes.slice(4), ...reads.slice(1)])
  })

  test(`decision results overtake ordinary results without losing settlements (tracks=${tracks})`, () => {
    const pair = makePair(0, tracks)
    const read = pair.client.request(transportRead.operationId, transportScope, transportQuery, 512, 1).requestID!
    const write = pair.client.request(transportWrite.operationId, transportScope, transportInterrupt, 512, 1).requestID!
    for (const request of drain(pair.client, pair.relay, 1).sent)
      pair.relay.consume(LedgerClass.NORMAL, request.deliveryOrdinal, 1)
    for (const [requestId, operation, payload] of [
      [read, transportRead, encodeStrict(session_todo_list_ResultSchema, create(session_todo_list_ResultSchema, { data: { items: [] } }))],
      [write, transportWrite, encodeStrict(session_interrupt_ResultSchema, create(session_interrupt_ResultSchema, { data: {} }))],
    ] as const) {
      expect(pair.relay.enqueue({ case: "result", value: create(ResultSchema, {
        requestId, operationId: operation.operationId, settlement: operation.settlement,
        outcome: { case: "success", value: create(TypedPayloadSchema, { typeName: operation.resultType, payload }) },
      }) }, 512, 2)).toEqual([])
    }
    const settled = drain(pair.relay, pair.client, 2).decisions.flatMap((item) => item.type === "settled" ? [item.requestID] : [])
    expect(settled).toEqual([write, read])
  })
}

test("recovery: sustained reliable traffic leaves a turn for a bulk declaration", () => {
  const pair = makePair(0, true)
  const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
  const streams = Array.from({ length: 16 }, (_, index) => {
    const scope = create(ScopeSchema, { target: { case: "session", value: `ses_${index}` } })
    const id = `stream-${index}`
    const input = encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope }))
    const request = pair.client.request(operation.operationId, scope, input, 1024, 1).requestID!
    const sent = handoff(pair.client, 1)!
    receive(pair.relay, sent, 1)
    pair.relay.consume(LedgerClass.NORMAL, sent.deliveryOrdinal, 1)
    const payload = encodeStrict(event_subscribe_ResultSchema, create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless(id) }))
    pair.relay.enqueue({ case: "result", value: create(ResultSchema, {
      requestId: request, operationId: operation.operationId, settlement: operation.settlement,
      outcome: { case: "success", value: { typeName: operation.resultType, payload } },
    }) }, 1024, 1)
    receive(pair.client, handoff(pair.relay, 1)!, 1)
    pair.relay.acceptSubscription(request, id, scope, 1, "send", "source-epoch")
    pair.client.acceptSubscription(request, id, scope, 1)
    return id
  })
  const requestId = pair.client.request(transportRead.operationId, transportScope, transportQuery, 512, 1).requestID!
  const request = handoff(pair.client, 1)!
  receive(pair.relay, request, 1)
  pair.relay.consume(LedgerClass.NORMAL, request.deliveryOrdinal, 1)
  for (const subscriptionId of streams)
    expect(pair.relay.enqueue({ case: "streamEnd", value: create(StreamEndSchema, { subscriptionId }) }, 512, 1)).toEqual([])
  const start = create(BulkStartSchema, {
    requestId, transferId: "recovery", operationId: transportRead.operationId, typeName: transportRead.resultType,
    contentKind: ContentKind.TYPED_MESSAGE, byteCount: 64n, chunkCount: 1,
  })
  expect(pair.relay.enqueue({ case: "bulkStart", value: start }, 512, 1)).toEqual([])
  const turns = Array.from({ length: 14 }, () => handoff(pair.relay, 1)!.body.case)
  expect(turns[0]).toBe("streamEnd")
  expect(turns).toContain("bulkStart")
})

test("transport audit: resetting a partial bulk track settles its request and releases both owners", () => {
  const pair = makePair(0, true)
  const id = pair.client.request(transportRead.operationId, transportScope, transportQuery, 512, 1).requestID!
  const request = drain(pair.client, pair.relay, 1).sent[0]!
  pair.relay.consume(LedgerClass.NORMAL, request.deliveryOrdinal, 1)
  const start = create(BulkStartSchema, {
    requestId: id,
    transferId: "partial",
    operationId: transportRead.operationId,
    typeName: transportRead.resultType,
    contentKind: ContentKind.TYPED_MESSAGE,
    byteCount: 64n,
    chunkCount: 1,
  })
  expect(pair.relay.enqueue({ case: "bulkStart", value: start }, 512, 1)).toEqual([])
  drain(pair.relay, pair.client, 1)
  expect(pair.client.bulkRetainedBytes).toBe(64)
  expect(pair.client.resetTrack("bulk/partial", 2)).toContainEqual({ type: "settled", requestID: id, status: "unknown" })
  expect(pair.client.bulkRetainedBytes).toBe(0)
  expect(pair.client.resetTrack("bulk/partial", 2)).toEqual([])
  pair.relay.resetTrack("bulk/partial", 2)
  expect(pair.relay.outgoingTransferBytes("partial")).toBeUndefined()
  exchange(pair.client, pair.relay, 3)
  expect(pair.client.requestSlots).toBe(defaultBudgets.pendingRequests)
  expect(pair.relay.state).toBe("established")
})

for (const tracks of [false, true]) {
  test(`transport audit: bulk declarations respect the aggregate assembly cap (tracks=${tracks})`, () => {
    const pair = makePair(0, tracks)
    const ids = [1, 2].map(() =>
      pair.client.request(transportRead.operationId, transportScope, transportQuery, 512, 1).requestID!,
    )
    for (const request of drain(pair.client, pair.relay, 1).sent)
      pair.relay.consume(LedgerClass.NORMAL, request.deliveryOrdinal, 1)
    for (const [index, id] of ids.entries()) {
      const length = defaultBudgets.messageBytes / 2 + index
      const start = create(BulkStartSchema, {
        requestId: id,
        transferId: `bulk-${index}`,
        operationId: transportRead.operationId,
        typeName: transportRead.resultType,
        contentKind: ContentKind.TYPED_MESSAGE,
        byteCount: BigInt(length),
        chunkCount: Math.ceil(length / defaultBudgets.pieceBytes),
      })
      expect(pair.relay.enqueue({ case: "bulkStart", value: start }, 512, 1)).toEqual([])
    }
    expect(handoff(pair.relay, 2)?.body).toMatchObject({ case: "bulkStart", value: { transferId: "bulk-0" } })
    expect(handoff(pair.relay, 2)).toBeUndefined()
    pair.client.cancel(ids[0]!, 3)
    drain(pair.client, pair.relay, 3)
    expect(handoff(pair.relay, 3)?.body).toMatchObject({ case: "bulkStart", value: { transferId: "bulk-1" } })
    expect(pair.relay.state).toBe("established")
  })
}

test("flushCredits rotates track ledgers fairly under tiny rate pressure", () => {
  const pair = makePair(0, true)
  const tracks = ["delivery:10", "delivery:2", "delivery:4"]
  for (const track of tracks) {
    pair.client.admitDynamicEvent(track, 1n, 2048)
    pair.client.consumeTrack(track, LedgerClass.EVENT, 1n, 1, 2048)
  }
  const rateCap = defaultBudgets.tinyRate
  const emitted: string[] = []
  for (let i = 0; i < rateCap * 3; i++) {
    const now = 1 + defaultBudgets.creditDelayMs * (i + 1)
    for (const track of tracks) {
      const ord = BigInt(i + 2)
      pair.client.admitDynamicEvent(track, ord, 65_536)
      pair.client.consumeTrack(track, LedgerClass.EVENT, ord, now, 65_536)
    }
    const frames = drain(pair.client, pair.relay, now).sent
    for (const frame of frames) {
      if (frame.body.case === "control" && frame.body.value.kind.case === "credit" && frame.body.value.kind.value.trackId)
        emitted.push(frame.body.value.kind.value.trackId)
    }
  }
  for (const track of tracks) expect(emitted).toContain(track)
})

test("Connection.probeNow sends one immediate ping when idle", () => {
  const { client } = makePair(0, true)
  expect(client.probeNow(100)).toEqual([])
  const ping = handoff(client, 100)
  expect(ping?.body).toMatchObject({ case: "control", value: { kind: { case: "ping" } } })
  expect(client.probeNow(101)).toEqual([])
  expect(handoff(client, 101)).toBeUndefined()
})

test("MoqCarrier.#flush interleaves equal-priority dynamic streams fairly by record quantum", () => {
  const pair = carrierPair()
  const a = pair.client.subscribe("session/ses_a/live")
  const b = pair.client.subscribe("session/ses_b/live")
  const c = pair.client.subscribe("session/ses_c/live")
  const d = pair.client.subscribe("session/ses_d/live")
  pair.exchangeRecords(pair.client, pair.server, [...a.send, ...b.send, ...c.send, ...d.send])
  pair.exchangeRecords(pair.server, pair.client, [
    ...pair.server.acceptSubscribe(a.requestID, 1),
    ...pair.server.acceptSubscribe(b.requestID, 1),
    ...pair.server.acceptSubscribe(c.requestID, 1),
    ...pair.server.acceptSubscribe(d.requestID, 1),
  ])
  // Saturate the 4 MiB connection window without hitting the 2 MiB per-stream limit on c or d.
  pair.server.sendOnTrack(a.requestID, new Uint8Array(2 * 1024 * 1024 - 64), { subgroup: 0, priority: 1 })
  pair.server.sendOnTrack(b.requestID, new Uint8Array(2 * 1024 * 1024 - 64), { subgroup: 0, priority: 1 })
  expect(pair.server.trackQueuedBytes(a.requestID)).toBe(0)
  expect(pair.server.trackQueuedBytes(b.requestID)).toBe(0)
  pair.server.sendOnTrack(c.requestID, new Uint8Array(100_000), { subgroup: 0, priority: 1 })
  pair.server.sendOnTrack(d.requestID, new Uint8Array(100_000), { subgroup: 0, priority: 1 })
  const beforeC = pair.server.trackQueuedBytes(c.requestID)
  const beforeD = pair.server.trackQueuedBytes(d.requestID)
  expect(beforeC).toBeGreaterThan(90_000)
  expect(beforeD).toBeGreaterThan(90_000)
  // Grant 40 KiB of MAX_DATA: both c and d should make progress in one flush.
  const grant = new Uint8Array([0x10, 0x80, 0x40, 0xa0, 0x00])
  pair.server.receive(grant)
  expect(pair.server.trackQueuedBytes(c.requestID)).toBeLessThan(beforeC)
  expect(pair.server.trackQueuedBytes(d.requestID)).toBeLessThan(beforeD)
})

test("MoqCarrier.subscribe enforces a hard bound on pending dynamic subscriptions", () => {
  const pair = carrierPair()
  // Two startup requests (namespace + control) leave 30 slots in the initial requestWindow (64, step 2) before buffering.
  for (let i = 0; i < 30 + 256; i++) pair.client.subscribe(`session/ses_${i}/live`)
  expect(() => pair.client.subscribe("session/ses_overflow/live")).toThrow()
})

test("Connection.nextDeadline suppresses tiny deadlines when reservation headroom is exhausted", () => {
  const { client } = makePair(0, true)
  expect(client.admitDynamicEvent("delivery:1", 1n, 100)).toBe(true)
  client.consumeTrack("delivery:1", LedgerClass.EVENT, 1n, 0, 100)
  expect(client.nextDeadline()).toBe(defaultBudgets.creditDelayMs)
  const held = client.reservation.limit - client.reservation.used - (defaultBudgets.tinyFrameBytes - 1)
  expect(client.reservation.reserve(held)).toBe(true)
  expect(client.nextDeadline()).toBeUndefined()
  client.reservation.release(held)
  expect(client.nextDeadline()).toBe(defaultBudgets.creditDelayMs)
})

test("local priority requests bypass post-burst smoothing while respecting peer rate cap", () => {
  const { client, relay } = makePair(0, true, undefined, undefined, true)
  const answerRead = encodeStrict(
    session_todo_list_ResultSchema,
    create(session_todo_list_ResultSchema, { data: { items: [] } }),
  )
  const answerInterrupt = encodeStrict(
    session_interrupt_ResultSchema,
    create(session_interrupt_ResultSchema, { data: {} }),
  )
  const cap = defaultBudgets.clientRate
  const burst = defaultBudgets.pendingRequests
  const sendWindow = defaultBudgets.rateWindowMs + Math.floor(defaultBudgets.rateWindowMs / 4)
  let now = 10

  const settleOne = (op: typeof transportRead, payload: Uint8Array, answer: Uint8Array) => {
    const requestID = client.request(op.operationId, transportScope, payload, payload.byteLength + 512, now).requestID!
    const sent = drain(client, relay, now).sent
    const req = sent.find((frame) => frame.body.case === "request")
    expect(req).toBeDefined()
    relay.consume(LedgerClass.NORMAL, req!.deliveryOrdinal, now)
    relay.enqueue(
      {
        case: "result",
        value: create(ResultSchema, {
          requestId: requestID,
          operationId: op.operationId,
          settlement: op.settlement,
          outcome: { case: "success", value: create(TypedPayloadSchema, { typeName: op.resultType, payload: answer }) },
        }),
      },
      answer.byteLength + 512,
      now,
    )
    drain(relay, client, now)
    exchange(client, relay, now)
  }

  for (let i = 0; i < burst; i++) settleOne(transportRead, transportQuery, answerRead)

  const readID = client.request(transportRead.operationId, transportScope, transportQuery, transportQuery.byteLength + 512, now).requestID!
  expect(drain(client, relay, now).sent.some((frame) => frame.body.case === "request")).toBe(false)

  const interruptID = client.request(transportWrite.operationId, transportScope, transportInterrupt, transportInterrupt.byteLength + 512, now).requestID!
  const sentPriority = drain(client, relay, now).sent.filter((frame) => frame.body.case === "request")
  expect(sentPriority).toHaveLength(1)
  expect(sentPriority[0]!.body.case === "request" && sentPriority[0]!.body.value.requestId).toBe(interruptID)
  relay.consume(LedgerClass.NORMAL, sentPriority[0]!.deliveryOrdinal, now)
  relay.enqueue(
    {
      case: "result",
      value: create(ResultSchema, {
        requestId: interruptID,
        operationId: transportWrite.operationId,
        settlement: transportWrite.settlement,
        outcome: { case: "success", value: create(TypedPayloadSchema, { typeName: transportWrite.resultType, payload: answerInterrupt }) },
      }),
    },
    answerInterrupt.byteLength + 512,
    now,
  )
  drain(relay, client, now)
  exchange(client, relay, now)

  let releasedRead: Frame | undefined
  while (!releasedRead) {
    const wake = client.nextDeadline()!
    expect(wake).toBeGreaterThan(now)
    now = wake
    releasedRead = drain(client, relay, now).sent.find((frame) => frame.body.case === "request")
    drain(relay, client, now)
  }
  expect(releasedRead.body.case === "request" && releasedRead.body.value.requestId).toBe(readID)
  relay.consume(LedgerClass.NORMAL, releasedRead.deliveryOrdinal, now)
  relay.enqueue(
    {
      case: "result",
      value: create(ResultSchema, {
        requestId: readID,
        operationId: transportRead.operationId,
        settlement: transportRead.settlement,
        outcome: { case: "success", value: create(TypedPayloadSchema, { typeName: transportRead.resultType, payload: answerRead }) },
      }),
    },
    answerRead.byteLength + 512,
    now,
  )
  drain(relay, client, now)
  exchange(client, relay, now)

  for (let i = burst + 2; i < cap; i++) settleOne(transportWrite, transportInterrupt, answerInterrupt)

  client.request(transportWrite.operationId, transportScope, transportInterrupt, transportInterrupt.byteLength + 512, now)
  let releasedAt: number | undefined
  while (releasedAt === undefined) {
    const step = drain(client, relay, now)
    if (step.sent.some((frame) => frame.body.case === "request")) {
      releasedAt = now
      break
    }
    drain(relay, client, now)
    const wake = client.nextDeadline()!
    expect(wake).toBeGreaterThan(now)
    now = wake
  }
  expect(releasedAt).toBe(10 + sendWindow)
})
