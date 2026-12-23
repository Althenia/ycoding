import { expect, test } from "bun:test"
import { create } from "../../../apps/shared/node_modules/@bufbuild/protobuf"
import { ControlSchema, FrameSchema, ScopeSchema, encodeStrict, encodeLossless, operations, coordination_recipients_get_RequestSchema, coordination_recipients_set_RequestSchema } from "../../../apps/shared/src/protocol/v5"
import { harness } from "./support/relay"

test("the binary relay hands each attention notice's recipient list to Web Push, title or not", async () => {
  const pushed: unknown[] = []
  const h = await harness({ notifyPush: async (_owner, events) => void pushed.push(...[events].flat()) })
  const agent = await h.attach("agent", "agent")
  for (const attention of [[], ["ses_failed"]]) {
    await h.relay.handleAgentMessage("agent", encodeStrict(FrameSchema, create(FrameSchema, {
      revision: 5, connectionEpoch: agent.connectionEpoch, ledger: 1, deliveryOrdinal: BigInt(attention.length + 1), tinyConsumedThrough: 0n,
      body: { case: "control", value: create(ControlSchema, { kind: { case: "status", value: { running: [], attention,
        failed: { items: attention }, details: { items: attention.map((sessionId) => ({ sessionId, audience: { muted: true, excludedSubscriptionIds: [] } })) } } } }) },
    })).slice().buffer)
  }
  expect(pushed).toContainEqual(expect.objectContaining({ sessionID: "ses_failed", need: "failed", audience: { muted: true, excludedSubscriptionIds: [] } }))
})

test.each(["owner", "foreign", "revoked"] as const)("only the owner reaches the recipient operations: %s", async (kind) => {
  const h = await harness({ authorize: async () => kind === "revoked" ? { ok: false, reason: "revoked_session" } : { ok: true, ownerID: kind === "owner" ? "owner" : "other" } })
  await h.attach("agent", "agent")
  const client = await h.attach("client")
  for (const name of ["coordination.recipients.get", "coordination.recipients.set"]) {
    const operation = operations.find((item) => item.diagnosticName === name)!
    const params = { groupID: encodeLossless("grp_aaaaaaaaaaaa") }
    const payload = name === "coordination.recipients.get"
      ? encodeStrict(coordination_recipients_get_RequestSchema, create(coordination_recipients_get_RequestSchema, { params }))
      : encodeStrict(coordination_recipients_set_RequestSchema, create(coordination_recipients_set_RequestSchema, { params, payload: { scope: "all", categories: [], machine: true, master: true, excludedSubscriptionIds: [], excludedSubscriptionIDs: [] } } as never))
    client.request(operation.operationId, create(ScopeSchema, { target: { case: "machine", value: {} } }), payload, 512, h.now())
    await h.send("client").catch(() => undefined)
  }
  expect(h.receive("agent").flatMap((entry) => entry.decisions).filter((entry) => entry.type === "dispatch")).toHaveLength(kind === "owner" ? 2 : 0)
})
