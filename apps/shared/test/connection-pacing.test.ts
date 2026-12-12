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
  FrameSchema,
  LedgerClass,
  operations,
  PeerRole,
  PongSchema,
  ResultSchema,
  ScopeSchema,
  session_attachment_read_RequestSchema,
  session_attachment_read_ResultSchema,
  session_interrupt_RequestSchema,
  session_todo_list_RequestSchema,
  session_todo_list_ResultSchema,
  TypedPayloadSchema,
} from "../src/protocol/v5"
import type { Frame } from "../src/protocol/v5"
import type { Decision } from "../src/protocol/v5/connection"
import { Connection, defaultBudgets } from "../src/protocol/v5/connection"

function makePair(now = 0, tracks = false, tinyCount: number = defaultBudgets.tinyCount) {
  const client = new Connection({
    role: PeerRole.REMOTE_CLIENT,
    peer: PeerRole.RELAY,
    operations,
    eventTypes: [],
    now,
    tracks,
    budgets: { tinyCount },
  })
  const relay = new Connection({
    role: PeerRole.RELAY,
    peer: PeerRole.REMOTE_CLIENT,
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

test("request bursts pace within the rate window instead of closing the connection", () => {
  const { client, relay } = makePair(0)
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

  for (let index = 0; index < cap + 10; index++) {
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

  expect(handed).toHaveLength(cap + 10)
  expect(handed[cap]! - handed[0]!).toBeGreaterThanOrEqual(window)
  for (let i = 0; i <= handed.length - cap - 1; i++)
    expect(handed[i + cap]! - handed[i]!).toBeGreaterThanOrEqual(window)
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

  test(`transport audit: initial read preference has a bound and preserves write order (tracks=${tracks})`, () => {
    const pair = makePair(0, tracks)
    const writes = [1, 2].map(() =>
      pair.client.request(transportWrite.operationId, transportScope, transportInterrupt, 512, 1).requestID!,
    )
    const reads = Array.from({ length: 12 }, () =>
      pair.client.request(transportRead.operationId, transportScope, transportQuery, 512, 1).requestID!,
    )
    const dispatched = drain(pair.client, pair.relay, 2).decisions.flatMap((item) =>
      item.type === "dispatch" ? [item.requestID] : [],
    )
    expect(dispatched[0]).toBe(reads[0])
    expect(dispatched.filter((id) => writes.includes(id))).toEqual(writes)
    expect(dispatched.indexOf(writes[0]!)).toBeLessThanOrEqual(4)
    expect(dispatched.indexOf(writes[1]!)).toBeLessThanOrEqual(9)
  })
}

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
