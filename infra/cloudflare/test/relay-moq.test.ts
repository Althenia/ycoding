import { expect, jest, test } from "bun:test"
import {
  ControlSchema,
  EventRecordSchema,
  PublicEventSchema,
  ResultSchema,
  ScopeSchema,
  StatusSchema,
  PeerRole,
  create,
  dots_attach_RequestSchema,
  dots_detach_RequestSchema,
  dots_get_RequestSchema,
  dots_get_ResultSchema,
  dots_remove_RequestSchema,
  dots_resume_RequestSchema,
  dots_set_RequestSchema,
  dots_threads_RequestSchema,
  encodeLossless,
  encodeStrict,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
  operations,
  session_list_RequestSchema,
  session_list_ResultSchema,
  type Frame,
} from "../../../apps/shared/src/protocol/v5"
import { defaultBudgets, type Decision } from "../../../apps/shared/src/protocol/v5/connection"
import { RemoteLimits, frameReservation, handoffBinary } from "../../../apps/shared/src/remote/index"
import { attachmentBytes, attachmentLimitBytes, closeDelayMs } from "../src/relay/binary-adapter"
import { moqSubprotocol, withDevice, type DeviceFixture, type DevicePeer } from "./support/device-relay"

const sessionScope = create(ScopeSchema, { target: { case: "session", value: "ses_moq" } })
const machineScope = create(ScopeSchema, { target: { case: "machine", value: {} } })

test("a v5 relay socket without exactly the MoQ subprotocol is refused before a socket exists", async () => {
  await withDevice(async (d) => {
    for (const protocol of [null, "", "qmux-01.moqt-15", "moqt-16", `${moqSubprotocol}, qmux-01.moqt-15`]) {
      const response = await d.agent.open(60_000, { protocol })
      expect(response.status).toBe(400)
      expect(response.headers.get("sec-websocket-protocol")).toBeNull()
    }
    expect(d.sockets()).toEqual([])
    expect((await d.agent.open(60_000)).status).toBe(101)
    expect(d.sockets()).toHaveLength(1)
    expect(d.closed).toEqual([])
  })
})

test("requests, results and event batches cross the relay as MoQ objects on both legs", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.client.open(60_000)
    const listed = request(d.client, "session.list", machineScope, encodeStrict(session_list_RequestSchema, create(session_list_RequestSchema, { query: {} })))
    await d.client.exchange()
    await d.agent.exchange()
    const list = take(d.agent, "dispatch", "session.list")
    await d.agent.send(result(list, encodeStrict(session_list_ResultSchema, create(session_list_ResultSchema, { data: { data: { items: [] }, cursor: {} } }))))
    await d.client.settle(2)
    expect(d.client.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: listed, status: "success" }))

    const source = "backend-epoch"
    const subscribed = request(d.client, "event.subscribe", sessionScope,
      encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope: sessionScope })))
    await d.client.exchange()
    await d.agent.exchange()
    const subscription = take(d.agent, "dispatch", "event.subscribe")
    await d.agent.send({ case: "control", value: create(ControlSchema, {
      kind: { case: "resyncRequired", value: { scope: sessionScope, sourceEpoch: source } },
    }) })
    await d.agent.send(result(subscription, encodeStrict(event_subscribe_ResultSchema,
      create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless("sub_moq") }))))
    expect(d.agent.connection.acceptSubscription(subscription.requestID, "sub_moq", sessionScope, performance.now(), "send", source)).toEqual([])
    await d.client.settle(2)
    expect(d.client.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: subscribed, status: "success" }))
    expect(d.client.connection.acceptSubscription(subscribed, "sub_moq", sessionScope, performance.now(), "receive", source)).toEqual([])

    for (const id of ["evt_1", "evt_2"])
      d.agent.connection.enqueueEvent(create(EventRecordSchema, {
        eventId: id,
        createdMs: 1n,
        event: {
          typeName: PublicEventSchema.typeName,
          payload: encodeStrict(PublicEventSchema, create(PublicEventSchema, {
            kind: { case: "catalogUpdated", value: { id: encodeLossless(id), created: 1, type: 1, data: {} } },
          })),
        },
      }), { subscriptionID: "sub_moq", scope: sessionScope, sourceEpoch: source }, performance.now())
    await d.advance(defaultBudgets.interactiveCoalesceMs)
    await d.agent.settle(2)
    await d.client.settle(2)
    expect(d.client.decisions.filter((entry) => entry.type === "events").map((entry) => entry.subscriptionID)).toEqual(["sub_moq"])
    expect(d.client.frames.filter((frame) => frame.body.case === "eventBatch")).toHaveLength(1)
    expect(d.closed).toEqual([])
    expect([d.agent.moq, d.client.moq]).toEqual([{ closes: [], failures: [] }, { closes: [], failures: [] }])
    for (const peer of [d.agent, d.client]) expectBounded(peer)
  })
})

test("hibernation restores both carriers and continues session.list on the original sockets", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.client.open(60_000)
    await d.agent.settle(2)
    await d.client.settle(2)
    const saved = [d.agent.attachment(), d.client.attachment()]
    for (const attachment of saved) expect(attachment).toMatchObject({ carrier: expect.anything(), peer: expect.anything(), device: expect.anything() })
    const epochs = [d.agent.connection.connectionEpoch, d.client.connection.connectionEpoch]

    for (let wake = 0; wake < 2; wake++) {
      d.hibernate()
      const listed = request(d.client, "session.list", machineScope, encodeStrict(session_list_RequestSchema, create(session_list_RequestSchema, { query: {} })))
      await d.client.exchange()
      await d.agent.exchange()
      const list = take(d.agent, "dispatch", "session.list")
      await d.agent.send(result(list, encodeStrict(session_list_ResultSchema, create(session_list_ResultSchema, { data: { data: { items: [] }, cursor: {} } }))))
      // Credit is coalesced on each leg and its receipt rides the agent's next ping; the relay snapshot exists
      // only once every forward and grant has settled.
      for (const delay of [defaultBudgets.creditDelayMs, defaultBudgets.creditDelayMs, defaultBudgets.pingIntervalMs]) {
        await d.advance(delay)
        await d.client.settle(2)
        await d.agent.settle(2)
      }
      expect(d.closed).toEqual([])
      expect(d.agent.attachment()).toHaveProperty("peer")
      expect(d.client.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: listed, status: "success" }))
      expect(d.agent.attachment()).not.toEqual(saved[0])
    }
    expect([d.agent.connection.connectionEpoch, d.client.connection.connectionEpoch]).toEqual(epochs)
    expect(d.closed).toEqual([])
    expect(d.sockets()).toEqual([d.agent.socket, d.client.socket])
    expect([d.agent.moq, d.client.moq]).toEqual([{ closes: [], failures: [] }, { closes: [], failures: [] }])
    for (const peer of [d.agent, d.client]) expectBounded(peer)
  })
})

test("a partially received object keeps the relay awake until it completes", async () => {
  await withDevice(async (d) => {
    await openSettled(d)
    const messages = splitStatus(d.agent)
    await d.agent.deliver(messages.slice(0, 1))
    expect(d.agent.attachment()).toMatchObject({ carrier: { pending: true } })
    expect(d.agent.attachment()).not.toHaveProperty("peer")
    expect(jest.getTimerCount()).toBeGreaterThan(0)
    await d.agent.deliver(messages.slice(1))
    expect(d.agent.attachment()).toMatchObject({ carrier: { pending: false } })
    await d.client.settle(2)
    expect(d.controls).toContain("status")
    expect(d.closed).toEqual([])
  })
})

test("a wake that finds a partially received object closes the device's sockets with 1012", async () => {
  await withDevice(async (d) => {
    await openSettled(d)
    const messages = splitStatus(d.agent)
    await d.agent.deliver(messages.slice(0, 1))
    d.hibernate()
    expect(d.agent.closes).toEqual([{ code: 1012, reason: "EPOCH" }])
    expect(d.client.closes).toEqual([{ code: 1012, reason: "EPOCH" }])
    await d.agent.deliver(messages.slice(1))
    expect(d.agent.closes).toEqual([{ code: 1012, reason: "EPOCH" }])
    const presence = await d.fetch(new Request("https://relay.internal/_ycoding/v5/presence", { headers: { "x-ycoding-internal": "1" } }))
    expect(await presence.json()).toEqual({ online: false })
  })
})

test("a relay snapshot that does not fit beside the carrier state degrades to a 1012 wake instead of an oversized attachment", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.client.open(60_000)
    await d.agent.send({ case: "control", value: create(ControlSchema, {
      kind: { case: "status", value: create(StatusSchema, { running: Array.from({ length: 128 }, (_, index) => `ses_${String(index).padStart(160, "0")}`) }) },
    }) })
    await d.client.settle(2)
    await d.agent.settle(2)
    expect(d.closed).toEqual([])
    for (const peer of [d.agent, d.client]) {
      expectBounded(peer)
      const attachment = peer.attachment()
      expect(attachment).toMatchObject({ identity: expect.anything(), carrier: expect.anything() })
      expect(attachment).not.toHaveProperty("peer")
      expect(attachment).not.toHaveProperty("device")
    }
    d.hibernate()
    expect(d.agent.closes).toEqual([{ code: 1012, reason: "EPOCH" }])
    expect(d.client.closes).toEqual([{ code: 1012, reason: "EPOCH" }])
  })
})

test("carrier failures send the QMux close first and close the WebSocket with the v5 lifecycle code", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000, { handshake: false })
    await d.agent.deliver(["not a QMux record"])
    expect(d.agent.closes).toEqual([])
    await d.agent.exchange()
    expect(d.agent.moq.closes).toEqual([{ code: 1008, reason: "MALFORMED" }])
    await d.advance(closeDelayMs)
    expect(d.agent.closes).toEqual([{ code: 1008, reason: "MALFORMED" }])

    await d.client.open(60_000)
    await d.client.deliver([Uint8Array.of(0xff, 0xff, 0xff, 0xff)])
    expect(d.client.closes).toEqual([])
    await d.client.exchange()
    expect(d.client.moq.closes).toEqual([{ code: 1002, reason: "MALFORMED" }])
    await d.advance(closeDelayMs)
    expect(d.client.closes).toEqual([{ code: 1002, reason: "MALFORMED" }])
  })
})

test("a peer MoQ close is handled as that WebSocket close", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.client.open(60_000)
    await d.agent.deliver(d.agent.carrier.close(4409, "DIRECTION"))
    await d.advance(closeDelayMs)
    expect(d.agent.closes).toEqual([{ code: 4409, reason: "DIRECTION" }])
    const presence = async () =>
      (await d.fetch(new Request("https://relay.internal/_ycoding/v5/presence", { headers: { "x-ycoding-internal": "1" } }))).json()
    expect(await presence()).toEqual({ online: true })
    await d.advance(RemoteLimits.agentOfflineConfirmMs)
    expect(await presence()).toEqual({ online: false })
    expect(d.client.closes).toEqual([])
  })
})

test("a dots.get request and its result round-trip agent and browser through both MoQ legs", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.client.open(60_000)
    const requested = request(d.client, "dots.get", machineScope, encodeStrict(dots_get_RequestSchema, create(dots_get_RequestSchema)))
    await d.client.exchange()
    await d.agent.exchange()
    const dispatch = take(d.agent, "dispatch", "dots.get")
    expect(dispatch.request.scope?.target.case).toBe("machine")
    const status = encodeStrict(dots_get_ResultSchema, create(dots_get_ResultSchema, {
      data: { access: { enabled: true, revision: 3n }, configuration: { ready: true }, connection: { state: 1 } },
    }))
    await d.agent.send(result(dispatch, status))
    await d.client.settle(2)
    expect(d.client.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: requested, status: "success" }))
    const delivered = d.client.frames.find((frame) => frame.body.case === "result" && frame.body.value.requestId === requested)
    expect(delivered?.body.case === "result" && delivered.body.value.outcome.case === "success" && delivered.body.value.outcome.value.payload).toEqual(status)
    expect(d.closed).toEqual([])
    expect([d.agent.moq, d.client.moq]).toEqual([{ closes: [], failures: [] }, { closes: [], failures: [] }])
  })
})

test("the MoQ legs forward exactly the sessionless Dots operations and refuse server-only Dots operations", async () => {
  await withDevice(async (d) => {
    const dots = operations.filter((operation) => operation.diagnosticName.startsWith("dots."))
    expect(dots.filter((operation) => operation.roles.includes(PeerRole.REMOTE_CLIENT)).map((operation) => operation.diagnosticName).sort())
      .toEqual(["dots.attach", "dots.detach", "dots.get", "dots.remove", "dots.set"])
    await d.agent.open(60_000)
    await d.client.open(60_000)
    for (const [name, payload] of [
      ["dots.set", encodeStrict(dots_set_RequestSchema, create(dots_set_RequestSchema, { payload: { enabled: true, expectedRevision: 0n } }))],
      ["dots.attach", encodeStrict(dots_attach_RequestSchema, create(dots_attach_RequestSchema, { payload: { replaceOthers: false } }))],
      ["dots.detach", encodeStrict(dots_detach_RequestSchema, create(dots_detach_RequestSchema, { payload: {} }))],
      ["dots.remove", encodeStrict(dots_remove_RequestSchema, create(dots_remove_RequestSchema, { payload: {} }))],
    ] as const) {
      request(d.client, name, machineScope, payload)
      await d.client.exchange()
      await d.agent.exchange()
      expect(take(d.agent, "dispatch", name).request.payload).toEqual(payload)
    }
    // A browser that claims a server-only Dots operation is closed by the relay; the agent never sees it.
    for (const [index, name] of ["dots.threads", "dots.resume"].entries()) {
      const forged = operations.map((operation) => operation.diagnosticName === name
        ? { ...operation, roles: [...operation.roles, PeerRole.REMOTE_CLIENT] }
        : operation)
      const browser = d.peer("client", `forged-${index}`, forged)
      await browser.open(60_000)
      const empty = name === "dots.threads"
        ? encodeStrict(dots_threads_RequestSchema, create(dots_threads_RequestSchema))
        : encodeStrict(dots_resume_RequestSchema, create(dots_resume_RequestSchema))
      request(browser, name, create(ScopeSchema, { target: { case: "location", value: encodeLossless("loc") } }), empty)
      await browser.exchange()
      await browser.exchange()
      expect(browser.moq.closes).toEqual([{ code: 1002, reason: "MALFORMED" }])
      await d.advance(closeDelayMs)
      expect(browser.closes).toEqual([{ code: 1002, reason: "MALFORMED" }])
      await d.agent.exchange()
      expect(d.agent.decisions.filter((entry) => entry.type === "dispatch")).toEqual([])
    }
    expect(d.agent.closes).toEqual([])
    expect(d.client.closes).toEqual([])
  })
})

async function openSettled(d: DeviceFixture) {
  await d.agent.open(60_000)
  await d.client.open(60_000)
  await d.agent.settle(2)
  await d.client.settle(2)
  expect(d.agent.attachment()).toMatchObject({ peer: expect.anything(), carrier: { pending: false } })
}

/** A Status larger than one QMux record, handed to the agent's carrier as several WebSocket messages. */
function splitStatus(agent: DevicePeer) {
  const body: Frame["body"] = { case: "control", value: create(ControlSchema, {
    kind: { case: "status", value: create(StatusSchema, { running: Array.from({ length: 128 }, (_, index) => `ses_${String(index).padStart(160, "0")}`) }) },
  }) }
  expect(agent.connection.enqueue(body, frameReservation(body), performance.now())).toEqual([])
  const messages: Uint8Array[] = []
  handoffBinary(agent.connection, (bytes) => messages.push(...agent.carrier.send(bytes)), performance.now())
  expect(messages.length).toBeGreaterThan(1)
  return messages
}

function request(peer: DevicePeer, name: string, scope: typeof sessionScope, payload: Uint8Array) {
  const operation = operations.find((item) => item.diagnosticName === name)!
  const requested = peer.connection.request(operation.operationId, scope, payload, payload.length + 512, performance.now())
  expect(requested.decisions).toEqual([])
  return requested.requestID!
}

function take(peer: DevicePeer, type: "dispatch", name: string) {
  const index = peer.decisions.findIndex((entry) => entry.type === type && entry.operation.diagnosticName === name)
  expect(index).toBeGreaterThanOrEqual(0)
  return peer.decisions.splice(index, 1)[0] as Extract<Decision, { type: "dispatch" }>
}

function result(dispatch: Extract<Decision, { type: "dispatch" }>, payload: Uint8Array): Frame["body"] {
  return {
    case: "result",
    value: create(ResultSchema, {
      requestId: dispatch.requestID,
      operationId: dispatch.operation.operationId,
      settlement: dispatch.operation.settlement,
      outcome: { case: "success", value: { typeName: dispatch.operation.resultType, payload } },
    }),
  }
}

function expectBounded(peer: DevicePeer) {
  expect(peer.attachments.length).toBeGreaterThan(0)
  for (const attachment of peer.attachments) expect(attachmentBytes(attachment)).toBeLessThanOrEqual(attachmentLimitBytes)
}
