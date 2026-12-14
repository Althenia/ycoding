import { expect, test } from "bun:test"
import {
  create,
  encodeLossless,
  encodeStrict,
  ControlSchema,
  EventRecordSchema,
  LedgerClass,
  PublicEventSchema,
  ResultSchema,
  ScopeSchema,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
  operations,
} from "../../../apps/shared/src/protocol/v5"
import type { Connection } from "../../../apps/shared/src/protocol/v5/connection"
import { defaultBudgets } from "../../../apps/shared/src/protocol/v5/connection"
import { MOQ_PUBLISH_DONE_TOO_FAR_BEHIND } from "../../../apps/shared/src/protocol/v5/moq"
import { frameReservation, handoffBinary } from "../../../apps/shared/src/remote/index"
import { withDevice } from "./support/device-relay"
import { harness } from "./support/relay"

type Harness = Awaited<ReturnType<typeof harness>>

function crediting(h: Harness) {
  return (peer: Connection, name: string) => {
    const received = h.receive(name)
    for (const item of received)
      if (
        item.frame?.ledger === LedgerClass.NORMAL &&
        !(item.frame.body.case === "control" && item.frame.body.value.kind.case === "resyncRequired")
      )
        peer.consume(LedgerClass.NORMAL, item.frame.deliveryOrdinal, h.now())
    return received
  }
}

async function subscribed(h: Harness) {
  const agent = await h.attach("agent", "agent")
  const healthy = await h.attach("healthy")
  const slow = await h.attach("slow")
  const receive = crediting(h)
  const source = "backend-epoch"
  const target = create(ScopeSchema, { target: { case: "session", value: "ses_busy" } })
  const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
  const subscribe = async (peer: Connection, name: string, announce: boolean) => {
    const request = peer.request(
      operation.operationId,
      target,
      encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope: target })),
      512,
      h.now(),
    ).requestID!
    await h.send(name)
    const input = receive(agent, "agent").flatMap((entry) => entry.decisions).find((entry) => entry.type === "dispatch")
    if (input?.type !== "dispatch") throw new Error("Missing subscription request")
    if (announce) {
      const body = {
        case: "control" as const,
        value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope: target, sourceEpoch: source } } }),
      }
      agent.enqueue(body, frameReservation(body), h.now())
      await h.send("agent")
    }
    const body = {
      case: "result" as const,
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
              create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless("shared") }),
            ),
          },
        },
      }),
    }
    agent.enqueue(body, frameReservation(body), h.now())
    await h.send("agent")
    agent.acceptSubscription(input.requestID, "shared", target, h.now(), "send", source)
    receive(peer, name)
    peer.acceptSubscription(request, "shared", target, h.now(), "receive", source)
  }
  await subscribe(healthy, "healthy", true)
  await subscribe(slow, "slow", false)
  for (const time of [1, 2, 3].map((hop) => hop * defaultBudgets.creditDelayMs)) {
    h.at(time)
    for (const [name, peer] of [["agent", agent], ["healthy", healthy], ["slow", slow]] as const) {
      peer.advance(time)
      await h.send(name)
    }
    h.relay.sweep()
    receive(agent, "agent")
    receive(healthy, "healthy")
    receive(slow, "slow")
  }
  return { agent, healthy, slow, receive, target, source }
}

test("one event subscriber that withholds credit is closed before the agent's delivery budget runs out", async () => {
  const h = await harness({ start: 0 })
  const s = await subscribed(h)
  const event = create(EventRecordSchema, {
    eventId: "evt_1",
    createdMs: 1n,
    event: {
      typeName: PublicEventSchema.typeName,
      payload: encodeStrict(
        PublicEventSchema,
        create(PublicEventSchema, {
          kind: { case: "catalogUpdated", value: { id: encodeLossless("evt_1"), created: 1, type: 1, data: {} } },
        }),
      ),
    },
  })
  h.at(1_000)
  s.agent.enqueueEvent(event, { subscriptionID: "shared", scope: s.target, sourceEpoch: s.source }, h.now())
  h.at(1_000 + defaultBudgets.interactiveCoalesceMs)
  s.agent.advance(h.now())
  const wire: Uint8Array[] = []
  handoffBinary(s.agent, (bytes) => wire.push(bytes), h.now())
  h.at(h.now() + 20)
  for (const bytes of wire) await h.relay.handleAgentMessage("agent", bytes.slice().buffer)
  const delivered = s.receive(s.healthy, "healthy").flatMap((entry) => entry.decisions).find((entry) => entry.type === "events")
  if (delivered?.type !== "events") throw new Error("Missing healthy delivery")
  s.healthy.consume(LedgerClass.EVENT, delivered.ordinal!, h.now())
  s.receive(s.slow, "slow")

  for (let time = h.now() + 5; time <= 1_000 + defaultBudgets.deliveryTimeoutMs * 2; time += 5) {
    h.at(time)
    for (const [name, peer] of [["agent", s.agent], ["healthy", s.healthy]] as const) {
      peer.advance(time)
      await h.send(name)
    }
    h.relay.sweep()
    s.receive(s.agent, "agent")
    s.receive(s.healthy, "healthy")
  }

  expect(s.agent.state).toBe("established")
  expect(s.healthy.state).toBe("established")
  expect(h.close.map((entry) => entry.id)).toEqual(["slow"])
  expect(s.agent.ledger(LedgerClass.EVENT).handedBytes).toBe(0)
})

test("a browser that withholds credit for its own read result never closes the agent", async () => {
  const h = await harness({ start: 0 })
  const agent = await h.attach("agent", "agent")
  const slow = await h.attach("slow")
  const receive = crediting(h)
  h.request(slow)
  await h.send("slow")
  const dispatch = receive(agent, "agent").flatMap((entry) => entry.decisions).find((entry) => entry.type === "dispatch")
  if (dispatch?.type !== "dispatch") throw new Error("Missing dispatch")
  agent.enqueue(h.result(dispatch), 512, h.now())
  await h.send("agent")
  h.receive("slow")

  for (let time = 5; time <= defaultBudgets.deliveryTimeoutMs * 2; time += 5) {
    h.at(time)
    agent.advance(time)
    await h.send("agent")
    h.relay.sweep()
    receive(agent, "agent")
  }

  expect(agent.state).toBe("established")
  expect(h.close.map((entry) => entry.id)).toEqual(["slow"])
  expect(agent.ledger(LedgerClass.NORMAL).handedBytes).toBe(0)
})

test("a tracks browser that accumulates queued bytes beyond the per-track cap receives TOO_FAR_BEHIND alone", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const healthy = d.peer("client", "healthy", operations, "tracks")
    const slow = d.peer("client", "slow", operations, "tracks")
    await agent.open(120_000)
    await healthy.open(120_000)
    await slow.open(120_000)

    const track = "session/ses_busy/live"
    const healthyReq = await healthy.subscribeTrack(track)
    await agent.exchange()
    const upstream = agent.trackEvents.find((event) => event.type === "subscribe")
    if (upstream?.type !== "subscribe") throw new Error("Missing upstream subscribe")
    await agent.acceptTrack(upstream.requestID)
    await healthy.exchange()
    const slowReq = await slow.subscribeTrack(track)
    await slow.exchange()
    expect(slow.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: slowReq, track }))

    const chunk = new Uint8Array(60_000).fill(0x41)
    for (let index = 0; index < 60; index++) {
      await agent.sendOnTrack(upstream.requestID, chunk, { subgroup: 0, priority: 1 })
      await healthy.exchange()
      await agent.exchange()
    }

    await slow.exchange()
    expect(slow.trackEvents).toContainEqual(
      expect.objectContaining({
        type: "publishDone",
        requestID: slowReq,
        track,
        code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
      }),
    )
    expect(slow.closes).toEqual([])
    expect(slow.connection.state).toBe("established")

    const after = new Uint8Array([1, 2, 3, 4])
    await agent.sendOnTrack(upstream.requestID, after, { subgroup: 0, priority: 1 })
    await healthy.exchange()
    expect(healthy.trackFrames.at(-1)?.bytes).toEqual(after)
    expect(healthy.trackEvents.filter((event) => event.type === "publishDone" && event.requestID === healthyReq)).toEqual([])
    expect(agent.trackEvents.filter((event) => event.type === "unsubscribe")).toEqual([])
    expect(d.closed).toEqual([])
    expect(agent.connection.state).toBe("established")
    expect(healthy.connection.state).toBe("established")
  })
})

test("a tracks browser that stalls past half the delivery timeout receives TOO_FAR_BEHIND alone on sweep", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const healthy = d.peer("client", "healthy", operations, "tracks")
    const slow = d.peer("client", "slow", operations, "tracks")
    await agent.open(120_000)
    await healthy.open(120_000)
    await slow.open(120_000)

    const track = "session/ses_stalled/live"
    await healthy.subscribeTrack(track)
    await agent.exchange()
    const upstream = agent.trackEvents.find((event) => event.type === "subscribe")
    if (upstream?.type !== "subscribe") throw new Error("Missing upstream subscribe")
    await agent.acceptTrack(upstream.requestID)
    await healthy.exchange()
    const slowReq = await slow.subscribeTrack(track)
    await slow.exchange()

    const chunk = new Uint8Array(60_000).fill(0x42)
    for (let index = 0; index < 36; index++) {
      await agent.sendOnTrack(upstream.requestID, chunk, { subgroup: 0, priority: 1 })
      await healthy.exchange()
      await agent.exchange()
    }

    await d.advance(defaultBudgets.deliveryTimeoutMs / 2 + 50)
    await slow.exchange()
    expect(slow.trackEvents).toContainEqual(
      expect.objectContaining({
        type: "publishDone",
        requestID: slowReq,
        track,
        code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
      }),
    )
    expect(slow.closes).toEqual([])
    expect(slow.connection.state).toBe("established")

    const after = new Uint8Array([9, 8, 7])
    await agent.sendOnTrack(upstream.requestID, after, { subgroup: 0, priority: 1 })
    await healthy.exchange()
    expect(healthy.trackFrames.at(-1)?.bytes).toEqual(after)
    expect(agent.trackEvents.filter((event) => event.type === "unsubscribe")).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test("slow legacy recipient isolation closes with retryable 1013 instead of terminal 1002", async () => {
  const h = await harness({ start: 0 })
  const receive = crediting(h)
  const agent = await h.attach("agent", "agent")
  const slow = await h.attach("slow")
  h.request(slow)
  await h.send("slow")
  const dispatch = receive(agent, "agent").flatMap((entry) => entry.decisions).find((entry) => entry.type === "dispatch")
  if (dispatch?.type !== "dispatch") throw new Error("Missing dispatch")
  agent.enqueue(h.result(dispatch), 512, h.now())
  await h.send("agent")
  h.receive("slow")

  for (let time = 5; time <= defaultBudgets.deliveryTimeoutMs * 2; time += 5) {
    h.at(time)
    agent.advance(time)
    await h.send("agent")
    h.relay.sweep()
    receive(agent, "agent")
  }

  expect(h.close).toEqual([{ id: "slow", code: 1013, reason: "LIMIT:slow-recipient" }])
})
