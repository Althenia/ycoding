import { expect, test } from "bun:test"
import {
  create,
  encodeStrict,
  decodeStrict,
  encodeLossless,
  FrameSchema,
  ControlSchema,
  LedgerClass,
  ScopeSchema,
  ResultSchema,
  Session_Info_scope,
  operations,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
  session_create_RequestSchema,
  session_create_ResultSchema,
  ConflictErrorSchema,
  ConflictError__tag,
  Connector_Error_code,
  event_unsubscribe_RequestSchema,
  BulkStartSchema,
  BulkPieceSchema,
  BulkEndSchema,
  ContentKind,
  session_status_RequestSchema,
} from "../../../apps/shared/src/protocol/v5"
import type { Connection, Decision } from "../../../apps/shared/src/protocol/v5/connection"
import { defaultBudgets } from "../../../apps/shared/src/protocol/v5/connection"
import { frameReservation, handoffBinary } from "../../../apps/shared/src/remote/index"
import type { RelayAuthority } from "../src/relay/binary-core"
import { harness, relayFailures } from "./support/relay"

test("the binary listener closes a text peer without a JSON reply", async () => {
  const h = await harness()
  await h.attach("client", "client", {}, undefined, false)
  await h.relay.handleClientMessage("client", '{"type":"ping"}')
  expect(h.close).toEqual([{ id: "client", code: 1008, reason: "MALFORMED:connection" }])
  expect(h.receive("client")).toEqual([])
  expect(h.relay.reservation.used).toBe(0)
})

test.each(["wrong role", "sequence gap"] as const)("the binary relay closes a peer after a %s", async (fault) => {
  const h = await harness()
  const agent = await h.attach("agent", "agent")
  const client = await h.attach("client")
  if (fault === "wrong role") {
    const status = create(FrameSchema, {
      revision: 5,
      connectionEpoch: client.connectionEpoch,
      ledger: LedgerClass.NORMAL,
      deliveryOrdinal: client.ledger(LedgerClass.NORMAL).sentOrdinal + 1n,
      body: { case: "control", value: create(ControlSchema, { kind: { case: "status", value: {} } }) },
    })
    await h.relay.handleClientMessage("client", encodeStrict(FrameSchema, status).slice().buffer)
    expect(h.close).toEqual([{ id: "client", code: 1002, reason: "DIRECTION:connection" }])
  } else {
    const status = create(FrameSchema, {
      revision: 5,
      connectionEpoch: agent.connectionEpoch,
      ledger: LedgerClass.NORMAL,
      deliveryOrdinal: agent.ledger(LedgerClass.NORMAL).sentOrdinal + 2n,
      body: { case: "control", value: create(ControlSchema, { kind: { case: "status", value: {} } }) },
    })
    await h.relay.handleAgentMessage("agent", encodeStrict(FrameSchema, status).slice().buffer)
    expect(h.close).toEqual([{ id: "agent", code: 1002, reason: "MALFORMED:connection" }])
    expect(h.receive("client")).toEqual([])
  }
  h.relay.closeDevice()
  expect(h.relay.reservation.used).toBe(0)
})

test.each(["authorized", "revoked"])(
  "an epoch advertisement precedes an overlapping subscription result for a %s client",
  async (access) => {
    const entered = Promise.withResolvers<void>()
    const authority = Promise.withResolvers<RelayAuthority>()
    let hold = false
    const h = await harness({
      authorize: async () => {
        if (!hold) return { ok: true, ownerID: "owner" }
        entered.resolve()
        return authority.promise
      },
    })
    const agent = await h.attach("agent", "agent")
    const client = await h.attach("client")
    const connectionEpoch = client.connectionEpoch
    const creation = operations.find((item) => item.diagnosticName === "session.create")!
    const session = {
      id: encodeLossless("ses_created"),
      projectID: encodeLossless("prj_test"),
      scope: Session_Info_scope.SESSION_INFO_SCOPE_BOUND,
      title: encodeLossless("Created Session"),
      location: { directory: encodeLossless("/workspace") },
      time: { created: 1, updated: 1 },
      cost: 0,
      tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
    }
    const createID = client.request(
      creation.operationId,
      create(ScopeSchema, { target: { case: "workspace", value: "wsp_test" } }),
      encodeStrict(session_create_RequestSchema, create(session_create_RequestSchema, { payload: { id: session.id } })),
      512,
      h.now(),
    ).requestID!
    await h.send("client")
    const createInput = h
      .receive("agent")
      .flatMap((entry) => entry.decisions)
      .find((entry) => entry.type === "dispatch")!
    if (createInput.type !== "dispatch") throw new Error("Missing creation dispatch")
    const scope = create(ScopeSchema, { target: { case: "session", value: "ses_1" } })
    const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
    const requestID = client.request(
      operation.operationId,
      scope,
      encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope })),
      512,
      h.now(),
    ).requestID!
    await h.send("client")
    const input = h
      .receive("agent")
      .flatMap((entry) => entry.decisions)
      .find((entry) => entry.type === "dispatch")!
    if (input.type !== "dispatch") throw new Error("Missing subscription dispatch")
    const epoch = {
      case: "control" as const,
      value: create(ControlSchema, {
        kind: { case: "resyncRequired", value: { scope, sourceEpoch: "backend-epoch" } },
      }),
    }
    hold = true
    agent.enqueue(epoch, frameReservation(epoch), h.now())
    const advertising = h.send("agent")
    agent.enqueue(
      {
        case: "result",
        value: create(ResultSchema, {
          requestId: input.requestID,
          operationId: operation.operationId,
          settlement: operation.settlement,
          outcome: {
            case: "success",
            value: {
              typeName: operation.resultType,
              payload: encodeStrict(
                event_subscribe_ResultSchema,
                create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless("accepted") }),
              ),
            },
          },
        }),
      },
      512,
      h.now(),
    )
    const replying = h.send("agent")
    expect(h.close).toEqual([])
    await entered.promise
    expect(
      h
        .receive("client")
        .flatMap((entry) => entry.decisions)
        .filter((entry) => entry.type === "settled"),
    ).toEqual([])
    authority.resolve(
      access === "authorized" ? { ok: true, ownerID: "owner" } : { ok: false, reason: "revoked_session" },
    )
    await Promise.all([advertising, replying])
    if (access === "revoked") {
      expect(h.close).toEqual([{ id: "client", code: 4401, reason: "DIRECTION:authority-refused" }])
      expect(
        h
          .receive("client")
          .flatMap((entry) => entry.decisions)
          .filter((entry) => entry.type === "settled"),
      ).toEqual([])
      return
    }
    expect(h.close).toEqual([])
    expect(h.receive("client").flatMap((entry) => entry.decisions)).toContainEqual(
      expect.objectContaining({ type: "settled", requestID, status: "success" }),
    )
    expect(client.connectionEpoch).toBe(connectionEpoch)
    agent.enqueue(
      {
        case: "result",
        value: create(ResultSchema, {
          requestId: createInput.requestID,
          operationId: creation.operationId,
          settlement: creation.settlement,
          outcome: {
            case: "success",
            value: {
              typeName: creation.resultType,
              payload: encodeStrict(
                session_create_ResultSchema,
                create(session_create_ResultSchema, { data: session }),
              ),
            },
          },
        }),
      },
      1024,
      h.now(),
    )
    await h.send("agent")
    const settled = h
      .receive("client")
      .flatMap((entry) => entry.decisions)
      .filter((entry) => entry.type === "settled")
    expect(settled).toEqual([expect.objectContaining({ type: "settled", requestID: createID, status: "success" })])
    const payload = settled[0]?.payload
    if (!payload) throw new Error("Missing creation result")
    expect(decodeStrict(session_create_ResultSchema, payload.payload).data).toMatchObject(session)
    expect(
      h.collected
        .get("agent")!
        .flatMap((entry) => entry.decisions)
        .filter((entry) => entry.type === "dispatch" && entry.operation.operationId === creation.operationId),
    ).toHaveLength(1)
    expect(h.close).toEqual([])
  },
)

test("subscription handoff preserves increasing time through synchronous registration", async () => {
  let time = 0
  const h = await harness({ monotonic: () => ++time })
  const agent = await h.attach("agent", "agent")
  const client = await h.attach("client")
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_1" } })
  const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
  const requestID = client.request(
    operation.operationId,
    scope,
    encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope })),
    512,
    h.now(),
  ).requestID!
  await h.send("client")
  const input = h
    .receive("agent")
    .flatMap((entry) => entry.decisions)
    .find((entry) => entry.type === "dispatch")!
  if (input.type !== "dispatch") throw new Error("Missing subscription dispatch")
  const epoch = {
    case: "control" as const,
    value: create(ControlSchema, {
      kind: { case: "resyncRequired", value: { scope, sourceEpoch: "backend-epoch" } },
    }),
  }
  agent.enqueue(epoch, frameReservation(epoch), h.now())
  await h.send("agent")
  agent.enqueue(
    {
      case: "result",
      value: create(ResultSchema, {
        requestId: input.requestID,
        operationId: operation.operationId,
        settlement: operation.settlement,
        outcome: {
          case: "success",
          value: {
            typeName: operation.resultType,
            payload: encodeStrict(
              event_subscribe_ResultSchema,
              create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless("accepted") }),
            ),
          },
        },
      }),
    },
    512,
    h.now(),
  )
  await h.send("agent")
  expect(h.receive("client").flatMap((entry) => entry.decisions)).toContainEqual(
    expect.objectContaining({ type: "settled", requestID, status: "success" }),
  )
  expect(h.close).toEqual([])
})

test("a re-entrant native send can advance the peer and enqueue another frame in the same wake", async () => {
  let time = 0
  const h = await harness({
    monotonic: () => ++time,
    send: (id, bytes) => {
      if (id !== "client" || decodeStrict(FrameSchema, bytes).body.case !== "result") return
      const peer = h.relay.connection(id)!
      peer.advance(++time)
      const status = {
        case: "control" as const,
        value: create(ControlSchema, {
          kind: {
            case: "status",
            value: { running: ["ses_2"], attention: [] },
          },
        }),
      }
      peer.enqueue(status, frameReservation(status), ++time)
    },
  })
  const agent = await h.attach("agent", "agent")
  const client = await h.attach("client")
  const requestID = h.request(client)
  await h.send("client")
  const input = h
    .receive("agent")
    .flatMap((entry) => entry.decisions)
    .find((entry) => entry.type === "dispatch")!
  if (input.type !== "dispatch") throw new Error("Missing request dispatch")
  agent.enqueue(h.result(input), 512, h.now())
  await h.send("agent")
  const received = h.receive("client")
  expect(received.flatMap((entry) => entry.decisions)).toContainEqual(
    expect.objectContaining({ type: "settled", requestID, status: "success" }),
  )
  expect(received.map((entry) => entry.frame?.body.case)).toEqual(["result", "control"])
  const [result, status] = received.map((entry) => entry.frame)
  if (!result || !status) throw new Error("Missing result or status frame")
  expect(status.body).toMatchObject({
    case: "control",
    value: {
      kind: {
        case: "status",
        value: { running: ["ses_2"] },
      },
    },
  })
  expect(status.deliveryOrdinal).toBe(result.deliveryOrdinal + 1n)
  expect(h.close).toEqual([])
})

test("relay handoff preserves the rejection of a genuinely regressing clock", async () => {
  let time = 100
  const h = await harness({ monotonic: () => time })
  await h.attach("client")
  time--
  expect(() => h.relay.sweep()).toThrow("monotonic time")
})

test("relay diagnostics join both legs by connection epoch and request without identifying data", async () => {
  const h = await harness({ ownerID: "owner-private", deviceID: "device-private" })
  const creation = operations.find((item) => item.diagnosticName === "session.create")!
  const sessionID = encodeLossless("ses_private_create")
  const createRequest = (client: Awaited<ReturnType<typeof h.attach>>) =>
    client.request(
      creation.operationId,
      create(ScopeSchema, { target: { case: "workspace", value: "wsp_private" } }),
      encodeStrict(session_create_RequestSchema, create(session_create_RequestSchema, { payload: { id: sessionID } })),
      512,
      h.now(),
    ).requestID!
  const dispatched = () => {
    const input = h
      .receive("agent")
      .flatMap((entry) => entry.decisions)
      .find((entry) => entry.type === "dispatch")
    if (input?.type !== "dispatch") throw new Error("Missing dispatch")
    return input.requestID
  }

  const agent = await h.attach("agent", "agent")
  h.at(5)
  const client = await h.attach("client")
  expect(h.diagnostics.filter((record) => record.event === "peer.established")).toEqual([
    { event: "peer.established", role: "agent", connection: agent.connectionEpoch, mode: "pending", revision: 5, contract: expect.stringMatching(/^[0-9a-f]{12}$/) },
    { event: "peer.established", role: "client", connection: client.connectionEpoch, mode: "pending", revision: 5, contract: expect.stringMatching(/^[0-9a-f]{12}$/) },
  ])

  const first = createRequest(client)
  await h.send("client")
  const firstUpstream = dispatched()
  h.at(9)
  agent.enqueue(
    {
      case: "result",
      value: create(ResultSchema, {
        requestId: firstUpstream,
        operationId: creation.operationId,
        settlement: creation.settlement,
        outcome: {
          case: "error",
          value: {
            typeName: ConflictErrorSchema.typeName,
            payload: encodeStrict(
              ConflictErrorSchema,
              create(ConflictErrorSchema, { Tag: ConflictError__tag.CONFLICTERROR__TAG_CONFLICTERROR, message: encodeLossless("Busy") }),
            ),
          },
        },
      }),
    },
    512,
    h.now(),
  )
  await h.send("agent")
  expect(h.receive("client").flatMap((entry) => entry.decisions)).toContainEqual(
    expect.objectContaining({ type: "settled", requestID: first, status: "rejected" }),
  )

  const lost = createRequest(client)
  await h.send("client")
  const lostUpstream = dispatched()
  h.at(20)
  await h.relay.agentClosed(
    { connectionID: "agent", role: "agent", ownerID: "owner-private", deviceID: "device-private", browserSessionID: "agent", credentialExpiresAt: 1_000_000 },
    1006,
  )
  expect(h.close.filter((entry) => entry.id === "client")).toEqual([])
  expect(relayFailures(h.receive("client"))).toEqual([
    {
      requestID: lost,
      code: Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN,
      message: "agent-lost: The machine disconnected after receiving this request",
    },
  ])
  expect(client.state).toBe("established")

  const traced = { operation: "session.create", client: client.connectionEpoch, agent: agent.connectionEpoch }
  expect(h.diagnostics.filter((record) => record.event.startsWith("request."))).toEqual([
    { event: "request.forwarded", ...traced, clientRequest: first, agentRequest: firstUpstream },
    { event: "request.settled", ...traced, clientRequest: first, agentRequest: firstUpstream, outcome: "error", errorType: "ycoding.v5.ConflictError", elapsedMs: 4 },
    { event: "request.forwarded", ...traced, clientRequest: lost, agentRequest: lostUpstream },
    { event: "request.failed", operation: "session.create", client: client.connectionEpoch, clientRequest: lost, stage: "agent-lost", code: "outcome_unknown" },
    { event: "request.settled", ...traced, clientRequest: lost, agentRequest: lostUpstream, outcome: "error", errorType: "ycoding.v5.Connector_Error", elapsedMs: 11 },
  ])
  expect(h.diagnostics.filter((record) => record.event === "peer.closed")).toEqual([
    { event: "peer.closed", role: "agent", connection: agent.connectionEpoch, initiator: "peer", stage: "peer-closed", code: 1006, reason: "PEER", established: true, uptimeMs: 20 },
  ])

  const nextAgent = await h.attach("agent-2", "agent")
  const nextClient = await h.attach("client-2")
  expect(new Set([nextAgent.connectionEpoch, nextClient.connectionEpoch, agent.connectionEpoch, client.connectionEpoch]).size).toBe(4)
  expect(h.diagnostics.filter((record) => record.event === "peer.established").map((record) => record.connection)).toEqual([
    agent.connectionEpoch,
    client.connectionEpoch,
    nextAgent.connectionEpoch,
    nextClient.connectionEpoch,
  ])
  const serialized = JSON.stringify(h.diagnostics)
  for (const secret of ["owner-private", "device-private", "ses_private_create", "wsp_private", "client-2", "agent-2"])
    expect(serialized).not.toContain(secret)
})

const agentIdentity = (connectionID: string) => ({
  connectionID,
  role: "agent" as const,
  ownerID: "owner",
  deviceID: "device",
  browserSessionID: connectionID,
  credentialExpiresAt: 1_000_000,
})

function settled(received: readonly { readonly decisions: readonly Decision[] }[]) {
  return received.flatMap((entry) => entry.decisions).filter((entry) => entry.type === "settled")
}

function dispatches(h: Awaited<ReturnType<typeof harness>>, name: string) {
  h.receive(name)
  return (h.collected.get(name) ?? [])
    .flatMap((entry) => entry.decisions)
    .flatMap((entry) => (entry.type === "dispatch" ? [entry] : []))
}

async function answer(h: Awaited<ReturnType<typeof harness>>, name: string, agent: Connection, input: Extract<Decision, { type: "dispatch" }>) {
  agent.consume(LedgerClass.NORMAL, input.ordinal, h.now())
  agent.enqueue(h.result(input), 512, h.now())
  await h.send(name)
}

test("losing the agent settles each in-flight request with a typed result and keeps the browser connected across repeated restarts", async () => {
  const h = await harness({ start: 1_000 })
  const client = await h.attach("client")
  const sibling = await h.attach("sibling")
  let current = { name: "agent-0", peer: await h.attach("agent-0", "agent") }
  for (const cycle of [1, 2, 3]) {
    const answered = dispatches(h, current.name).length
    const inFlight = h.request(client)
    await h.send("client")
    expect(dispatches(h, current.name)).toHaveLength(answered + 1)
    h.at(h.now() + 100)
    await h.relay.agentClosed(agentIdentity(current.name), 1006)
    expect(relayFailures(h.receive("client"))).toEqual([
      { requestID: inFlight, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-lost: The machine could not take this request" },
    ])

    const held = h.request(client)
    const siblingHeld = h.request(sibling)
    await h.send("client")
    await h.send("sibling")
    expect(settled(h.receive("client"))).toEqual([])
    h.at(h.now() + 1_000)
    const name = `agent-${cycle}`
    current = { name, peer: await h.attach(name, "agent") }
    const forwarded = dispatches(h, name)
    expect(forwarded).toHaveLength(2)
    for (const input of forwarded) await answer(h, name, current.peer, input)
    expect(settled(h.receive("client"))).toEqual([expect.objectContaining({ requestID: held, status: "success" })])
    expect(settled(h.receive("sibling"))).toEqual([expect.objectContaining({ requestID: siblingHeld, status: "success" })])
  }
  expect(h.close.filter((entry) => entry.id === "client" || entry.id === "sibling")).toEqual([])
  expect(client.state).toBe("established")
  expect(sibling.state).toBe("established")
  expect(h.diagnostics.filter((record) => record.event === "request.failed")).toEqual(
    [1, 2, 3].map(() => expect.objectContaining({ operation: "session.todo.list", stage: "agent-lost", code: "agent_unavailable" })),
  )
})

test.each(["session.todo.list", "session.create"] as const)(
  "losing the agent mid-transfer of %s to an older browser closes only that browser with the documented reason, replays nothing, and keeps sibling browsers connected",
  async (name) => {
    const h = await harness({ start: 1_000 })
    const agent = await h.attach("agent", "agent")
    const client = await h.attach("client")
    const sibling = await h.attach("sibling")
    const operation = operations.find((item) => item.diagnosticName === name)!
    if (name === "session.create")
      client.request(
        operation.operationId,
        create(ScopeSchema, { target: { case: "workspace", value: "wsp_test" } }),
        encodeStrict(session_create_RequestSchema, create(session_create_RequestSchema, { payload: { id: encodeLossless("ses_new") } })),
        512,
        h.now(),
      )
    else h.request(client)
    h.request(client)
    const siblingWaiting = h.request(sibling)
    await h.send("client")
    await h.send("sibling")
    const [upstream, ...others] = dispatches(h, "agent")
    if (!upstream) throw new Error("Missing upstream dispatch")
    expect(others).toHaveLength(2)
    agent.consume(LedgerClass.NORMAL, upstream.ordinal, h.now())
    const start = {
      case: "bulkStart" as const,
      value: create(BulkStartSchema, {
        requestId: upstream.requestID,
        transferId: "agent-transfer",
        operationId: operation.operationId,
        typeName: operation.resultType,
        contentKind: ContentKind.TYPED_MESSAGE,
        byteCount: 8n,
        chunkCount: 2,
      }),
    }
    agent.enqueue(start, frameReservation(start), h.now())
    await h.send("agent")
    expect(h.receive("client").map((entry) => entry.frame?.body.case)).toEqual(["bulkStart"])
    h.at(h.now() + defaultBudgets.creditDelayMs)
    client.advance(h.now())
    await h.send("client")
    const piece = {
      case: "bulkPiece" as const,
      value: create(BulkPieceSchema, { transferId: "agent-transfer", index: 0, offset: 0n, data: new Uint8Array(4) }),
    }
    agent.enqueue(piece, frameReservation(piece), h.now())
    await h.send("agent")
    expect(h.receive("client").map((entry) => entry.frame?.body.case)).toEqual(["bulkPiece"])

    await h.relay.agentClosed(agentIdentity("agent"), 1006)
    expect(h.close.filter((entry) => entry.id !== "agent")).toEqual([{ id: "client", code: 1012, reason: "EPOCH:agent-lost-transfer" }])
    expect(relayFailures(h.receive("sibling"))).toEqual([
      { requestID: siblingWaiting, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-lost: The machine could not take this request" },
    ])
    expect(sibling.state).toBe("established")

    const next = await h.attach("agent-2", "agent")
    const reopened = await h.attach("client-2")
    const after = h.request(reopened)
    await h.send("client-2")
    const [input, ...replayed] = dispatches(h, "agent-2")
    expect(replayed).toEqual([])
    if (!input) throw new Error("Missing replacement dispatch")
    await answer(h, "agent-2", next, input)
    expect(settled(h.receive("client-2"))).toEqual([expect.objectContaining({ requestID: after, status: "success" })])
    expect(h.close.filter((entry) => entry.id !== "agent" && entry.id !== "client")).toEqual([])
    h.relay.closeDevice()
    expect(h.relay.reservation.used).toBe(0)
  },
)

function bodies(received: ReturnType<Awaited<ReturnType<typeof harness>>["receive"]>) {
  return received
    .filter(({ frame }) => !(frame?.body.case === "control" && frame.body.value.kind.case === "credit"))
    .map(({ frame }) => frame?.body.case)
}

async function streamPiece(
  h: Awaited<ReturnType<typeof harness>>,
  agentName: string,
  agent: Connection,
  client: Connection,
  upstream: Extract<Decision, { type: "dispatch" }>,
  transferID: string,
) {
  agent.consume(LedgerClass.NORMAL, upstream.ordinal, h.now())
  const start = {
    case: "bulkStart" as const,
    value: create(BulkStartSchema, {
      requestId: upstream.requestID,
      transferId: transferID,
      operationId: upstream.operation.operationId,
      typeName: upstream.operation.resultType,
      contentKind: ContentKind.TYPED_MESSAGE,
      byteCount: 8n,
      chunkCount: 2,
    }),
  }
  agent.enqueue(start, frameReservation(start), h.now())
  await h.send(agentName)
  expect(bodies(h.receive("client"))).toEqual(["bulkStart"])
  h.at(h.now() + defaultBudgets.creditDelayMs)
  client.advance(h.now())
  await h.send("client")
  const piece = {
    case: "bulkPiece" as const,
    value: create(BulkPieceSchema, { transferId: transferID, index: 0, offset: 0n, data: new Uint8Array(4) }),
  }
  agent.enqueue(piece, frameReservation(piece), h.now())
  await h.send(agentName)
  expect(bodies(h.receive("client"))).toEqual(["bulkPiece"])
}

function consumeSettled(h: Awaited<ReturnType<typeof harness>>, connection: Connection, received: ReturnType<Awaited<ReturnType<typeof harness>>["receive"]>) {
  for (const { frame } of received)
    if (frame?.ledger === LedgerClass.NORMAL && (frame.body.case === "result" || frame.body.case === "control"))
      expect(connection.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, h.now())).not.toContainEqual(expect.objectContaining({ type: "closed" }))
}

async function subscribeSession(
  h: Awaited<ReturnType<typeof harness>>,
  agentName: string,
  agent: Connection,
  client: Connection,
  subscriptionID: string,
) {
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_1" } })
  const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
  const before = dispatches(h, agentName).length
  const requestID = client.request(
    operation.operationId,
    scope,
    encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope })),
    512,
    h.now(),
  ).requestID!
  await h.send("client")
  const input = dispatches(h, agentName)[before]
  if (!input) throw new Error("Missing subscription dispatch")
  const epoch = {
    case: "control" as const,
    value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope, sourceEpoch: "backend-epoch" } } }),
  }
  agent.enqueue(epoch, frameReservation(epoch), h.now())
  await h.send(agentName)
  agent.consume(LedgerClass.NORMAL, input.ordinal, h.now())
  agent.enqueue(
    {
      case: "result",
      value: create(ResultSchema, {
        requestId: input.requestID,
        operationId: operation.operationId,
        settlement: operation.settlement,
        outcome: {
          case: "success",
          value: {
            typeName: operation.resultType,
            payload: encodeStrict(
              event_subscribe_ResultSchema,
              create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless(subscriptionID) }),
            ),
          },
        },
      }),
    },
    512,
    h.now(),
  )
  await h.send(agentName)
  expect(agent.acceptSubscription(input.requestID, subscriptionID, scope, h.now(), "send", "backend-epoch")).toEqual([])
  const received = h.receive("client")
  expect(settled(received)).toContainEqual(expect.objectContaining({ requestID, status: "success" }))
  consumeSettled(h, client, received)
  expect(client.acceptSubscription(requestID, subscriptionID, scope, h.now(), "receive", "backend-epoch")).toEqual([])
  return requestID
}

test.each([
  ["session.todo.list", Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, "agent-lost: The machine could not take this request"],
  [
    "session.create",
    Connector_Error_code.CONNECTOR_ERROR_CODE_OUTCOME_UNKNOWN,
    "agent-lost: The machine disconnected after receiving this request",
  ],
] as const)(
  "an older agent lost mid-transfer of %s settles only that transfer on a negotiated browser, repeatedly, without replay",
  async (name, code, message) => {
    const h = await harness({ start: 1_000 })
    const client = await h.attach("client", "client", {}, undefined, true, true)
    const sibling = await h.attach("sibling", "client", {}, undefined, true, true)
    expect([client.transferAbort, h.relay.connection("client")!.transferAbort]).toEqual([true, true])
    const operation = operations.find((item) => item.diagnosticName === name)!
    const issue = () =>
      name === "session.create"
        ? client.request(
            operation.operationId,
            create(ScopeSchema, { target: { case: "workspace", value: "wsp_test" } }),
            encodeStrict(session_create_RequestSchema, create(session_create_RequestSchema, { payload: { id: encodeLossless("ses_new") } })),
            512,
            h.now(),
          ).requestID!
        : h.request(client)
    let agentName = "agent-0"
    let agent = await h.attach(agentName, "agent")
    expect([agent.transferAbort, h.relay.connection(agentName)!.transferAbort]).toEqual([false, false])
    await subscribeSession(h, agentName, agent, client, "sub_before")

    for (const round of [1, 2, 3]) {
      const before = dispatches(h, agentName).length
      const streaming = issue()
      const waiting = h.request(client)
      const siblingWaiting = h.request(sibling)
      await h.send("client")
      await h.send("sibling")
      const [upstream, ...others] = dispatches(h, agentName).slice(before)
      if (!upstream) throw new Error("Missing upstream dispatch")
      expect(others).toHaveLength(2)
      await streamPiece(h, agentName, agent, client, upstream, `agent-transfer-${round}`)

      await h.relay.agentClosed(agentIdentity(agentName), 1006)
      const received = h.receive("client")
      expect(relayFailures(received)).toEqual([
        { requestID: streaming, code, message },
        { requestID: waiting, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-lost: The machine could not take this request" },
      ])
      expect(received.flatMap((entry) => entry.decisions).filter((entry) => entry.type === "bulkComplete")).toEqual([])
      if (round === 1)
        expect(received.flatMap((entry) => entry.decisions)).toContainEqual({ type: "streamEnded", subscriptionID: "sub_before" })
      const siblingReceived = h.receive("sibling")
      expect(relayFailures(siblingReceived)).toEqual([
        { requestID: siblingWaiting, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-lost: The machine could not take this request" },
      ])
      consumeSettled(h, client, received)
      consumeSettled(h, sibling, siblingReceived)
      expect(h.close.filter((entry) => !entry.id.startsWith("agent-"))).toEqual([])
      expect([client.state, sibling.state]).toEqual(["established", "established"])

      h.at(h.now() + defaultBudgets.creditDelayMs)
      client.advance(h.now())
      await h.send("client")
      agentName = `agent-${round}`
      agent = await h.attach(agentName, "agent")
      expect(dispatches(h, agentName)).toEqual([])
    }

    await subscribeSession(h, agentName, agent, client, "sub_after")
    const after = h.request(client)
    await h.send("client")
    const [input, ...replayed] = dispatches(h, agentName).slice(1)
    if (!input) throw new Error("Missing replacement dispatch")
    expect(replayed).toEqual([])
    await answer(h, agentName, agent, input)
    expect(settled(h.receive("client"))).toEqual([expect.objectContaining({ requestID: after, status: "success" })])
    expect(h.close.filter((entry) => !entry.id.startsWith("agent-"))).toEqual([])
    h.relay.closeDevice()
    expect(h.relay.reservation.used).toBe(0)
  },
)

test("an older browser keeps a narrow terminal for an operation that already declares Connector_Error", async () => {
  const h = await harness({ start: 1_000 })
  const agent = await h.attach("agent", "agent")
  const client = await h.attach("client")
  expect([client.transferAbort, h.relay.connection("client")!.transferAbort]).toEqual([false, false])
  const operation = operations.find((item) => item.diagnosticName === "session.status")!
  const requestID = client.request(
    operation.operationId,
    create(ScopeSchema, { target: { case: "machine", value: {} } }),
    encodeStrict(session_status_RequestSchema, create(session_status_RequestSchema)),
    512,
    h.now(),
  ).requestID!
  const waiting = h.request(client)
  await h.send("client")
  const [upstream, ...others] = dispatches(h, "agent")
  if (!upstream) throw new Error("Missing upstream dispatch")
  expect(others).toHaveLength(1)
  await streamPiece(h, "agent", agent, client, upstream, "agent-transfer")

  await h.relay.agentClosed(agentIdentity("agent"), 1006)
  expect(relayFailures(h.receive("client"))).toEqual([
    { requestID, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-lost: The machine could not take this request" },
    { requestID: waiting, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-lost: The machine could not take this request" },
  ])
  expect(h.close.filter((entry) => entry.id !== "agent")).toEqual([])
  expect(client.state).toBe("established")
  h.relay.closeDevice()
  expect(h.relay.reservation.used).toBe(0)
})

test("relay-local withdrawals and duplicate acknowledgements need no agent slot under congestion", async () => {
  const h = await harness({ start: 1_000 })
  const agent = await h.attach("agent", "agent")
  const client = await h.attach("client")
  const busy = await h.attach("busy")
  await subscribeSession(h, "agent", agent, client, "sub_busy")
  for (let i = defaultBudgets.pendingRequests - 1; i >= 0; i--) h.request(busy)
  await h.send("busy")
  expect(h.relay.connection("agent")!.requestSlots).toBe(0)
  const operation = operations.find((item) => item.diagnosticName === "event.unsubscribe")!
  for (let i = 0; i < 2; i++) {
    const requestID = client.request(
      operation.operationId,
      create(ScopeSchema, { target: { case: "session", value: "ses_1" } }),
      encodeStrict(event_unsubscribe_RequestSchema, create(event_unsubscribe_RequestSchema, { subscriptionId: "sub_busy" })),
      512,
      h.now(),
    ).requestID!
    await h.send("client")
    expect(settled(h.receive("client"))).toEqual([expect.objectContaining({ requestID, status: "success" })])
    expect(h.relay.connection("agent")!.requestSlots).toBe(0)
  }
  const received = dispatches(h, "agent")
  expect(agent.state).toBe("established")
  expect(received.filter((entry) => entry.operation.diagnosticName === "session.todo.list")).toHaveLength(defaultBudgets.pendingRequests)
  expect(received.filter((entry) => entry.operation.diagnosticName === "event.unsubscribe")).toEqual([])
  const snapshots = h.collected.get("agent")!.flatMap(({ frame }) =>
    frame?.body.case === "control" && frame.body.value.kind.case === "subscriptionSnapshot"
      ? [frame.body.value.kind.value.sessionIds] : [],
  )
  expect(snapshots.at(-1)).toEqual([])
  expect(h.close).toEqual([])
  h.relay.closeDevice()
  expect(h.relay.reservation.used).toBe(0)
})

test("an unsubscribe held through the reconnect window settles once on the replacement agent", async () => {
  const h = await harness({ start: 1_000 })
  await h.attach("agent", "agent")
  const client = await h.attach("client")
  h.at(10_000)
  await h.relay.agentClosed(agentIdentity("agent"))
  h.at(10_400)
  const operation = operations.find((item) => item.diagnosticName === "event.unsubscribe")!
  const requestID = client.request(
    operation.operationId,
    create(ScopeSchema, { target: { case: "session", value: "ses_1" } }),
    encodeStrict(event_unsubscribe_RequestSchema, create(event_unsubscribe_RequestSchema, { subscriptionId: "sub_1" })),
    512,
    h.now(),
  ).requestID!
  await h.send("client")
  h.at(10_400 + defaultBudgets.creditDelayMs)
  h.relay.sweep()
  expect(settled(h.receive("client"))).toEqual([])

  h.at(11_000)
  await h.attach("agent-2", "agent")
  expect(settled(h.receive("client"))).toEqual([expect.objectContaining({ requestID, status: "success" })])
  expect(dispatches(h, "agent-2")).toEqual([])
  expect(h.close.filter((entry) => entry.id === "client")).toEqual([])
  expect(client.state).toBe("established")
})

test("a subscription result without a backend epoch settles typed, keeps both legs, and returns the agent's request slot", async () => {
  const h = await harness()
  const agent = await h.attach("agent", "agent")
  const client = await h.attach("client")
  const slots = h.relay.connection("agent")!.requestSlots
  const scope = create(ScopeSchema, { target: { case: "session", value: "ses_1" } })
  const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
  const subscribe = () =>
    client.request(
      operation.operationId,
      scope,
      encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope })),
      512,
      h.now(),
    ).requestID!
  const accept = (input: Extract<Decision, { type: "dispatch" }>, subscriptionID: string) =>
    agent.enqueue(
      {
        case: "result",
        value: create(ResultSchema, {
          requestId: input.requestID,
          operationId: operation.operationId,
          settlement: operation.settlement,
          outcome: {
            case: "success",
            value: {
              typeName: operation.resultType,
              payload: encodeStrict(
                event_subscribe_ResultSchema,
                create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless(subscriptionID) }),
              ),
            },
          },
        }),
      },
      512,
      h.now(),
    )

  const orphan = subscribe()
  await h.send("client")
  const [first] = dispatches(h, "agent")
  if (!first) throw new Error("Missing subscription dispatch")
  accept(first, "orphan")
  await h.send("agent")
  expect(relayFailures(h.receive("client"))).toEqual([
    {
      requestID: orphan,
      code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE,
      message: "backend-epoch-missing: The machine could not take this request",
    },
  ])
  expect(h.close).toEqual([])
  expect(h.relay.connection("agent")!.requestSlots).toBe(slots)

  const retry = subscribe()
  await h.send("client")
  const second = dispatches(h, "agent")[1]
  if (!second) throw new Error("Missing retried subscription dispatch")
  const epoch = {
    case: "control" as const,
    value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope, sourceEpoch: "backend-epoch" } } }),
  }
  agent.enqueue(epoch, frameReservation(epoch), h.now())
  await h.send("agent")
  accept(second, "accepted")
  await h.send("agent")
  expect(settled(h.receive("client"))).toContainEqual(expect.objectContaining({ requestID: retry, status: "success" }))
  expect(h.close).toEqual([])
  expect(agent.state).toBe("established")
  expect(client.state).toBe("established")
})

test("requests beyond the agent's pending-request budget wait for a free slot instead of closing the browser", async () => {
  const h = await harness({ start: 1_000 })
  const agent = await h.attach("agent", "agent")
  const first = await h.attach("first")
  const second = await h.attach("second")
  const filling = Array.from({ length: defaultBudgets.pendingRequests }, () => h.request(first))
  for (let round = 0; round < 4; round++) {
    await h.send("first")
    h.at(h.now() + defaultBudgets.creditDelayMs)
    h.relay.sweep()
    h.receive("first")
    for (const input of dispatches(h, "agent").slice(-defaultBudgets.pendingRequests))
      if (agent.ledger(LedgerClass.NORMAL).consumed < input.ordinal) agent.consume(LedgerClass.NORMAL, input.ordinal, h.now())
    await h.send("agent")
  }
  expect(dispatches(h, "agent")).toHaveLength(filling.length)
  expect(h.relay.connection("agent")!.requestSlots).toBe(0)

  const waiting = h.request(second)
  await h.send("second")
  expect(settled(h.receive("second"))).toEqual([])
  expect(dispatches(h, "agent")).toHaveLength(filling.length)

  const [oldest] = dispatches(h, "agent")
  if (!oldest) throw new Error("Missing dispatch")
  agent.enqueue(h.result(oldest), 512, h.now())
  await h.send("agent")
  expect(settled(h.receive("first"))).toEqual([expect.objectContaining({ requestID: filling[0], status: "success" })])
  const forwarded = dispatches(h, "agent")
  expect(forwarded).toHaveLength(filling.length + 1)
  const last = forwarded.at(-1)!
  agent.consume(LedgerClass.NORMAL, last.ordinal, h.now())
  agent.enqueue(h.result(last), 512, h.now())
  await h.send("agent")
  expect(settled(h.receive("second"))).toEqual([expect.objectContaining({ requestID: waiting, status: "success" })])
  expect(h.close).toEqual([])
  expect(second.state).toBe("established")
})

test("reconnect admits a parked burst without blocking the replacement agent's first result", async () => {
  const h = await harness({ start: 1_000 })
  await h.attach("agent", "agent")
  const first = await h.attach("first")
  const second = await h.attach("second")
  await h.relay.agentClosed(agentIdentity("agent"))

  const filling = Array.from({ length: defaultBudgets.pendingRequests }, () => h.request(first))
  const waiting = h.request(second)
  await h.send("first")
  await h.send("second")
  expect(settled(h.receive("first"))).toEqual([])
  expect(settled(h.receive("second"))).toEqual([])

  const replacement = await h.attach("replacement", "agent")
  const initial = dispatches(h, "replacement")
  expect(initial).toHaveLength(filling.length)
  expect(h.relay.connection("replacement")!.requestSlots).toBe(0)
  const [firstInput] = initial
  if (!firstInput) throw new Error("Missing first replacement dispatch")
  replacement.enqueue(h.result(firstInput), 512, h.now())
  await h.send("replacement")
  expect(settled(h.receive("first"))).toContainEqual(expect.objectContaining({ requestID: filling[0], status: "success" }))

  const forwarded = dispatches(h, "replacement")
  expect(forwarded).toHaveLength(filling.length + 1)
  replacement.enqueue(h.result(forwarded.at(-1)!), 512, h.now())
  await h.send("replacement")
  expect(settled(h.receive("second"))).toContainEqual(expect.objectContaining({ requestID: waiting, status: "success" }))
  expect(h.close.filter((entry) => entry.id !== "agent")).toEqual([])
})

test("a new bulk declaration waits for downstream terminal handoff while a sibling RPC settles", async () => {
  const h = await harness({ start: 1_000 })
  const agent = await h.attach("agent", "agent")
  const browser = await h.attach("browser")
  const sibling = await h.attach("sibling")
  const transferSlots: number = defaultBudgets.transfers
  for (let count = 0; count <= transferSlots; count++) h.request(browser)
  const siblingRequest = h.request(sibling)
  await h.send("browser")
  await h.send("sibling")
  const requests = dispatches(h, "agent")
  const [firstInput] = requests
  if (!firstInput) throw new Error("Missing first bulk dispatch")
  const body = h.result(firstInput)
  if (body.case !== "result" || body.value.outcome.case !== "success") throw new Error("Missing typed payload")
  const payload = body.value.outcome.value.payload
  const start = (index: number) => {
    const input = requests[index]
    if (!input) throw new Error("Missing bulk dispatch")
    const declaration = { case: "bulkStart" as const, value: create(BulkStartSchema, {
      requestId: input.requestID, transferId: `transfer-${index}`, operationId: input.operation.operationId,
      typeName: input.operation.resultType, contentKind: ContentKind.TYPED_MESSAGE, byteCount: BigInt(payload.length), chunkCount: 1,
    }) }
    expect(agent.enqueue(declaration, frameReservation(declaration), h.now())).toEqual([])
  }
  for (let index = 0; index < transferSlots; index++) start(index)
  await h.send("agent")
  expect(bodies(h.receive("browser"))).toEqual(["bulkStart", "bulkStart"])

  const piece = { case: "bulkPiece" as const, value: create(BulkPieceSchema, { transferId: "transfer-0", index: 0, offset: 0n, data: payload }) }
  const end = { case: "bulkEnd" as const, value: create(BulkEndSchema, {
    transferId: "transfer-0", byteCount: BigInt(payload.length), outcome: { case: "success", value: {} },
  }) }
  for (const frame of [piece, end]) expect(agent.enqueue(frame, frameReservation(frame), h.now())).toEqual([])
  const held: Promise<void>[] = []
  handoffBinary(agent, (bytes) => { held.push(h.relay.handleAgentMessage("agent", bytes.slice().buffer)) }, h.now())
  start(transferSlots)
  handoffBinary(agent, (bytes) => { held.push(h.relay.handleAgentMessage("agent", bytes.slice().buffer)) }, h.now())

  await answer(h, "agent", agent, requests.at(-1)!)
  expect(settled(h.receive("sibling"))).toContainEqual(expect.objectContaining({ requestID: siblingRequest, status: "success" }))
  expect(bodies(h.receive("browser"))).toEqual([])
  expect(h.close).toEqual([])

  h.at(h.now() + defaultBudgets.creditDelayMs)
  browser.advance(h.now())
  await h.send("browser")
  await Promise.all(held)
  expect(bodies(h.receive("browser"))).toEqual(["bulkPiece", "bulkEnd", "bulkStart"])
  expect(h.close).toEqual([])
})
