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
} from "../../../apps/shared/src/protocol/v5"
import type { Connection, Decision } from "../../../apps/shared/src/protocol/v5/connection"
import { defaultBudgets } from "../../../apps/shared/src/protocol/v5/connection"
import { frameReservation } from "../../../apps/shared/src/remote/index"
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
