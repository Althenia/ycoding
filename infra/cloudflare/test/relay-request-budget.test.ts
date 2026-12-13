import { expect, jest, test } from "bun:test"
import {
  ControlSchema,
  FrameSchema,
  LedgerClass,
  QuotaPaceStatus,
  StatusSchema,
  WireLimit,
  create,
  decodeStrict,
  encodeStrict,
} from "../../../apps/shared/src/protocol/v5"
import { quotaToWire } from "../../../apps/shared/src/remote/index"
import {
  createRemoteTransport,
  type RemoteRequestOutcome,
  type RemoteTransportStatus,
} from "../../../apps/shared/src/remote/transport"
import { closeDelayMs } from "../src/relay/binary-adapter"
import { moqSubprotocol, withDevice } from "./support/device-relay"

test.each(["handshake", "delivery"] as const)(
  "relay-first %s expiry allows one browser recovery without replay",
  async (phase) => {
    await withDevice(async (d) => {
      const timers = new Map<() => void, number>()
      const statuses: RemoteTransportStatus[] = []
      const operations: string[] = []
      const refreshed: Promise<RemoteRequestOutcome>[] = []
      const browser = () => {
        const peer = d.peer("client")
        const sent: Uint8Array[] = []
        const socket = Object.assign(new EventTarget(), {
          readyState: 1,
          protocol: moqSubprotocol,
          send: (bytes: Uint8Array) => sent.push(bytes.slice()),
          close: () => {
            socket.readyState = 3
          },
        })
        const receive = () => {
          for (const bytes of peer.output().splice(0))
            socket.dispatchEvent(new MessageEvent("message", { data: bytes.slice().buffer }))
        }
        const drain = async () => {
          for (let i = 0; i < 16; i++) {
            receive()
            if (!sent.length) return
            await peer.deliver(sent.splice(0))
          }
          throw new Error("Browser traffic did not drain")
        }
        return { peer, socket, sent, receive, drain }
      }
      const sockets: ReturnType<typeof browser>[] = []
      const upgrade = async (index: number) => {
        const connection = sockets.at(index)
        if (!connection) throw new Error(`Missing browser connection ${index}`)
        expect((await connection.peer.upgrade(120_000)).status).toBe(101)
        connection.socket.dispatchEvent(new Event("open"))
        return connection
      }
      const transport = createRemoteTransport({
        url: "wss://relay.invalid/moq/v5/client?device=device",
        revision: () => 1,
        admit: () => true,
        now: () => 0,
        random: () => 0,
        schedule(callback, delay) {
          timers.set(callback, delay)
          return () => timers.delete(callback)
        },
        createSocket(url, protocol) {
          expect([url, protocol]).toEqual(["wss://relay.invalid/moq/v5/client?device=device", moqSubprotocol])
          const connection = browser()
          sockets.push(connection)
          return connection.socket as unknown as WebSocket
        },
        handlers: {
          onStatus: (status) => statuses.push(status),
          onRequestTiming: (timing) => operations.push(timing.operation),
          onReconnect: () => refreshed.push(transport.request("notice.subscribe")),
        },
      })
      try {
        transport.connect()
        const first = await upgrade(0)
        if (phase === "delivery") await first.drain()
        expect(transport.status().kind).toBe(phase === "delivery" ? "open" : "connecting")
        if (phase === "delivery") {
          const initial = transport.request("notice.subscribe")
          await first.drain()
          expect(await initial).toMatchObject({ status: "ok", value: { notices: [], total: 0 } })
        }
        const mutation = phase === "delivery" ? transport.request("notice.readAll") : undefined
        if (mutation) expect(first.sent.length).toBeGreaterThan(0)
        const delay = phase === "delivery" ? WireLimit.DELIVERY_TIMEOUT_MS : WireLimit.HANDSHAKE_TIMEOUT_MS
        await d.advance(delay)
        first.receive()
        expect(transport.status()).toEqual({ kind: "reconnecting", attempt: 1, delayMs: 250 })
        const code = phase === "delivery" ? 1002 : 1008
        const reason = phase === "delivery" ? "LIMIT:delivery-timeout" : "INCOMPATIBLE:handshake-timeout"
        expect(statuses).toContainEqual({ kind: "closed", code, reason, retryable: true })
        expect(first.socket.readyState).toBe(3)
        if (mutation) expect((await mutation).status).toBe("unknown")
        await d.advance(closeDelayMs)
        expect(first.peer.closes).toEqual([{ code, reason }])
        expect([...timers.values()]).toEqual([250])
        for (const retry of [...timers.keys()]) retry()
        const next = await upgrade(1)
        await next.drain()
        first.socket.dispatchEvent(new Event("close"))
        expect(transport.status().kind).toBe("open")
        expect(sockets).toHaveLength(2)
        expect(refreshed).toHaveLength(phase === "delivery" ? 1 : 0)
        if (mutation) expect(await refreshed[0]).toMatchObject({ status: "ok", value: { notices: [], total: 0 } })
        expect(operations).toEqual(
          phase === "delivery" ? ["notice.subscribe", "notice.readAll", "notice.subscribe"] : [],
        )
      } finally {
        transport.close()
      }
      expect(timers.size).toBe(0)
    })
  },
)

test("a missed relay progress probe identifies the heartbeat deadline, not a malformed peer", async () => {
  await withDevice(async (d) => {
    await d.client.open(120_000)
    for (let i = 0; i < WireLimit.TINY_QUEUE_COUNT / 2; i++) {
      const ordinal = BigInt(i + 2)
      const frame = create(FrameSchema, {
        revision: 5,
        ledger: LedgerClass.TINY,
        connectionEpoch: d.client.connection.connectionEpoch,
        deliveryOrdinal: ordinal,
        tinyConsumedThrough: 0n,
        body: { case: "control", value: { kind: { case: "ping", value: { id: ordinal } } } },
      })
      await d.client.deliver(d.client.carrier.send(encodeStrict(FrameSchema, frame)))
    }
    const probes = d.client
      .output()
      .splice(0)
      .flatMap((message) => d.client.carrier.receive(message).frames)
      .map((bytes) => decodeStrict(FrameSchema, bytes).body)
      .filter((body) => body.case === "control" && body.value.kind.case === "ping")
    expect(probes).toHaveLength(1)
    await d.advance(WireLimit.DELIVERY_TIMEOUT_MS - 1)
    expect(d.closed).toEqual([])
    await d.advance(1)
    await d.client.exchange()
    expect(d.client.moq.closes).toEqual([{ code: 1002, reason: "LIMIT:heartbeat-timeout" }])
  })
})

test("an idle v5 agent and client stay within the hourly request budget without keeping the relay awake", async () => {
  await withDevice(async (d) => {
    await d.agent.open(7_200_000)
    await d.client.open(7_200_000)
    expect(jest.getTimerCount()).toBe(0)
    // Each WebSocket message is a billed request; the MoQ handshake is excluded from the idle hourly count.
    const opened = d.inbound()
    for (let tick = 0; tick < 180; tick++) {
      await d.advance(20_000)
      if (tick % 10 === 0) d.hibernate()
      await d.agent.exchange()
      await d.client.exchange()
      expect(jest.getTimerCount()).toBe(0)
    }
    await d.agent.exchange()
    await d.client.exchange()
    expect(d.closed).toEqual([])
    expect(d.alarms()).toBe(0)
    expect(d.alarmWrites()).toBe(1)
    expect(d.inbound() - opened).toBe(360)
    d.hibernate()
    d.controls.length = 0
    await d.agent.send({ case: "control", value: create(ControlSchema, { kind: { case: "status", value: create(StatusSchema) } }) })
    await d.client.exchange()
    expect(d.controls).toContain("status")
    expect(d.closed).toEqual([])
  })
})

test("a v5 socket without a Hello closes at the handshake deadline without an alarm", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000, { handshake: false })
    await d.advance(4_999)
    expect(d.closed).toEqual([])
    await d.advance(1)
    expect(d.closed).toEqual([])
    expect(d.agent.output().length).toBeGreaterThan(0)
    await d.advance(closeDelayMs)
    expect(d.closed).toEqual([1008])
    expect(d.alarms()).toBe(0)
  })
})

test("a quieter v5 connection still expires without further socket messages", async () => {
  await withDevice(async (d) => {
    await d.agent.open(10_000)
    await d.advance(9_999)
    expect(d.closed).toEqual([])
    await d.advance(1)
    expect(d.closed).toEqual([])
    expect(d.agent.output().length).toBeGreaterThan(0)
    await d.advance(closeDelayMs)
    expect(d.closed).toEqual([4401])
    expect(d.alarms()).toBe(1)
  })
})

test("the v5 offline alarm survives reconstruction and runs once after the disconnected agent's grace period", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.agent.disconnect()
    await d.advance(39_999)
    expect(d.confirmations()).toBe(0)
    await d.advance(1)
    expect(d.confirmations()).toBe(1)
    expect(d.alarms()).toBe(1)
  })
})

test("the confirmed 40 s outage still sends its notice to subscribed browsers and raises one page alert", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.agent.disconnect({ deviceStaysActive: true })
    await d.client.open(60_000)
    await d.client.subscribeNotices()
    for (const step of [10_000, 10_000, 10_000, 9_999]) {
      await d.advance(step)
      await d.client.exchange()
    }
    expect(d.notices).toEqual([])
    await d.advance(1)
    for (let turn = 0; turn < 50; turn++) await Promise.resolve()
    await d.client.exchange()
    expect(d.notices).toEqual(["offline", "present"])
  })
})

test("v4 registers a runtime heartbeat pair while v5 handles binary heartbeat frames in the relay", async () => {
  await withDevice(async (d) => {
    d.createRelay("owner:device")
    expect(d.autoResponse()).toEqual({ request: '{"type":"ping"}', response: '{"type":"pong"}' })
    d.createRelay()
    expect(d.autoResponse()).toBeUndefined()
    await d.agent.open(60_000)
    expect(d.controls).toContain("pong")
    d.controls.length = 0
    await d.advance(20_000)
    await d.agent.exchange()
    await d.agent.exchange()
    expect(d.controls).toEqual(["pong"])
    expect(d.closed).toEqual([])
  })
})

test("v5 status sends no owner quota request; each eligible quota frame sends one even if duplicated", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.agent.send({ case: "control", value: create(ControlSchema, { kind: { case: "status", value: create(StatusSchema) } }) })
    expect(d.claims).toEqual([])
    const alert = (resetAt: number) => d.agent.send({ case: "control", value: create(ControlSchema, { kind: {
      case: "quotaPace", value: quotaToWire({ providerID: "anthropic", windowID: "five-hour", milestone: "almost-out", resetAt }),
    } }) })
    await alert(Date.now())
    expect(d.claims).toEqual([])
    const reset = Date.now() + 60_000
    await alert(reset)
    const reservation = { name: "owner:quota", method: "POST", path: "/_ycoding/quota", op: "reserve" }
    expect(d.claims).toEqual([reservation])
    await alert(reset)
    await d.agent.exchange()
    expect(d.claims).toEqual([reservation, reservation])
    expect(d.quotaResults).toEqual([QuotaPaceStatus.SETTLED, QuotaPaceStatus.SETTLED, QuotaPaceStatus.SETTLED])
  })
})
