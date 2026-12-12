import { expect, test } from "bun:test"
import {
  BulkEndSchema,
  BulkPieceSchema,
  BulkStartSchema,
  ContentKind,
  create,
  encodeLossless,
  encodeStrict,
  FrameSchema,
  LedgerClass,
  operations,
  PeerRole,
  ResultSchema,
  ScopeSchema,
  session_attachment_read_RequestSchema,
  session_attachment_read_ResultSchema,
  session_todo_list_RequestSchema,
  session_todo_list_ResultSchema,
  TypedPayloadSchema,
} from "../src/protocol/v5"
import type { Decision, Frame } from "../src/protocol/v5/connection"
import { Connection, defaultBudgets } from "../src/protocol/v5/connection"

function makePair(now = 0) {
  const client = new Connection({
    role: PeerRole.REMOTE_CLIENT,
    peer: PeerRole.RELAY,
    operations,
    eventTypes: [],
    now,
  })
  const relay = new Connection({
    role: PeerRole.RELAY,
    peer: PeerRole.REMOTE_CLIENT,
    operations,
    eventTypes: [],
    epoch: "conn-epoch",
    sourceEpoch: "source-epoch",
    now,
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

function drain(from: Connection, to: Connection, now: number): { sent: Frame[]; decisions: Decision[] } {
  const sent: Frame[] = []
  const decisions: Decision[] = []
  for (;;) {
    from.advance(now)
    const prepared = from.prepareHandoff(now)
    expect(from.takeDecisions().find((decision) => decision.type === "closed")).toBeUndefined()
    if (!prepared) return { sent, decisions }
    const bytes = encodeStrict(FrameSchema, prepared.frame)
    const handoff = from.handoff(prepared, bytes.byteLength, now)
    expect(handoff.find((decision) => decision.type === "closed")).toBeUndefined()
    sent.push(prepared.frame)
    const received = receive(to, prepared.frame, now)
    if (
      prepared.frame.ledger === LedgerClass.NORMAL &&
      (prepared.frame.body.case === "result" || prepared.frame.body.case === "control") &&
      !received.decisions.some((decision) => decision.type === "resync" || decision.type === "assetMetadata")
    )
      to.consume(LedgerClass.NORMAL, prepared.frame.deliveryOrdinal, now)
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
          typeName: operation.resultType,
          mime: encodeLossless("application/octet-stream"),
          byteCount: BigInt(length),
          digest: encodeLossless("a".repeat(64)),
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
    while (pieceIndex < chunkCount && relay.retainedBytes + pieceData.byteLength + 256 <= defaultBudgets.bulkWindowBytes) {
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
