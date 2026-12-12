import { expect, jest, test } from "bun:test"
import {
  create,
  encodeStrict,
  encodeLossless,
  ControlSchema,
  LedgerClass,
  ScopeSchema,
  ResultSchema,
  operations,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
  EventRecordSchema,
  PublicEventSchema,
} from "../../../apps/shared/src/protocol/v5"
import { defaultBudgets, type Connection } from "../../../apps/shared/src/protocol/v5/connection"
import { frameReservation } from "../../../apps/shared/src/remote/index"
import { withDevice } from "./support/device-relay"
import { harness } from "./support/relay"

type Harness = Awaited<ReturnType<typeof harness>>

function drain(h: Harness, id: string, peer: Connection) {
  const received = h.receive(id)
  for (const entry of received) {
    const frame = entry.frame
    if (
      frame?.ledger === LedgerClass.NORMAL &&
      ["request", "result", "control"].includes(frame.body.case ?? "") &&
      !entry.decisions.some((decision) => decision.type === "resync" || decision.type === "closed")
    )
      peer.consume(LedgerClass.NORMAL, frame.deliveryOrdinal, h.now())
  }
  return received
}

async function subscribeSession(
  h: Harness,
  client: Connection,
  agent: Connection,
  agentID: string,
  sessionID: string,
  subID: string,
  sourceEpoch = "backend-epoch",
) {
  const target = create(ScopeSchema, { target: { case: "session", value: sessionID } })
  const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
  const request = client.request(
    operation.operationId,
    target,
    encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope: target })),
    512,
    h.now(),
  ).requestID!
  await h.send("client")
  const input = drain(h, agentID, agent)
    .flatMap((entry) => entry.decisions)
    .find((entry) => entry.type === "dispatch")!
  if (input.type !== "dispatch") throw new Error("Missing subscription request")
  const announce = {
    case: "control" as const,
    value: create(ControlSchema, {
      kind: { case: "resyncRequired", value: { scope: target, sourceEpoch } },
    }),
  }
  agent.enqueue(announce, frameReservation(announce), h.now())
  await h.send(agentID)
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
              create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless(subID) }),
            ),
          },
        },
      }),
    },
    512,
    h.now(),
  )
  await h.send(agentID)
  agent.acceptSubscription(input.requestID, subID, target, h.now(), "send", sourceEpoch)
  expect(drain(h, "client", client).flatMap((entry) => entry.decisions)).toContainEqual(
    expect.objectContaining({ type: "settled", requestID: request, status: "success" }),
  )
  client.acceptSubscription(request, subID, target, h.now(), "receive", sourceEpoch)
  return target
}

test("losing the agent connection ends orphaned browser streams so the browser can resubscribe to the replacement", async () => {
  const h = await harness({ start: 0 })
  const agent = await h.attach("agent", "agent", { credentialExpiresAt: 600_000 })
  const client = await h.attach("client", "client", { credentialExpiresAt: 2_000_000 })
  await subscribeSession(h, client, agent, "agent", "ses_1", "live-1")

  h.at(10_000)
  await h.relay.agentClosed({
    connectionID: "agent",
    role: "agent",
    ownerID: "owner",
    deviceID: "device",
    browserSessionID: "agent",
    credentialExpiresAt: 600_000,
  })
  expect(h.close).toEqual([{ id: "agent", code: 1012, reason: "EPOCH:peer-closed" }])
  expect(client.state).toBe("established")
  const ended = drain(h, "client", client).flatMap((entry) => entry.decisions)
  expect(ended).toContainEqual({ type: "streamEnded", subscriptionID: "live-1" })

  h.at(11_000)
  const replacement = await h.attach("agent-2", "agent", { credentialExpiresAt: 1_200_000 })
  const target = await subscribeSession(h, client, replacement, "agent-2", "ses_1", "live-2")
  const event = create(EventRecordSchema, {
    eventId: "evt_after_recovery",
    createdMs: 1n,
    event: {
      typeName: PublicEventSchema.typeName,
      payload: encodeStrict(
        PublicEventSchema,
        create(PublicEventSchema, {
          kind: {
            case: "catalogUpdated",
            value: { id: encodeLossless("evt_after_recovery"), created: 1, type: 1, data: {} },
          },
        }),
      ),
    },
  })
  replacement.enqueueEvent(event, { subscriptionID: "live-2", scope: target, sourceEpoch: "backend-epoch" }, h.now())
  h.at(h.now() + defaultBudgets.interactiveCoalesceMs)
  replacement.advance(h.now())
  await h.send("agent-2")
  expect(drain(h, "client", client).flatMap((entry) => entry.decisions)).toContainEqual(
    expect.objectContaining({ type: "events", subscriptionID: "live-2" }),
  )
})

test("renewing an agent credential extends the live relay connection past the original 600s expiry without closing", async () => {
  const expiresAt = 600_000
  const h = await harness({ start: 0 })
  const agent = await h.attach("agent", "agent", { credentialExpiresAt: expiresAt })
  const client = await h.attach("client", "client", { credentialExpiresAt: 2_000_000 })
  const target = await subscribeSession(h, client, agent, "agent", "ses_1", "live-1")

  const step = async (time: number) => {
    h.at(time)
    for (let round = 0; round < 3; round++) {
      for (const [id, peer] of [
        ["agent", agent],
        ["client", client],
      ] as const) {
        peer.advance(h.now())
        await h.send(id)
        h.relay.sweep()
        drain(h, id, peer)
      }
    }
  }
  await step(defaultBudgets.creditDelayMs)

  for (let time = 10_000; time < expiresAt - 60_000; time += 10_000) await step(time)
  h.at(expiresAt - 60_000)
  const renewed = h.relay.renewAgent(expiresAt + 600_000)
  expect(renewed?.credentialExpiresAt).toBe(expiresAt + 600_000)
  expect(await h.relay.nextAlarm()).toBe(expiresAt + 600_000)

  for (let time = expiresAt - 50_000; time <= expiresAt + 60_000; time += 10_000) await step(time)

  expect(h.close).toEqual([])
  expect(agent.state).toBe("established")
  expect(client.state).toBe("established")
  expect(h.relay.agentConnected()).toBe(true)

  const event = create(EventRecordSchema, {
    eventId: "evt_past_expiry",
    createdMs: 2n,
    event: {
      typeName: PublicEventSchema.typeName,
      payload: encodeStrict(
        PublicEventSchema,
        create(PublicEventSchema, {
          kind: {
            case: "catalogUpdated",
            value: { id: encodeLossless("evt_past_expiry"), created: 2, type: 1, data: {} },
          },
        }),
      ),
    },
  })
  agent.enqueueEvent(event, { subscriptionID: "live-1", scope: target, sourceEpoch: "backend-epoch" }, h.now())
  h.at(h.now() + defaultBudgets.interactiveCoalesceMs)
  agent.advance(h.now())
  await h.send("agent")
  expect(drain(h, "client", client).flatMap((entry) => entry.decisions)).toContainEqual(
    expect.objectContaining({ type: "events", subscriptionID: "live-1" }),
  )
})

test("v5 Durable Object renew-agent persists the extended expiry across hibernation and moves the alarm", async () => {
  await withDevice(async (d) => {
    const initialLifetime = 60_000
    const openedAt = Date.now()
    expect((await d.agent.open(initialLifetime)).status).toBe(101)
    await d.agent.settle()
    const renewedExpiry = openedAt + 180_000
    const response = await d.fetch(
      new Request("https://relay.internal/_ycoding/v5/renew-agent", {
        method: "POST",
        headers: {
          "x-ycoding-internal": "1",
          "x-ycoding-owner": "owner",
          "x-ycoding-device": "device",
          "x-ycoding-credential-expires-at": String(renewedExpiry),
        },
      }),
    )
    expect(response.status).toBe(204)
    expect((d.agent.attachment() as { identity: { credentialExpiresAt: number } }).identity.credentialExpiresAt).toBe(
      renewedExpiry,
    )

    d.hibernate()
    for (let step = 0; step < 6; step++) {
      jest.advanceTimersByTime(15_000)
      await d.agent.settle()
    }
    expect(Date.now()).toBeGreaterThan(openedAt + initialLifetime)
    expect(d.closed).toEqual([])
    expect(d.alarms()).toBe(0)
    expect(d.agent.connection.state).toBe("established")

    await d.advance(renewedExpiry - Date.now() + 1_000)
    expect(d.alarms()).toBe(1)
    expect(d.closed).toEqual([4401])
  })
})
