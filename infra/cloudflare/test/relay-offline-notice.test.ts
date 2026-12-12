import { expect, test } from "bun:test"
import { LedgerClass } from "../../../apps/shared/src/protocol/v5"
import type { Frame } from "../../../apps/shared/src/protocol/v5"
import type { Connection } from "../../../apps/shared/src/protocol/v5/connection"
import { defaultBudgets } from "../../../apps/shared/src/protocol/v5/connection"
import { RemoteLimits } from "../../../apps/shared/src/remote/index"
import { harness } from "./support/relay"

function offlineNotices(frames: readonly { frame?: Frame }[]) {
  return frames.flatMap(({ frame }) => {
    if (frame?.body.case !== "control") return []
    const kind = frame.body.value.kind
    if (kind.case !== "notice" || kind.value.kind.case !== "offline") return []
    return [kind.value.kind.value.atMs]
  })
}

test("a request that finds no agent gets the offline notice, then the 1012 close, in that order", async () => {
  const order: string[] = []
  let closes = () => 0
  const h = await harness({
    start: 7_000,
    send: (id) => order.push(`send:${id}:closes=${closes()}`),
  })
  closes = () => h.close.length
  const client = await h.attach("client")
  h.request(client)
  order.length = 0
  await h.send("client")

  expect(h.close).toEqual([{ id: "client", code: 1012, reason: "EPOCH" }])
  expect(order).toEqual(["send:client:closes=0"])
  expect(offlineNotices(h.receive("client"))).toEqual([7_000n])
})

test("the offline notice carries the relay clock at the moment it saw no agent", async () => {
  const h = await harness({ start: 1_000 })
  const client = await h.attach("client")
  h.at(41_234)
  h.request(client)
  await h.send("client")

  expect(offlineNotices(h.receive("client"))).toEqual([41_234n])
  expect(h.close.map((entry) => entry.code)).toEqual([1012])
})

test("the immediate offline notice raises no push or page alert and reaches only the requesting peer", async () => {
  const pushes: unknown[] = []
  const h = await harness({ notifyPush: async (_owner, event) => { pushes.push(event); return [] } })
  const bystander = await h.attach("bystander")
  const client = await h.attach("client")
  h.request(client)
  await h.send("client")
  await Bun.sleep(20)

  const frames = h.receive("client")
  expect(offlineNotices(frames)).toHaveLength(1)
  const presented = frames.flatMap(({ frame }) =>
    frame?.body.case === "control" && frame.body.value.kind.case === "notice" && frame.body.value.kind.value.kind.case === "present"
      ? [frame.body.value.kind.value.kind.value] : [])
  expect(presented).toEqual([])
  expect(pushes).toEqual([])
  expect(offlineNotices(h.receive("bystander"))).toEqual([])
  expect(h.close.map((entry) => entry.id)).toEqual(["client"])
  expect(bystander.state).toBe("established")
})

const agentIdentity = (connectionID: string, credentialExpiresAt = 1_000_000) => ({
  connectionID,
  role: "agent" as const,
  ownerID: "owner",
  deviceID: "device",
  browserSessionID: connectionID,
  credentialExpiresAt,
})

async function answer(h: Awaited<ReturnType<typeof harness>>, agentName: string, agent: Connection, client: string) {
  h.receive(agentName)
  const dispatch = (h.collected.get(agentName) ?? []).flatMap((entry) => entry.decisions).find((entry) => entry.type === "dispatch")
  if (dispatch?.type !== "dispatch") return false
  agent.consume(LedgerClass.NORMAL, dispatch.ordinal, h.now())
  agent.enqueue(h.result(dispatch), 512, h.now())
  await h.send(agentName)
  return h.receive(client).flatMap((entry) => entry.decisions).some((entry) => entry.type === "settled")
}

async function handshake(h: Awaited<ReturnType<typeof harness>>, name: string, peer: Connection) {
  peer.start(h.now())
  await h.send(name)
  h.receive(name)
  await h.send(name)
  h.receive(name)
}

test("a request that arrives while the agent is still handshaking settles once the agent is established", async () => {
  const h = await harness({ start: 1_000 })
  const agent = await h.attach("agent", "agent", {}, undefined, false)
  const client = await h.attach("client")
  h.request(client)
  await h.send("client")

  expect(offlineNotices(h.receive("client"))).toEqual([])
  expect(h.close).toEqual([])

  await handshake(h, "agent", agent)
  expect(await answer(h, "agent", agent, "client")).toBe(true)
  expect(h.close).toEqual([])
})

test("a request in the reconnect window after the agent closed waits for the replacement agent", async () => {
  const h = await harness({ start: 1_000 })
  await h.attach("agent", "agent")
  const client = await h.attach("client")
  h.at(10_000)
  await h.relay.agentClosed(agentIdentity("agent"))

  h.at(10_400)
  h.request(client)
  await h.send("client")
  expect(offlineNotices(h.receive("client"))).toEqual([])
  expect(h.close.filter((entry) => entry.id === "client")).toEqual([])
  expect(await h.relay.online()).toBe(true)

  h.at(11_300)
  const replacement = await h.attach("agent-2", "agent")
  expect(await answer(h, "agent-2", replacement, "client")).toBe(true)
  expect(client.state).toBe("established")
  expect(await h.relay.online()).toBe(true)
})

test("the agent's credential expiry opens the reconnect window instead of an offline verdict", async () => {
  const expiresAt = 600_000
  const h = await harness({ start: 0 })
  await h.attach("agent", "agent", { credentialExpiresAt: expiresAt })
  const client = await h.attach("client", "client", { credentialExpiresAt: 2_000_000 })
  h.at(expiresAt)
  h.relay.sweep()
  expect(h.close).toEqual([{ id: "agent", code: 4401, reason: "DIRECTION" }])

  h.at(expiresAt + 400)
  h.request(client)
  await h.send("client")
  expect(offlineNotices(h.receive("client"))).toEqual([])
  expect(h.close.filter((entry) => entry.id === "client")).toEqual([])
  expect(await h.relay.online()).toBe(true)

  h.at(expiresAt + 1_300)
  const replacement = await h.attach("agent-2", "agent", { credentialExpiresAt: expiresAt + 600_000 })
  expect(await answer(h, "agent-2", replacement, "client")).toBe(true)
})

test("a held request receives the offline notice and the 1012 close only when the outage is confirmed", async () => {
  const h = await harness({ start: 1_000 })
  await h.attach("agent", "agent")
  const client = await h.attach("client")
  h.at(10_000)
  await h.relay.agentClosed(agentIdentity("agent"))
  h.at(10_400)
  h.request(client)
  await h.send("client")
  h.at(10_400 + defaultBudgets.creditDelayMs)
  h.relay.sweep()
  h.receive("client")

  h.at(10_000 + RemoteLimits.agentOfflineConfirmMs - 1)
  client.advance(h.now())
  await h.send("client")
  h.relay.sweep()
  expect(client.state).toBe("established")
  expect(h.close).toEqual([{ id: "agent", code: 1012, reason: "EPOCH" }])

  h.at(10_000 + RemoteLimits.agentOfflineConfirmMs)
  await h.relay.confirmOffline()
  expect(offlineNotices(h.receive("client"))).toEqual([10_000n])
  expect(h.close.filter((entry) => entry.id === "client")).toEqual([{ id: "client", code: 1012, reason: "EPOCH" }])
  expect(await h.relay.online()).toBe(false)
})

test("a device that never connected is offline at once and reported offline", async () => {
  const h = await harness({ start: 3_000 })
  const client = await h.attach("client")
  h.request(client)
  await h.send("client")
  expect(offlineNotices(h.receive("client"))).toEqual([3_000n])
  expect(await h.relay.online()).toBe(false)
})
