import { expect, test } from "bun:test"
import type { Connection } from "../../../apps/shared/src/protocol/v5/connection"
import { ControlSchema, create, PrioritySchema, PriorityMode } from "../../../apps/shared/src/protocol/v5"
import type { Frame } from "../../../apps/shared/src/protocol/v5"
import { defaultBudgets } from "../../../apps/shared/src/protocol/v5/connection"
import { frameReservation } from "../../../apps/shared/src/remote/index"
import { withDevice } from "./support/device-relay"
import { harness } from "./support/relay"

type Harness = Awaited<ReturnType<typeof harness>>

function told(h: Harness, agent = "agent") {
  h.receive(agent)
  return (h.collected.get(agent) ?? []).flatMap((entry) => {
    const body = entry.frame?.body
    if (body?.case !== "control" || body.value.kind.case !== "priority") return []
    return [body.value.kind.value.mode === PriorityMode.BACKGROUND ? "hidden" : "visible"]
  })
}

function priority(mode: PriorityMode): Frame["body"] {
  return {
    case: "control",
    value: create(ControlSchema, { kind: { case: "priority", value: create(PrioritySchema, { mode }) } }),
  }
}

async function show(h: Harness, id: string, peer: Connection, mode: PriorityMode) {
  const body = priority(mode)
  peer.enqueue(body, frameReservation(body), h.now())
  await h.send(id)
}

test("a device with no browser or a visible one is told nothing", async () => {
  const h = await harness()
  await h.attach("agent", "agent")
  await h.attach("tab")
  h.relay.detach("tab")
  expect(told(h)).toEqual([])
})

test("a device follows its only browser hiding, returning and leaving", async () => {
  const h = await harness()
  await h.attach("agent", "agent")
  const tab = await h.attach("tab")
  await show(h, "tab", tab, PriorityMode.BACKGROUND)
  expect(told(h)).toEqual(["hidden"])
  await show(h, "tab", tab, PriorityMode.INTERACTIVE)
  expect(told(h)).toEqual(["hidden", "visible"])
  await show(h, "tab", tab, PriorityMode.BACKGROUND)
  h.relay.detach("tab")
  expect(told(h)).toEqual(["hidden", "visible", "hidden", "visible"])
})

test("one visible browser keeps a device visible while another is hidden", async () => {
  const h = await harness()
  await h.attach("agent", "agent")
  const first = await h.attach("first")
  await h.attach("second")
  await show(h, "first", first, PriorityMode.BACKGROUND)
  expect(told(h)).toEqual([])
})

test("a device that reconnects beside a hidden browser learns at once that it is hidden", async () => {
  const h = await harness()
  await h.attach("agent", "agent")
  const tab = await h.attach("tab")
  await show(h, "tab", tab, PriorityMode.BACKGROUND)
  h.relay.detach("agent")
  await h.attach("agent-2", "agent")
  expect(told(h, "agent-2")).toEqual(["hidden"])
})

test("a woken relay still treats a hidden browser as hidden", async () => {
  await withDevice(async (d) => {
    await d.agent.open(60_000)
    await d.client.open(60_000)
    await d.client.send(priority(PriorityMode.BACKGROUND))
    for (const delay of [defaultBudgets.creditDelayMs, defaultBudgets.creditDelayMs, defaultBudgets.pingIntervalMs]) {
      await d.advance(delay)
      await d.client.settle(2)
      await d.agent.settle(2)
    }
    const told = () => d.controls.filter((kind) => kind === "priority").length
    const before = told()
    d.hibernate()
    await d.advance(defaultBudgets.pingIntervalMs)
    await d.client.settle(2)
    await d.agent.settle(2)
    expect([told(), d.closed]).toEqual([before, []])
    await d.client.send(priority(PriorityMode.INTERACTIVE))
    await d.agent.settle(2)
    expect(told()).toBe(before + 1)
  })
})
