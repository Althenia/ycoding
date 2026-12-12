import { expect, jest, test } from "bun:test"
import { ControlSchema, QuotaPaceStatus, StatusSchema, create } from "../../../apps/shared/src/protocol/v5"
import { quotaToWire } from "../../../apps/shared/src/remote/index"
import { closeDelayMs } from "../src/relay/binary-adapter"
import { withDevice } from "./support/device-relay"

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
