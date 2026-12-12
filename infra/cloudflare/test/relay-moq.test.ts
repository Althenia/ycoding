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
  session_list_RequestSchema,
  session_list_ResultSchema,
  session_log_RequestSchema,
  session_log_ResultSchema,
  type Frame,
} from "../../../apps/shared/src/protocol/v5"
import {
  MOQ_PUBLISH_DONE_GOING_AWAY,
  MOQ_PUBLISH_DONE_INTERNAL_ERROR,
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
