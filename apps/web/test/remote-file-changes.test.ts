import { describe, expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore, type RemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { noResend } from "./transport-fence"
import { startRelayDouble, type RelayDouble, type RelayHandlerResult } from "./relay-double"

type Harness = {
  readonly store: RemoteStore
  readonly relay: RelayDouble
  readonly flush: () => Promise<void>
  readonly runUntil: (predicate: () => boolean, attempts?: number) => Promise<void>
  readonly stop: () => Promise<void>
}

type RequestHandler = (request: {
  readonly operation: string
  readonly input?: Readonly<Record<string, unknown>>
  readonly sessionID?: string
}) => RelayHandlerResult

/**
 * Relay-double harness for the captured file-change reads. It rides the shared double
 * over a real HTTP and WebSocket boundary and drives batching and reconnect timers by
 * hand, so a pending read can be gated deterministically.
 */
async function harness(options: {
  readonly handler?: RequestHandler
  readonly requestTimeoutMs?: number
  readonly maxInFlight?: number
  readonly now?: () => number
} = {}): Promise<Harness> {
  const relay = await startRelayDouble({ handler: options.handler, advertisedSessions: ["ses_a", "ses_b"] })
  const timers: (() => void)[] = []
  // Exclude long-delay timers. A manual flush drives batching, reconnect backoff,
  // and the short request timeout selected by the timeout regression.
  const schedule = (callback: () => void, ms = 0) => {
    if (ms >= 1_000) return () => {}
    timers.push(callback)
    return () => {
      const index = timers.indexOf(callback)
      if (index >= 0) timers.splice(index, 1)
    }
  }
  const flush = async () => {
    await Bun.sleep(15)
    const pending = timers.splice(0)
    for (const callback of pending) callback()
  }
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers) =>
      createRemoteTransport({ ...noResend,
        url: relay.wsURL(deviceID),
        handlers,
        resetDelayMs: 10,
        maxDelayMs: 20,
        schedule,
        requestTimeoutMs: options.requestTimeoutMs,
        maxInFlight: options.maxInFlight,
      }),
    schedule,
    batchMs: 20,
    now: options.now ?? (() => 1_000),
  })
  const runUntil = async (predicate: () => boolean, attempts = 200) => {
    for (let index = 0; index < attempts && !predicate(); index += 1) {
      await flush()
      await Bun.sleep(5)
    }
    if (!predicate()) throw new Error("runUntil did not settle")
  }
  return {
    store,
    relay,
    flush,
    runUntil,
    stop: async () => {
      store.dispose()
      await relay.stop()
    },
  }
}

/** Loads the account and connects the only enrolled device. */
async function connect(test: Harness) {
  await test.store.load()
  await test.runUntil(() => test.store.state().sessions.length > 0)
}

/** A deferred read: the test releases the response when it wants it to settle. */
function deferred(): { readonly promise: Promise<void>; readonly release: () => void } {
  let release = () => {}
  const promise = new Promise<void>((resolve) => {
    release = resolve
  })
  return { promise, release }
}

describe("captured file changes", () => {
  const change = (path: string, placementMessageID = "msg_reply") => ({ placementMessageID, path, additions: 1, deletions: 1, status: "modified", files: [{ path, diff: "@@ -1 +1 @@\n-old\n+new", additions: 1, deletions: 1, status: "modified" }] })
  test("reads the connector's per-segment captured summary", async () => {
    const test = await harness({ handler: (request) => request.operation === "session.capturedChanges.list"
      ? { ok: true, value: { data: [change("src/a.ts", "msg_reply_1"), change("src/b.ts", "msg_reply_2")] } }
      : "default" })
    try {
      await connect(test)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.store.state().view?.capturedChanges?.length === 2)
      expect(test.store.state().view?.capturedChanges).toMatchObject([{ placementMessageID: "msg_reply_1", path: "src/a.ts" }, { placementMessageID: "msg_reply_2", path: "src/b.ts" }])
      expect(test.relay.requests.filter((request) => request.operation === "session.capturedChanges.list")).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("publishes captured pages only after the final cursor page settles", async () => {
    const gate = deferred()
    const test = await harness({ handler: async (request) => {
      if (request.operation !== "session.capturedChanges.list") return "default"
      if (request.input?.cursor === "page_2") { await gate.promise; return { ok: true, value: { data: [change("src/b.ts", "msg_reply_2")] } } }
      return { ok: true, value: { data: [change("src/a.ts", "msg_reply_1")], cursor: { next: "page_2" } } }
    } })
    try {
      await connect(test)
      void test.store.selectSession("ses_a")
      await test.runUntil(() => test.relay.requests.filter((request) => request.operation === "session.capturedChanges.list").length === 2)
      expect(test.store.state().view?.capturedChanges).toBeUndefined()
      gate.release()
      await test.runUntil(() => test.store.state().view?.capturedChanges?.length === 2)
      expect(test.store.state().view?.capturedChanges?.map((file) => [file.placementMessageID, file.path])).toEqual([["msg_reply_1", "src/a.ts"], ["msg_reply_2", "src/b.ts"]])
    } finally { gate.release(); await test.stop() }
  })

  test("re-reads captured changes after a same-device reconnect", async () => {
    let revision = 0
    const test = await harness({ handler: (request) => request.operation === "session.capturedChanges.list"
      ? { ok: true, value: revision === 0 ? { data: [] } : { data: [change("src/new.ts")] } }
      : "default" })
    try {
      await connect(test)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.store.state().view?.capturedChanges?.length === 0)
      revision = 1
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.store.state().view?.capturedChanges?.length === 1)
      expect(test.relay.requests.filter((request) => request.operation === "session.capturedChanges.list").length).toBeGreaterThanOrEqual(2)
    } finally { await test.stop() }
  })

  test("coalesces parent settlement and completed-child notices into one budgeted captured refresh", async () => {
    let clock = 1_000
    let revision = 0
    const test = await harness({ now: () => clock, handler: (request) => request.operation === "session.capturedChanges.list"
      ? { ok: true, value: revision === 0 ? { data: [] } : { data: [change("src/child.ts")] } }
      : "default" })
    try {
      await connect(test)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.store.state().view?.capturedChanges?.length === 0)
      revision = 1
      clock += 10_000
      test.relay.pushEvent("ses_a", { id: "evt_step", type: "session.step.ended", data: { sessionID: "ses_a", assistantMessageID: "msg_reply" } })
      test.relay.pushEvent("ses_a", { id: "evt_child", type: "session.synthetic", durable: { aggregateID: "ses_a", seq: 2, version: 1 }, data: { sessionID: "ses_a", metadata: { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 1 }, text: "Child completed" } })
      await test.runUntil(() => test.store.state().view?.capturedChanges?.length === 1)
      expect(test.relay.requests.filter((request) => request.operation === "session.capturedChanges.list")).toHaveLength(2)
    } finally { await test.stop() }
  })

  test("an older machine without captured changes gets no Conversation card or error", async () => {
    let clock = 1_000
    const test = await harness({ now: () => clock, handler: (request) => request.operation === "session.capturedChanges.list"
      ? { ok: false, code: "unknown_operation", message: "unsupported" }
      : "default" })
    try {
      await connect(test)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.relay.requests.some((request) => request.operation === "session.capturedChanges.list"))
      await test.flush()
      await test.flush()
      expect(test.store.state().view?.capturedChanges).toBeUndefined()
      expect(test.store.state().notice).toBeUndefined()
      clock += 10_000
      test.relay.pushEvent("ses_a", { id: "evt_new_step", type: "session.step.ended", data: { sessionID: "ses_a", assistantMessageID: "msg_reply" } })
      await test.flush()
      await test.flush()
      await test.flush()
      expect(test.relay.requests.filter((request) => request.operation === "session.capturedChanges.list")).toHaveLength(1)
    } finally { await test.stop() }
  })

  test("keeps last-confirmed captured changes on transient failures and clears only when unsupported", async () => {
    let mode: "ok" | "transient" | "unsupported" = "ok"
    const test = await harness({ handler: (request) => {
      if (request.operation !== "session.capturedChanges.list") return "default"
      if (mode === "ok") return { ok: true, value: { data: [change("src/kept.ts")] } }
      if (mode === "transient") return { ok: false, code: "internal_error", message: "temporary read failure" }
      return { ok: false, code: "unknown_operation", message: "unsupported" }
    } })
    try {
      await connect(test)
      await test.store.selectSession("ses_a")
      await test.runUntil(() => test.store.state().view?.capturedChanges?.length === 1)
      mode = "transient"
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.relay.requests.filter((request) => request.operation === "session.capturedChanges.list").length >= 2)
      await test.flush()
      expect(test.store.state().view?.capturedChanges).toMatchObject([{ path: "src/kept.ts" }])
      mode = "unsupported"
      test.relay.dropConnections(1006, "")
      await test.runUntil(() => test.relay.requests.filter((request) => request.operation === "session.capturedChanges.list").length >= 3)
      await test.runUntil(() => test.store.state().view?.capturedChanges === undefined)
      expect(test.store.state().view?.capturedChanges).toBeUndefined()
    } finally { await test.stop() }
  })
})
