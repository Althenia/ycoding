import { expect, test } from "bun:test"
import { Connector_Error_code, LedgerClass } from "../../../apps/shared/src/protocol/v5"
import type { Frame } from "../../../apps/shared/src/protocol/v5"
import type { Connection } from "../../../apps/shared/src/protocol/v5/connection"
import { defaultBudgets } from "../../../apps/shared/src/protocol/v5/connection"
import { RemoteLimits } from "../../../apps/shared/src/remote/index"
import { harness, relayFailures } from "./support/relay"

function offlineNotices(frames: readonly { frame?: Frame }[]) {
  return frames.flatMap(({ frame }) => {
    if (frame?.body.case !== "control") return []
    const kind = frame.body.value.kind
    if (kind.case !== "notice" || kind.value.kind.case !== "offline") return []
    return [kind.value.kind.value.atMs]
  })
}

test("a request that finds no agent gets the offline notice, then a typed agent_unavailable result, on an open connection", async () => {
  const h = await harness({ start: 7_000 })
  const client = await h.attach("client")
  const requestID = h.request(client)
  await h.send("client")

  const received = h.receive("client")
  const kinds = received.flatMap(({ frame }) =>
    frame?.body.case === "result" ? ["result"] : frame?.body.case === "control" && frame.body.value.kind.case === "notice" ? ["notice"] : [])
  expect(kinds).toEqual(["notice", "result"])
  expect(offlineNotices(received)).toEqual([7_000n])
  expect(relayFailures(received)).toEqual([
    { requestID, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-unavailable: The machine could not take this request" },
  ])
  expect(h.close).toEqual([])
  expect(client.state).toBe("established")

  const retry = h.request(client)
  await h.send("client")
  expect(relayFailures(h.receive("client")).map((entry) => entry.requestID)).toEqual([retry])
  expect(client.state).toBe("established")
})

test("the offline notice carries the relay clock at the moment it saw no agent", async () => {
  const h = await harness({ start: 1_000 })
  const client = await h.attach("client")
  h.at(41_234)
  h.request(client)
  await h.send("client")

  expect(offlineNotices(h.receive("client"))).toEqual([41_234n])
  expect(h.close).toEqual([])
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
  expect(h.close).toEqual([])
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
  expect(h.close).toEqual([{ id: "agent", code: 4401, reason: "DIRECTION:credential-expired" }])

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

test("a held request receives the offline notice and a typed agent_unavailable result only when the outage is confirmed", async () => {
  const h = await harness({ start: 1_000 })
  await h.attach("agent", "agent")
  const client = await h.attach("client")
  h.at(10_000)
  await h.relay.agentClosed(agentIdentity("agent"))
  h.at(10_400)
  const requestID = h.request(client)
  await h.send("client")
  h.at(10_400 + defaultBudgets.creditDelayMs)
  h.relay.sweep()
  expect(relayFailures(h.receive("client"))).toEqual([])

  h.at(10_000 + RemoteLimits.agentOfflineConfirmMs - 1)
  client.advance(h.now())
  await h.send("client")
  h.relay.sweep()
  expect(client.state).toBe("established")
  expect(h.close).toEqual([{ id: "agent", code: 1012, reason: "EPOCH:peer-closed" }])

  h.at(10_000 + RemoteLimits.agentOfflineConfirmMs)
  await h.relay.confirmOffline()
  const received = h.receive("client")
  expect(offlineNotices(received)).toEqual([10_000n])
  expect(relayFailures(received)).toEqual([
    { requestID, code: Connector_Error_code.CONNECTOR_ERROR_CODE_AGENT_UNAVAILABLE, message: "agent-unavailable: The machine could not take this request" },
  ])
  expect(h.close.filter((entry) => entry.id === "client")).toEqual([])
  client.advance(h.now())
  await h.send("client")
  expect(client.state).toBe("established")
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
