import { expect, test } from "bun:test"
import { ControlSchema, LedgerClass, create } from "../../../apps/shared/src/protocol/v5"
import type { Connection } from "../../../apps/shared/src/protocol/v5/connection"
import { defaultBudgets } from "../../../apps/shared/src/protocol/v5/connection"
import { frameReservation } from "../../../apps/shared/src/remote/index"
import { harness } from "./support/relay"

const agentIdentity = (connectionID: string, credentialExpiresAt = 1_000_000) => ({
  connectionID,
  role: "agent" as const,
  ownerID: "owner",
  deviceID: "device",
  browserSessionID: connectionID,
  credentialExpiresAt,
})

async function frameFromAgent(h: Awaited<ReturnType<typeof harness>>, agent: Connection, at: number) {
  h.at(at)
  const body = { case: "control" as const, value: create(ControlSchema, { kind: { case: "inventoryInvalidated", value: {} } }) }
  agent.enqueue(body, frameReservation(body), h.now())
  await h.send("agent")
  h.receive("agent")
}

async function readThrough(h: Awaited<ReturnType<typeof harness>>, client: string, agentName: string, agent: Connection) {
  h.request((await h.attach(client)))
  await h.send(client)
  const dispatch = h.receive(agentName).flatMap((entry) => entry.decisions).find((entry) => entry.type === "dispatch")
  if (dispatch?.type !== "dispatch") return false
  agent.consume(LedgerClass.NORMAL, dispatch.ordinal, h.now())
  agent.enqueue(h.result(dispatch), 512, h.now())
  await h.send(agentName)
  return h.receive(client).flatMap((entry) => entry.decisions).some((entry) => entry.type === "settled")
}

test("a device replaces its own half-open connection once that connection missed the delivery budget", async () => {
  const h = await harness({ start: 0 })
  const agent = await h.attach("agent", "agent")
  await frameFromAgent(h, agent, 29_000)

  h.at(29_000 + defaultBudgets.deliveryTimeoutMs + 1_500)
  const replacement = await h.attach("agent-2", "agent")

  expect(h.close).toEqual([{ id: "agent", code: 1012, reason: "EPOCH:agent-replaced" }])
  expect(replacement.state).toBe("established")
  expect(h.relay.agentConnected()).toBe(true)
  expect(await readThrough(h, "browser", "agent-2", replacement)).toBe(true)
})

test("a live duplicate connector for the same device is still rejected with 4409", async () => {
  const h = await harness({ start: 0 })
  const agent = await h.attach("agent", "agent")
  await frameFromAgent(h, agent, 20_000)

  h.at(20_000 + defaultBudgets.pingIntervalMs - 1)
  await h.attach("agent-2", "agent")

  expect(h.close).toEqual([{ id: "agent-2", code: 4409, reason: "DIRECTION:agent-conflict" }])
  expect(h.relay.agentConnected()).toBe(true)
  expect(await readThrough(h, "browser", "agent", agent)).toBe(true)
})

test("an incumbent whose agent credential expired never locks out its replacement", async () => {
  const h = await harness({ start: 0 })
  const agent = await h.attach("agent", "agent", { credentialExpiresAt: 10_000 })
  await frameFromAgent(h, agent, 9_500)

  h.at(10_200)
  const replacement = await h.attach("agent-2", "agent", { credentialExpiresAt: 610_000 })

  expect(h.close.filter((entry) => entry.id === "agent-2")).toEqual([])
  expect(replacement.state).toBe("established")
  expect(h.relay.agentConnected()).toBe(true)
})

test("a resumed relay judges a restored agent by its last frame, not by the restore", async () => {
  const h = await harness({ start: 0 })
  const agent = await h.attach("agent", "agent")
  await frameFromAgent(h, agent, 20_000)
  h.at(20_000 + defaultBudgets.creditDelayMs)
  h.relay.sweep()
  h.receive("agent")
  const snapshot = h.relay.snapshot()
  if (!snapshot) throw new Error("Expected a relay snapshot")
  expect(snapshot.peers.map((peer) => [peer.connectionID, peer.seenAt])).toEqual([["agent", 20_000]])

  const resumed = await harness({ start: 20_000 + defaultBudgets.deliveryTimeoutMs + 1_000 })
  resumed.relay.resume(snapshot.device, snapshot.peers.map((peer) => ({ identity: agentIdentity(peer.connectionID), peer })))
  expect(resumed.relay.agentConnected()).toBe(false)
  const replacement = await resumed.attach("agent-2", "agent")

  expect(resumed.close).toEqual([{ id: "agent", code: 1012, reason: "EPOCH:agent-replaced" }])
  expect(replacement.state).toBe("established")
  expect(resumed.relay.agentConnected()).toBe(true)
})
