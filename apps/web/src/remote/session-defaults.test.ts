import { expect, test } from "bun:test"
import { QueryClient } from "@tanstack/solid-query"
import type { RemoteRequestOutcome } from "../../../shared/src/remote/transport"
import { createRemoteQueries, remoteKeys, type RemoteLink } from "./queries"
import { autonomyDefaultLabel, autonomyDefaultsChange, type SessionDefaults, type SessionDefaultsState } from "./session-defaults"

const scope = { deviceID: "dev_mac", generation: 1 }
const stored: SessionDefaults = { permissions: "manual", guardrails: "manual", answers: "manual", execution: "sandboxed" }
const ok = (data: unknown): RemoteRequestOutcome => ({ status: "ok", value: { data } })

function harness(answers: readonly RemoteRequestOutcome[]) {
  const sent: unknown[] = []
  const queue = [...answers]
  const link = {
    request: async (_: unknown, operation: string, request?: { readonly input?: unknown }) => {
      sent.push([operation, request?.input])
      const next = queue.shift()
      if (!next) throw new Error(`Unexpected ${operation}`)
      return next
    },
  } as unknown as RemoteLink
  const client = new QueryClient()
  const queries = createRemoteQueries(link, client)
  const read = () => client.getQueryData<SessionDefaultsState>(remoteKeys.sessionDefaults(scope))
  return { sent, client, queries, read }
}

test("a stored default is read and a switch change is saved as the machine confirms it", async () => {
  const h = harness([ok(stored), ok({ ...stored, execution: "full_access" })])
  await h.client.fetchQuery(h.queries.sessionDefaults(scope, true))
  await h.queries.sessionDefaultsMutation(scope).mutationFn({ execution: "full_access" })
  expect(h.sent).toEqual([["autonomyDefaults.get", { includeExecution: true }], ["autonomyDefaults.set", { execution: "full_access", includeExecution: true }]])
  expect(h.read()).toEqual({ read: "ready", defaults: { ...stored, execution: "full_access" } })
})

test("a refused change keeps the stored default and says why", async () => {
  const h = harness([ok(stored), { status: "failed", error: { code: "invalid_message", message: "Global configuration is read-only" } } as RemoteRequestOutcome])
  await h.client.fetchQuery(h.queries.sessionDefaults(scope, true))
  await h.queries.sessionDefaultsMutation(scope).mutationFn(autonomyDefaultsChange(true))
  const state = h.read()
  expect(state?.defaults).toEqual(stored)
  expect(state?.sending).toBeUndefined()
  expect(state?.message).toContain("Global configuration is read-only")
})

test("the Autonomy switch names the stored mode and changes all three categories together", () => {
  expect(autonomyDefaultsChange(true)).toEqual({ permissions: "approve_for_me", guardrails: "approve_for_me", answers: "approve_for_me" })
  expect(autonomyDefaultsChange(false)).toEqual({ permissions: "manual", guardrails: "manual", answers: "manual" })
  expect(autonomyDefaultLabel({ permissions: "auto", guardrails: "auto", answers: "auto" })).toBe("Auto")
  expect(autonomyDefaultLabel({ permissions: "manual", guardrails: "auto", answers: "manual" })).toBe("Custom")
})
