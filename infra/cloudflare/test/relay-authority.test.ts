import { expect, test } from "bun:test"
import {
  create,
  encodeStrict,
  encodeLossless,
  ControlSchema,
  ScopeSchema,
  ResultSchema,
  operations,
  event_subscribe_RequestSchema,
  event_subscribe_ResultSchema,
} from "../../../apps/shared/src/protocol/v5"
import type { Frame } from "../../../apps/shared/src/protocol/v5"
import type { Connection } from "../../../apps/shared/src/protocol/v5/connection"
import { frameReservation } from "../../../apps/shared/src/remote/index"
import { harness } from "./support/relay"

test.each(["status", "inventoryInvalidated", "resyncRequired", "streamEnd"] as const)(
  "%s rechecks each recipient inside the authority cache interval",
  async (kind) => {
    const revoked = new Set<string>()
    const checks: string[] = []
    const h = await harness({
      authorize: async (id) => {
        checks.push(id)
        return revoked.has(id) ? { ok: false, reason: "revoked_session" } : { ok: true, ownerID: "owner" }
      },
    })
    const agent = await h.attach("agent", "agent")
    const denied = await h.attach("denied")
    const valid = await h.attach("valid")
    const scope = create(ScopeSchema, { target: { case: "session", value: "ses_1" } })
    const subscriptionID = "authority-observer"
    async function subscribe(client: Connection, id: string) {
      const operation = operations.find((item) => item.diagnosticName === "event.subscribe")!
      const request = client.request(
        operation.operationId,
        scope,
        encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope })),
        512,
        h.now(),
      ).requestID!
      await h.send(id)
      const dispatch = h
        .receive("agent")
        .flatMap((entry) => entry.decisions)
        .find((entry) => entry.type === "dispatch")!
      if (dispatch.type !== "dispatch") throw new Error("Missing subscription dispatch")
      const epoch: Frame["body"] = {
        case: "control",
        value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope, sourceEpoch: "backend" } } }),
      }
      if (id === "denied") {
        agent.enqueue(epoch, frameReservation(epoch), h.now())
        await h.send("agent")
      }
      agent.enqueue(
        {
          case: "result",
          value: create(ResultSchema, {
            requestId: dispatch.requestID,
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
      await h.send("agent")
      expect(agent.acceptSubscription(dispatch.requestID, subscriptionID, scope, h.now(), "send", "backend")).toEqual(
        [],
      )
      expect(h.receive(id).flatMap((entry) => entry.decisions)).toContainEqual(
        expect.objectContaining({ type: "settled", requestID: request, status: "success" }),
      )
      expect(client.acceptSubscription(request, subscriptionID, scope, h.now(), "receive", "backend")).toEqual([])
    }
    if (kind === "resyncRequired" || kind === "streamEnd") {
      await subscribe(denied, "denied")
      await subscribe(valid, "valid")
      h.at(25)
      h.relay.sweep()
      h.receive("agent")
    }
    h.receive("denied")
    h.receive("valid")
    checks.length = 0
    revoked.add("denied")
    const body: Frame["body"] =
      kind === "streamEnd"
        ? { case: "streamEnd", value: { $typeName: "ycoding.v5.StreamEnd", subscriptionId: subscriptionID } }
        : {
            case: "control",
            value: create(ControlSchema, {
              kind:
                kind === "status"
                  ? { case: "status", value: { running: ["ses_1"], attention: [] } }
                  : kind === "inventoryInvalidated"
                    ? { case: "inventoryInvalidated", value: {} }
                    : { case: "resyncRequired", value: { scope, sourceEpoch: "backend" } },
            }),
          }
    agent.enqueue(body, frameReservation(body), h.now())
    await h.send("agent")
    expect(checks.sort()).toEqual(["denied", "valid"])
    expect(h.close).toEqual([{ id: "denied", code: 4401, reason: "DIRECTION:authority-refused" }])
    for (const id of ["denied", "valid"]) {
      const delivered = h
        .receive(id)
        .some((entry) =>
          kind === "streamEnd"
            ? entry.frame?.body.case === "streamEnd" && entry.frame.body.value.subscriptionId === subscriptionID
            : entry.frame?.body.case === "control" && entry.frame.body.value.kind.case === kind,
        )
      expect(delivered).toBe(id === "valid")
    }
    h.relay.closeDevice()
    expect(h.relay.reservation.used).toBe(0)
  },
)

test.each(["valid", "revoked"] as const)("cached status replay rechecks a %s joining recipient", async (authority) => {
  let revoked = false
  const h = await harness({
    authorize: async () => (revoked ? { ok: false, reason: "revoked_session" } : { ok: true, ownerID: "owner" }),
  })
  const agent = await h.attach("agent", "agent")
  const body: Frame["body"] = {
    case: "control",
    value: create(ControlSchema, { kind: { case: "status", value: { running: ["ses_private"], attention: [] } } }),
  }
  agent.enqueue(body, frameReservation(body), h.now())
  await h.send("agent")
  const joining = await h.attach("joining", "client", {}, undefined, false)
  joining.start(h.now())
  await h.send("joining")
  h.receive("joining")
  revoked = authority === "revoked"
  await h.send("joining")
  const statuses = h
    .receive("joining")
    .flatMap((entry) =>
      entry.frame?.body.case === "control" && entry.frame.body.value.kind.case === "status"
        ? [entry.frame.body.value.kind.value.running]
        : [],
    )
  expect(statuses).toEqual(authority === "valid" ? [["ses_private"]] : [])
  expect(h.close).toEqual(authority === "valid" ? [] : [{ id: "joining", code: 4401, reason: "DIRECTION:authority-refused" }])
  h.relay.closeDevice()
  expect(h.relay.reservation.used).toBe(0)
})

test("a joining recipient without cached status does not repeat the upgrade authority read", async () => {
  const checks: string[] = []
  const h = await harness({
    authorize: async (id) => {
      checks.push(id)
      return { ok: true, ownerID: "owner" }
    },
  })
  await h.attach("client")
  expect(checks).toEqual(["client"])
  h.relay.closeDevice()
})

test("fresh recipient authority leaves independent same-Session reads concurrent", async () => {
  const entered = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  let held = false
  let checks = 0
  const h = await harness({
    authorize: async () => {
      checks++
      if (held) {
        held = false
        entered.resolve()
        await release.promise
      }
      return { ok: true, ownerID: "owner" }
    },
  })
  await h.attach("agent", "agent")
  const client = await h.attach("client")
  checks = 0
  held = true
  const first = h.request(client)
  const admitting = h.send("client")
  await entered.promise
  const second = h.request(client)
  await h.send("client")
  const forwarded = h
    .receive("agent")
    .flatMap((entry) => entry.decisions)
    .filter((entry) => entry.type === "dispatch")
  expect(first).not.toBe(second)
  expect(forwarded).toHaveLength(1)
  expect(checks).toBe(2)
  release.resolve()
  await admitting
  expect(
    h
      .receive("agent")
      .flatMap((entry) => entry.decisions)
      .filter((entry) => entry.type === "dispatch"),
  ).toHaveLength(1)
  expect(h.close).toEqual([])
  h.relay.closeDevice()
  expect(h.relay.reservation.used).toBe(0)
})

test("slow browser authorization on one track does not stall sibling track, sibling browser, or agent RPCs", async () => {
  const { withDevice } = await import("./support/device-relay")
  const { ScopeSchema, create, encodeStrict, operations, session_list_RequestSchema, session_list_ResultSchema } =
    await import("../../../apps/shared/src/protocol/v5")
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const slow = d.peer("client", "slow", operations, "tracks")
    const fast = d.peer("client", "fast", operations, "tracks")
    await agent.open(60_000)
    await slow.open(60_000)
    await fast.open(60_000)

    const slowReq = await slow.subscribeTrack("session/ses_shared/live")
    const fastSharedReq = await fast.subscribeTrack("session/ses_shared/live")
    const fastOtherReq = await fast.subscribeTrack("session/ses_other/live")
    await agent.exchange()
    const subs = agent.trackEvents.filter((e) => e.type === "subscribe")
    const sharedUp = subs.find((e) => e.track === "session/ses_shared/live")!
    const otherUp = subs.find((e) => e.track === "session/ses_other/live")!
    await agent.acceptTrack(sharedUp.requestID)
    await agent.acceptTrack(otherUp.requestID)
    await slow.exchange()
    await fast.exchange()
    expect(slow.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: slowReq }))
    expect(fast.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: fastSharedReq }))
    expect(fast.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: fastOtherReq }))

    const gate = d.holdNextBrowserRead("slow")
    const sharedBytes = new Uint8Array([1, 2, 3])
    const otherBytes = new Uint8Array([4, 5, 6])
    const sharedDelivery = agent.sendOnTrack(sharedUp.requestID, sharedBytes, { subgroup: 0, priority: 1 })
    await gate.entered
    // While slow's D1 auth is blocked on ses_shared, sibling track ses_other AND fast on ses_shared must NOT stall!
    await agent.sendOnTrack(otherUp.requestID, otherBytes, { subgroup: 0, priority: 1 })
    await fast.exchange()
    expect(fast.trackFrames.filter((f) => f.track === "session/ses_other/live").map((f) => f.bytes)).toEqual([otherBytes])
    expect(fast.trackFrames.filter((f) => f.track === "session/ses_shared/live").map((f) => f.bytes)).toEqual([sharedBytes])

    // Agent RPCs also must not block behind slow's D1 auth.
    const listReq = fast.connection.request(
      operations.find((o) => o.diagnosticName === "session.list")!.operationId,
      create(ScopeSchema, { target: { case: "machine", value: {} } }),
      encodeStrict(session_list_RequestSchema, create(session_list_RequestSchema, { query: {} })),
      512,
      performance.now(),
    ).requestID!
    await fast.exchange()
    await agent.exchange()
    const dispatch = agent.decisions.find((entry) => entry.type === "dispatch")
    expect(dispatch?.type).toBe("dispatch")
    if (dispatch?.type === "dispatch") {
      await agent.send({
        case: "result",
        value: {
          $typeName: "ycoding.v5.Result",
          requestId: dispatch.requestID,
          operationId: dispatch.operation.operationId,
          settlement: dispatch.operation.settlement,
          outcome: {
            case: "success",
            value: {
              $typeName: "ycoding.v5.TypedPayload",
              typeName: dispatch.operation.resultType,
              payload: encodeStrict(session_list_ResultSchema, create(session_list_ResultSchema, { data: { data: { items: [] }, cursor: {} } })),
            },
          },
        },
      })
      await fast.settle(2)
      expect(fast.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: listReq, status: "success" }))
    }

    gate.release()
    await sharedDelivery
    await slow.exchange()
    expect(slow.trackFrames.map((f) => f.bytes)).toEqual([sharedBytes])
  })
})
