import { describe, expect, spyOn, test } from "bun:test"
import { create, decodeRemoteResult, RemoteLimits, TypedPayloadSchema } from "@ycoding-ai/remote"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport } from "../src/remote/transport"
import { noResend } from "./transport-fence"
import { startRelayDouble, waitFor, type RelayHandlerOutcome, type RelayRequestHandler } from "./relay-double"

function gate() {
  return Promise.withResolvers<RelayHandlerOutcome>()
}

async function harness(handler: RelayRequestHandler, now?: () => number, deterministicIDs = true) {
  let modelDeadline: (() => void) | undefined
  const relay = await startRelayDouble({ handler: async (request) => {
    const outcome = await handler(request)
    if (request.operation === "session.switchModel" && typeof outcome === "object" && outcome !== null && "ok" in outcome && !outcome.ok && outcome.code === "outcome_unknown")
      return { wire: () => {
        if (!modelDeadline) throw new Error("Missing model-switch deadline")
        modelDeadline()
      } }
    return outcome
  }, advertisedSessions: ["ses_a", "ses_b"] })
  let ids = 0
  let transport: ReturnType<typeof createRemoteTransport> | undefined
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers) => (transport = createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10, maxDelayMs: 20,
      now: () => 0,
      schedule: (callback, ms) => {
        if (ms === RemoteLimits.compactionTimeoutMs) {
          modelDeadline = callback
          return () => { if (modelDeadline === callback) modelDeadline = undefined }
        }
        const timer = setTimeout(callback, ms)
        return () => clearTimeout(timer)
      },
    })),
    ...(deterministicIDs ? { createMessageID: () => `msg_send_${++ids}` } : {}),
    now,
    batchMs: 0,
  })
  await store.load()
  await waitFor(() => store.state().sessions.length > 0)
  await store.selectSession("ses_a")
  return { store, relay, get transport() { return transport }, stop: async () => { store.dispose(); await relay.stop() } }
}

const source = { id: "ses_a", projectID: "prj_test", location: { directory: "/work" }, title: "Source" }

describe("remote Session nonblocking sends", () => {
  test("model switching preserves the browser connection through live selection and prompt admission", async () => {
    const model = { id: "next", providerID: "synthetic", variant: "high", profile: "work" }
    const selected = gate()
    const context = await harness((request) => request.operation === "session.switchModel" ? selected.promise : "default")
    try {
      const transport = context.transport
      expect(await context.store.sendPrompt({ text: "Use the selected model", delivery: "steer", model })).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.switchModel"))
      expect(context.store.state().transport.kind).toBe("open")
      expect(context.store.state().connection.kind).toBe("connected")
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(0)
      context.relay.pushEvent("ses_a", { type: "session.model.selected", data: { sessionID: "ses_a", model },
        durable: { aggregateID: "ses_a", seq: 1, version: 1 } })
      await waitFor(() => context.store.state().view?.model?.id === model.id)
      selected.resolve({ ok: true, value: { data: {} } })
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt"))
      expect(context.store.state().transport.kind).toBe("open")
      expect(context.store.state().connection.kind).toBe("connected")
      expect(context.transport).toBe(transport)
      expect(context.relay.closeEvents).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
    } finally { selected.resolve("default"); await context.stop() }
  })

  test("fork sends the selected turn exactly once and rejects an invalid turn before dispatch", async () => {
    const context = await harness(request => request.operation === "session.fork"
      ? { ok: true, value: { data: { ...source, id: "ses_branch", title: "Review copy" } } }
      : "default")
    try {
      expect(await context.store.forkSession("ses_a", "invalid")).toMatchObject({ status: "failed" })
      expect(context.relay.requests.some(request => request.operation === "session.fork")).toBe(false)
      expect(await context.store.forkSession("ses_a", "msg_123")).toEqual({ status: "ok", sessionID: "ses_branch", message: "Forked to Review copy." })
      expect(context.relay.requests.filter(request => request.operation === "session.fork")).toMatchObject([
        { sessionID: "ses_a", input: { messageID: "msg_123" } },
      ])
      expect(context.store.state().activeSessionID).toBe("ses_a")
      expect(context.relay.rejectedFrames).toEqual([])
    } finally { await context.stop() }
  })

  test("standalone scope from the Session list prevents prompt dispatch", async () => {
    const context = await harness((request) => {
      if (request.operation === "session.list") return { ok: true, value: { data: [{ ...source, scope: "standalone" }] } }
      if (request.sessionID === source.id && (request.operation === "session.get" || request.operation === "session.snapshot"))
        return { ok: false, code: "not_found", message: "Session not found" }
      return "default"
    })
    try {
      expect(context.store.state().selectedSessionInfo).toMatchObject({ id: source.id, scope: "standalone" })
      expect(await context.store.sendPrompt({ text: "Must not send", delivery: "queue" })).toBe(false)
      expect(context.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
    } finally { await context.stop() }
  })
  const snapshotInfo = { id: "ses_deep", scope: "bound", projectID: "prj_test", title: "Deep", location: { directory: "/work" }, cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, time: { created: 1, updated: 1 } }
  const snapshot = (session: typeof snapshotInfo, aggregateID: string, seq = 0) => ({
    sourceEpoch: "epoch_1",
    session,
    messages: [],
    watermark: { type: "log.synced", aggregateID, seq },
  })

  for (const [name, sessionBytes, expectedError] of [
    ["empty Session", [], "required presence"],
    ["invalid scope", [0x88, 0x01, 0x03], "enum"],
  ] as const) test(`deep-linked placement rejects ${name} at the v5 snapshot decoder`, () => {
    const wireBytes = Uint8Array.of(0x0a, sessionBytes.length + 2, 0x12, sessionBytes.length, ...sessionBytes)
    const payload = create(TypedPayloadSchema, { typeName: "ycoding.v5.session_snapshot_Result", payload: wireBytes })
    expect(() => decodeRemoteResult("session.snapshot", payload)).toThrow(expectedError)
  })

  for (const [name, sessionID, aggregateID] of [
    ["mismatched Session", "ses_other", "ses_deep"],
    ["foreign watermark", "ses_deep", "ses_other"],
  ] as const)
    test(`deep-linked placement rejects ${name} snapshot authority`, async () => {
      const context = await harness((request) => request.sessionID !== "ses_deep" ? "default"
        : request.operation === "session.get" ? { ok: false, code: "not_found", message: "Not found" }
        : request.operation === "session.snapshot" ? { ok: true, value: snapshot({ ...snapshotInfo, id: sessionID }, aggregateID) } : "default")
      try {
        await context.store.selectSession("ses_deep")
        expect(context.store.state().transport.kind).toBe("open")
        expect(context.store.state().notice).toBe("The session snapshot was not readable, so the current history is kept.")
        expect(await context.store.sendPrompt({ text: "Must not send", delivery: "queue" })).toBe(true)
        expect(context.store.state().mutations).toEqual([expect.objectContaining({ kind: "prompt", state: "sending" })])
        expect(context.store.state().mutationToasts ?? []).toEqual([])
        expect(context.relay.requests.filter((request) => request.operation === "session.prompt" && request.sessionID === "ses_deep")).toHaveLength(0)
      } finally { await context.stop() }
    })

  test("deep-linked placement rejects stale snapshot authority", async () => {
    let reads = 0
    const context = await harness((request) => request.sessionID !== "ses_deep" ? "default"
      : request.operation === "session.get" ? { ok: false, code: "not_found", message: "Not found" }
      : request.operation === "session.snapshot" ? { ok: true, value: ++reads === 1
        ? snapshot({ ...snapshotInfo, scope: "standalone" }, "ses_deep", 5)
        : snapshot(snapshotInfo, "ses_deep", 4) } : "default")
    try {
      await context.store.selectSession("ses_deep")
      expect(context.store.state().view).toMatchObject({ scope: "standalone", watermark: 5 })
      await context.store.reloadMessages()
      expect(reads).toBe(2)
      expect(context.store.state().transport.kind).toBe("open")
      expect(context.store.state().view).toMatchObject({ scope: "standalone", watermark: 5 })
      expect(await context.store.sendPrompt({ text: "Must not send", delivery: "queue" })).toBe(false)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt" && request.sessionID === "ses_deep")).toHaveLength(0)
    } finally { await context.stop() }
  })

  test("placement change prevents queued and retried prompt dispatch", async () => {
    const modelGate = gate()
    const context = await harness((request) => request.operation === "session.switchModel" ? modelGate.promise : "default")
    try {
      expect(await context.store.sendPrompt({ text: "First", delivery: "steer", model: { id: "next", providerID: "synthetic" } })).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.switchModel"))
      expect(await context.store.sendPrompt({ text: "Queued", delivery: "queue" })).toBe(true)
      context.relay.pushEvent("ses_a", {
        type: "session.created",
        data: { sessionID: source.id, scope: "standalone", projectID: source.projectID, location: source.location, title: source.title, created: 1 },
        durable: { aggregateID: source.id, seq: 1, version: 2 },
      })
      await waitFor(() => context.store.state().view?.scope === "standalone")
      modelGate.resolve({ ok: true, value: { data: {} } })
      await Bun.sleep(40)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      for (const mutation of context.store.state().mutations) await context.store.retryMutation(mutation.id)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(0)
    } finally { modelGate.resolve("default"); await context.stop() }
  })

  for (const outcome of ["standalone", "failed", "legacy"] as const)
    test(`deep-linked placement ${outcome} queues sends while loading and dispatches only once bound`, async () => {
      const detail = gate()
      const context = await harness((request) => request.sessionID === "ses_deep" && request.operation === "session.get" ? detail.promise
        : request.sessionID === "ses_deep" && request.operation === "session.snapshot" && outcome === "failed" ? { ok: false, code: "not_found", message: "Not found" } : "default")
      try {
        const selection = context.store.selectSession("ses_deep")
        await waitFor(() => context.relay.requests.some((request) => request.operation === "session.get" && request.sessionID === "ses_deep"))
        expect(context.store.state().selectedSessionInfo?.scope).toBeUndefined()
        expect(await context.store.sendPrompt({ text: "Pending", delivery: "queue" })).toBe(true)
        const pendingID = context.store.state().mutations[0]!.id
        expect(context.store.state().mutations[0]).toMatchObject({ id: pendingID, state: "sending" })
        expect(context.store.state().view?.messages.find((message) => message.id === pendingID)).toMatchObject({ text: "Pending", state: "pending" })
        expect(context.store.state().mutationToasts ?? []).toEqual([])
        expect(context.relay.requests.filter((request) => request.operation === "session.prompt" && request.sessionID === "ses_deep")).toHaveLength(0)
        detail.resolve(outcome === "failed" ? { ok: false, code: "not_found", message: "Not found" } : { ok: true, value: { data: { id: "ses_deep", ...(outcome === "standalone" ? { scope: "standalone" } : {}) } } })
        await selection
        expect(context.store.state().selectedSessionInfo?.scope).toBe(outcome === "failed" ? undefined : outcome === "legacy" ? "bound" : "standalone")
        if (outcome === "legacy") {
          await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt" && request.sessionID === "ses_deep" && request.input?.id === pendingID))
          await waitFor(() => context.store.state().mutations.length === 0)
        }
        expect(await context.store.sendPrompt({ text: "Resolved", delivery: "steer" })).toBe(outcome !== "standalone")
        if (outcome === "legacy") {
          await waitFor(() => context.relay.requests.filter((request) => request.operation === "session.prompt" && request.sessionID === "ses_deep").length === 2)
        }
        expect(context.relay.requests.filter((request) => request.operation === "session.prompt" && request.sessionID === "ses_deep")).toHaveLength(outcome === "legacy" ? 2 : 0)
        expect(context.store.state().mutationToasts ?? []).toEqual([])
      } finally { detail.resolve({ ok: false, code: "not_found", message: "Not found" }); await context.stop() }
    })

  test("confirms a lost model-switch response from the exact selected model without sending it again", async () => {
    const target = { id: "model-next", providerID: "synthetic", variant: "high", profile: "synthetic-account" }
    let switched = false
    const context = await harness((request) => {
      if (request.operation === "session.switchModel") {
        switched = true
        return { ok: false, code: "outcome_unknown", message: "The model-switch response was lost" }
      }
      if (switched && request.operation === "session.get" && request.sessionID === "ses_a")
        return { ok: true, value: { data: { id: "ses_a", title: "Alpha session", model: target } } }
      return "default"
    })
    try {
      expect(await context.store.switchModel(target)).toBe(true)
      expect(context.store.state().view?.model).toEqual(target)
      expect(context.store.state().mutations).toEqual([])
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
      expect(context.store.state().transport.kind).toBe("open")
    } finally { await context.stop() }
  })

  for (const mismatch of ["id", "providerID", "variant", "profile", "missing"] as const)
    test(`keeps a model-switch outcome unknown when the read differs in ${mismatch}`, async () => {
      const target = { id: "model-next", providerID: "synthetic", variant: "high", profile: "synthetic-account" }
      let switched = false
      const context = await harness((request) => {
        if (request.operation === "session.switchModel") {
          switched = true
          return { ok: false, code: "outcome_unknown", message: "The model-switch response was lost" }
        }
        if (switched && request.operation === "session.get" && request.sessionID === "ses_a")
          return { ok: true, value: { data: { id: "ses_a", title: "Alpha session", ...(mismatch === "missing" ? {} : { model: { ...target, [mismatch]: "different" } }) } } }
        return "default"
      })
      try {
        expect(await context.store.switchModel(target)).toBe(false)
        expect(context.store.state().mutations).toEqual([expect.objectContaining({ state: "unknown", operation: "session.switchModel" })])
        expect(context.store.state().mutationToasts).toEqual([expect.objectContaining({ state: "unknown" })])
        expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
        expect(context.store.state().transport.kind).toBe("open")
      } finally { await context.stop() }
    })

  test("confirms a model prerequisite before sending its prompt, without repeating the switch", async () => {
    const target = { id: "model-next", providerID: "synthetic" }
    let switched = false
    const context = await harness((request) => {
      if (request.operation === "session.switchModel") {
        switched = true
        return { ok: false, code: "outcome_unknown", message: "The model-switch response was lost" }
      }
      if (switched && request.operation === "session.get" && request.sessionID === "ses_a")
        return { ok: true, value: { data: { id: "ses_a", title: "Alpha session", model: target } } }
      return "default"
    })
    try {
      expect(await context.store.sendPrompt({ text: "Use the selected model", model: target, delivery: "steer" })).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt"))
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
    } finally { await context.stop() }
  })

  for (const scenario of [
    { kind: "prompt", code: "outcome_unknown", rebind: true },
    { kind: "command", code: "outcome_unknown", rebind: false },
    { kind: "prompt", code: "forbidden", rebind: false },
    { kind: "prompt", code: "forbidden", rebind: true },
    { kind: "command", code: "invalid_message", rebind: false },
  ] as const) test(`${scenario.code}: model ${scenario.rebind ? "rebind" : "switch"} holds the submitted ${scenario.kind} across reconnect until manual recovery`, async () => {
    const kind = scenario.kind
    const state = scenario.code === "outcome_unknown" ? "unknown" : "failed"
    const message = state === "unknown" ? "Lost model switch" : "Switch refused"
    const target = { id: "next", providerID: "synthetic", profile: "work" }
    const held = gate()
    let switches = 0
    const context = await harness((request) => {
      if (request.operation === "session.switchModel" && ++switches === 1) return held.promise
      if (request.operation === "session.snapshot") return { ok: true, value: {
        sourceEpoch: "epoch_1", session: { ...snapshotInfo, id: request.sessionID, ...(scenario.rebind ? { model: target } : {}) }, messages: [],
        watermark: { type: "log.synced", aggregateID: request.sessionID, seq: 0 },
      } }
      if (request.operation === "session.attachment.upload") return { ok: true, value: { uri: `ycoding-upload://${String(request.input?.uploadID)}` } }
      return "default"
    })
    try {
      const files = [{ uri: "data:text/plain;base64,SGk=", name: "hello.txt" }]
      const accepted = kind === "prompt"
        ? await context.store.sendPrompt({ text: "Original draft", delivery: "queue", model: target, forceModelSwitch: scenario.rebind, files })
        : await context.store.runCommand({ command: "review", arguments: "Original draft", delivery: "steer", model: { providerID: "synthetic", id: "next" }, files })
      expect(accepted).toBe(true)
      const id = context.store.state().mutations[0]!.id
      await waitFor(() => switches === 1)
      context.store.setDraft("ses_a", "Newer draft")
      held.resolve({ ok: false, code: scenario.code, message })
      const mutation = () => context.store.state().mutations.find(entry => entry.id === id)
      const admissions = () => context.relay.requests.filter(request => request.operation === `session.${kind}`)
      await waitFor(() => mutation()?.state === state || switches > 1)
      expect(switches).toBe(1)
      expect(mutation()).toMatchObject({ state, phase: "preparing", input: { files } })
      expect(mutation()?.detail).toContain(state === "unknown" ? "Model switch unconfirmed" : `Model switch refused. ${message}`)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(admissions()).toHaveLength(0)
      context.relay.dropConnections(1012, "offline")
      await waitFor(() => context.relay.connections >= 2 && context.store.state().live?.verified === true && context.store.state().transport.kind === "open")
      await context.store.reloadMessages()
      expect(switches).toBe(1)
      expect(admissions()).toHaveLength(0)
      expect(mutation()?.state).toBe(state)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.store.state().view?.messages.find(message => message.id === id)).toMatchObject({ state: "pending", text: expect.stringContaining("Original draft") })
      expect(context.store.state().drafts.ses_a).toBe("Newer draft")
      const uploads = () => context.relay.requests.filter(request => request.operation === "session.attachment.upload")
      expect(uploads()).toHaveLength(1)
      if (kind === "prompt") {
        await context.store.retryMutation(id)
        expect(switches).toBe(2)
        expect(admissions()).toHaveLength(1)
        expect(admissions()[0]?.input).toMatchObject({ id, text: "Original draft", files: [{ name: "hello.txt", uri: expect.stringMatching(/^ycoding-upload:/) }] })
      } else {
        context.store.dismissMutation(id)
        expect(context.store.state().view?.messages.some(message => message.id === id)).toBe(false)
        expect(admissions()).toHaveLength(0)
      }
      expect(uploads()).toHaveLength(kind === "prompt" ? 2 : 1)
      expect(mutation()).toBeUndefined()
      expect(context.store.state().drafts.ses_a).toBe("Newer draft")
    } finally { held.resolve("default"); await context.stop() }
  })

  test("losing the connection during a model switch cannot replay it on resume", async () => {
    const held = gate()
    const context = await harness(request => request.operation === "session.switchModel" ? held.promise : "default")
    try {
      await context.store.sendPrompt({ text: "Do not repeat", delivery: "steer", model: { providerID: "synthetic", id: "next" } })
      const switches = () => context.relay.requests.filter(request => request.operation === "session.switchModel")
      await waitFor(() => switches().length === 1)
      context.relay.dropConnections(1012, "offline")
      await waitFor(() => context.relay.connections >= 2 && context.store.state().transport.kind === "open" && context.store.state().live?.verified === true)
      await context.store.reloadMessages()
      expect(context.store.state().mutations).toMatchObject([{ state: "unknown", phase: "preparing", input: { text: "Do not repeat" } }])
      expect(switches()).toHaveLength(1)
      expect(context.relay.requests.some(request => request.operation === "session.prompt")).toBe(false)
    } finally { held.resolve("default"); await context.stop() }
  })

  test("a permission decision settles independently while a model switch waits", async () => {
    const held = gate()
    const context = await harness(request => request.operation === "session.switchModel" ? held.promise : "default")
    try {
      await context.store.sendPrompt({ text: "Waiting", delivery: "steer", model: { providerID: "synthetic", id: "next" } })
      await waitFor(() => context.relay.requests.some(request => request.operation === "session.switchModel"))
      context.relay.pushEvent("ses_a", { type: "permission.asked", data: { id: "per_1", action: "edit", resources: ["src/**"] } })
      await waitFor(() => context.store.state().view?.requests.some(item => item.id === "per_1") === true)
      const reply = context.store.replyPermission("per_1", "once")
      await waitFor(() => context.store.state().view?.requests.length === 0)
      await reply
      expect(context.relay.requests.filter(request => request.operation === "session.permission.reply")).toMatchObject([{ sessionID: "ses_a", input: { requestID: "per_1", reply: "once" } }])
      expect(context.relay.requests.some(request => request.operation === "session.prompt")).toBe(false)
      held.resolve("default")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter(request => request.operation === "session.prompt")).toHaveLength(1)
    } finally { held.resolve("default"); await context.stop() }
  })

  test("does not use a former Session's model confirmation after navigation", async () => {
    const target = { id: "model-next", providerID: "synthetic" }
    const reading = Promise.withResolvers<"reading">()
    const confirmed = gate()
    let switched = false
    const context = await harness((request) => {
      if (request.operation === "session.switchModel") {
        switched = true
        return { ok: false, code: "outcome_unknown", message: "The model-switch response was lost" }
      }
      if (switched && request.operation === "session.get" && request.sessionID === "ses_a") {
        reading.resolve("reading")
        return confirmed.promise
      }
      return "default"
    })
    try {
      const outcome = context.store.switchModel(target)
      expect(await Promise.race([reading.promise, outcome])).toBe("reading")
      await context.store.selectSession("ses_b")
      confirmed.resolve({ ok: true, value: { data: { id: "ses_a", title: "Alpha session", model: target } } })
      expect(await outcome).toBe(false)
      expect(context.store.state().view?.id).toBe("ses_b")
      expect(context.store.state().view?.model).not.toEqual(target)
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
    } finally { confirmed.resolve("default"); await context.stop() }
  })

  test("keeps a rejected model selection failed rather than inferring success from a read", async () => {
    const context = await harness((request) => request.operation === "session.switchModel"
      ? { ok: false, code: "forbidden", message: "Model change is not allowed" } : "default")
    try {
      const before = context.relay.requests.filter((request) => request.operation === "session.get").length
      expect(await context.store.switchModel({ id: "model-next", providerID: "synthetic" })).toBe(false)
      expect(context.store.state().mutations).toEqual([expect.objectContaining({ state: "failed" })])
      expect(context.relay.requests.filter((request) => request.operation === "session.get")).toHaveLength(before)
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
    } finally { await context.stop() }
  })

  for (const known of [true, false]) test(`does not treat ${known ? "an already-selected profile" : "a missing baseline"} as proof that an uncertain profile rebind completed`, async () => {
    const target = { id: "model-next", providerID: "synthetic", profile: "synthetic-account" }
    const context = await harness((request) => {
      if (request.operation === "session.snapshot") return { ok: true, value: {
        sourceEpoch: "epoch_1", session: { id: request.sessionID, title: "Alpha session", ...(known ? { model: target } : {}) }, messages: [],
        watermark: { type: "log.synced", aggregateID: request.sessionID, seq: 0 },
      } }
      if (request.operation === "session.switchModel") return { ok: false, code: "outcome_unknown", message: "The profile rebind response was lost" }
      if (request.operation === "session.get") return { ok: true, value: { data: { id: request.sessionID, model: target } } }
      return "default"
    })
    try {
      expect(context.store.state().view?.model).toEqual(known ? target : undefined)
      expect(await context.store.switchModel(target)).toBe(false)
      expect(context.store.state().mutations).toEqual([expect.objectContaining({ state: "unknown", operation: "session.switchModel" })])
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
    } finally { await context.stop() }
  })

  for (const kind of ["prompt", "command"] as const) test(`keeps an acknowledged ${kind} visible when an earlier pending read settles empty`, async () => {
    const pending = gate()
    let hold = false
    const context = await harness((request) => request.operation === "session.pending.list" && hold ? pending.promise : "default")
    try {
      const before = context.relay.requests.filter((request) => request.operation === "session.pending.list").length
      hold = true
      const selection = context.store.selectSession("ses_a")
      await waitFor(() => context.relay.requests.filter((request) => request.operation === "session.pending.list").length > before)
      expect(await (kind === "prompt"
        ? context.store.sendPrompt({ text: "Keep this prompt", delivery: "steer" })
        : context.store.runCommand({ command: "build", arguments: "--fast", delivery: "queue" }))).toBe(true)
      const id = context.store.state().mutations[0]!.id
      const text = kind === "prompt" ? "Keep this prompt" : "/build --fast"
      expect(context.store.state().view?.messages.find((message) => message.id === id)).toMatchObject({ text, state: "pending" })
      await waitFor(() => context.store.state().mutations.length === 0)
      pending.resolve({ ok: true, value: { data: [] } })
      await selection
      expect(context.store.state().view?.messages.find((message) => message.id === id)).toMatchObject({ text, state: "pending" })
      context.relay.pushEvent("ses_a", { type: "session.input.admitted", durable: { aggregateID: "ses_a", seq: 1, version: 1 }, data: {
        inputID: id, input: { type: "user", delivery: kind === "prompt" ? "steer" : "queue", data: { text } },
      } })
      context.relay.pushEvent("ses_a", { type: "session.input.promoted", durable: { aggregateID: "ses_a", seq: 2, version: 1 }, data: { inputID: id } })
      await waitFor(() => context.store.state().view?.messages.find((message) => message.id === id)?.kind === "user" && context.store.state().view?.watermark === 2)
      expect(context.store.state().view?.messages.filter((message) => message.id === id)).toEqual([expect.objectContaining({ text, state: "promoted" })])
      expect(context.relay.requests.filter((request) => request.operation === `session.${kind}`)).toHaveLength(1)
    } finally { pending.resolve("default"); await context.stop() }
  })

  test("keeps a send already in flight when a pending read starts and its acknowledgement arrives first", async () => {
    const pending = gate()
    const admission = gate()
    let hold = false
    const context = await harness((request) => request.operation === "session.pending.list" && hold ? pending.promise
      : request.operation === "session.prompt" ? admission.promise : "default")
    try {
      expect(await context.store.sendPrompt({ text: "Already sending", delivery: "steer" })).toBe(true)
      const id = context.store.state().mutations[0]!.id
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt"))
      hold = true
      const before = context.relay.requests.filter((request) => request.operation === "session.pending.list").length
      const reload = context.store.reloadMessages()
      await waitFor(() => context.relay.requests.filter((request) => request.operation === "session.pending.list").length > before)
      admission.resolve("default")
      await waitFor(() => context.store.state().mutations.length === 0)
      pending.resolve({ ok: true, value: { data: [] } })
      await reload
      expect(context.store.state().view?.messages.find((message) => message.id === id)).toMatchObject({ text: "Already sending", state: "pending" })
    } finally { pending.resolve("default"); admission.resolve("default"); await context.stop() }
  })

  test("keeps a live admission over an older pending read while removing pending rows already absent at read start", async () => {
    const pending = gate()
    let hold = false
    const context = await harness((request) => request.operation === "session.pending.list" && hold ? pending.promise : "default")
    try {
      context.relay.pushEvent("ses_a", { type: "session.input.admitted", durable: { aggregateID: "ses_a", seq: 1, version: 1 }, data: {
        inputID: "msg_old_pending", input: { type: "user", delivery: "steer", data: { text: "Earlier pending input" } },
      } })
      await waitFor(() => context.store.state().view?.watermark === 1)
      hold = true
      const before = context.relay.requests.filter((request) => request.operation === "session.pending.list").length
      const reload = context.store.reloadMessages()
      await waitFor(() => context.relay.requests.filter((request) => request.operation === "session.pending.list").length > before)
      context.relay.pushEvent("ses_a", { type: "session.input.admitted", durable: { aggregateID: "ses_a", seq: 2, version: 1 }, data: {
        inputID: "msg_live_pending", input: { type: "user", delivery: "queue", data: { text: "New live input" } },
      } })
      await waitFor(() => context.store.state().view?.watermark === 2)
      pending.resolve({ ok: true, value: { data: [] } })
      await reload
      expect(context.store.state().view?.messages.some((message) => message.id === "msg_old_pending")).toBe(false)
      expect(context.store.state().view?.messages.find((message) => message.id === "msg_live_pending")).toMatchObject({ text: "New live input", state: "pending", delivery: "queue" })
    } finally { pending.resolve("default"); await context.stop() }
  })

  test("queued prompt skills travel in one admission without early skill activation or a separate wake", async () => {
    const response = gate()
    const context = await harness((request) => request.operation === "session.prompt" ? response.promise : "default")
    try {
      expect(await context.store.sendPrompt({ text: "Review later", delivery: "queue", skills: ["audit", "test"] })).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt"))
      expect(context.relay.requests.filter((request) => request.operation === "session.skill")).toEqual([])
      expect(context.relay.requests.find((request) => request.operation === "session.prompt")?.input).toMatchObject({ text: "Review later", delivery: "queue", metadata: { skills: [{ id: "audit" }, { id: "test" }] } })
      response.resolve("default")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
    } finally { response.resolve("default"); await context.stop() }
  })

  test("returning to the original device preserves unadmitted text and attachments and automatically sends with the same ID", async () => {
    const upload = gate()
    let delayed = true
    const context = await harness((request) => request.operation === "session.attachment.upload" ? delayed ? upload.promise
      : { ok: true, value: { uri: `ycoding-upload://${String(request.input?.uploadID)}` } } : "default")
    try {
      const files = [{ uri: "data:text/plain;base64,SGk=", name: "note.txt" }]
      await context.store.sendPrompt({ text: "Accepted original", delivery: "steer", files })
      const id = context.store.state().mutations[0]!.id
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.attachment.upload"))
      context.store.connect("dev_other")
      await waitFor(() => context.store.state().sessions.length > 0)
      await context.store.selectSession("ses_a")
      expect(context.store.state().mutations).toEqual([])
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.store.state().view?.messages.some((message) => message.id === id)).toBe(false)
      await context.store.retryMutation(id)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toEqual([])
      context.relay.pushEvent("ses_a", { type: "session.input.admitted", durable: { aggregateID: "ses_a", seq: 1, version: 1 }, data: {
        inputID: id, input: { type: "user", delivery: "steer", data: { text: "Other device's independent history" } },
      } })
      await waitFor(() => context.store.state().view?.messages.some((message) => message.kind === "user" && message.text === "Other device's independent history") === true)
      delayed = false
      context.store.connect("dev_1")
      await waitFor(() => context.store.state().sessions.length > 0)
      await context.store.selectSession("ses_a")
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt" && request.input?.id === id))
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.store.state().view?.messages.find((message) => message.id === id)).toMatchObject({ text: "Accepted original", state: "pending" })
    } finally { upload.resolve("default"); await context.stop() }
  })

  test("accepts two drafts immediately with distinct bubbles and IDs while acknowledgements are delayed", async () => {
    const response = gate()
    const context = await harness((request) => request.operation === "session.prompt" ? response.promise : "default")
    try {
      const accepted: boolean[] = []
      void context.store.sendPrompt({ text: "First", delivery: "steer" }).then((value) => accepted.push(value))
      void context.store.sendPrompt({ text: "Second", delivery: "queue" }).then((value) => accepted.push(value))
      await waitFor(() => accepted.length === 2)
      expect(accepted).toEqual([true, true])
      expect(context.store.state().view?.messages.filter((message) => message.kind === "user").map((message) => message.text)).toEqual(["First", "Second"])
      expect(new Set(context.store.state().mutations.map((mutation) => mutation.id)).size).toBe(2)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt"))
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt").map((request) => request.input?.text)).toEqual(["First"])
      expect(context.store.state().mutations.every((mutation) => mutation.state === "sending")).toBe(true)
      response.resolve("default")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt").map((request) => request.input?.text)).toEqual(["First", "Second"])
    } finally { response.resolve("default"); await context.stop() }
  })

  test("accepts before uploads and model selection, and admits the selected skills only after their acknowledgements", async () => {
    const upload = gate()
    const model = gate()
    const admission = gate()
    const context = await harness((request) => {
      if (request.operation === "session.attachment.upload") return upload.promise
      if (request.operation === "session.switchModel") return model.promise
      if (request.operation === "session.prompt") return admission.promise
      return "default"
    })
    try {
      const files = [{ uri: "data:text/plain;base64,SGk=", name: "note.txt" }]
      expect(await context.store.sendPrompt({ text: "Use skill", delivery: "steer", files, model: { id: "next", providerID: "openai" }, skills: ["review"] })).toBe(true)
      const root = context.store.state().mutations[0]
      expect(root).toMatchObject({ kind: "prompt", phase: "preparing", input: { files } })
      expect(context.store.state().view?.messages.at(-1)).toMatchObject({ id: root?.id, text: "Use skill", state: "pending" })
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.attachment.upload"))
      expect(context.relay.requests.some((request) => request.operation === "session.switchModel")).toBe(false)
      const uploadID = context.relay.requests.find((request) => request.operation === "session.attachment.upload")?.input?.uploadID
      upload.resolve({ ok: true, value: { uri: `ycoding-upload://${String(uploadID)}` } })
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.switchModel"))
      expect(context.relay.requests.some((request) => request.operation === "session.skill")).toBe(false)
      model.resolve("default")
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt"))
      expect(context.relay.requests.find((request) => request.operation === "session.prompt")?.input?.metadata).toEqual({ skills: [{ id: "review" }] })
      expect(context.relay.requests.some((request) => request.operation === "session.skill")).toBe(false)
      admission.resolve("default")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt").every((request) => request.input?.id === root?.id)).toBe(true)
    } finally { upload.resolve("default"); model.resolve("default"); admission.resolve("default"); await context.stop() }
  })

  test("non-transient rejected prompt admission stops after one attempt across reconnect until explicit retry", async () => {
    let reject = true
    let model: Record<string, unknown> | undefined
    const session = () => ({ id: "ses_a", title: "ses_a", ...(model ? { model } : {}), time: { created: 1, updated: 1 } })
    const context = await harness((request) => {
      if (request.operation === "session.switchModel") {
        model = request.input?.model as Record<string, unknown> | undefined
        return { ok: true, value: { data: session() } }
      }
      if (request.operation === "session.snapshot" && request.sessionID === "ses_a") {
        return { ok: true, value: { sourceEpoch: "epoch_1", session: session(), messages: [], watermark: { type: "log.synced", aggregateID: "ses_a", seq: 0 } } }
      }
      if (request.operation === "session.list") {
        return { ok: true, value: { data: [session(), { id: "ses_b", title: "ses_b", time: { created: 1, updated: 1 } }], cursor: {} } }
      }
      if (request.operation === "session.get" && request.sessionID === "ses_a") {
        return { ok: true, value: { data: session() } }
      }
      if (request.operation === "session.prompt" && reject) {
        return { ok: false, code: "forbidden", message: "Prompt admission was rejected" }
      }
      return "default"
    })
    try {
      expect(await context.store.sendPrompt({ text: "Rejected once", delivery: "steer", model: { providerID: "openai", id: "model-a", profile: "profileA" }, forceModelSwitch: true })).toBe(true)
      const id = context.store.state().mutations[0]!.id
      context.store.setDraft("ses_a", "Preserved draft")
      await waitFor(() => context.store.state().mutations.some((entry) => entry.id === id && entry.state === "failed"))
      expect(context.store.state().mutations).toMatchObject([{ id, state: "failed", phase: "admitting", detail: "Prompt admission was rejected" }])
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
      context.relay.dropConnections(1012, "offline")
      await waitFor(() => context.relay.connections >= 2 && context.store.state().transport.kind === "open" && context.store.state().live?.verified === true)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
      reject = false
      await context.store.retryMutation(id)
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt").map((request) => request.input)).toEqual([
        { id, text: "Rejected once", delivery: "steer" },
        { id, text: "Rejected once", delivery: "steer" },
      ])
      expect(context.store.state().drafts.ses_a).toBe("Preserved draft")
    } finally { await context.stop() }
  })

  test("automatically retries a transient admission failure with stable IDs and selected skills without error toasts while preserving a newer draft", async () => {
    let attempts = 0
    const context = await harness((request) => {
      if (request.operation === "session.prompt") {
        attempts += 1
        if (attempts === 1) return { ok: false, code: "internal_error", message: "Admission failed" }
      }
      return "default"
    })
    try {
      expect(await context.store.sendPrompt({ text: "Try skills", delivery: "steer", skills: ["first", "second"] })).toBe(true)
      const root = context.store.state().mutations[0]!
      context.store.setDraft("ses_a", "Newer draft")
      await waitFor(() => attempts >= 1)
      expect(context.store.state().mutations.every((mutation) => mutation.state === "sending")).toBe(true)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.skill")).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt").map((request) => request.input?.metadata)).toEqual([
        { skills: [{ id: "first" }, { id: "second" }] }, { skills: [{ id: "first" }, { id: "second" }] },
      ])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt").every((request) => request.input?.id === root.id)).toBe(true)
      expect(context.store.state().drafts.ses_a).toBe("Newer draft")
      expect(context.store.state().mutationToasts ?? []).toEqual([])
    } finally { await context.stop() }
  })

  test("an admission event before acknowledgement settles the receipt and suppresses a later unknown result", async () => {
    const response = gate()
    const context = await harness((request) => request.operation === "session.prompt" ? response.promise : "default")
    try {
      expect(await context.store.sendPrompt({ text: "Durable first", delivery: "steer" })).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt"))
      const id = context.store.state().mutations[0]!.id
      context.relay.pushEvent("ses_a", { type: "session.input.admitted", durable: { aggregateID: "ses_a", seq: 1, version: 1 }, data: {
        inputID: id, input: { type: "user", delivery: "steer", data: { text: "Durable first" } },
      } })
      await waitFor(() => context.store.state().mutations.length === 0)
      context.relay.dropConnections(1012, "restart")
      await waitFor(() => context.relay.connections === 2 && context.store.state().transport.kind === "open")
      expect(context.store.state().mutations).toEqual([])
      expect(context.store.state().mutationToasts).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
    } finally { response.resolve("default"); await context.stop() }
  })

  test("reconciles an unknown selected-skill admission without replay or a wake", async () => {
    let close = true
    let admittedID: unknown
    const context = await harness((request) => {
      if (request.operation === "session.prompt" && close) {
        close = false
        admittedID = request.input?.id
        return "close"
      }
      if (request.operation === "session.pending.list" && admittedID) return { ok: true, value: { data: [{
        id: admittedID, sessionID: "ses_a", admittedSeq: 2, timeCreated: 2, type: "user", data: { text: "With skill" }, delivery: "steer",
      }] } }
      return "default"
    })
    try {
      expect(await context.store.sendPrompt({ text: "With skill", delivery: "steer", skills: ["review"] })).toBe(true)
      await waitFor(() => context.relay.connections === 2 && context.store.state().transport.kind === "open")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.skill")).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
    } finally { await context.stop() }
  })

  test("dropped standalone skill activation stays sending without error toasts and automatically retries with its original ID on reconnect", async () => {
    let close = true
    const context = await harness((request) => {
      if (request.operation === "session.skill" && close) { close = false; return "close" }
      return "default"
    })
    try {
      expect(await context.store.activateSkill("review")).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.skill"))
      expect(context.store.state().mutations.every((mutation) => mutation.state === "sending")).toBe(true)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
      await waitFor(() => context.relay.connections === 2 && context.store.state().mutations.length === 0)
      const skills = context.relay.requests.filter((request) => request.operation === "session.skill")
      expect(skills).toHaveLength(2)
      expect(skills[0]?.input?.id).toBe(skills[1]?.input?.id)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toEqual([])
    } finally { await context.stop() }
  })

  test("accepts command and standalone skill immediately, keeps sending state with zero error toasts on transient failure, and auto-retries", async () => {
    let fail = true
    const response = gate()
    const context = await harness((request) => {
      if (request.operation === "session.command" || request.operation === "session.skill") {
        return fail ? response.promise : "default"
      }
      return "default"
    })
    try {
      expect(await context.store.runCommand({ command: "build", arguments: "--fast", delivery: "steer" })).toBe(true)
      expect(await context.store.activateSkill("review")).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.command"))
      expect(context.relay.requests.filter((request) => request.operation === "session.skill")).toEqual([])
      expect(context.store.state().view?.messages.at(-1)).toMatchObject({ text: "/build --fast", state: "pending" })
      expect(context.store.state().mutations.map((mutation) => mutation.kind)).toEqual(["command", "skill"])
      fail = false
      response.resolve({ ok: false, code: "internal_error", message: "Rejected" })
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.command" || request.operation === "session.skill").map((request) => request.operation)).toEqual(["session.command", "session.command", "session.skill"])
      expect(context.store.state().mutationToasts ?? []).toEqual([])
    } finally { response.resolve("default"); await context.stop() }
  })

  test("retains interrupted upload files and a newer draft in sending state without error toasts and auto-retries cleanly", async () => {
    let attempts = 0
    const context = await harness((request) => {
      if (request.operation === "session.attachment.upload") {
        attempts += 1
        return attempts === 1
          ? { ok: false, code: "internal_error", message: "Upload failed" }
          : { ok: true, value: { uri: `ycoding-upload://${String(request.input?.uploadID)}` } }
      }
      return "default"
    })
    try {
      const files = [{ uri: "data:text/plain;base64,SGk=", name: "note.txt" }]
      expect(await context.store.sendPrompt({ text: "Original", delivery: "steer", files })).toBe(true)
      const root = context.store.state().mutations[0]!
      context.store.setDraft("ses_a", "Newer draft")
      await waitFor(() => attempts >= 1)
      expect(context.store.state().mutations.every((mutation) => mutation.state === "sending")).toBe(true)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.store.state().drafts.ses_a).toBe("Newer draft")
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.find((request) => request.operation === "session.prompt")?.input?.id).toBe(root.id)
    } finally { await context.stop() }
  })

  test("a refused upload stops after one attempt, shows the reason and keeps the text and files for Retry", async () => {
    let refuse = true
    const context = await harness((request) => {
      if (request.operation !== "session.attachment.upload") return "default"
      return refuse
        ? { ok: false, code: "forbidden", message: "Attachment exceeds the upload size limit" }
        : { ok: true, value: { uri: `ycoding-upload://${String(request.input?.uploadID)}` } }
    })
    const uploads = () => context.relay.requests.filter((request) => request.operation === "session.attachment.upload")
    const prompts = () => context.relay.requests.filter((request) => request.operation === "session.prompt")
    try {
      const files = [{ uri: "data:text/plain;base64,SGk=", name: "note.txt" }]
      expect(await context.store.sendPrompt({ text: "Original", delivery: "steer", files })).toBe(true)
      const id = context.store.state().mutations[0]!.id
      context.store.setDraft("ses_a", "Newer draft")
      await waitFor(() => context.store.state().mutations.some((entry) => entry.state === "failed"))
      expect(context.store.state().mutations).toMatchObject([{ id, state: "failed", detail: "Attachment exceeds the upload size limit", input: { text: "Original" } }])
      context.relay.dropConnections(1012, "offline")
      await waitFor(() => context.relay.connections >= 2 && context.store.state().transport.kind === "open" && context.store.state().live?.verified === true)
      expect(uploads()).toHaveLength(1)
      expect(prompts()).toHaveLength(0)
      refuse = false
      await context.store.retryMutation(id)
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(uploads()).toHaveLength(2)
      expect(prompts()).toHaveLength(1)
      expect(prompts()[0]!.input).toMatchObject({ id, text: "Original", files: [{ name: "note.txt" }] })
      expect(context.store.state().drafts.ses_a).toBe("Newer draft")
    } finally { await context.stop() }
  })

  test("stops after an old Session prerequisite acknowledges without error toasts and cannot mutate the new Session", async () => {
    const model = gate()
    const context = await harness((request) => request.operation === "session.switchModel" ? model.promise : "default")
    try {
      expect(await context.store.sendPrompt({ text: "Old", delivery: "steer", model: { id: "next", providerID: "openai" } })).toBe(true)
      const id = context.store.state().mutations[0]!.id
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.switchModel"))
      await context.store.selectSession("ses_b")
      context.store.setDraft("ses_b", "New Session draft")
      model.resolve("default")
      await Bun.sleep(40)
      expect(context.store.state().mutations.find((mutation) => mutation.id === id)?.state).toBe("sending")
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
      expect(context.store.state().view?.messages.some((message) => message.id === id)).toBe(false)
      expect(context.store.state().drafts.ses_b).toBe("New Session draft")
      await context.store.retryMutation(id)
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
      expect(context.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
    } finally { model.resolve("default"); await context.stop() }
  })

  test("device replacement hides old send receipts and does not dispatch their prerequisites on the new machine", async () => {
    const model = gate()
    const context = await harness((request) => request.operation === "session.switchModel" ? model.promise : "default")
    try {
      expect(await context.store.sendPrompt({ text: "Old device", delivery: "steer", model: { id: "next", providerID: "openai" } })).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.switchModel"))
      context.store.connect("dev_other")
      await waitFor(() => context.store.state().sessions.length > 0)
      await context.store.selectSession("ses_a")
      model.resolve("default")
      expect(context.store.state().mutations).toEqual([])
      expect(context.store.state().view?.messages.some((message) => message.kind === "user" && message.text === "Old device")).toBe(false)
      expect(context.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
    } finally { model.resolve("default"); await context.stop() }
  })

  test("rejects local invalid sends while accepting offline sends and dispatching them on reconnect with stable IDs", async () => {
    const context = await harness(() => "default")
    try {
      expect(await context.store.sendPrompt({ text: "", delivery: "steer" })).toBe(false)
      expect(await context.store.sendPrompt({ text: "x".repeat(RemoteLimits.maxAttachmentBytes + 1), delivery: "steer" })).toBe(false)
      expect(await context.store.sendPrompt({ text: "Invalid", delivery: "steer", skills: [" "] })).toBe(false)
      expect(await context.store.sendPrompt({ text: "Invalid", delivery: "steer", skills: Array.from({ length: 201 }, () => "audit") })).toBe(false)
      expect(await context.store.runCommand({ command: "", delivery: "steer" })).toBe(false)
      expect(await context.store.activateSkill(" ")).toBe(false)
      expect(context.store.state().mutations).toEqual([])
      expect(context.store.state().view?.messages).toEqual([])

      context.relay.dropConnections(1012, "offline")
      await waitFor(() => context.store.state().transport.kind !== "open")
      expect(await context.store.sendPrompt({ text: "Offline prompt", delivery: "steer" })).toBe(true)
      expect(await context.store.runCommand({ command: "build", delivery: "queue" })).toBe(true)
      expect(await context.store.activateSkill("review")).toBe(true)
      const queuedIDs = context.store.state().mutations.map((mutation) => mutation.id)
      expect(queuedIDs).toHaveLength(3)
      expect(context.store.state().mutations.every((mutation) => mutation.state === "sending")).toBe(true)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.store.state().view?.messages.filter((message) => message.kind === "user")).toEqual([
        expect.objectContaining({ id: queuedIDs[0], text: "Offline prompt", state: "pending" }),
        expect.objectContaining({ id: queuedIDs[1], text: "/build", state: "pending" }),
      ])

      await waitFor(() => context.relay.connections >= 2 && context.store.state().transport.kind === "open")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.find((request) => request.operation === "session.prompt")?.input?.id).toBe(queuedIDs[0])
      expect(context.relay.requests.find((request) => request.operation === "session.command")?.input?.id).toBe(queuedIDs[1])
      expect(context.relay.requests.find((request) => request.operation === "session.skill")?.input?.id).toBe(queuedIDs[2])

      context.relay.pushEvent("ses_a", { type: "session.input.consumed", durable: { aggregateID: "ses_a", seq: 1, version: 1 }, data: { inputIDs: [queuedIDs[0]] } })
      await waitFor(() => context.store.state().view?.messages.find((message) => message.id === queuedIDs[0])?.kind === "user" &&
        (context.store.state().view?.messages.find((message) => message.id === queuedIDs[0]) as { state?: string } | undefined)?.state === "consumed")
    } finally { await context.stop() }
  })

  test("retains queued prompts across machine offline outage and automatically sends them when online again", async () => {
    let agentOnline = true
    const context = await harness(() => {
      if (!agentOnline) return { ok: false, code: "agent_unavailable", message: "No local agent is connected" }
      return "default"
    })
    try {
      agentOnline = false
      context.relay.pushNotices({ type: "notice.offline", at: 5_000 })
      await waitFor(() => context.store.state().connection.kind === "offline")
      expect(context.store.state().activeSessionID).toBe("ses_a")
      expect(await context.store.sendPrompt({ text: "Queued while machine offline", delivery: "steer" })).toBe(true)
      const id = context.store.state().mutations[0]!.id
      expect(context.store.state().mutations[0]).toMatchObject({ id, state: "sending" })
      expect(context.store.state().view?.messages.find((message) => message.id === id)).toMatchObject({ text: "Queued while machine offline", state: "pending" })
      expect(context.store.state().mutationToasts ?? []).toEqual([])

      agentOnline = true
      context.store.connect("dev_1")
      await waitFor(() => context.store.state().transport.kind === "open" && context.store.state().sessions.length > 0)
      await context.store.selectSession("ses_a")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.find((request) => request.operation === "session.prompt")?.input).toMatchObject({ id, text: "Queued while machine offline" })
    } finally { await context.stop() }
  })

  test("serializes selection changes through admission acknowledgement and restores a later draft's chosen model", async () => {
    const admission = gate()
    const context = await harness((request) => {
      if (request.operation === "session.snapshot") return { ok: true, value: { sourceEpoch: "epoch_1", session: { ...snapshotInfo, id: request.sessionID, model: { id: "original", providerID: "openai" } }, messages: [], watermark: { type: "log.synced", aggregateID: request.sessionID, seq: 0 } } }
      if (request.operation === "session.prompt" && request.input?.text === "First model") return admission.promise
      return "default"
    })
    try {
      expect(await context.store.sendPrompt({ text: "First model", delivery: "steer", model: { id: "next", providerID: "openai" } })).toBe(true)
      expect(await context.store.sendPrompt({ text: "Restore original", delivery: "steer", model: { id: "original", providerID: "openai" } })).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.prompt"))
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
      admission.resolve("default")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => ["session.switchModel", "session.prompt"].includes(request.operation)).map((request) => [request.operation, request.input?.model ?? request.input?.text])).toEqual([
        ["session.switchModel", { id: "next", providerID: "openai" }], ["session.prompt", "First model"],
        ["session.switchModel", { id: "original", providerID: "openai" }], ["session.prompt", "Restore original"],
      ])
    } finally { admission.resolve("default"); await context.stop() }
  })

  test("transient model-switch failure keeps sending state without error toasts and auto-retries without repeating a completed upload", async () => {
    let modelAttempts = 0
    const context = await harness((request) => {
      if (request.operation === "session.attachment.upload") return { ok: true, value: { uri: `ycoding-upload://${String(request.input?.uploadID)}` } }
      if (request.operation === "session.switchModel") {
        modelAttempts += 1
        if (modelAttempts <= 2) return { ok: false, code: "internal_error", message: "Model failed" }
      }
      return "default"
    })
    try {
      expect(await context.store.sendPrompt({ text: "Retry model", delivery: "steer", files: [{ uri: "data:text/plain;base64,SGk=" }], model: { id: "next", providerID: "openai" } })).toBe(true)
      const root = context.store.state().mutations[0]!
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.attachment.upload")).toHaveLength(1)
      expect(context.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(3)
      expect(context.relay.requests.find((request) => request.operation === "session.prompt")?.input?.id).toBe(root.id)
    } finally { await context.stop() }
  })

  test("a send waiting on a retry keeps its model and skills: a later send with another model switches only after it is admitted", async () => {
    let fail = true
    const context = await harness((request) => request.operation === "session.prompt" && request.input?.text === "Original model" && fail
      ? { ok: false, code: "internal_error", message: "Admission failed" } : "default")
    const sent = () => context.relay.requests.filter((request) => request.operation === "session.prompt" || request.operation === "session.switchModel")
      .map((request) => request.operation === "session.prompt" ? String(request.input?.text) : `model ${(request.input?.model as { readonly id: string }).id}`)
    try {
      await context.store.sendPrompt({ text: "Original model", delivery: "steer", model: { id: "first", providerID: "openai" }, skills: ["first", "second"] })
      await waitFor(() => sent().includes("Original model"))
      const root = context.store.state().mutations[0]!
      expect(root.state).toBe("sending")
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      await context.store.sendPrompt({ text: "Other model", delivery: "steer", model: { id: "other", providerID: "openai" } })
      expect(sent()).toEqual(["model first", "Original model"])
      fail = false
      await context.store.retryMutation(root.id)
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(sent()).toEqual(["model first", "Original model", "Original model", "model other", "Other model"])
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.skill")).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt" && request.input?.text === "Original model").every((request) => request.input?.id === root.id)).toBe(true)
    } finally { await context.stop() }
  })

  test("a send waiting on a retry keeps its agent: a later send with another agent switches only after it is admitted", async () => {
    let fail = true
    let agent = "god"
    const context = await harness((request) => {
      if (request.operation === "session.switchAgent") agent = String(request.input?.agent)
      if (request.operation === "session.snapshot") return { ok: true, value: { sourceEpoch: "epoch_1", session: { ...snapshotInfo, id: request.sessionID, agent }, messages: [], watermark: { type: "log.synced", aggregateID: request.sessionID, seq: 0 } } }
      if (request.operation === "session.prompt" && request.input?.text === "Original agent" && fail) return { ok: false, code: "internal_error", message: "Admission failed" }
      return "default"
    })
    const sent = () => context.relay.requests.filter((request) => request.operation === "session.prompt" || request.operation === "session.switchAgent")
      .map((request) => request.operation === "session.prompt" ? String(request.input?.text) : `agent ${String(request.input?.agent)}`)
    try {
      await context.store.sendPrompt({ text: "Original agent", delivery: "steer", agent: "reviewer", skills: ["first", "second"] })
      await waitFor(() => sent().includes("Original agent"))
      const root = context.store.state().mutations[0]!
      await context.store.sendPrompt({ text: "Other agent", delivery: "steer", agent: "builder" })
      expect(sent()).toEqual(["agent reviewer", "Original agent"])
      fail = false
      await context.store.retryMutation(root.id)
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(sent()).toEqual(["agent reviewer", "Original agent", "Original agent", "agent builder", "Other agent"])
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.skill")).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt" && request.input?.text === "Original agent").map((request) => request.input?.id)).toEqual([root.id, root.id])
    } finally { await context.stop() }
  })

  test("a following prompt cannot execute ahead of an unacknowledged standalone skill activation", async () => {
    const skill = gate()
    const context = await harness((request) => request.operation === "session.skill" ? skill.promise : "default")
    try {
      expect(await context.store.activateSkill("review")).toBe(true)
      expect(await context.store.sendPrompt({ text: "Following", delivery: "steer" })).toBe(true)
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.skill"))
      expect(context.relay.requests.some((request) => request.operation === "session.prompt")).toBe(false)
      skill.resolve("default")
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(1)
    } finally { skill.resolve("default"); await context.stop() }
  })

  test("reconnect automatically restores attachment references lost with the connection while preserving selected skills and zero error toasts", async () => {
    let close = true
    const uploads = new Set<string>()
    const context = await harness((request) => {
      if (request.operation === "session.attachment.upload") {
        const uri = `ycoding-upload://${String(request.input?.uploadID)}`
        uploads.add(uri)
        return { ok: true, value: { uri } }
      }
      if (request.operation === "session.prompt" && close) { close = false; uploads.clear(); return "close" }
      if (request.operation === "session.prompt" && Array.isArray(request.input?.files) && !uploads.has(request.input.files[0]?.uri))
        return { ok: false, code: "invalid_message", message: "Attachment upload is unavailable or incomplete" }
      return "default"
    })
    try {
      await context.store.sendPrompt({ text: "Recover attachments", delivery: "steer", files: [{ uri: "data:text/plain;base64,SGk=" }], skills: ["review"] })
      const root = context.store.state().mutations[0]!
      await waitFor(() => context.relay.connections === 2 && context.store.state().mutations.length === 0)
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.attachment.upload")).toHaveLength(2)
      expect(context.relay.requests.filter((request) => request.operation === "session.skill")).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt").map((request) => request.input?.id)).toEqual([root.id, root.id])
    } finally { await context.stop() }
  })

  test("retry refreshes expired attachment references while preserving selected skills", async () => {
    let time = 1_000
    let fail = true
    const context = await harness((request) => {
      if (request.operation === "session.attachment.upload") return { ok: true, value: { uri: `ycoding-upload://${String(request.input?.uploadID)}` } }
      if (request.operation === "session.prompt" && fail) return { ok: false, code: "invalid_message", message: "Admission failed" }
      return "default"
    }, () => time)
    try {
      await context.store.sendPrompt({ text: "Expired attachments", delivery: "steer", files: [{ uri: "data:text/plain;base64,SGk=" }], skills: ["first", "second"] })
      await waitFor(() => context.store.state().mutations[0]?.state === "failed")
      const root = context.store.state().mutations[0]!
      expect(root.state).toBe("failed")
      expect(root.phase).toBe("admitting")
      expect(context.store.state().mutationToasts ?? []).toEqual([])
      time += RemoteLimits.attachmentTtlMs
      fail = false
      await context.store.retryMutation(root.id)
      await waitFor(() => context.store.state().mutations.length === 0)
      expect(context.relay.requests.filter((request) => request.operation === "session.attachment.upload").length).toBeGreaterThanOrEqual(2)
      expect(context.relay.requests.filter((request) => request.operation === "session.skill")).toEqual([])
      expect(context.store.state().mutations).toEqual([])
    } finally { await context.stop() }
  })

  test("parallel production message IDs remain unique when sends share a clock tick and random sample", async () => {
    const response = gate()
    const context = await harness((request) => request.operation === "session.prompt" ? response.promise : "default", undefined, false)
    try {
      const clock = spyOn(Date, "now").mockReturnValue(1_000)
      const random = spyOn(Math, "random").mockReturnValue(0)
      const first = context.store.sendPrompt({ text: "First", delivery: "steer" })
      const second = context.store.sendPrompt({ text: "Second", delivery: "steer" })
      clock.mockRestore()
      random.mockRestore()
      expect(await Promise.all([first, second])).toEqual([true, true])
      expect(new Set(context.store.state().mutations.map((mutation) => mutation.id)).size).toBe(2)
      response.resolve("default")
      await waitFor(() => context.store.state().mutations.length === 0)
    } finally { response.resolve("default"); await context.stop() }
  })

  test.each(["dismiss", "logout"] as const)("%s clears an accepted record retained on another device", async (action) => {
    const context = await harness((request) => request.operation === "session.attachment.upload"
      ? { ok: false, code: "internal_error", message: "Upload failed" } : "default")
    try {
      await context.store.sendPrompt({ text: "Retained until discarded", delivery: "steer", files: [{ uri: "data:text/plain;base64,SGk=" }] })
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.attachment.upload"))
      const id = context.store.state().mutations[0]!.id
      expect(context.store.state().mutations[0]?.state).toBe("sending")
      context.store.connect("dev_other")
      await waitFor(() => context.store.state().sessions.length > 0)
      await context.store.selectSession("ses_a")
      if (action === "dismiss") context.store.dismissMutation(id)
      if (action === "logout") await context.store.logout()
      context.store.connect("dev_1")
      await waitFor(() => context.store.state().sessions.length > 0)
      await context.store.selectSession("ses_a")
      expect(context.store.state().mutations.find((mutation) => mutation.id === id)).toBeUndefined()
      expect(context.store.state().view?.messages.find((message) => message.id === id)).toBeUndefined()
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toEqual([])
    } finally { await context.stop() }
  })

  test("disposal clears accepted records before a delayed upload settles", async () => {
    const upload = gate()
    const context = await harness((request) => request.operation === "session.attachment.upload" ? upload.promise : "default")
    try {
      await context.store.sendPrompt({ text: "Dispose safely", delivery: "steer", files: [{ uri: "data:text/plain;base64,SGk=" }] })
      await waitFor(() => context.relay.requests.some((request) => request.operation === "session.attachment.upload"))
      context.store.dispose()
      upload.resolve("default")
      await waitFor(() => context.store.state().upload === undefined)
      expect(context.store.state().mutations).toEqual([])
      expect(context.store.state().mutationToasts).toEqual([])
      expect(context.relay.requests.filter((request) => request.operation === "session.prompt")).toEqual([])
    } finally { upload.resolve("default"); await context.stop() }
  })
})

test("delayed command selection shows intent immediately and admits once after the switch; answer clicks are single flight", async () => {
  const model = { id: "next", providerID: "synthetic", variant: "high" }
  const switching = gate()
  const answering = gate()
  const context = await harness(request => request.operation === "session.switchModel" ? switching.promise : request.operation === "session.form.reply" ? answering.promise : "default")
  const { store, relay } = context
  try {
    relay.pushEvent("ses_a", { type: "form.created", data: { form: { id: "frm_one", sessionID: "ses_a", title: "Question", fields: [{ key: "q", type: "string", title: "Name" }] } } })
    await waitFor(() => store.state().view?.requests.some(item => item.id === "frm_one") === true)
    const start = performance.now()
    const accepted = store.runCommand({ command: "dev:xxxx", arguments: "ship now", delivery: "queue", model })
    const feedback = performance.now() - start
    expect(store.state().mutations).toMatchObject([{ kind: "command", state: "sending", requestedModel: model, phase: "preparing" }])
    expect(await accepted).toBe(true)
    expect(await store.sendPrompt({ text: "next", delivery: "steer", model })).toBe(true)
    store.setDraft("ses_a", "new typing")
    const answer = store.replyForm("frm_one", { q: "once" })
    expect(store.state().mutations.some(item => item.kind === "form" && item.state === "sending")).toBe(true)
    await store.replyForm("frm_one", { q: "twice" })
    await store.cancelForm("frm_one")
    await waitFor(() => relay.requests.some(item => item.operation === "session.form.reply") && relay.requests.some(item => item.operation === "session.switchModel"))
    const admissions = () => relay.requests.filter(item => item.operation === "session.command" || item.operation === "session.prompt")
    expect(admissions()).toEqual([])
    answering.resolve("default")
    await answer
    expect(relay.requests.filter(item => item.operation === "session.form.reply" || item.operation === "session.form.cancel").map(item => item.input)).toEqual([{ formID: "frm_one", answer: { q: "once" } }])
    switching.resolve("default")
    await waitFor(() => store.state().mutations.length === 0)
    const delivery = performance.now() - start
    expect(delivery).toBeGreaterThan(feedback)
    console.info(`Command feedback (store) ${feedback.toFixed(2)} ms; gated delivery ${delivery.toFixed(2)} ms`)
    expect(relay.requests.filter(item => item.operation === "session.switchModel").map(item => item.input)).toEqual([{ model }])
    expect(admissions().map(item => item.input)).toEqual([{ id: "msg_send_1", command: "dev:xxxx", arguments: "ship now", delivery: "queue" }, { id: "msg_send_2", text: "next", delivery: "steer" }])
    expect(store.state().drafts.ses_a).toBe("new typing")
  } finally { switching.resolve("default"); answering.resolve("default"); await context.stop() }
})
