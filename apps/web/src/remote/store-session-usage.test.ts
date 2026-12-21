import { expect, test } from "bun:test"
import { createRemoteHttp } from "./http"
import { createRemoteStore } from "./store"
import type { RemoteRequestOutcome } from "./transport"

const autonomy = {
  mode: "normal",
  permissions: "manual",
  guardrails: "manual",
  answers: "manual",
  effective: {
    permissions: "manual",
    guardrails: "manual",
    answers: "manual",
    inherited: {},
    deferred: false,
    guardrailsEnabled: true,
  },
}

const okUsage = (cost: number, logical = 2): RemoteRequestOutcome => ({
  status: "ok",
  value: {
    data: {
      group: "model",
      rows: [],
      rowCount: 1,
      scope: "session",
      total: {
        logical,
        physical: logical,
        helpers: 0,
        continued: 0,
        fallback: 0,
        tokens: { input: 10, output: 5, reasoning: 0, cache: { read: 0, write: 0 } },
        cost,
        costProvenance: "recorded",
        costCoverage: { pricedRequests: 1, unpricedRequests: 0 },
      },
    },
  },
})

function fixture(queue: RemoteRequestOutcome[]) {
  let seq = 1
  let usageCalls = 0
  let clock = 1_000
  const store = createRemoteStore({
    http: createRemoteHttp(),
    batchMs: 0,
    monotonicNow: () => clock,
    createTransport: (_deviceID, nextCallbacks) => ({
      connect: () => nextCallbacks.onStatus?.({ kind: "open" }),
      close: () => {},
      setPriority: () => {},
      status: () => ({ kind: "open" }),
      hasMatchingContract: () => true,
      request: async (operation, input) => {
        if (operation === "event.subscribe") return { status: "ok", value: { subscription_id: "sub-usage" } }
        if (operation === "session.snapshot") {
          const sessionID = typeof input === "object" && input !== null && "sessionID" in input && typeof input.sessionID === "string" ? input.sessionID : "ses_usage"
          return {
            status: "ok",
            value: {
              data: {
                sourceEpoch: "epoch_usage",
                session: { id: sessionID, title: "Usage", time: { created: 1, updated: 1 } },
                messages: [],
                watermark: { type: "log.synced", aggregateID: sessionID, seq: seq++ },
              },
            },
          }
        }
        if (operation === "session.usageReport") {
          usageCalls += 1
          return queue.shift() ?? { status: "failed", error: { code: "internal_error", message: "No queued usage response" } }
        }
        return { status: "ok", value: { data: operation === "session.autonomy.get" ? autonomy : [] } }
      },
    }),
  })
  const settle = async () => {
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
  }
  return {
    store,
    settle,
    calls: () => usageCalls,
    advance: (ms: number) => {
      clock += ms
    },
  }
}

test("startSessionUsageRead maps failed, unknown, and unavailable outcomes to typed failures", async () => {
  const f = fixture([
    { status: "failed", error: { code: "service_unavailable", message: "Usage preparation failed and is retrying" } },
    { status: "unknown", error: { code: "outcome_unknown", message: "The stream did not settle before its deadline" } },
    { status: "unavailable", reason: "request-limit" },
  ])
  try {
    f.store.connect("dev_usage")
    await f.store.selectSession("ses_a")
    await f.settle()
    expect(f.store.state().sessionUsage).toEqual({
      sessionID: "ses_a",
      unavailable: true,
      failure: { code: "service_unavailable", message: "Usage preparation failed and is retrying" },
    })

    await f.store.selectSession("ses_b")
    await f.settle()
    expect(f.store.state().sessionUsage).toEqual({
      sessionID: "ses_b",
      unavailable: true,
      failure: { code: "outcome_unknown", message: "The stream did not settle before its deadline" },
    })

    await f.store.selectSession("ses_c")
    await f.settle()
    expect(f.store.state().sessionUsage).toEqual({
      sessionID: "ses_c",
      unavailable: true,
      failure: { code: "request-limit", message: "Session usage is unavailable on this connection." },
    })
  } finally {
    f.store.dispose()
  }
})

test("startSessionUsageRead retains stale total on failed or invalid reread and recovers on ok", async () => {
  const f = fixture([
    okUsage(0.42, 2),
    {
      status: "ok",
      value: {
        data: {
          group: "model",
          rows: [],
          rowCount: 1,
          scope: "subtree",
          secret: "sk-must-not-leak",
          total: {
            logical: 3,
            physical: 3,
            helpers: 0,
            continued: 0,
            fallback: 0,
            tokens: { input: 10, output: 5, reasoning: 0, cache: { read: 0, write: 0 } },
            cost: 0.99,
            costProvenance: "recorded",
            costCoverage: { pricedRequests: 1, unpricedRequests: 0 },
          },
        },
      },
    },
    { status: "failed", error: { code: "timeout", message: "The request timed out." } },
    okUsage(1.25, 4),
  ])
  try {
    f.store.connect("dev_usage")
    await f.store.selectSession("ses_a")
    await f.settle()
    expect(f.store.state().sessionUsage).toEqual({
      sessionID: "ses_a",
      total: { cost: 0.42, costCoverage: { pricedRequests: 1, unpricedRequests: 0 }, tokens: 15, logical: 2 },
    })

    f.advance(60_000)
    await f.store.selectSession("ses_a")
    await f.settle()
    const invalidState = f.store.state().sessionUsage
    expect(invalidState).toEqual({
      sessionID: "ses_a",
      total: { cost: 0.42, costCoverage: { pricedRequests: 1, unpricedRequests: 0 }, tokens: 15, logical: 2 },
      unavailable: true,
      failure: { code: "unexpected_scope", message: "The device returned usage for a different scope." },
    })
    expect(invalidState?.failure?.message).not.toContain("sk-must-not-leak")

    f.advance(60_000)
    await f.store.selectSession("ses_a")
    await f.settle()
    expect(f.store.state().sessionUsage).toEqual({
      sessionID: "ses_a",
      total: { cost: 0.42, costCoverage: { pricedRequests: 1, unpricedRequests: 0 }, tokens: 15, logical: 2 },
      unavailable: true,
      failure: { code: "timeout", message: "The request timed out." },
    })

    f.advance(60_000)
    await f.store.selectSession("ses_a")
    await f.settle()
    expect(f.store.state().sessionUsage).toEqual({
      sessionID: "ses_a",
      total: { cost: 1.25, costCoverage: { pricedRequests: 1, unpricedRequests: 0 }, tokens: 15, logical: 4 },
    })
  } finally {
    f.store.dispose()
  }
})

test("startSessionUsageRead clears sessionUsage and suppresses further reads on unknown_operation", async () => {
  const f = fixture([
    { status: "failed", error: { code: "unknown_operation", message: "Unsupported operation" } },
  ])
  try {
    f.store.connect("dev_usage")
    await f.store.selectSession("ses_a")
    await f.settle()
    expect(f.store.state().sessionUsage).toBeUndefined()
    expect(f.calls()).toBe(1)

    await f.store.selectSession("ses_b")
    await f.settle()
    expect(f.store.state().sessionUsage).toBeUndefined()
    expect(f.calls()).toBe(1)
  } finally {
    f.store.dispose()
  }
})

test("startSessionUsageRead does not carry stale total across different sessions", async () => {
  const f = fixture([
    okUsage(0.42, 2),
    { status: "failed", error: { code: "service_unavailable", message: "Usage preparation failed and is retrying" } },
  ])
  try {
    f.store.connect("dev_usage")
    await f.store.selectSession("ses_a")
    await f.settle()
    expect(f.store.state().sessionUsage?.total?.cost).toBe(0.42)

    await f.store.selectSession("ses_b")
    await f.settle()
    expect(f.store.state().sessionUsage).toEqual({
      sessionID: "ses_b",
      unavailable: true,
      failure: { code: "service_unavailable", message: "Usage preparation failed and is retrying" },
    })
  } finally {
    f.store.dispose()
  }
})
