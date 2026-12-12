import { expect, test } from "bun:test"
import {
  BulkEndSchema,
  BulkPieceSchema,
  BulkStartSchema,
  Connector_Error_code,
  Connector_ErrorSchema,
  ContentKind,
  create,
  decodeCompatible,
  decodeStrict,
  encodeLossless,
  encodeStrict,
  FrameSchema,
  HelloSchema,
  LedgerClass,
  operations,
  PeerCapabilitiesSchema,
  PeerRole,
  ResultSchema,
  ScopeSchema,
  session_todo_list_RequestSchema,
  session_todo_list_ResultSchema,
  TypedPayloadSchema,
  validateBinary,
  WireLimit,
} from "../src/protocol/v5"
import type { Frame } from "../src/protocol/v5"
import type { Decision } from "../src/protocol/v5/connection"
import { Connection, defaultBudgets } from "../src/protocol/v5/connection"

const todo = operations.find((item) => item.diagnosticName === "session.todo.list")!
const scope = create(ScopeSchema, { target: { case: "session", value: "ses_abort" } })
const todoPayload = encodeStrict(
  session_todo_list_RequestSchema,
  create(session_todo_list_RequestSchema, { params: { sessionID: encodeLossless("ses_abort") } }),
)

function client(transferAbort: boolean) {
  return new Connection({
    role: PeerRole.REMOTE_CLIENT,
    peer: PeerRole.RELAY,
    operations,
    eventTypes: [],
    now: 0,
    transferAbort,
  })
}

function relay(transferAbort: boolean, peer: PeerRole.REMOTE_CLIENT | PeerRole.AGENT = PeerRole.REMOTE_CLIENT) {
  return new Connection({
    role: PeerRole.RELAY,
    peer,
    operations,
    eventTypes: [],
    epoch: "conn-epoch",
    sourceEpoch: "source-epoch",
    now: 0,
    transferAbort,
  })
}

function deliver(to: Connection, bytes: Uint8Array, now: number) {
  const token = to.admitIncoming(bytes.byteLength)
  if (!token) return to.takeDecisions()
  try {
    return to.acceptIncoming(token, decodeCompatible(FrameSchema, bytes), now)
  } catch {
    return to.rejectIncoming(token)
  }
}

function drain(from: Connection, to: Connection, now: number, edit?: (frame: Frame) => Frame) {
  const sent: Frame[] = []
  const decisions: Decision[] = []
  for (;;) {
    from.advance(now)
    const prepared = from.prepareHandoff(now)
    from.takeDecisions()
    if (!prepared) return { sent, decisions }
    const bytes = encodeStrict(FrameSchema, prepared.frame)
    from.handoff(prepared, bytes.byteLength, now)
    const frame = edit ? edit(prepared.frame) : prepared.frame
    sent.push(frame)
    const received = deliver(to, encodeStrict(FrameSchema, frame), now)
    if (
      frame.ledger === LedgerClass.NORMAL &&
      (frame.body.case === "result" || frame.body.case === "control") &&
      !received.some((decision) => decision.type === "closed")
    )
      to.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, now)
    decisions.push(...received)
    if (to.state === "closed") return { sent, decisions }
  }
}

function exchange(a: Connection, b: Connection, now: number) {
  const decisions: Decision[] = []
  for (let round = 0; round < 6; round++) {
    const first = drain(a, b, now)
    const second = drain(b, a, now)
    decisions.push(...first.decisions, ...second.decisions)
    if (!first.sent.length && !second.sent.length) break
  }
  return decisions
}

function pair(offer: boolean, acknowledge: boolean) {
  const browser = client(offer)
  const edge = relay(acknowledge)
  browser.start(0)
  exchange(browser, edge, 0)
  expect([browser.state, edge.state]).toEqual(["established", "established"])
  return { browser, edge }
}

function connectorError(code: Connector_Error_code) {
  return create(TypedPayloadSchema, {
    typeName: Connector_ErrorSchema.typeName,
    payload: encodeStrict(
      Connector_ErrorSchema,
      create(Connector_ErrorSchema, { code, message: encodeLossless("agent-lost: The machine disconnected") }),
    ),
  })
}

function request(browser: Connection, edge: Connection, now: number) {
  const requestID = browser.request(todo.operationId, scope, todoPayload, todoPayload.byteLength + 512, now).requestID!
  const frame = drain(browser, edge, now).sent.find((item) => item.body.case === "request")!
  edge.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, now)
  return requestID
}

function startTransfer(browser: Connection, edge: Connection, requestID: string, transferID: string, now: number) {
  for (const body of [
    {
      case: "bulkStart" as const,
      value: create(BulkStartSchema, {
        requestId: requestID,
        transferId: transferID,
        operationId: todo.operationId,
        typeName: todo.resultType,
        contentKind: ContentKind.TYPED_MESSAGE,
        byteCount: 8n,
        chunkCount: 2,
      }),
    },
    {
      case: "bulkPiece" as const,
      value: create(BulkPieceSchema, { transferId: transferID, index: 0, offset: 0n, data: new Uint8Array(4) }),
    },
  ])
    expect(edge.enqueue(body, 1024, now).filter((decision) => decision.type === "closed")).toEqual([])
  return drain(edge, browser, now).decisions
}

function closed(decisions: readonly Decision[]) {
  return decisions.filter((decision) => decision.type === "closed")
}

function rawBulkEnd(edge: Connection, browser: Connection, end: ReturnType<typeof create<typeof BulkEndSchema>>) {
  return encodeStrict(
    FrameSchema,
    create(FrameSchema, {
      revision: 5,
      connectionEpoch: browser.connectionEpoch,
      ledger: LedgerClass.NORMAL,
      deliveryOrdinal: edge.ledger(LedgerClass.NORMAL).sentOrdinal + 1n,
      body: { case: "bulkEnd", value: end },
    }),
  )
}

test.each([
  ["new browser and new relay", true, true, true],
  ["new browser and a relay without support", true, false, false],
  ["an older browser and new relay", false, true, false],
  ["neither side", false, false, false],
] as const)("%s negotiate early transfer settlement only when both opt in", (_name, offer, acknowledge, negotiated) => {
  const browser = client(offer)
  const edge = relay(acknowledge)
  browser.start(0)
  const hello = drain(browser, edge, 0).sent[0]!
  expect(hello.body.case === "hello" && hello.body.value.capabilities?.transferAbort === true).toBe(offer)
  const ready = drain(edge, browser, 0).sent[0]!
  expect(ready.body.case === "ready" && ready.body.value.capabilities?.transferAbort === true).toBe(negotiated)
  exchange(browser, edge, 0)
  expect([browser.state, edge.state]).toEqual(["established", "established"])
  expect([browser.transferAbort, edge.transferAbort]).toEqual([negotiated, negotiated])
})

test("only a remote client offers and only a relay toward a remote client acknowledges", () => {
  const agent = new Connection({
    role: PeerRole.AGENT,
    peer: PeerRole.RELAY,
    operations,
    eventTypes: [],
    now: 0,
    transferAbort: true,
  })
  const edge = relay(true, PeerRole.AGENT)
  agent.start(0)
  const hello = drain(agent, edge, 0).sent[0]!
  expect(hello.body.case === "hello" && hello.body.value.capabilities).toBeUndefined()
  exchange(agent, edge, 0)
  expect([agent.state, edge.state, agent.transferAbort, edge.transferAbort]).toEqual([
    "established",
    "established",
    false,
    false,
  ])
})

test("a relay decoder that predates the capability ignores it as an unknown Hello field", () => {
  const edge = relay(false)
  const hello = create(HelloSchema, {
    revision: 5,
    contractDigest: new Uint8Array(32),
    role: PeerRole.REMOTE_CLIENT,
    receiveWindows: { normalBytes: 1n << 20n, eventBytes: 1n << 20n, bulkBytes: 1n << 19n },
  })
  const unknown = new Uint8Array([...encodeStrict(HelloSchema, hello), 15 << 3, 1])
  const frame = new Uint8Array([0x08, 0x05, (10 << 3) | 2, unknown.byteLength, ...unknown])
  expect(() => validateBinary(FrameSchema.typeName, frame)).toThrow()
  expect(closed(deliver(edge, frame, 0))).toEqual([])
  expect(edge.state).toBe("confirm")
  expect(edge.transferAbort).toBe(false)
})

test("a browser refuses an acknowledgment it never offered", () => {
  const browser = client(false)
  const edge = relay(true)
  browser.start(0)
  drain(browser, edge, 0)
  const { decisions } = drain(edge, browser, 0, (frame) =>
    frame.body.case === "ready"
      ? create(FrameSchema, {
          ...frame,
          body: {
            case: "ready",
            value: { ...frame.body.value, capabilities: create(PeerCapabilitiesSchema, { transferAbort: true }) },
          },
        })
      : frame,
  )
  expect(closed(decisions)).toEqual([expect.objectContaining({ code: 1008 })])
  expect(browser.transferAbort).toBe(false)
})

test.each([
  ["read", Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE],
  ["mutation", Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN],
] as const)(
  "a negotiated early terminal settles only its transfer as a typed %s failure, frees the slot and keeps siblings",
  (_kind, code) => {
    const { browser, edge } = pair(true, true)
    const sibling = request(browser, edge, 1)
    for (const round of [1, 2, 3, 4]) {
      const requestID = request(browser, edge, round * 10)
      const transferID = `relay-transfer-${round}`
      expect(closed(startTransfer(browser, edge, requestID, transferID, round * 10))).toEqual([])
      expect(edge.outgoingTransferBytes(transferID)).toBe(4n)
      expect(
        closed(
          edge.enqueue(
            {
              case: "bulkEnd",
              value: create(BulkEndSchema, { transferId: transferID, byteCount: 4n, outcome: { case: "error", value: connectorError(code) } }),
            },
            1024,
            round * 10,
          ),
        ),
      ).toEqual([])
      const { decisions } = drain(edge, browser, round * 10)
      expect(decisions).toContainEqual(
        expect.objectContaining({ type: "settled", requestID, status: "rejected", payload: connectorError(code) }),
      )
      expect(decisions.filter((decision) => decision.type === "bulkComplete")).toEqual([])
      expect(closed(decisions)).toEqual([])
      expect(edge.outgoingTransferBytes(transferID)).toBeUndefined()
      exchange(browser, edge, round * 10 + 5)
    }
    const answer = encodeStrict(session_todo_list_ResultSchema, create(session_todo_list_ResultSchema, { data: { items: [] } }))
    edge.enqueue(
      {
        case: "result",
        value: create(ResultSchema, {
          requestId: sibling,
          operationId: todo.operationId,
          settlement: todo.settlement,
          outcome: { case: "success", value: create(TypedPayloadSchema, { typeName: todo.resultType, payload: answer }) },
        }),
      },
      1024,
      100,
    )
    expect(drain(edge, browser, 100).decisions).toContainEqual(
      expect.objectContaining({ type: "settled", requestID: sibling, status: "success" }),
    )
    for (const step of [0, 1, 2]) exchange(browser, edge, 200 + step * defaultBudgets.creditDelayMs)
    expect([browser.state, edge.state]).toEqual(["established", "established"])
    expect(edge.snapshot()?.transferAbort).toBe(true)
    expect(
      Connection.restore(
        { role: PeerRole.RELAY, peer: PeerRole.REMOTE_CLIENT, operations, eventTypes: [], now: 200 + 3 * defaultBudgets.creditDelayMs },
        edge.snapshot()!,
      )
        .transferAbort,
    ).toBe(true)
  },
)

test("a relay without negotiation refuses to send an undeclared terminal error and keeps the legacy contract", () => {
  const { browser, edge } = pair(true, false)
  const requestID = request(browser, edge, 1)
  startTransfer(browser, edge, requestID, "legacy-transfer", 1)
  const decisions = edge.enqueue(
    {
      case: "bulkEnd",
      value: create(BulkEndSchema, {
        transferId: "legacy-transfer",
        byteCount: 4n,
        outcome: { case: "error", value: connectorError(Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE) },
      }),
    },
    1024,
    1,
  )
  expect(closed(decisions)).toEqual([expect.objectContaining({ code: 1002 })])
})

test.each([
  ["an unnegotiated leg", false, Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, 4n],
  ["a code that is not a relay settlement", true, Connector_Error_code.CONNECTOR_ERROR_CODE_UNKNOWN_OPERATION, 4n],
  ["a byte count that does not match the delivered bytes", true, Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN, 8n],
] as const)("a browser closes on an early terminal from %s", (_name, negotiated, code, byteCount) => {
  const { browser, edge } = pair(true, negotiated)
  const requestID = request(browser, edge, 1)
  startTransfer(browser, edge, requestID, "raw-transfer", 1)
  const decisions = deliver(
    browser,
    rawBulkEnd(
      edge,
      browser,
      create(BulkEndSchema, { transferId: "raw-transfer", byteCount, outcome: { case: "error", value: connectorError(code) } }),
    ),
    1,
  )
  expect(closed(decisions)).toEqual([expect.objectContaining({ code: 1002 })])
  expect(decisions.filter((decision) => decision.type === "settled" && decision.status === "rejected")).toEqual([])
})

test("an agent never sends a relay settlement as a transfer terminal", () => {
  const agent = new Connection({
    role: PeerRole.AGENT,
    peer: PeerRole.RELAY,
    operations,
    eventTypes: [],
    now: 0,
    transferAbort: true,
  })
  const edge = relay(true, PeerRole.AGENT)
  agent.start(0)
  exchange(agent, edge, 0)
  const requestID = edge.request(todo.operationId, scope, todoPayload, todoPayload.byteLength + 512, 1).requestID!
  const forwarded = drain(edge, agent, 1).sent.find((frame) => frame.body.case === "request")!
  agent.consume(LedgerClass.NORMAL, forwarded.deliveryOrdinal, 1)
  agent.enqueue(
    {
      case: "bulkStart",
      value: create(BulkStartSchema, {
        requestId: requestID,
        transferId: "agent-transfer",
        operationId: todo.operationId,
        typeName: todo.resultType,
        contentKind: ContentKind.TYPED_MESSAGE,
        byteCount: 8n,
        chunkCount: 2,
      }),
    },
    1024,
    1,
  )
  const decisions = agent.enqueue(
    {
      case: "bulkEnd",
      value: create(BulkEndSchema, {
        transferId: "agent-transfer",
        byteCount: 0n,
        outcome: { case: "error", value: connectorError(Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE) },
      }),
    },
    1024,
    1,
  )
  expect(closed(decisions)).toEqual([expect.objectContaining({ code: 1002 })])
})

test("the handshake vectors carry the capability on the remote leg only", () => {
  const hello = create(FrameSchema, {
    revision: 5,
    body: {
      case: "hello",
      value: create(HelloSchema, {
        revision: 5,
        contractDigest: new Uint8Array(32),
        role: PeerRole.REMOTE_CLIENT,
        receiveWindows: { normalBytes: 1n << 20n, eventBytes: 1n << 20n, bulkBytes: 1n << 19n },
        capabilities: create(PeerCapabilitiesSchema, { transferAbort: true }),
      }),
    },
  })
  const bytes = encodeStrict(FrameSchema, hello)
  expect(bytes.byteLength).toBeLessThanOrEqual(WireLimit.HANDSHAKE_BYTES)
  const decoded = decodeStrict(FrameSchema, bytes)
  expect(decoded.body.case === "hello" && decoded.body.value.capabilities?.transferAbort).toBe(true)
})
