import { expect, jest, test } from "bun:test"
import {
  Connector_Error_code,
  ControlSchema,
  EventBatchSchema,
  EventRecordSchema,
  FrameSchema,
  LedgerClass,
  PublicEventSchema,
  ResultSchema,
  ScopeSchema,
  SessionLogItemSchema,
  StatusSchema,
  StreamEndSchema,
  TrackEventFragmentSchema,
  WireLimit,
  PeerRole,
  create,
  decodeStrict,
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
  session_artifact_read_RequestSchema,
  session_artifact_read_ResultSchema,
  session_list_RequestSchema,
  session_list_ResultSchema,
  session_log_RequestSchema,
  session_log_ResultSchema,
  type Frame,
} from "../../../apps/shared/src/protocol/v5"
import {
  MOQ_PUBLISH_DONE_GOING_AWAY,
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
  MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
  MOQ_PUBLISH_DONE_TRACK_ENDED,
  MOQ_REQUEST_ERROR_DOES_NOT_EXIST,
  MOQ_REQUEST_ERROR_UNAUTHORIZED,
  MOQ_RESET_DELIVERY_TIMEOUT,
} from "../../../apps/shared/src/protocol/v5/moq"
import { defaultBudgets, type Decision } from "../../../apps/shared/src/protocol/v5/connection"
import { RemoteLimits, frameReservation, handoffBinary } from "../../../apps/shared/src/remote/index"
import { writeWireMessage } from "../../../apps/shared/src/remote/wire"
import { attachmentBytes, attachmentLimitBytes, closeDelayMs } from "../src/relay/binary-adapter"
import { moqSubprotocol, withDevice, type DeviceFixture, type DevicePeer } from "./support/device-relay"
import { relayFailures } from "./support/relay"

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
    expect(d.agent.closes).toEqual([{ code: 1012, reason: "EPOCH:relay-restarted" }])
    expect(d.client.closes).toEqual([{ code: 1012, reason: "EPOCH:relay-restarted" }])
    await d.agent.deliver(messages.slice(1))
    expect(d.agent.closes).toEqual([{ code: 1012, reason: "EPOCH:relay-restarted" }])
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
    expect(d.agent.closes).toEqual([{ code: 1012, reason: "EPOCH:relay-restarted" }])
    expect(d.client.closes).toEqual([{ code: 1012, reason: "EPOCH:relay-restarted" }])
  })
})

test("carrier failures send the QMux close first and close the WebSocket with the v5 lifecycle code", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000, { handshake: false })
    await d.agent.deliver(["not a QMux record"])
    expect(d.agent.closes).toEqual([])
    await d.agent.exchange()
    expect(d.agent.moq.closes).toEqual([{ code: 1008, reason: "MALFORMED:carrier" }])
    await d.advance(closeDelayMs)
    expect(d.agent.closes).toEqual([{ code: 1008, reason: "MALFORMED:carrier" }])

    await d.client.open(60_000)
    await d.client.deliver([Uint8Array.of(0xff, 0xff, 0xff, 0xff)])
    expect(d.client.closes).toEqual([])
    await d.client.exchange()
    expect(d.client.moq.closes).toEqual([{ code: 1002, reason: "MALFORMED:carrier" }])
    await d.advance(closeDelayMs)
    expect(d.client.closes).toEqual([{ code: 1002, reason: "MALFORMED:carrier" }])
  })
})

test("a decoded peer close replies before the native linger deadline and never closes the replacement", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.client.open(60_000)
    await d.agent.deliver(d.agent.carrier.close(1011, "local_fault"))
    const reply = [{ code: 1011, reason: "local_fault" }]
    expect(d.agent.closes).toEqual(reply)
    const replacement = d.peer("agent")
    await replacement.open(60_000)
    await d.agent.disconnect({ deviceStaysActive: true, wake: false })
    await d.advance(closeDelayMs)
    enqueueStatus(replacement, "ses_back")
    await replacement.exchange()
    await d.client.exchange()
    expect(forwardedStatus(d.client)).toEqual([["ses_back"]])
    expect(d.agent.closes).toEqual(reply)
    expect(d.closed).toEqual([1011])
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
      expect(browser.moq.closes).toEqual([{ code: 1002, reason: "MALFORMED:connection" }])
      await d.advance(closeDelayMs)
      expect(browser.closes).toEqual([{ code: 1002, reason: "MALFORMED:connection" }])
      await d.agent.exchange()
      expect(d.agent.decisions.filter((entry) => entry.type === "dispatch")).toEqual([])
    }
    expect(d.agent.closes).toEqual([])
    expect(d.client.closes).toEqual([])
  })
})

test("relay negotiates all four dual-namespace combinations seamlessly", async () => {
  for (const [browserMode, agentMode] of [
    ["tracks", "tracks"],
    ["tracks", "legacy"],
    ["legacy", "tracks"],
    ["legacy", "legacy"],
  ] as const) {
    await withDevice(async (d) => {
      const agent = d.peer("agent", "device", operations, agentMode)
      const browser = d.peer("client", "browser", operations, browserMode)
      await agent.open(60_000)
      await browser.open(60_000)
      expect(agent.carrier.mode).toBe(agentMode)
      expect(browser.carrier.mode).toBe(browserMode)
      const target = create(ScopeSchema, { target: { case: "session", value: "ses_interop" } })
      const source = "epoch-interop"
      if (browserMode === "tracks" && agentMode === "tracks") {
        const subReq = await browser.subscribeTrack("session/ses_interop/live")
        await agent.exchange()
        const upstream = agent.trackEvents.find((event) => event.type === "subscribe")
        expect(upstream).toMatchObject({ type: "subscribe", track: "session/ses_interop/live" })
        if (upstream?.type !== "subscribe") throw new Error("Missing upstream subscribe")
        await agent.acceptTrack(upstream.requestID)
        await browser.exchange()
        expect(browser.trackEvents).toContainEqual(
          expect.objectContaining({ type: "subscribeOk", requestID: subReq, track: "session/ses_interop/live" }),
        )
        const payload = sampleEventFrame("ses_interop", "sub_interop", source, "evt_tt", 1n)
        await agent.sendOnTrack(upstream.requestID, payload, { subgroup: 0, priority: 1 })
        await browser.exchange()
        expect(browser.trackFrames).toHaveLength(1)
        expect(browser.trackFrames[0]).toMatchObject({ track: "session/ses_interop/live", subgroup: 0 })
        expect(browser.trackFrames[0]?.bytes).toEqual(payload)
      }
      if (browserMode === "tracks" && agentMode === "legacy") {
        const subReq = await browser.subscribeTrack("session/ses_interop/live")
        await agent.exchange()
        const dispatch = take(agent, "dispatch", "event.subscribe")
        await agent.send({
          case: "control",
          value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope: target, sourceEpoch: source } } }),
        })
        await agent.send(
          result(
            dispatch,
            encodeStrict(event_subscribe_ResultSchema, create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless("sub_legacy") })),
          ),
        )
        expect(agent.connection.acceptSubscription(dispatch.requestID, "sub_legacy", target, performance.now(), "send", source)).toEqual([])
        await browser.exchange()
        expect(browser.trackEvents).toContainEqual(
          expect.objectContaining({ type: "subscribeOk", requestID: subReq, track: "session/ses_interop/live" }),
        )
        agent.connection.enqueueEvent(
          sampleEventRecord("evt_tl"),
          { subscriptionID: "sub_legacy", scope: target, sourceEpoch: source },
          performance.now(),
        )
        await d.advance(defaultBudgets.interactiveCoalesceMs)
        await agent.settle(2)
        await browser.settle(2)
        expect(browser.trackFrames).toHaveLength(1)
        expect(browser.trackFrames[0]).toMatchObject({ track: "session/ses_interop/live", subgroup: 0 })
        const decoded = decodeStrict(FrameSchema, browser.trackFrames[0].bytes)
        expect(decoded.body.case).toBe("eventBatch")
        if (decoded.body.case === "eventBatch")
          expect(decoded.body.value.events.map((item) => item.eventId)).toEqual(["evt_tl"])
      }
      if (browserMode === "legacy") {
        const subscribed = request(
          browser,
          "event.subscribe",
          target,
          encodeStrict(event_subscribe_RequestSchema, create(event_subscribe_RequestSchema, { scope: target })),
        )
        await browser.exchange()
        await agent.exchange()
        const dispatch = take(agent, "dispatch", "event.subscribe")
        await agent.send({
          case: "control",
          value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope: target, sourceEpoch: source } } }),
        })
        await agent.send(
          result(
            dispatch,
            encodeStrict(event_subscribe_ResultSchema, create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless("sub_leg_br") })),
          ),
        )
        expect(agent.connection.acceptSubscription(dispatch.requestID, "sub_leg_br", target, performance.now(), "send", source)).toEqual([])
        await browser.settle(2)
        expect(browser.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: subscribed, status: "success" }))
        expect(browser.connection.acceptSubscription(subscribed, "sub_leg_br", target, performance.now(), "receive", source)).toEqual([])
        agent.connection.enqueueEvent(
          sampleEventRecord("evt_legacy_browser"),
          { subscriptionID: "sub_leg_br", scope: target, sourceEpoch: source },
          performance.now(),
        )
        await d.advance(defaultBudgets.interactiveCoalesceMs)
        await agent.settle(2)
        await browser.settle(2)
        expect(browser.decisions.filter((entry) => entry.type === "events").map((entry) => entry.subscriptionID)).toEqual(["sub_leg_br"])
      }
      expect(d.closed).toEqual([])
      expect([agent.moq, browser.moq]).toEqual([{ closes: [], failures: [] }, { closes: [], failures: [] }])
    })
  }
})

test.each(["byte cap", "stall deadline"] as const)("delta %s resets only the slow browser subgroup", async (pressure) => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const healthy = d.peer("client", "healthy", operations, "tracks")
    const slow = d.peer("client", "slow", operations, "tracks")
    for (const peer of [agent, healthy, slow]) await peer.open(120_000)
    const track = "session/ses_delta/live"
    const healthyID = await healthy.subscribeTrack(track)
    await agent.exchange()
    const upstream = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track)
    if (upstream?.type !== "subscribe") throw new Error("Missing upstream subscribe")
    await agent.acceptTrack(upstream.requestID)
    await healthy.exchange()
    const slowID = await slow.subscribeTrack(track)
    await slow.exchange()
    expect(slow.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: slowID, track }))

    const text = encodeLossless("x".repeat(60_000))
    const scope = create(ScopeSchema, { target: { case: "session", value: "ses_delta" } })
    const count = pressure === "byte cap" ? 60 : 36
    const deltaFrame = (index: number) => {
      const eventId = `evt_delta_${index}`
      const payload = encodeStrict(PublicEventSchema, create(PublicEventSchema, {
        kind: { case: "sessionTextDelta", value: {
          id: encodeLossless(eventId), created: 1, type: 1,
          data: { sessionID: encodeLossless("ses_delta"), assistantMessageID: encodeLossless("msg_1"), ordinal: 0n, delta: text },
        } },
      }))
      return encodeStrict(FrameSchema, create(FrameSchema, {
        revision: 5, ledger: LedgerClass.EVENT,
        body: { case: "eventBatch", value: {
          subscriptionId: "sub_delta", scope, sourceEpoch: "epoch",
          events: [{ eventId, createdMs: 1n, event: { typeName: PublicEventSchema.typeName, payload } }],
        } },
      }))
    }
    for (let index = 0; index < count; index++) {
      await agent.sendOnTrack(upstream.requestID, deltaFrame(index), { subgroup: 7, priority: 2 })
      await healthy.exchange()
      await agent.exchange()
    }
    if (pressure === "stall deadline") await d.advance(defaultBudgets.deliveryTimeoutMs / 2 + 50)
    await slow.settle()
    expect(healthy.trackFrames.filter((frame) => frame.requestID === healthyID && frame.subgroup === 7)).toHaveLength(count)
    expect(healthy.trackEvents.filter((event) => event.type === "subgroupReset")).toEqual([])
    expect(slow.trackEvents.filter((event) => event.type === "publishDone")).toEqual([])
    expect(slow.trackEvents).toContainEqual(expect.objectContaining({
      type: "subgroupReset", requestID: slowID, track, subgroup: 7, code: MOQ_RESET_DELIVERY_TIMEOUT,
    }))
    const delivered = slow.trackFrames.length
    await agent.sendOnTrack(upstream.requestID, deltaFrame(count), { subgroup: 7, priority: 2 })
    await agent.sendOnTrack(upstream.requestID, deltaFrame(count + 1), { subgroup: 8, priority: 2 })
    await slow.exchange()
    await healthy.exchange()
    expect(slow.trackFrames.slice(delivered).map((frame) => frame.subgroup)).toEqual([8])
    expect(healthy.trackFrames.slice(count).map((frame) => frame.subgroup)).toEqual([7, 8])
    await agent.finishSubgroup(upstream.requestID, 7)
    for (const ordinal of [1n, 2n]) {
      const durable = sampleEventFrame("ses_delta", "sub_delta", "epoch", `evt_${ordinal}`, ordinal)
      await agent.sendOnTrack(upstream.requestID, durable, { subgroup: 0, priority: 1 })
      for (const peer of [healthy, slow]) {
        await peer.exchange()
        const frame = peer.trackFrames.at(-1)
        expect(frame?.track).toBe(track)
        expect(frame?.subgroup).toBe(0)
        expect(frame?.bytes).toEqual(durable)
        expect(peer.connection.state).toBe("established")
      }
    }
    await agent.exchange()
    expect(agent.trackEvents.filter((event) => event.type === "subscribe")).toHaveLength(1)
    expect(agent.trackEvents.filter((event) => event.type === "unsubscribe")).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test("two browsers share one upstream session track with zero payload retention and clean ref-counted unsubscribe", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const first = d.peer("client", "browser-1", operations, "tracks")
    const second = d.peer("client", "browser-2", operations, "tracks")
    await agent.open(60_000)
    await first.open(60_000)
    await second.open(60_000)

    const track = "session/ses_shared/live"
    const req1 = await first.subscribeTrack(track)
    await agent.exchange()
    expect(agent.trackEvents.filter((event) => event.type === "subscribe")).toHaveLength(1)
    const upstream = agent.trackEvents.find((event) => event.type === "subscribe")
    if (upstream?.type !== "subscribe") throw new Error("Missing upstream subscribe")

    await agent.acceptTrack(upstream.requestID)
    await first.exchange()
    expect(first.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: req1, track }))

    const req2 = await second.subscribeTrack(track)
    await agent.exchange()
    await second.exchange()
    expect(agent.trackEvents.filter((event) => event.type === "subscribe")).toHaveLength(1)
    expect(second.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: req2, track }))

    const secretMarker = "SECRET_TRANSCRIPT_PAYLOAD_NEVER_STORED"
    const durable = sampleEventFrame("ses_shared", "sub_shared", "epoch-s", secretMarker, 1n)
    const delta = new TextEncoder().encode(`delta:${secretMarker}`)
    await agent.sendOnTrack(upstream.requestID, durable, { subgroup: 0, priority: 1 })
    await agent.sendOnTrack(upstream.requestID, delta, { subgroup: 7, priority: 2 })
    await first.exchange()
    await second.exchange()

    for (const browser of [first, second]) {
      expect(browser.trackFrames.map((item) => ({ track: item.track, subgroup: item.subgroup }))).toEqual([
        { track, subgroup: 0 },
        { track, subgroup: 7 },
      ])
      expect(browser.trackFrames[0]?.bytes).toEqual(durable)
      expect(browser.trackFrames[1]?.bytes).toEqual(delta)
    }

    await agent.resetSubgroup(upstream.requestID, 7, MOQ_RESET_DELIVERY_TIMEOUT)
    await first.exchange()
    await second.exchange()
    for (const browser of [first, second])
      expect(browser.trackEvents).toContainEqual(
        expect.objectContaining({ type: "subgroupReset", track, subgroup: 7, code: MOQ_RESET_DELIVERY_TIMEOUT }),
      )

    for (const peer of [agent, first, second]) {
      expectBounded(peer)
      expect(JSON.stringify(peer.attachment(), (_, value) => typeof value === "bigint" ? value.toString() : value)).not.toContain(secretMarker)
    }

    await first.unsubscribeTrack(req1)
    await agent.exchange()
    expect(agent.trackEvents.filter((event) => event.type === "unsubscribe")).toEqual([])

    const part = new TextEncoder().encode(secretMarker.padEnd(WireLimit.BULK_PIECE_BYTES, "x"))
    const record = sampleEventRecord("fragmented")
    record.event = {
      $typeName: "ycoding.v5.TypedPayload",
      typeName: TrackEventFragmentSchema.typeName,
      payload: encodeStrict(TrackEventFragmentSchema, create(TrackEventFragmentSchema, {
        totalBytes: WireLimit.SERVER_FRAME_BYTES + 1, offset: 0, data: part,
      })),
    }
    const fragment = sampleEventFrame("ses_shared", "sub_shared", "epoch-s", record.eventId, 2n, record)
    await agent.sendOnTrack(upstream.requestID, fragment, { subgroup: 0, priority: 1 })
    await second.exchange()
    expect(second.trackFrames.at(-1)?.bytes).toEqual(fragment)
    for (const peer of [agent, second]) {
      expectBounded(peer)
      expect(JSON.stringify(peer.attachment(), (_, value) => typeof value === "bigint" ? value.toString() : value)).not.toContain(secretMarker)
    }

    const afterOneLeft = sampleEventFrame("ses_shared", "sub_shared", "epoch-s", "evt_still_open", 3n)
    await agent.sendOnTrack(upstream.requestID, afterOneLeft, { subgroup: 0, priority: 1 })
    await second.exchange()
    expect(second.trackFrames.at(-1)?.bytes).toEqual(afterOneLeft)

    await second.unsubscribeTrack(req2)
    await agent.exchange()
    expect(agent.trackEvents.filter((event) => event.type === "unsubscribe")).toEqual([
      { type: "unsubscribe", requestID: upstream.requestID, track },
    ])
    expect(d.closed).toEqual([])
  })
})

async function subscribeWithReceipts(browser: DevicePeer, track: string) {
  const subscription = browser.carrier.subscribe(track, true)
  await browser.deliver(subscription.send)
  return subscription.requestID
}

async function receipt(browser: DevicePeer, id: number, through: bigint) {
  const track = `delivery:${id}`
  const now = performance.now()
  browser.connection.resetTrack(track, now)
  for (let ordinal = 1n; ordinal <= through; ordinal++)
    expect(browser.connection.admitDynamicEvent(track, ordinal, defaultBudgets.creditBytes)).toBeTrue()
  expect(browser.connection.consumeTrack(track, LedgerClass.EVENT, through, now)).toEqual([])
  await browser.exchange()
}

function sourceFrame(agent: DevicePeer, id: string, ordinal: bigint, sessionID = "ses_upstream") {
  const frame = decodeStrict(FrameSchema, sampleEventFrame(sessionID, id, "epoch", `event-${ordinal}`, ordinal))
  frame.connectionEpoch = agent.connection.connectionEpoch
  return frame
}

function eventCredits(agent: DevicePeer) {
  return agent.frames.flatMap((frame) => frame.body.case === "control" && frame.body.value.kind.case === "credit" &&
      frame.body.value.kind.value.ledger === LedgerClass.EVENT
    ? [[frame.body.value.kind.value.trackId, frame.body.value.kind.value.consumedThrough]]
    : [])
}

async function openTransfer(d: DeviceFixture, window: number, shared = false, agentLifetime = 120_000) {
  const agent = d.peer("agent", "device", operations, "tracks")
  const browser = d.peer("client", "browser", operations, "tracks", window)
  const sibling = d.peer("client", "sibling", operations, "tracks")
  await agent.open(agentLifetime)
  for (const peer of [browser, sibling]) await peer.open(120_000)
  const track = "session/ses_upstream/live"
  const requestID = await subscribeWithReceipts(browser, track)
  const other = shared ? await subscribeWithReceipts(sibling, track) : undefined
  await agent.exchange()
  const sub = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track)
  if (sub?.type !== "subscribe") throw new Error("missing upstream subscription")
  await agent.acceptTrack(sub.requestID)
  const key = `delivery:${sub.requestID}`
  const record = sampleEventRecord("p".repeat(12_288))
  record.eventId = "transfer"
  const bytes = encodeStrict(EventRecordSchema, record)
  const publish = async (ordinal: bigint, event = record) => {
    const frame = sourceFrame(agent, key, ordinal)
    if (frame.body.case !== "eventBatch") throw new Error("missing batch")
    frame.body.value.events = [event]
    await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, frame))
    await browser.exchange()
    await sibling.exchange()
  }
  const fragment = (ordinal: bigint, offset: number, end: number) => publish(ordinal, create(EventRecordSchema, {
    eventId: record.eventId, createdMs: record.createdMs, event: {
      typeName: TrackEventFragmentSchema.typeName,
      payload: encodeStrict(TrackEventFragmentSchema, create(TrackEventFragmentSchema, {
        offset, totalBytes: bytes.length, data: bytes.subarray(offset, end),
      })),
    },
  }))
  return { agent, browser, sibling, track, requestID, other, source: sub.requestID, key, bytes, publish, fragment }
}

test("relay progress keeps a re-fragmented source alive across the stall interval", async () => {
  await withDevice(async (d) => {
    const t = await openTransfer(d, 4096)
    await t.publish(1n)
    const parts: Uint8Array[] = []
    while (concat(parts).length < t.bytes.length) {
      await d.advance(3000)
      await t.agent.exchange()
      await t.browser.exchange()
      expect(t.browser.trackEvents.filter((event) => event.type === "publishDone")).toEqual([])
      expect(eventCredits(t.agent)).toEqual([])
      const item = t.browser.trackFrames[parts.length]
      if (!item) throw new Error("missing next piece")
      const frame = decodeStrict(FrameSchema, item.bytes)
      if (frame.body.case !== "eventBatch") throw new Error("missing batch")
      const part = decodeStrict(TrackEventFragmentSchema, frame.body.value.events[0].event!.payload)
      expect(part.offset).toBe(concat(parts).length)
      parts.push(part.data)
      expect(t.browser.connection.consumeTrack(`delivery:${t.requestID}`, LedgerClass.EVENT,
        BigInt(parts.length), performance.now(), item.bytes.length)).toEqual([])
      await d.advance(defaultBudgets.creditDelayMs + 1)
      await t.browser.settle(2)
    }
    expect(parts.length * 3000).toBeGreaterThan(defaultBudgets.deliveryTimeoutMs / 2)
    expect(concat(parts)).toEqual(t.bytes)
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await t.agent.exchange()
    expect(eventCredits(t.agent)).toEqual([[t.key, 1n]])
    expect(d.closed).toEqual([])
  })
})

test("relay replacement of a shared delivery cannot report a clean end over its queued tail", async () => {
  await withDevice(async (d) => {
    const t = await openTransfer(d, 4096, true)
    await t.publish(1n)
    expect(t.browser.trackFrames).toHaveLength(1)
    const next = await subscribeWithReceipts(t.browser, t.track)
    await t.browser.exchange()
    expect(t.browser.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: t.requestID, code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
    }))
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await t.agent.exchange()
    expect(eventCredits(t.agent)).toEqual([])
    await receipt(t.sibling, t.other!, 1n)
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await t.agent.exchange()
    expect(eventCredits(t.agent)).toEqual([[t.key, 1n]])
    await t.publish(2n, sampleEventRecord("next"))
    expect(t.browser.trackFrames.map((item) => item.requestID)).toEqual([t.requestID, next])
    expect(decodeStrict(FrameSchema, t.browser.trackFrames[1].bytes).deliveryOrdinal).toBe(1n)
    expect(t.agent.trackEvents.filter((event) => event.type === "unsubscribe")).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test.each(["late join", "shared replacement", "sole replacement"])("relay record boundary on %s after source credit", async (mode) => {
  await withDevice(async (d) => {
    const t = await openTransfer(d, WireLimit.EVENT_WINDOW_BYTES, mode === "shared replacement")
    await t.fragment(1n, 0, 4096)
    await receipt(t.browser, t.requestID, 1n)
    if (t.other) await receipt(t.sibling, t.other, 1n)
    await d.advance(defaultBudgets.creditDelayMs * 2)
    for (const peer of [t.agent, t.browser, t.sibling]) await peer.settle(2)
    expect(eventCredits(t.agent)).toEqual([[t.key, 1n]])
    expect(t.browser.attachment()).toMatchObject({ device: { liveTracks: expect.any(Array) } })
    d.hibernate()
    const joining = mode === "late join" ? t.sibling : t.browser
    const next = await subscribeWithReceipts(joining, t.track)
    await t.agent.exchange()
    if (mode === "sole replacement") {
      expect(t.agent.trackEvents).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: t.source }))
      const sub = t.agent.trackEvents.filter((event) => event.type === "subscribe").at(-1)!
      expect(sub.requestID).not.toBe(t.source)
      await t.agent.acceptTrack(sub.requestID)
      await t.agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, sourceFrame(t.agent, `delivery:${sub.requestID}`, 1n)))
      await joining.exchange()
    } else {
      await t.fragment(2n, 4096, t.bytes.length)
      expect(joining.trackFrames.filter((item) => item.requestID === next)).toHaveLength(0)
      const original = mode === "late join" ? t.browser : t.sibling
      expect(original.trackFrames).toHaveLength(2)
      expect(decodeStrict(FrameSchema, original.trackFrames[1].bytes).deliveryOrdinal).toBe(2n)
      await receipt(original, t.other ?? t.requestID, 2n)
      await d.advance(defaultBudgets.creditDelayMs + 1)
      await t.agent.exchange()
      expect(eventCredits(t.agent)).toEqual([[t.key, 1n], [t.key, 2n]])
      await t.publish(3n, sampleEventRecord("next"))
    }
    if (mode !== "late join") expect(t.browser.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: t.requestID, code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
    }))
    const frames = joining.trackFrames.filter((item) => item.requestID === next)
    expect(frames).toHaveLength(1)
    expect(decodeStrict(FrameSchema, frames[0].bytes)).toMatchObject({
      deliveryOrdinal: 1n, body: { value: { subscriptionId: `delivery:${next}`, events: [{ event: { typeName: PublicEventSchema.typeName } }] } },
    })
    expect(d.closed).toEqual([])
  })
})

test("relay record boundary survives the original subscriber cancelling with a join pending", async () => {
  await withDevice(async (d) => {
    const t = await openTransfer(d, WireLimit.EVENT_WINDOW_BYTES)
    await t.fragment(1n, 0, 4096)
    const next = await subscribeWithReceipts(t.sibling, t.track)
    await t.browser.unsubscribeTrack(t.requestID)
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await t.agent.exchange()
    expect(eventCredits(t.agent)).toEqual([])
    expect(t.agent.trackEvents).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: t.source }))
    const sub = t.agent.trackEvents.filter((event) => event.type === "subscribe").at(-1)!
    expect(sub.requestID).not.toBe(t.source)
    await t.agent.acceptTrack(sub.requestID)
    await t.agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, sourceFrame(t.agent, `delivery:${sub.requestID}`, 1n)))
    await t.sibling.exchange()
    expect(t.sibling.trackFrames.map((item) => item.requestID)).toEqual([next])
    expect(decodeStrict(FrameSchema, t.sibling.trackFrames[0].bytes).deliveryOrdinal).toBe(1n)
    expect(d.closed).toEqual([])
  })
})

test("an expired sender cannot release another queued piece while credit waits for browser authority", async () => {
  await withDevice(async (d) => {
    const t = await openTransfer(d, 4096, false, 10_000)
    await t.publish(1n)
    expect(t.browser.trackFrames).toHaveLength(1)
    const key = `delivery:${t.requestID}`
    const first = t.browser.trackFrames[0]
    if (!first) throw new Error("Missing initial delivery")
    const bytes = first.bytes.length
    expect(t.browser.connection.consumeTrack(key, LedgerClass.EVENT, 1n, performance.now(), bytes)).toEqual([])
    await d.advance(defaultBudgets.creditDelayMs + 1)
    const gate = d.holdNextBrowserRead("browser")
    const credit = t.browser.exchange()
    await gate.entered
    await t.agent.settle()
    jest.setSystemTime(new Date(Date.now() + 10_000))
    gate.release()
    await credit
    await t.browser.exchange()
    await t.agent.exchange()
    expect(t.browser.trackFrames).toHaveLength(1)
    expect(eventCredits(t.agent)).toEqual([])
    expect(t.agent.moq.closes).toEqual([{ code: 4401, reason: "DIRECTION:credential-expired" }])
    expect(t.browser.closes).toEqual([])
  })
})

test("relay no-op receipts cannot queue cancellation behind a browser authority read", async () => {
  await withDevice(async (d) => {
    const t = await openTransfer(d, 4096)
    await t.publish(1n)
    const gated = async (id: number, through: bigint) => {
      const key = `delivery:${id}`
      t.browser.connection.resetTrack(key, performance.now())
      for (let ordinal = 1n; ordinal <= through; ordinal++)
        expect(t.browser.connection.admitDynamicEvent(key, ordinal, 1)).toBeTrue()
      expect(t.browser.connection.consumeTrack(key, LedgerClass.EVENT, through, performance.now())).toEqual([])
      await d.advance(defaultBudgets.creditDelayMs + 1)
      const read = d.holdNextBrowserRead("browser")
      const before = d.inbound()
      const sent = t.browser.exchange()
      const result = await Promise.race([sent.then(() => "settled"), read.entered.then(() => "authorizing")])
      read.release()
      await sent
      expect(d.inbound()).toBeGreaterThan(before)
      return result
    }
    expect(await gated(t.requestID, 1n)).toBe("authorizing")
    await t.browser.exchange()
    expect(t.browser.trackFrames).toHaveLength(2)
    expect(await gated(t.requestID, 1n)).toBe("settled")
    expect(await gated(t.requestID, 3n)).toBe("settled")
    expect(await gated(t.requestID + 100, 1n)).toBe("settled")
    await t.browser.unsubscribeTrack(t.requestID)
    await t.agent.exchange()
    expect(t.agent.trackEvents).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: t.source }))
    expect(t.browser.trackFrames).toHaveLength(2)
    expect(eventCredits(t.agent)).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test.each([
  [4096, 1], [16384, 1], [65536, 1], [WireLimit.EVENT_WINDOW_BYTES, 1],
  [4096, 2], [16384, 4], [65536, 6], [WireLimit.EVENT_WINDOW_BYTES, 5],
])("a %i byte window with %i stalled deliveries allows a late sibling", async (window, stalled) => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks", window)
    for (const peer of [agent, browser]) await peer.open(120_000)
    async function open(id: string) {
      const track = `session/${id}/live`
      const request = await subscribeWithReceipts(browser, track)
      await agent.exchange()
      const source = agent.trackEvents.find((item) => item.type === "subscribe" && item.track === track)
      if (source?.type !== "subscribe") throw new Error("missing upstream subscription")
      await agent.acceptTrack(source.requestID)
      return { request, source: source.requestID, id }
    }
    const owners = []
    for (let index = 0; index < stalled; index++) {
      const slow = await open(`ses_parked_${index}`)
      const parked = sourceFrame(agent, `delivery:${slow.source}`, 1n, slow.id)
      if (parked.body.case !== "eventBatch") throw new Error("missing parked batch")
      const record = sampleEventRecord("x".repeat(window === WireLimit.EVENT_WINDOW_BYTES && stalled > 1 ? 202_000 : 70_000))
      record.eventId = `parked-${index}`
      parked.body.value.events = [record]
      await agent.sendOnTrack(slow.source, encodeStrict(FrameSchema, parked))
      await browser.exchange()
      const first = browser.trackFrames.filter((item) => item.requestID === slow.request)
      expect(first.length).toBeGreaterThan(0)
      for (const item of first) {
        const frame = decodeStrict(FrameSchema, item.bytes)
        expect(browser.connection.admitDynamicEvent(`delivery:${slow.request}`, frame.deliveryOrdinal, item.bytes.length)).toBeTrue()
      }
      owners.push(slow)
    }
    const held = browser.trackFrames.reduce((bytes, item) => bytes + item.bytes.length, 0)
    if (stalled > 1) expect(held).toBeGreaterThanOrEqual(window * 2 / 3)
    expect(held).toBeLessThanOrEqual(window)
    enqueueStatus(agent, "ses_probe")
    await agent.exchange()
    await browser.exchange()
    expect(forwardedStatus(browser)).toContainEqual(["ses_probe"])
    const healthy = await open("ses_progress")
    const key = `delivery:${healthy.source}`
    const downstream = `delivery:${healthy.request}`
    const source = sampleEventRecord("z".repeat(28_000))
    source.eventId = "part"
    const original = encodeStrict(EventRecordSchema, source)
    const pieces: Uint8Array[] = []
    for (const [index, end] of [16380, original.length].entries()) {
      const offset = concat(pieces).length
      const frame = sourceFrame(agent, key, BigInt(index + 1), healthy.id)
      if (frame.body.case !== "eventBatch") throw new Error("missing healthy batch")
      frame.body.value.events = [create(EventRecordSchema, {
        eventId: source.eventId, createdMs: source.createdMs, event: {
          typeName: TrackEventFragmentSchema.typeName,
          payload: encodeStrict(TrackEventFragmentSchema, create(TrackEventFragmentSchema, {
            totalBytes: original.length, offset, data: original.subarray(offset, end),
          })),
        },
      })]
      await agent.sendOnTrack(healthy.source, encodeStrict(FrameSchema, frame))
      while (concat(pieces).length < end) {
        await browser.exchange()
        const item = browser.trackFrames.filter((entry) => entry.requestID === healthy.request)[pieces.length]
        if (!item) throw new Error("late sibling made no progress")
        const delivered = decodeStrict(FrameSchema, item.bytes)
        const through = BigInt(pieces.length + 1)
        expect(delivered.deliveryOrdinal).toBe(through)
        expect(delivered.connectionEpoch).toBe(browser.connection.connectionEpoch)
        if (delivered.body.case !== "eventBatch") throw new Error("missing reliable batch")
        expect(delivered.body.value.subscriptionId).toBe(downstream)
        const wrapper = delivered.body.value.events[0]
        if (!wrapper?.event) throw new Error("missing delivered fragment")
        expect(wrapper.durable).toBeUndefined()
        expect(wrapper.eventId).toBe(source.eventId)
        expect(wrapper.event.typeName).toBe(TrackEventFragmentSchema.typeName)
        const part = decodeStrict(TrackEventFragmentSchema, wrapper.event.payload)
        expect(part.offset).toBe(concat(pieces).length)
        expect(part.totalBytes).toBe(original.length)
        expect(part.data.length).toBeGreaterThan(0)
        pieces.push(part.data)
        expect(browser.connection.admitDynamicEvent(downstream, through, item.bytes.length)).toBeTrue()
        expect(eventCredits(agent)).toHaveLength(index)
        expect(browser.connection.consumeTrack(downstream, LedgerClass.EVENT, through, performance.now())).toEqual([])
        await d.advance(defaultBudgets.creditDelayMs + 1)
        await browser.exchange()
        await d.advance(defaultBudgets.creditDelayMs + 1)
        await agent.exchange()
      }
      expect(eventCredits(agent).at(-1)).toEqual([key, BigInt(index + 1)])
    }
    expect(concat(pieces)).toEqual(original)
    expect(browser.trackEvents.filter((item) => item.type === "publishDone")).toEqual([])
    for (const slow of owners) await browser.unsubscribeTrack(slow.request)
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    expect(eventCredits(agent)).toEqual([[key, 1n], [key, 2n]])
    expect(d.closed).toEqual([])
  })
})

test("a legal event with an indivisible identifier larger than its adaptive share still fits", async () => {
  await withDevice(async (d) => {
    const t = await openTransfer(d, 8192)
    await t.publish(1n)
    expect(t.browser.trackFrames).toHaveLength(1)
    const track = "session/ses_wide_id/live"
    const request = await subscribeWithReceipts(t.browser, track)
    await t.agent.exchange()
    const sub = t.agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track)
    if (sub?.type !== "subscribe") throw new Error("missing upstream subscription")
    await t.agent.acceptTrack(sub.requestID)
    const frame = sourceFrame(t.agent, `delivery:${sub.requestID}`, 1n, "ses_wide_id")
    if (frame.body.case !== "eventBatch") throw new Error("missing batch")
    const id = "w".repeat(3500)
    if (!frame.body.value.events[0]) throw new Error("missing event")
    frame.body.value.events[0].eventId = id
    await t.agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, frame))
    await t.browser.exchange()
    const item = t.browser.trackFrames.find((entry) => entry.requestID === request)
    if (!item) throw new Error("adaptive share ended a representable event")
    const delivered = decodeStrict(FrameSchema, item.bytes)
    expect(delivered.body.case === "eventBatch" && delivered.body.value.events[0]?.eventId).toBe(id)
    expect(t.browser.trackFrames.reduce((total, entry) => total + entry.bytes.length, 0)).toBeLessThanOrEqual(8192)
    expect(eventCredits(t.agent)).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test("full browser EVENT capacity schedules actual consumption without a credit delay", async () => {
  await withDevice(async (d) => {
    const browser = d.peer("client", "browser", operations, "tracks", 4096)
    await browser.open(120_000)
    const connection = browser.connection
    expect(connection.admitDynamicEvent("delivery:4", 1n, 2048)).toBeTrue()
    expect(connection.admitDynamicEvent("delivery:6", 1n, 1024)).toBeTrue()
    expect(connection.admitDynamicEvent("delivery:8", 1n, 1024)).toBeTrue()
    const now = performance.now()
    expect(connection.consumeTrack("delivery:8", LedgerClass.EVENT, 1n, now)).toEqual([])
    const grant = connection.prepareHandoff(now)
    if (!grant || grant.frame.body.case !== "control") throw new Error("late browser credit deferred despite full window")
    expect(grant.frame.body.value.kind).toMatchObject({ case: "credit", value: { trackId: "delivery:8", consumedThrough: 1n } })
    connection.abortPrepared(grant)
    expect(connection.admitDynamicEvent("delivery:8", 2n, 1)).toBeFalse()
    await browser.exchange()
    expect(connection.admitDynamicEvent("delivery:8", 2n, 1025)).toBeFalse()
    expect(connection.admitDynamicEvent("delivery:8", 2n, 1024)).toBeTrue()
  })
})

test.each(["credit", "expiry"])("%s rotates to a waiting track before continuing the same transfer", async (release) => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks", 4096)
    for (const peer of [agent, browser]) await peer.open(120_000)
    const active = []
    for (const session of ["ses_first", "ses_second", "ses_third", "ses_fourth"]) {
      if (release === "expiry" && session === "ses_fourth") await d.advance(1000)
      const track = `session/${session}/live`
      const request = await subscribeWithReceipts(browser, track)
      await agent.exchange()
      const sub = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track)
      if (sub?.type !== "subscribe") throw new Error("missing upstream subscription")
      await agent.acceptTrack(sub.requestID)
      const frame = sourceFrame(agent, `delivery:${sub.requestID}`, 1n, session)
      if (frame.body.case !== "eventBatch") throw new Error("missing batch")
      const record = sampleEventRecord("v".repeat(7000))
      record.eventId = session
      frame.body.value.events = [record]
      active.push({ request, source: sub.requestID })
      await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, frame))
      await browser.exchange()
    }
    const first = active[0]
    const waiting = active[3]
    const third = browser.trackFrames[2]
    if (!first || !waiting || !third) throw new Error("expected three charged deliveries and a waiter")
    const holders = active.slice(0, 3).map((entry) => entry.request)
    expect(browser.trackFrames.map((item) => item.requestID)).toEqual(holders)
    expect(browser.trackFrames.reduce((bytes, item) => bytes + item.bytes.length, 0)).toBe(4096)
    enqueueStatus(agent, "ses_full_window")
    await agent.exchange()
    await browser.exchange()
    expect(forwardedStatus(browser)).toContainEqual(["ses_full_window"])
    if (release === "expiry") {
      await d.advance(defaultBudgets.deliveryTimeoutMs / 2 - 999)
      await browser.settle()
      expect(browser.trackEvents.filter((event) => event.type === "publishDone").map((event) => event.requestID)).toEqual(holders)
      expect(browser.trackFrames.at(-1)?.requestID).toBe(waiting.request)
      await agent.exchange()
      expect(eventCredits(agent)).toEqual([])
      expect(d.closed).toEqual([])
      return
    }
    expect(browser.connection.consumeTrack(`delivery:${third.requestID}`, LedgerClass.EVENT, 1n, performance.now(), third.bytes.length)).toEqual([])
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await browser.settle(2)
    expect(browser.trackFrames.at(-1)?.requestID).toBe(waiting.request)
    await agent.publishDone(first.source, MOQ_PUBLISH_DONE_TRACK_ENDED, "complete")
    await browser.exchange()
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: first.request, code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
    }))
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    expect(eventCredits(agent)).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test("superseding the sole paused browser retires the old upstream without crediting its tail", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks", 4096)
    for (const peer of [agent, browser]) await peer.open(120_000)
    const track = "session/ses_upstream/live"
    const old = await subscribeWithReceipts(browser, track)
    await agent.exchange()
    const first = agent.trackEvents.find((event) => event.type === "subscribe")!
    await agent.acceptTrack(first.requestID)
    const frame = sourceFrame(agent, `delivery:${first.requestID}`, 1n)
    if (frame.body.case !== "eventBatch") throw new Error("missing batch")
    const record = sampleEventRecord("p".repeat(7000))
    record.eventId = "paused"
    frame.body.value.events = [record]
    await agent.sendOnTrack(first.requestID, encodeStrict(FrameSchema, frame))
    await browser.exchange()
    expect(browser.trackFrames.map((item) => item.requestID)).toEqual([old])
    const replacement = await subscribeWithReceipts(browser, track)
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    expect(eventCredits(agent)).toEqual([])
    expect(agent.trackEvents).toContainEqual(expect.objectContaining({ type: "unsubscribe", requestID: first.requestID }))
    const next = agent.trackEvents.filter((event) => event.type === "subscribe").at(-1)!
    expect(next.requestID).not.toBe(first.requestID)
    await agent.acceptTrack(next.requestID)
    await agent.sendOnTrack(next.requestID, encodeStrict(FrameSchema, sourceFrame(agent, `delivery:${next.requestID}`, 1n)))
    await browser.exchange()
    expect(browser.trackFrames.map((item) => item.requestID)).toEqual([old, replacement])
    expect(decodeStrict(FrameSchema, browser.trackFrames.at(-1)!.bytes).deliveryOrdinal).toBe(1n)
    expect(d.closed).toEqual([])
  })
})

test("a window too small for a single fragment envelope ends only that delivery without credit", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks", 64)
    for (const peer of [agent, browser]) await peer.open(120_000)
    const request = await subscribeWithReceipts(browser, "session/ses_upstream/live")
    await agent.exchange()
    const sub = agent.trackEvents.find((item) => item.type === "subscribe")!
    await agent.acceptTrack(sub.requestID)
    await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, sourceFrame(agent, `delivery:${sub.requestID}`, 1n)))
    await browser.exchange()
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    expect(browser.trackFrames).toHaveLength(0)
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: request, code: MOQ_PUBLISH_DONE_INTERNAL_ERROR,
    }))
    expect(eventCredits(agent)).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test.each(["log", "dynamic"])("shared EVENT window when %s is handed first", async (first) => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks", 8192)
    for (const peer of [agent, browser]) await peer.open(120_000)
    const sessionID = "ses_moq"
    const subscriptionID = "sub_held"
    const sourceEpoch = "backend"
    const req = request(browser, "session.log", sessionScope, encodeStrict(session_log_RequestSchema,
      create(session_log_RequestSchema, { params: { sessionID: encodeLossless(sessionID) }, query: { follow: false } })))
    await browser.exchange()
    await agent.exchange()
    const dispatch = take(agent, "dispatch", "session.log")
    await agent.send({ case: "control", value: create(ControlSchema, {
      kind: { case: "resyncRequired", value: { scope: sessionScope, sourceEpoch } },
    }) })
    await agent.send(result(dispatch, encodeStrict(session_log_ResultSchema,
      create(session_log_ResultSchema, { subscriptionId: encodeLossless(subscriptionID) }))))
    expect(agent.connection.acceptSubscription(dispatch.requestID, subscriptionID, sessionScope, performance.now(), "send", sourceEpoch)).toEqual([])
    await browser.settle(2)
    expect(browser.connection.acceptSubscription(req, subscriptionID, sessionScope, performance.now(), "receive", sourceEpoch)).toEqual([])
    const track = "session/ses_upstream/live"
    const dynamic = await subscribeWithReceipts(browser, track)
    await agent.exchange()
    const sub = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track)
    if (sub?.type !== "subscribe") throw new Error("Missing upstream subscribe")
    await agent.acceptTrack(sub.requestID)
    const publish = async () => {
      const frame = sourceFrame(agent, `delivery:${sub.requestID}`, 1n)
      if (frame.body.case !== "eventBatch") throw new Error("Missing event batch")
      frame.body.value.events[0].eventId = "d".repeat(3500)
      await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, frame))
      await browser.exchange()
    }
    const log = async () => {
      const record = create(EventRecordSchema, {
        eventId: "l".repeat(5000), createdMs: 1n, event: {
          typeName: SessionLogItemSchema.typeName,
          payload: encodeStrict(SessionLogItemSchema, writeWireMessage(SessionLogItemSchema, {
            type: "log.synced", aggregateID: sessionID, sourceEpoch, seq: 16,
          })),
        },
      })
      expect(agent.connection.enqueueEvent(record, { subscriptionID, scope: sessionScope, sourceEpoch }, performance.now())).toEqual([])
      await d.advance(defaultBudgets.interactiveCoalesceMs)
      await agent.exchange()
      await browser.exchange()
    }
    const batches = () => browser.frames.filter((frame) => frame.body.case === "eventBatch")
    if (first === "log") {
      await log()
      expect(batches()).toHaveLength(1)
      await publish()
      expect(browser.trackFrames).toHaveLength(0)
      expect(browser.trackEvents.some((item) => item.type === "publishDone")).toBeFalse()
      expect(eventCredits(agent)).toEqual([])
    } else {
      await publish()
      expect(browser.trackFrames).toHaveLength(1)
      await log()
      expect(batches()).toHaveLength(0)
      expect(browser.connection.consumeTrack(`delivery:${dynamic}`, LedgerClass.EVENT, 1n, performance.now(), browser.trackFrames[0].bytes.length)).toEqual([])
      await d.advance(defaultBudgets.creditDelayMs + 1)
      await browser.exchange()
      await browser.exchange()
      expect(batches()).toHaveLength(1)
    }
    expect(browser.connection.consumeTrack(`session/${sessionID}/log/${subscriptionID}`, LedgerClass.EVENT, 1n, performance.now())).toEqual([])
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await browser.exchange()
    if (first === "log") {
      await browser.exchange()
      expect(browser.trackFrames).toHaveLength(1)
      expect(browser.connection.consumeTrack(`delivery:${dynamic}`, LedgerClass.EVENT, 1n, performance.now(), browser.trackFrames[0].bytes.length)).toEqual([])
      await d.advance(defaultBudgets.creditDelayMs + 1)
      await browser.exchange()
    }
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    expect(eventCredits(agent)).toContainEqual([`session/${sessionID}/log/${subscriptionID}`, 1n])
    expect(eventCredits(agent)).toContainEqual([`delivery:${sub.requestID}`, 1n])
    expect(d.closed).toEqual([])
  })
})

test("legacy agent credit waits for one dynamic receipt or retirement of all recipients", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "legacy")
    const slow = d.peer("client", "slow", operations, "tracks")
    const healthy = d.peer("client", "healthy", operations, "tracks")
    for (const peer of [agent, slow, healthy]) await peer.open(120_000)
    const track = "session/ses_moq/live"
    const bad = await subscribeWithReceipts(slow, track)
    const good = await subscribeWithReceipts(healthy, track)
    await agent.exchange()
    const dispatch = take(agent, "dispatch", "event.subscribe")
    const sourceEpoch = "backend"
    const subscriptionID = "sub_legacy"
    await agent.send({ case: "control", value: create(ControlSchema, {
      kind: { case: "resyncRequired", value: { scope: sessionScope, sourceEpoch } },
    }) })
    await agent.send(result(dispatch, encodeStrict(event_subscribe_ResultSchema,
      create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless(subscriptionID) }))))
    expect(agent.connection.acceptSubscription(dispatch.requestID, subscriptionID, sessionScope, performance.now(), "send", sourceEpoch)).toEqual([])
    const credits = async () => {
      await d.advance(defaultBudgets.creditDelayMs + 1)
      await agent.exchange()
      return eventCredits(agent).map((item) => item[1])
    }
    for (const ordinal of [1, 2]) {
      expect(agent.connection.enqueueEvent(sampleEventRecord(`event-${ordinal}`),
        { subscriptionID, scope: sessionScope, sourceEpoch }, performance.now())).toEqual([])
      await d.advance(defaultBudgets.interactiveCoalesceMs)
      await agent.exchange()
      for (const peer of [slow, healthy]) {
        await peer.exchange()
        expect(peer.trackFrames).toHaveLength(ordinal)
      }
      expect(await credits()).toEqual(ordinal === 1 ? [] : [1n])
      if (ordinal === 1) await receipt(healthy, good, 1n)
    }
    await healthy.unsubscribeTrack(good)
    expect(await credits()).toEqual([1n])
    await slow.unsubscribeTrack(bad)
    expect(await credits()).toEqual([1n, 2n])
    expect(d.closed).toEqual([])
  })
})

test("old track publisher ordinal gap is neither credited nor hidden by downstream renumbering", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    for (const peer of [agent, browser]) await peer.open(120_000)
    const track = "session/ses_upstream/live"
    const request = await subscribeWithReceipts(browser, track)
    await agent.exchange()
    const sub = agent.trackEvents.find((event) => event.type === "subscribe")!
    await agent.acceptTrack(sub.requestID)
    for (const ordinal of [1n, 3n]) {
      await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, sourceFrame(agent, `track:${track}`, ordinal)))
      await browser.exchange()
      if (browser.trackFrames.length) await receipt(browser, request, BigInt(browser.trackFrames.length))
      await d.advance(defaultBudgets.creditDelayMs + 1)
      await agent.exchange()
    }
    expect({ credits: eventCredits(agent), forwarded: browser.trackFrames.map((item) => decodeStrict(FrameSchema, item.bytes).deliveryOrdinal) })
      .toEqual({ credits: [[track, 1n]], forwarded: [1n] })
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({ type: "publishDone", requestID: request, code: MOQ_PUBLISH_DONE_INTERNAL_ERROR }))
    expect(d.closed).toEqual([])
  })
})

test("keyed publisher exceeding uncredited track bytes fails before forwarding the excess", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    for (const peer of [agent, browser]) await peer.open(120_000)
    const request = await subscribeWithReceipts(browser, "session/ses_upstream/live")
    await agent.exchange()
    const sub = agent.trackEvents.find((event) => event.type === "subscribe")!
    await agent.acceptTrack(sub.requestID)
    for (const ordinal of [1n, 2n, 3n, 4n, 5n]) {
      const frame = sourceFrame(agent, `delivery:${sub.requestID}`, ordinal)
      if (frame.body.case !== "eventBatch") throw new Error("Missing event batch")
      frame.body.value.events[0].eventId = "d".repeat(55_000)
      await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, frame))
      await browser.exchange()
    }
    expect(browser.trackFrames).toHaveLength(4)
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({ type: "publishDone", requestID: request, code: MOQ_PUBLISH_DONE_INTERNAL_ERROR }))
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    expect(eventCredits(agent)).toEqual([])
    expect(d.closed).toEqual([])
  })
})

test("upstream receipts use a new key on every resubscribe beyond the name limit and adapt to old peers", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(120_000)
    await browser.open(120_000)
    const track = "session/ses_upstream/live"
    const keys = new Set<string>()
    for (let cycle = 0; cycle < WireLimit.SUBSCRIPTIONS + 2; cycle++) {
      const request = await browser.subscribeTrack(track)
      await agent.exchange()
      const sub = agent.trackEvents.filter((item) => item.type === "subscribe").at(-1)!
      const key = `delivery:${sub.requestID}`
      expect(sub.receiptID).toBe(key)
      expect(keys.has(key)).toBeFalse()
      keys.add(key)
      await agent.acceptTrack(sub.requestID)
      const old = cycle === 0
      const frame = sourceFrame(agent, old ? `track:${track}` : key, 1n)
      await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, frame))
      await browser.exchange()
      expect(decodeStrict(FrameSchema, browser.trackFrames.at(-1)!.bytes)).toMatchObject({
        deliveryOrdinal: 1n, body: { value: { subscriptionId: `track:${track}` } },
      })
      await d.advance(defaultBudgets.creditDelayMs + 1)
      await agent.exchange()
      expect(eventCredits(agent).at(-1)).toEqual([old ? track : key, 1n])
      await browser.unsubscribeTrack(request)
      await agent.exchange()
    }
    expect(eventCredits(agent)).toHaveLength(keys.size)
    expect(d.closed).toEqual([])
  })
})

test("upstream receipts follow the wire ID after cancelling a blocked subscribe ahead of the survivor", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(120_000)
    await browser.open(120_000)
    for (let index = 0; index < 31; index++) {
      await browser.subscribeTrack(`session/ses_before_${index}/live`)
      await browser.exchange()
    }
    const cancelled = await browser.subscribeTrack("session/ses_cancelled/live")
    const survivor = await subscribeWithReceipts(browser, "session/ses_upstream/live")
    await browser.unsubscribeTrack(cancelled)
    await agent.settle(3)
    const subscriptions = agent.trackEvents.filter((item) => item.type === "subscribe")
    expect(subscriptions.some((item) => item.track === "session/ses_cancelled/live")).toBeFalse()
    const sub = subscriptions.at(-1)!
    expect(sub.track).toBe("session/ses_upstream/live")
    expect(sub.requestID).toBe(subscriptions.at(-2)!.requestID + 2)
    await agent.acceptTrack(sub.requestID)
    const key = `delivery:${sub.requestID}`
    await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, sourceFrame(agent, key, 1n)))
    await browser.exchange()
    expect(browser.trackFrames.map((item) => item.requestID)).toEqual([survivor])
    await receipt(browser, survivor, 1n)
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    expect(eventCredits(agent)).toEqual([[key, 1n]])
    expect(d.closed).toEqual([])
  })
})

test.each(["key", "epoch", "scope", "gap", "downgrade"])("invalid upstream %s stops only that keyed track without credit", async (fault) => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(120_000)
    await browser.open(120_000)
    const request = await subscribeWithReceipts(browser, "session/ses_upstream/live")
    await agent.exchange()
    const sub = agent.trackEvents.find((item) => item.type === "subscribe")!
    await agent.acceptTrack(sub.requestID)
    const key = `delivery:${sub.requestID}`
    await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, sourceFrame(agent, key, 1n)))
    await browser.exchange()
    await receipt(browser, request, 1n)
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    const id = fault === "key" ? "delivery:999" : fault === "downgrade" ? "track:other" : key
    const frame = sourceFrame(agent, id, fault === "gap" ? 3n : 2n, fault === "scope" ? "ses_other" : "ses_upstream")
    if (fault === "epoch") frame.connectionEpoch = "wrong-epoch"
    await agent.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, frame))
    await browser.exchange()
    await d.advance(defaultBudgets.creditDelayMs + 1)
    await agent.exchange()
    expect(browser.trackFrames).toHaveLength(1)
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: request, code: MOQ_PUBLISH_DONE_INTERNAL_ERROR,
    }))
    expect(eventCredits(agent)).toEqual([[key, 1n]])
    expect(d.closed).toEqual([])
  })
})

test("upstream receipts pace synchronous bursts to a consuming browser without waiting on a slow sibling", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const healthy = d.peer("client", "healthy", operations, "tracks")
    const slow = d.peer("client", "slow", operations, "tracks")
    for (const peer of [agent, healthy, slow]) await peer.open(120_000)
    const track = "session/ses_upstream/live"
    const good = await subscribeWithReceipts(healthy, track)
    const bad = await subscribeWithReceipts(slow, track)
    await agent.exchange()
    const sub = agent.trackEvents.find((item) => item.type === "subscribe")!
    await agent.acceptTrack(sub.requestID)
    const key = `delivery:${sub.requestID}`
    for (const start of [1n, 4n, 7n]) {
      const burst = [start, start + 1n, start + 2n].flatMap((ordinal) => {
        const frame = sourceFrame(agent, key, ordinal)
        if (frame.body.case !== "eventBatch") throw new Error("missing event batch")
        frame.body.value.events[0] = sampleEventRecord(`event-${ordinal}`.padEnd(30_000, "x"))
        return agent.carrier.sendOnTrack(sub.requestID, encodeStrict(FrameSchema, frame))
      })
      await agent.deliverInterleaved(burst)
      await slow.exchange()
      await healthy.exchange()
      await d.advance(defaultBudgets.creditDelayMs + 1)
      await agent.exchange()
      expect(eventCredits(agent).length).toBe(Number((start - 1n) / 3n))
      for (const item of healthy.trackFrames.slice(-3)) {
        const frame = decodeStrict(FrameSchema, item.bytes)
        expect(healthy.connection.admitDynamicEvent(`delivery:${good}`, frame.deliveryOrdinal, item.bytes.length)).toBeTrue()
      }
      expect(healthy.connection.consumeTrack(`delivery:${good}`, LedgerClass.EVENT, start + 2n, performance.now())).toEqual([])
      await healthy.exchange()
      await agent.exchange()
      expect(eventCredits(agent).at(-1)).toEqual([key, start + 2n])
    }
    expect(healthy.trackFrames).toHaveLength(9)
    expect(slow.trackEvents).toContainEqual(expect.objectContaining({ type: "publishDone", requestID: bad, code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND }))
    expect(d.closed).toEqual([])
  })
})

test("dynamic receipts bound a browser draining QMux without consuming while its healthy sibling continues", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const healthy = d.peer("client", "healthy", operations, "tracks")
    const slow = d.peer("client", "slow", operations, "tracks")
    for (const peer of [agent, healthy, slow]) await peer.open(120_000)
    const track = "session/ses_busy/live"
    const good = await subscribeWithReceipts(healthy, track)
    const bad = await subscribeWithReceipts(slow, track)
    expect(bad).toBe(good)
    await agent.exchange()
    const upstream = agent.trackEvents.find((event) => event.type === "subscribe")!
    await agent.acceptTrack(upstream.requestID)
    const record = sampleEventRecord("fragment")
    const data = new Uint8Array(WireLimit.BULK_PIECE_BYTES)
    for (let index = 1; index <= 20; index++) {
      record.event = {
        $typeName: "ycoding.v5.TypedPayload",
        typeName: TrackEventFragmentSchema.typeName,
        payload: encodeStrict(TrackEventFragmentSchema, create(TrackEventFragmentSchema, {
          totalBytes: data.length * 20, offset: (index - 1) * data.length, data,
        })),
      }
      const bytes = sampleEventFrame("ses_busy", "source", "epoch", record.eventId, BigInt(index), record)
      await agent.sendOnTrack(upstream.requestID, bytes)
      await slow.exchange()
      await healthy.exchange()
      const delivered = healthy.trackFrames.at(-1)!.bytes
      expect(decodeStrict(FrameSchema, delivered).deliveryOrdinal).toBe(BigInt(index))
      expect(healthy.connection.consumeTrack(`delivery:${good}`, LedgerClass.EVENT, BigInt(index), performance.now(), delivered.length)).toEqual([])
      await healthy.exchange()
      await agent.exchange()
    }
    expect(slow.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: bad, code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
    }))
    expect(slow.trackFrames.length).toBeGreaterThan(0)
    expect(slow.trackFrames.reduce((sum, item) => sum + item.bytes.length, 0)).toBeLessThanOrEqual(defaultBudgets.trackEventWindowBytes)
    expect(healthy.trackFrames).toHaveLength(20)
    expect(healthy.trackEvents.some((event) => event.type === "publishDone")).toBeFalse()
    expect(agent.trackEvents.some((event) => event.type === "unsubscribe")).toBeFalse()
    expect(d.closed).toEqual([])
  })
})

test("dynamic receipts start at one for late joins, survive idle wake and isolate stale, duplicate and reordered credits", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const first = d.peer("client", "first", operations, "tracks")
    const late = d.peer("client", "late", operations, "tracks")
    for (const peer of [agent, first, late]) await peer.open(120_000)
    const track = "session/ses_late/live"
    await first.subscribeTrack(track)
    await agent.exchange()
    const upstream = agent.trackEvents.find((event) => event.type === "subscribe")!
    await agent.acceptTrack(upstream.requestID)
    const publish = async (ordinal: bigint) => {
      const bytes = sampleEventFrame("ses_late", "shared", "source-epoch", `event-${ordinal}`, ordinal)
      await agent.sendOnTrack(upstream.requestID, bytes)
      await first.exchange()
      await late.exchange()
      expect(first.trackFrames.at(-1)?.bytes).toEqual(bytes)
      await agent.exchange()
    }
    await publish(1n)
    const id = await subscribeWithReceipts(late, track)
    await publish(2n)
    const delivered = () => decodeStrict(FrameSchema, late.trackFrames.at(-1)!.bytes)
    expect(delivered()).toMatchObject({
      connectionEpoch: late.connection.connectionEpoch, deliveryOrdinal: 1n,
      body: { case: "eventBatch", value: { subscriptionId: `delivery:${id}`, sourceEpoch: "source-epoch", events: [sampleEventRecord("event-2")] } },
    })
    await publish(3n)
    expect(delivered().deliveryOrdinal).toBe(2n)
    expect(late.attachment()).not.toHaveProperty("device")
    for (const through of [2n, 2n, 1n]) await receipt(late, id, through)
    await d.advance(defaultBudgets.creditDelayMs * 2)
    for (const peer of [agent, first, late]) await peer.settle(2)
    expect(late.attachment()).toMatchObject({ device: { liveTracks: expect.any(Array) } })
    expect(JSON.stringify(late.attachment(), (_, value) => typeof value === "bigint" ? String(value) : value)).not.toContain("event-3")
    d.hibernate()
    await publish(4n)
    expect(delivered().deliveryOrdinal).toBe(3n)
    const replacement = await subscribeWithReceipts(late, track)
    await publish(5n)
    expect(delivered()).toMatchObject({ deliveryOrdinal: 1n, body: { value: { subscriptionId: `delivery:${replacement}` } } })
    await receipt(late, id, 1n)
    await receipt(late, replacement, 2n)
    await d.advance(defaultBudgets.deliveryTimeoutMs / 2 + 10)
    await late.exchange()
    expect(late.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: replacement, code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND,
    }))
    await publish(6n)
    expect(late.trackFrames).toHaveLength(4)
    expect(d.closed).toEqual([])
  })
})

test("dynamic receipts survive a held reconnect and expire only the unconsumed track on the socket", async () => {
  await withDevice(async (d) => {
    const browser = d.peer("client", "browser", operations, "tracks")
    const old = d.peer("agent", "device", operations, "tracks")
    await old.open(120_000)
    await browser.open(120_000)
    await old.disconnect({ deviceStaysActive: true })
    await d.advance(1_000)
    const session = await subscribeWithReceipts(browser, "session/ses_delayed/live")
    const agent = d.peer("agent", "device", operations, "tracks")
    await agent.open(120_000)
    const index = await subscribeWithReceipts(browser, "index")
    await agent.exchange()
    const subscriptions = agent.trackEvents.filter((event) => event.type === "subscribe")
    const live = subscriptions.find((event) => event.track === "session/ses_delayed/live")!
    const notices = subscriptions.find((event) => event.track === "index")!
    await agent.acceptTrack(live.requestID)
    await agent.acceptTrack(notices.requestID)
    const bytes = sampleEventFrame("ses_delayed", "source", "epoch", "event", 1n)
    await agent.sendOnTrack(live.requestID, bytes, { subgroup: 7, priority: 2 })
    await browser.exchange()
    expect(decodeStrict(FrameSchema, browser.trackFrames.at(-1)!.bytes)).toMatchObject({
      deliveryOrdinal: 0n, connectionEpoch: browser.connection.connectionEpoch,
      body: { value: { subscriptionId: `delivery:${session}` } },
    })
    await agent.sendOnTrack(live.requestID, bytes)
    await browser.exchange()
    expect(decodeStrict(FrameSchema, browser.trackFrames.at(-1)!.bytes).deliveryOrdinal).toBe(1n)
    const notice = decodeStrict(FrameSchema, bytes)
    if (notice.body.case !== "eventBatch") throw new Error("Missing batch")
    notice.body.value.scope = machineScope
    await agent.sendOnTrack(notices.requestID, encodeStrict(FrameSchema, notice))
    await browser.exchange()
    await receipt(browser, index, 1n)
    await d.advance(defaultBudgets.deliveryTimeoutMs / 2 + 10)
    await browser.exchange()
    expect(browser.trackEvents.filter((event) => event.type === "publishDone")).toEqual([
      expect.objectContaining({ requestID: session, code: MOQ_PUBLISH_DONE_TOO_FAR_BEHIND }),
    ])
    notice.deliveryOrdinal = 2n
    await agent.sendOnTrack(notices.requestID, encodeStrict(FrameSchema, notice))
    await browser.exchange()
    expect(decodeStrict(FrameSchema, browser.trackFrames.at(-1)!.bytes)).toMatchObject({
      deliveryOrdinal: 2n, body: { value: { subscriptionId: `delivery:${index}` } },
    })
    expect(d.closed).toEqual([])
  })
})

test("relay rejects invalid track names, offline agent, and upstream REQUEST_ERROR without closing connections", async () => {
  await withDevice(async (d) => {
    const browser = d.peer("client", "browser", operations, "tracks")
    await browser.open(60_000)

    for (const badTrack of ["location/workspace", "session/../live", "session/not_a_session/live", "session/ses_a/log/sub1", "bulk/t1"]) {
      const req = await browser.subscribeTrack(badTrack)
      await browser.exchange()
      expect(browser.trackEvents).toContainEqual(
        expect.objectContaining({ type: "subscribeError", requestID: req, code: MOQ_REQUEST_ERROR_DOES_NOT_EXIST }),
      )
    }

    const offlineReq = await browser.subscribeTrack("session/ses_offline/live")
    await browser.exchange()
    expect(browser.trackEvents).toContainEqual(
      expect.objectContaining({ type: "subscribeError", requestID: offlineReq, code: MOQ_REQUEST_ERROR_DOES_NOT_EXIST }),
    )

    const agent = d.peer("agent", "device", operations, "tracks")
    await agent.open(60_000)

    const deniedReq = await browser.subscribeTrack("session/ses_denied/live")
    await agent.exchange()
    const upstream = agent.trackEvents.find((event) => event.type === "subscribe")
    if (upstream?.type !== "subscribe") throw new Error("Missing upstream subscribe")
    await agent.rejectTrack(upstream.requestID, MOQ_REQUEST_ERROR_UNAUTHORIZED, "session denied")
    await browser.exchange()

    expect(browser.trackEvents).toContainEqual(
      expect.objectContaining({
        type: "subscribeError",
        requestID: deniedReq,
        track: "session/ses_denied/live",
        code: MOQ_REQUEST_ERROR_UNAUTHORIZED,
        reason: "session denied",
      }),
    )
    expect(d.closed).toEqual([])
    expect(browser.connection.state).toBe("established")
    expect(agent.connection.state).toBe("established")
  })
})

test("agent PUBLISH_DONE faults only the affected track while a sibling session track keeps delivering", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(60_000)
    await browser.open(60_000)

    const reqA = await browser.subscribeTrack("session/ses_alpha/live")
    const reqB = await browser.subscribeTrack("session/ses_beta/live")
    await agent.exchange()
    const subs = agent.trackEvents.filter((event) => event.type === "subscribe")
    expect(subs).toHaveLength(2)
    const subA = subs.find((event) => event.track === "session/ses_alpha/live")!
    const subB = subs.find((event) => event.track === "session/ses_beta/live")!
    await agent.acceptTrack(subA.requestID)
    await agent.acceptTrack(subB.requestID)
    await browser.exchange()

    await agent.publishDone(subA.requestID, MOQ_PUBLISH_DONE_INTERNAL_ERROR, "encoder_fault")
    await browser.exchange()
    expect(browser.trackEvents).toContainEqual(
      expect.objectContaining({
        type: "publishDone",
        requestID: reqA,
        track: "session/ses_alpha/live",
        code: MOQ_PUBLISH_DONE_INTERNAL_ERROR,
        reason: "encoder_fault",
      }),
    )

    const betaFrame = sampleEventFrame("ses_beta", "sub_beta", "epoch-b", "evt_beta_ok", 1n)
    await agent.sendOnTrack(subB.requestID, betaFrame, { subgroup: 0, priority: 1 })
    await browser.exchange()
    expect(browser.trackFrames.filter((item) => item.track === "session/ses_beta/live").map((item) => item.bytes)).toEqual([betaFrame])
    expect(browser.trackEvents.filter((event) => event.type === "publishDone" && event.requestID === reqB)).toEqual([])
    expect(d.closed).toEqual([])
    expect(browser.connection.state).toBe("established")

    await agent.disconnect()
    await browser.exchange()
    expect(browser.trackEvents).toContainEqual(
      expect.objectContaining({
        type: "publishDone",
        requestID: reqB,
        track: "session/ses_beta/live",
        code: MOQ_PUBLISH_DONE_GOING_AWAY,
      }),
    )
    expect(browser.closes).toEqual([])
    expect(browser.connection.state).toBe("established")
  })
})

test("clean durable FIN and completion preserve the published tail and leave a sibling delivering", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(60_000)
    await browser.open(60_000)
    const finite = "session/ses_finite/live"
    const live = "session/ses_live/live"
    const browserFinite = await browser.subscribeTrack(finite)
    await browser.subscribeTrack(live)
    await agent.exchange()
    const upstream = (track: string) => {
      const event = agent.trackEvents.find((item) => item.type === "subscribe" && item.track === track)
      if (event?.type !== "subscribe") throw new Error("Missing upstream subscription")
      return event.requestID
    }
    const finiteID = upstream(finite)
    const liveID = upstream(live)
    await agent.acceptTrack(finiteID)
    await agent.acceptTrack(liveID)
    await browser.exchange()

    const tail = sampleEventFrame("ses_finite", "sub_finite", "epoch", "evt_tail", 1n)
    await agent.sendOnTrack(finiteID, tail)
    await agent.finishSubgroup(finiteID, 0)
    await browser.exchange()
    expect(browser.trackFrames.filter((item) => item.track === finite).map((item) => item.bytes)).toEqual([tail])
    expect(browser.trackEvents.filter((item) => item.type === "publishDone")).toEqual([])

    await agent.publishDone(finiteID, MOQ_PUBLISH_DONE_TRACK_ENDED, "complete")
    const next = sampleEventFrame("ses_live", "sub_live", "epoch", "evt_next", 1n)
    await agent.sendOnTrack(liveID, next)
    await browser.exchange()
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({
      type: "publishDone", requestID: browserFinite, track: finite, code: MOQ_PUBLISH_DONE_TRACK_ENDED,
    }))
    expect(browser.trackFrames.filter((item) => item.track === live).map((item) => item.bytes)).toEqual([next])
    expect(d.closed).toEqual([])
  })
})

test("a legacy agent's new source epoch ends only that Session's shared track and the browser resubscribes on the same connection", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "legacy")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(60_000)
    await browser.open(60_000)
    const scopeOf = (sessionID: string) => create(ScopeSchema, { target: { case: "session", value: sessionID } })
    const announce = (sessionID: string, sourceEpoch: string) =>
      agent.send({
        case: "control",
        value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope: scopeOf(sessionID), sourceEpoch } } }),
      })
    const open = async (sessionID: string, subscriptionID: string, sourceEpoch: string) => {
      const requestID = await browser.subscribeTrack(`session/${sessionID}/live`)
      await agent.exchange()
      const dispatch = take(agent, "dispatch", "event.subscribe")
      await announce(sessionID, sourceEpoch)
      await agent.send(
        result(
          dispatch,
          encodeStrict(event_subscribe_ResultSchema, create(event_subscribe_ResultSchema, { subscriptionId: encodeLossless(subscriptionID) })),
        ),
      )
      expect(
        agent.connection.acceptSubscription(dispatch.requestID, subscriptionID, scopeOf(sessionID), performance.now(), "send", sourceEpoch),
      ).toEqual([])
      await browser.exchange()
      expect(browser.trackEvents).toContainEqual(
        expect.objectContaining({ type: "subscribeOk", requestID, track: `session/${sessionID}/live` }),
      )
      return requestID
    }
    const deliver = async (sessionID: string, subscriptionID: string, sourceEpoch: string, eventID: string) => {
      agent.connection.enqueueEvent(sampleEventRecord(eventID), { subscriptionID, scope: scopeOf(sessionID), sourceEpoch }, performance.now())
      await d.advance(defaultBudgets.interactiveCoalesceMs)
      await agent.settle(2)
      await browser.settle(2)
    }
    const delivered = (track: string) =>
      browser.trackFrames
        .filter((item) => item.track === track)
        .flatMap((item) => {
          const decoded = decodeStrict(FrameSchema, item.bytes)
          return decoded.body.case === "eventBatch" ? decoded.body.value.events.map((event) => event.eventId) : []
        })

    const moving = await open("ses_moving", "sub_moving_old", "epoch-old")
    const sibling = await open("ses_sibling", "sub_sibling", "epoch-old")
    await announce("ses_moving", "epoch-new")
    await browser.exchange()
    expect(browser.trackEvents.filter((event) => event.type === "publishDone")).toEqual([
      expect.objectContaining({
        type: "publishDone",
        requestID: moving,
        track: "session/ses_moving/live",
        code: MOQ_PUBLISH_DONE_INTERNAL_ERROR,
        reason: "epoch changed",
      }),
    ])
    await deliver("ses_sibling", "sub_sibling", "epoch-old", "evt_sibling")
    expect(delivered("session/ses_sibling/live")).toEqual(["evt_sibling"])

    const replacement = await open("ses_moving", "sub_moving_new", "epoch-new")
    expect(replacement).not.toBe(moving)
    await deliver("ses_moving", "sub_moving_new", "epoch-new", "evt_moving_new")
    expect(delivered("session/ses_moving/live")).toEqual(["evt_moving_new"])
    expect(browser.trackEvents.filter((event) => event.type === "publishDone" && event.requestID === sibling)).toEqual([])
    expect(d.closed).toEqual([])
    expect([agent.closes, browser.closes]).toEqual([[], []])
    expect([agent.moq, browser.moq]).toEqual([{ closes: [], failures: [] }, { closes: [], failures: [] }])
    expect(browser.connection.state).toBe("established")
  })
})

test("hibernation preserves active session and index live tracks with zero payload retention", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(60_000)
    await browser.open(60_000)

    const sessionReq = await browser.subscribeTrack("session/ses_wake/live")
    const indexReq = await browser.subscribeTrack("index")
    await agent.exchange()
    const subs = agent.trackEvents.filter((event) => event.type === "subscribe")
    expect(subs.map((item) => item.track).sort()).toEqual(["index", "session/ses_wake/live"])
    const subSession = subs.find((item) => item.track === "session/ses_wake/live")!
    const subIndex = subs.find((item) => item.track === "index")!
    await agent.acceptTrack(subSession.requestID)
    await agent.acceptTrack(subIndex.requestID)
    await browser.settle(2)
    await agent.settle(2)

    expect(browser.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: sessionReq }))
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: indexReq }))
    expect(agent.attachment()).toMatchObject({ peer: { mode: "tracks" }, device: { liveTracks: expect.any(Array) } })
    expect(browser.attachment()).toMatchObject({ peer: { mode: "tracks" } })

    d.hibernate()

    const livePayload = sampleEventFrame("ses_wake", "sub_wake", "epoch-w", "evt_after_wake", 1n)
    const indexPayload = new Uint8Array([0x0a, 0x0b, 0x0c])
    await agent.sendOnTrack(subSession.requestID, livePayload, { subgroup: 0, priority: 1 })
    await agent.sendOnTrack(subIndex.requestID, indexPayload, { subgroup: 0, priority: 1 })
    await browser.exchange()
    expect(browser.trackFrames).toContainEqual(
      expect.objectContaining({ track: "session/ses_wake/live", subgroup: 0, bytes: livePayload }),
    )
    expect(browser.trackFrames).toContainEqual(
      expect.objectContaining({ track: "index", subgroup: 0, bytes: indexPayload }),
    )
    expect(d.closed).toEqual([])
    for (const peer of [agent, browser]) expectBounded(peer)
  })
})

test("consecutive finite session.log streams in tracks mode credit their log tracks without dropping the agent", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(60_000)
    await browser.open(60_000)
    const source = "backend-epoch"

    for (let index = 0; index < 3; index++) {
      const sessionID = `ses_child_${index}`
      const subID = `sub_log_${index}`
      const scope = create(ScopeSchema, { target: { case: "session", value: sessionID } })
      const reqID = request(
        browser,
        "session.log",
        scope,
        encodeStrict(
          session_log_RequestSchema,
          create(session_log_RequestSchema, { params: { sessionID: encodeLossless(sessionID) }, query: { follow: false } }),
        ),
      )
      await browser.exchange()
      await agent.exchange()

      const dispatch = take(agent, "dispatch", "session.log")
      await agent.send({
        case: "control",
        value: create(ControlSchema, { kind: { case: "resyncRequired", value: { scope, sourceEpoch: source } } }),
      })
      await agent.send(
        result(
          dispatch,
          encodeStrict(session_log_ResultSchema, create(session_log_ResultSchema, { subscriptionId: encodeLossless(subID) })),
        ),
      )
      expect(agent.connection.acceptSubscription(dispatch.requestID, subID, scope, performance.now(), "send", source)).toEqual([])
      await browser.settle(2)
      expect(browser.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: reqID, status: "success" }))
      expect(browser.connection.acceptSubscription(reqID, subID, scope, performance.now(), "receive", source)).toEqual([])

      expect(
        agent.connection.enqueueEvent(
          create(EventRecordSchema, {
            eventId: `log-synced-${index}`,
            createdMs: 1n,
            event: {
              typeName: SessionLogItemSchema.typeName,
              payload: encodeStrict(
                SessionLogItemSchema,
                writeWireMessage(SessionLogItemSchema, {
                  type: "log.synced",
                  aggregateID: sessionID,
                  sourceEpoch: source,
                  seq: 16,
                }),
              ),
            },
          }),
          { subscriptionID: subID, scope, sourceEpoch: source },
          performance.now(),
        ),
      ).toEqual([])
      const endBody: Frame["body"] = { case: "streamEnd", value: create(StreamEndSchema, { subscriptionId: subID }) }
      expect(agent.connection.enqueue(endBody, frameReservation(endBody), performance.now())).toEqual([])
      await d.advance(defaultBudgets.interactiveCoalesceMs)
      await agent.exchange()
      await browser.exchange()

      const batchDecision = browser.decisions.find(
        (entry): entry is Extract<Decision, { type: "events" }> => entry.type === "events" && entry.subscriptionID === subID,
      )
      expect(batchDecision?.ordinal).toBeDefined()
      expect(
        browser.connection.consumeTrack(`session/${sessionID}/log/${subID}`, LedgerClass.EVENT, batchDecision!.ordinal!, performance.now()),
      ).toEqual([])
      expect(browser.decisions).toContainEqual(expect.objectContaining({ type: "streamEnded", subscriptionID: subID }))

      await d.advance(defaultBudgets.creditDelayMs + 5)
      await browser.exchange()
      await agent.exchange()
      await browser.settle(2)
      await agent.settle(2)

      expect(d.closed).toEqual([])
      expect(agent.connection.state).toBe("established")
      expect(browser.connection.state).toBe("established")
    }
  })
})

test("a session.log result the relay declines for a missing backend epoch keeps the agent when its stream ends", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(60_000)
    await browser.open(60_000)
    for (const index of [1, 2, 3]) {
      const sessionID = `ses_declined_${index}`
      const subID = `sub_declined_${index}`
      const scope = create(ScopeSchema, { target: { case: "session", value: sessionID } })
      const declined = request(
        browser,
        "session.log",
        scope,
        encodeStrict(
          session_log_RequestSchema,
          create(session_log_RequestSchema, { params: { sessionID: encodeLossless(sessionID) }, query: { follow: false } }),
        ),
      )
      await browser.exchange()
      await agent.exchange()
      const dispatch = take(agent, "dispatch", "session.log")
      await agent.send(
        result(
          dispatch,
          encodeStrict(session_log_ResultSchema, create(session_log_ResultSchema, { subscriptionId: encodeLossless(subID) })),
        ),
      )
      expect(agent.connection.acceptSubscription(dispatch.requestID, subID, scope, performance.now(), "send", "backend-epoch")).toEqual([])
      await browser.settle(2)
      expect(relayFailures([{ decisions: browser.decisions.splice(0) }])).toEqual([
        { requestID: declined, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "backend-epoch-missing: The machine could not take this request" },
      ])
      expect(
        agent.connection.enqueueEvent(
          create(EventRecordSchema, {
            eventId: `declined-synced-${index}`,
            createdMs: 1n,
            event: {
              typeName: SessionLogItemSchema.typeName,
              payload: encodeStrict(
                SessionLogItemSchema,
                writeWireMessage(SessionLogItemSchema, { type: "log.synced", aggregateID: sessionID, sourceEpoch: "backend-epoch", seq: 1 }),
              ),
            },
          }),
          { subscriptionID: subID, scope, sourceEpoch: "backend-epoch" },
          performance.now(),
        ),
      ).toEqual([])
      const endBody: Frame["body"] = { case: "streamEnd", value: create(StreamEndSchema, { subscriptionId: subID }) }
      expect(agent.connection.enqueue(endBody, frameReservation(endBody), performance.now())).toEqual([])
      await d.advance(defaultBudgets.interactiveCoalesceMs)
      await agent.settle(3)
      await browser.settle(2)
      expect(agent.moq.closes).toEqual([])
      expect(agent.closes).toEqual([])
      expect(agent.connection.state).toBe("established")
      expect(browser.closes).toEqual([])
      expect(browser.connection.state).toBe("established")
    }
    const listed = request(browser, "session.list", machineScope, encodeStrict(session_list_RequestSchema, create(session_list_RequestSchema, { query: {} })))
    await browser.exchange()
    await agent.exchange()
    await agent.send(result(take(agent, "dispatch", "session.list"), encodeStrict(session_list_ResultSchema, create(session_list_ResultSchema, { data: { data: { items: [] }, cursor: {} } }))))
    await browser.settle(2)
    expect(browser.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: listed, status: "success" }))
  })
})

test("a retired fan-out cannot prune a same-name replacement during browser authorization", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "watcher", operations, "tracks")
    await agent.open(60_000)
    await browser.open(60_000)
    const track = "session/ses_rejoin/live"
    const first = await browser.subscribeTrack(track)
    await agent.exchange()
    const original = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track)
    if (original?.type !== "subscribe") throw new Error("Missing first upstream subscribe")
    await agent.acceptTrack(original.requestID)
    await browser.exchange()
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: first, track }))

    const gate = d.holdNextBrowserRead("watcher")
    const stale = sampleEventFrame("ses_rejoin", "sub_old", "epoch", "evt_stale", 1n)
    const delivery = agent.sendOnTrack(original.requestID, stale)
    const replacement = async () => {
      try {
        await gate.entered
        await browser.unsubscribeTrack(first)
        return await browser.subscribeTrack(track)
      } finally {
        gate.release()
        await delivery
      }
    }
    const second = await replacement()
    await agent.exchange()
    const next = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track && event.requestID !== original.requestID)
    if (next?.type !== "subscribe") throw new Error("Missing replacement upstream subscribe")
    await agent.acceptTrack(next.requestID)
    await browser.exchange()
    expect(browser.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID: second, track }))
    const fresh = sampleEventFrame("ses_rejoin", "sub_new", "epoch", "evt_fresh", 1n)
    await agent.sendOnTrack(next.requestID, fresh)
    await browser.exchange()
    expect(browser.trackFrames.map((frame) => [frame.requestID, frame.bytes])).toEqual([[second, fresh]])
    await browser.unsubscribeTrack(second)
    await agent.exchange()
    expect(agent.trackEvents.filter((event) => event.type === "unsubscribe").map((event) => event.requestID))
      .toEqual([original.requestID, next.requestID])
    expect(d.closed).toEqual([])
  })
})

async function watchedRecord(d: DeviceFixture, expiry?: "sender" | "recipient") {
  const agent = d.peer("agent", "device", operations, "tracks")
  const first = d.peer("client", "first", operations, "tracks")
  const second = d.peer("client", "second", operations, "tracks")
  await agent.open(expiry === "sender" ? 1_000 : 60_000)
  await first.open(expiry === "recipient" ? 1_000 : 60_000)
  await second.open(60_000)
  const track = "session/ses_paced/live"
  for (const browser of [first, second]) await browser.subscribeTrack(track)
  await agent.exchange()
  const upstream = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track)
  if (upstream?.type !== "subscribe") throw new Error("Missing upstream subscribe")
  await agent.acceptTrack(upstream.requestID)
  for (const browser of [first, second]) await browser.exchange()
  const frame = (n: bigint) => sampleEventFrame("ses_paced", "sub_paced", "epoch", `evt_${n}`, n)
  const record = (...ordinals: bigint[]) => concat(...ordinals.map((n) => agent.carrier.sendOnTrack(upstream.requestID, frame(n))))
  return { agent, first, second, frame, record }
}

test("one agent record checks each participating leg once, the next record checks each again", async () => {
  await withDevice(async (d) => {
    const { agent, first, second, frame, record } = await watchedRecord(d)
    const before = { ...d.lookups }
    const messages = d.inbound()
    await agent.deliverInterleaved([record(1n, 2n, 3n), record(4n, 5n, 6n)])
    expect(d.inbound() - messages).toBe(2)
    const read = { browser: d.lookups.browser - before.browser, device: d.lookups.device - before.device }
    for (const browser of [first, second]) {
      await browser.exchange()
      expect(browser.trackFrames.map((entry) => entry.bytes)).toEqual([1n, 2n, 3n, 4n, 5n, 6n].map(frame))
    }
    expect(d.closed).toEqual([])
    expect(read).toEqual({ browser: 4, device: 6 })
  })
})

test.each(["expiry", "revocation"] as const)("a packed record stops at recipient %s while a sibling check waits", async (fault: "expiry" | "revocation") => {
  await withDevice(async (d) => {
    const { agent, first, second, frame, record } = await watchedRecord(d, "recipient")
    const gate = d.holdNextBrowserRead("second")
    const delivery = agent.deliver([record(1n, 2n)])
    await gate.entered
    await first.settle()
    expect(first.trackFrames.map((entry) => entry.bytes)).toEqual([frame(1n)])
    if (fault === "expiry") jest.setSystemTime(new Date(Date.now() + 1_000))
    if (fault === "revocation") {
      const response = await d.fetch(new Request("https://relay.internal/_ycoding/v5/revoke-session", {
        method: "POST", headers: { "x-ycoding-internal": "1", "x-ycoding-target-session": "first" },
      }))
      expect(response.status).toBe(204)
    }
    gate.release()
    await delivery
    await first.exchange()
    await second.exchange()
    expect(first.trackFrames.map((entry) => entry.bytes)).toEqual([frame(1n)])
    const reason = fault === "expiry" ? "DIRECTION:credential-expired" : "DIRECTION:session-revoked"
    expect(first.moq.closes).toEqual([{ code: 4401, reason }])
    expect(second.trackFrames.map((entry) => entry.bytes)).toEqual([frame(1n), frame(2n)])
    expect(second.closes).toEqual([])
    expect(agent.closes).toEqual([])
  })
})

test("a packed record stops at sender expiry before forwarding to a waiting recipient", async () => {
  await withDevice(async (d) => {
    const { agent, first, second, frame, record } = await watchedRecord(d, "sender")
    const gate = d.holdNextBrowserRead("second")
    const delivery = agent.deliver([record(1n, 2n)])
    await gate.entered
    await first.settle()
    expect(first.trackFrames.map((entry) => entry.bytes)).toEqual([frame(1n)])
    jest.setSystemTime(new Date(Date.now() + 1_000))
    gate.release()
    await delivery
    await first.exchange()
    await second.exchange()
    await agent.exchange()
    expect(second.trackFrames).toEqual([])
    expect(first.trackFrames.map((entry) => entry.bytes)).toEqual([frame(1n)])
    expect(agent.moq.closes).toEqual([{ code: 4401, reason: "DIRECTION:credential-expired" }])
    expect(first.closes).toEqual([])
    expect(second.closes).toEqual([])
  })
})

test("the relay applies each socket's frames and track objects in arrival order while the Durable Object interleaves its messages", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const browser = d.peer("client", "browser", operations, "tracks")
    await agent.open(60_000)
    await browser.open(60_000)
    await agent.settle(2)
    await browser.settle(2)

    const lists = Array.from({ length: 3 }, () =>
      request(browser, "session.list", machineScope, encodeStrict(session_list_RequestSchema, create(session_list_RequestSchema, { query: {} }))))
    const requests = handed(browser)
    expect(requests).toHaveLength(3)
    await browser.deliverInterleaved([concat(requests[0], requests[1]), concat(requests[2])])
    await agent.exchange()
    expect(agent.decisions.filter((entry) => entry.type === "dispatch").map((entry) => entry.operation.diagnosticName))
      .toEqual(["session.list", "session.list", "session.list"])
    expect(lists).toHaveLength(3)

    for (const running of ["ses_1", "ses_2", "ses_3"]) enqueueStatus(agent, running)
    const statuses = handed(agent)
    expect(statuses).toHaveLength(3)
    await agent.deliverInterleaved([concat(statuses[0], statuses[1]), concat(statuses[2])])
    await browser.settle(2)
    expect(forwardedStatus(browser)).toEqual([["ses_1"], ["ses_2"], ["ses_3"]])

    await browser.subscribeTrack("session/ses_order/live")
    await agent.exchange()
    const subscribe = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === "session/ses_order/live")!
    await agent.acceptTrack(subscribe.requestID)
    await browser.exchange()
    const first = sampleEventFrame("ses_order", "sub_order", "epoch-order", "evt_order_1", 1n)
    const second = sampleEventFrame("ses_order", "sub_order", "epoch-order", "evt_order_2", 2n)
    enqueueStatus(agent, "ses_4")
    const status = handed(agent)
    expect(status).toHaveLength(1)
    await agent.deliverInterleaved([
      concat(status[0], agent.carrier.sendOnTrack(subscribe.requestID, first, { subgroup: 0, priority: 1 })),
      concat(agent.carrier.sendOnTrack(subscribe.requestID, second, { subgroup: 0, priority: 1 })),
    ])
    await browser.exchange()
    expect(browser.trackFrames.filter((item) => item.track === "session/ses_order/live").map((item) => item.bytes)).toEqual([first, second])
    expect(forwardedStatus(browser).at(-1)).toEqual(["ses_4"])

    expect(d.closed).toEqual([])
    expect([agent.moq, browser.moq]).toEqual([{ closes: [], failures: [] }, { closes: [], failures: [] }])
    expect([agent.connection.state, browser.connection.state]).toEqual(["established", "established"])
  })
})

function handed(peer: DevicePeer) {
  const messages: (readonly Uint8Array[])[] = []
  handoffBinary(peer.connection, (bytes) => messages.push(peer.carrier.send(bytes)), performance.now())
  return messages
}

function concat(...parts: readonly (readonly Uint8Array[])[]) {
  const chunks = parts.flat()
  const joined = new Uint8Array(chunks.reduce((total, chunk) => total + chunk.byteLength, 0))
  chunks.reduce((offset, chunk) => {
    joined.set(chunk, offset)
    return offset + chunk.byteLength
  }, 0)
  return joined
}

function enqueueStatus(agent: DevicePeer, running: string) {
  const body: Frame["body"] = { case: "control", value: create(ControlSchema, { kind: { case: "status", value: create(StatusSchema, { running: [running] }) } }) }
  expect(agent.connection.enqueue(body, frameReservation(body), performance.now())).toEqual([])
}

function forwardedStatus(browser: DevicePeer) {
  return browser.frames.flatMap((frame) =>
    frame.body.case === "control" && frame.body.value.kind.case === "status" && frame.body.value.kind.value.running.length
      ? [frame.body.value.kind.value.running]
      : [])
}

function sampleEventRecord(id: string) {
  return create(EventRecordSchema, {
    eventId: id,
    createdMs: 1n,
    event: {
      typeName: PublicEventSchema.typeName,
      payload: encodeStrict(
        PublicEventSchema,
        create(PublicEventSchema, {
          kind: { case: "catalogUpdated", value: { id: encodeLossless(id), created: 1, type: 1, data: {} } },
        }),
      ),
    },
  })
}

test("hibernation resume selects the highest generation attachment instead of the first socket", async () => {
  await withDevice(async (d) => {
    const stale = d.peer("client", "stale")
    await stale.open(60_000)
    await d.agent.open(60_000)
    await d.client.open(60_000)
    await d.agent.settle(2)
    await d.client.settle(2)
    await stale.settle(2)

    const staleAttachment = stale.attachment() as { generation?: number }
    const agentAttachment = d.agent.attachment() as { generation?: number; device?: { peers: string[] }; peer?: { connectionID: string } }
    const clientAttachment = d.client.attachment() as { generation?: number; device?: { peers: string[] }; peer?: { connectionID: string } }
    const highGen = (agentAttachment.generation ?? 1) + 5
    const nextPeers = [agentAttachment.peer!.connectionID, clientAttachment.peer!.connectionID]

    // `stale` is first in socket order with generation 1; `agent` and `client` have generation `highGen`.
    stale.socket.serializeAttachment({ ...staleAttachment, generation: 1 })
    d.agent.socket.serializeAttachment({
      ...agentAttachment,
      generation: highGen,
      device: { ...agentAttachment.device!, peers: nextPeers },
    })
    d.client.socket.serializeAttachment({
      ...clientAttachment,
      generation: highGen,
      device: { ...clientAttachment.device!, peers: nextPeers },
    })

    d.hibernate()
    expect(stale.closes).toEqual([{ code: 1012, reason: "EPOCH:relay-restarted" }])
    expect(d.agent.closes).toEqual([])
    expect(d.client.closes).toEqual([])
  })
})

function sampleEventFrame(sessionID: string, subscriptionID: string, sourceEpoch: string, eventID: string, ordinal: bigint, record = sampleEventRecord(eventID)) {
  const scope = create(ScopeSchema, { target: { case: "session", value: sessionID } })
  return encodeStrict(
    FrameSchema,
    create(FrameSchema, {
      revision: 5,
      ledger: LedgerClass.EVENT,
      deliveryOrdinal: ordinal,
      body: {
        case: "eventBatch",
        value: create(EventBatchSchema, {
          subscriptionId: subscriptionID,
          scope,
          sourceEpoch,
          events: [record],
        }),
      },
    }),
  )
}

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

test("a browser track subscribe during the agent's reconnect window waits for the replacement agent across repeated restarts", async () => {
  await withDevice(async (d) => {
    const browser = d.peer("client", "browser", operations, "tracks")
    let agent = d.peer("agent", "device", operations, "tracks")
    await agent.open(600_000)
    await browser.open(600_000)
    for (const cycle of [1, 2, 3]) {
      const track = `session/ses_cycle${cycle}/live`
      await agent.disconnect({ deviceStaysActive: true })
      await d.advance(1_000)
      const requestID = await browser.subscribeTrack(track)
      await browser.exchange()
      expect(browser.trackEvents.filter((event) => "requestID" in event && event.requestID === requestID)).toEqual([])

      agent = d.peer("agent", "device", operations, "tracks")
      await agent.open(600_000)
      await agent.exchange()
      const upstream = agent.trackEvents.find((event) => event.type === "subscribe" && event.track === track)
      if (upstream?.type !== "subscribe") throw new Error("Missing upstream subscribe")
      await agent.acceptTrack(upstream.requestID)
      await browser.exchange()
      expect(browser.trackEvents).toContainEqual(expect.objectContaining({ type: "subscribeOk", requestID, track }))

      const frame = sampleEventFrame(`ses_cycle${cycle}`, `sub_${cycle}`, "epoch", `evt_${cycle}`, 1n)
      await agent.sendOnTrack(upstream.requestID, frame, { subgroup: 0, priority: 1 })
      await browser.exchange()
      expect(browser.trackFrames.filter((item) => item.track === track).map((item) => item.bytes)).toEqual([frame])
    }
    expect(browser.closes).toEqual([])
    expect(browser.connection.state).toBe("established")
  })
})

test.each(["legacy", "tracks"] as const)("%s permits immediate agent replacement after socket loss before the close callback", async (mode) => {
  await withDevice(async (d) => {
    const browser = d.peer("client", "browser", operations, mode)
    const prior = d.peer("agent", "device", operations, mode)
    await prior.open(600_000)
    await browser.open(600_000)
    prior.vanish()
    await d.advance(4_000)
    const replacement = d.peer("agent", "device", operations, mode)
    await replacement.open(600_000)
    expect(replacement.connection.state).toBe("established")
    await prior.disconnect({ deviceStaysActive: true })
    enqueueStatus(replacement, "ses_recovered")
    await replacement.exchange()
    await browser.exchange()
    expect(forwardedStatus(browser)).toContainEqual(["ses_recovered"])
    expect(browser.closes).toEqual([])
    expect(replacement.closes).toEqual([])
  })
})

test("a Frame for an agent whose socket left before its close event settles that agent, never the browser that sent", async () => {
  await withDevice(async (d) => {
    const browser = d.peer("client", "browser", operations, "tracks")
    let agent = d.peer("agent", "device", operations, "tracks")
    await agent.open(600_000)
    await browser.open(600_000)
    for (const round of [1, 2, 3]) {
      agent.vanish()
      const listed = request(browser, "session.list", machineScope, encodeStrict(session_list_RequestSchema, create(session_list_RequestSchema, { query: {} })))
      await browser.exchange()
      for (let turn = 0; turn < 50; turn++) await Promise.resolve()
      await browser.exchange()
      expect(browser.closes).toEqual([])
      expect(browser.connection.state).toBe("established")
      expect(relayFailures([{ decisions: browser.decisions.splice(0) }])).toEqual([
        { requestID: listed, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-lost: The machine could not take this request" },
      ])
      expect(agent.closes).toEqual([])
      if (round === 3) break
      agent = d.peer("agent", "device", operations, "tracks")
      await agent.open(600_000)
    }
  })
})

test("a failed downstream send leaves the agent and sibling browser usable", async () => {
  await withDevice(async (d) => {
    const agent = d.peer("agent", "device", operations, "tracks")
    const failing = d.peer("client", "failing", operations, "tracks")
    const sibling = d.peer("client", "sibling", operations, "tracks")
    await agent.open(60_000)
    await failing.open(60_000)
    await sibling.open(60_000)
    failing.socket.send = () => { throw new Error("Transport stopped during send") }

    enqueueStatus(agent, "ses_survivor")
    await agent.exchange()
    await sibling.exchange()
    await d.advance(closeDelayMs)
    expect(failing.closes).toHaveLength(1)
    expect(forwardedStatus(sibling)).toContainEqual(["ses_survivor"])
    expect(agent.closes).toEqual([])
    expect(sibling.closes).toEqual([])

    const listed = request(sibling, "session.list", machineScope, encodeStrict(session_list_RequestSchema, create(session_list_RequestSchema, { query: {} })))
    await sibling.exchange()
    await agent.exchange()
    const input = take(agent, "dispatch", "session.list")
    await agent.send(result(input, encodeStrict(session_list_ResultSchema, create(session_list_ResultSchema, { data: { data: { items: [] }, cursor: {} } }))))
    await sibling.exchange()
    expect(sibling.decisions).toContainEqual(expect.objectContaining({ type: "settled", requestID: listed, status: "success" }))
  })
})

test("a held browser track subscribe is refused with agent-unavailable once the outage is confirmed", async () => {
  await withDevice(async (d) => {
    const browser = d.peer("client", "browser", operations, "tracks")
    const agent = d.peer("agent", "device", operations, "tracks")
    await agent.open(600_000)
    await browser.open(600_000)
    await agent.disconnect({ deviceStaysActive: true })
    const requestID = await browser.subscribeTrack("session/ses_gone/live")
    await browser.exchange()
    await d.advance(RemoteLimits.agentOfflineConfirmMs - 1_000)
    await browser.exchange()
    expect(browser.trackEvents.filter((event) => "requestID" in event && event.requestID === requestID)).toEqual([])
    await d.advance(1_000)
    for (let turn = 0; turn < 50; turn++) await Promise.resolve()
    await browser.exchange()
    expect(browser.trackEvents).toContainEqual(
      expect.objectContaining({ type: "subscribeError", requestID, code: MOQ_REQUEST_ERROR_DOES_NOT_EXIST, reason: "agent-unavailable" }),
    )
    expect(browser.closes).toEqual([])
    expect(browser.connection.state).toBe("established")
  })
})

test("1000 revision-bound artifact seeks use read-only D1 operations on an established relay", async () => {
  await withDevice(async (d) => {
    await d.agent.open(600_000)
    await d.client.open(600_000)
    const initial = { ...d.lookups }
    const operation = "session.artifact.read"
    const revision = encodeLossless("revision-4")
    for (let i = 0; i < 1000; i++) {
      jest.advanceTimersByTime(125)
      const offset = BigInt(i * 97 % 1000)
      const payload = encodeStrict(session_artifact_read_RequestSchema, create(session_artifact_read_RequestSchema, {
        params: { sessionID: encodeLossless("ses_moq"), path: encodeLossless("run4/movie.mp4"), offset, length: 1, expectedRevision: revision },
      }))
      const requestID = request(d.client, operation, sessionScope, payload)
      await d.client.exchange()
      await d.agent.exchange()
      const dispatched = take(d.agent, "dispatch", operation)
      expect(dispatched.request.payload).toEqual(payload)
      const response = encodeStrict(session_artifact_read_ResultSchema, create(session_artifact_read_ResultSchema, {
        data: Uint8Array.of(Number(offset % 256n)), size: 1000n, revision,
      }))
      await d.agent.send(result(dispatched, response))
      await d.client.settle(2)
      const settled = d.client.decisions.splice(0).find((decision) => decision.type === "settled")
      expect(settled).toMatchObject({ requestID, status: "success" })
      expect(settled?.type === "settled" && settled.payload?.payload).toEqual(response)
    }
    expect(d.closed).toEqual([])
    expect(d.lookups.browser).toBeGreaterThan(initial.browser)
    expect(d.lookups.device).toBeGreaterThan(initial.device)
    console.info("artifact-seeks", { browserReads: d.lookups.browser - initial.browser, deviceReads: d.lookups.device - initial.device })
  })
})
