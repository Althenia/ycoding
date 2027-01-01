import { expect, test } from "bun:test"
import {
  create,
  decodeStrict,
  encodeLossless,
  encodeRemoteRequest,
  remotePayloadCodecs,
  session_attachment_upload_RequestSchema,
  session_list_RequestSchema,
  session_list_ResultSchema,
  session_snapshot_ResultSchema,
  PublicEventSchema,
  parseClientMessage,
  serializeRequest,
} from "@ycoding-ai/remote"
import { readWireMessage, writeWireMessage, prepareRemoteRequest } from "./wire"
import { readTeamChildren, readTeamTask } from "./team-read"

test("4067 keeps every child state and the cursor on a mixed v5 page", () => {
  const list = remotePayloadCodecs.get("session.subagent.list")!
  expect(list.operation.operationId).toBe(4067)
  const states = ["waiting", "paused", "starting", "running", "supervising", "cancelling", "cancelled", "completed", "failed", "lost"] as const
  const tasks = states.map((state, index) => ({
    sessionID: `ses_child_${index}`, parentID: "ses_root", description: `Task ${index}`, agent: "builder",
    model: { providerID: "synthetic", id: "example" }, background: true, state, revision: 2, run: 1, runStartedAt: 4,
    time: { created: 1, updated: 6 },
  }))
  const page = { data: tasks, cursor: { next: "next-page" }, summary: { total: 11, active: 6, running: 1, waiting: 1, paused: 1, failed: 1 } }
  const codec = list.result
  const decoded = readWireMessage(codec.schema, codec.decode(codec.encode(writeWireMessage(codec.schema, { data: page }))))
  expect(decoded).toEqual({ data: page })
  const children = readTeamChildren(typeof decoded === "object" && decoded !== null ? Reflect.get(decoded, "data") : undefined, "ses_root")
  expect(children?.tasks.map(task => task.state)).toEqual([...states])
  expect(children?.next).toBe("next-page")
  expect(readTeamTask({ ...tasks[1], question: { id: "qst_old", text: "Stale" } })).toEqual(children?.tasks[1])
  expect(readTeamTask({ ...tasks[1], state: "unpaused" })).toBeUndefined()
  expect(readTeamChildren({ ...page, data: [tasks[1], { ...tasks[0], state: "unknown" }] }, "ses_root")).toBeUndefined()
})

test("the read-only paused state never gives Web a 4137 control request", () => {
  expect(remotePayloadCodecs.has("session.subagent.control")).toBe(false)
  expect([...remotePayloadCodecs.values()].some(codec => codec.operation.operationId === 4137)).toBe(false)
  expect(() => prepareRemoteRequest("session.subagent.control", { sessionID: "ses_root" })).toThrow("Unknown remote operation")
})

test("Meeting requests use the advertised workspace only, never a caller-selected Location", () => {
  const identity = { meeting_id: "meeting_a", request_id: "request_a" }
  for (const [operation, input] of [
    ["meeting.capabilities", {}],
    ["meeting.start", { request_id: "request_a", engineering_model: { providerID: "openai", id: "engineering" }, live_provider: "google" }],
    ["meeting.start", { request_id: "request_capture", capture_source: "meet-tab", include_mic: false }],
    ["meeting.join", { ...identity, meet: "https://meet.google.com/abc-defg-hij", mode: "when-addressed", speaking_enabled: false }],
    ["meeting.snapshot", { meeting_id: "meeting_a" }],
    ["meeting.control", { ...identity, action: "mute" }],
    ["meeting.control", { ...identity, action: "capture", capture_source: "system-audio", include_mic: true }],
    ["meeting.prompt", { ...identity, text: "Private question" }],
    ["meeting.speak", { ...identity, text: "Reviewed text", reviewed: true }],
    ["meeting.leave", identity],
    ["meeting.intelligence", { meeting_id: "meeting_a" }],
    ["meeting.review", { meeting_id: "meeting_a", finding_id: "finding_a" }],
    ["meeting.review", { cursor: "page_1", limit: 40, search: "API" }],
    ["meeting.revise", { ...identity, action: "analyze", revision: "m1", session_id: "ses_project", paths: ["api.ts#L1-L2"], text: "What changed?" }],
    ["meeting.revise", { action: "import", request_id: "request_import", session_id: "ses_project", package: "yminutes://scope/data/package", paths: [] }],
    ["meeting.revise", { ...identity, action: "passive-stop", session_id: "ses_origin", paths: [] }],
    ["meeting.revise", { ...identity, action: "clip", session_id: "ses_project", segment_id: "line_0", revision: "2", preview: true, paths: [] }],
    ["meeting.revise", { ...identity, action: "frame", session_id: "ses_project", segment_id: "line_1", revision: "1", preview: true, paths: [] }],
  ] as const) {
    const request = prepareRemoteRequest(operation, { workspaceID: "wsp_browser", input })
    expect(request.scope.target).toEqual({ case: "workspace", value: "wsp_browser" })
    expect(readWireMessage(request.codec.request.schema, request.codec.request.decode(request.payload))).toEqual({ query: {}, ...input })
    expect(() => { prepareRemoteRequest(operation, { input }) }).toThrow("advertised workspace")
    expect(() => { prepareRemoteRequest(operation, { sessionID: "ses_browser", workspaceID: "wsp_browser", input }) }).toThrow("advertised workspace")
    const location = { directory: "/synthetic" }
    expect(() => { prepareRemoteRequest(operation, { workspaceID: "wsp_browser", input: { ...input, location } }) }).toThrow("accepts no Location")
    expect(() => { prepareRemoteRequest(operation, { workspaceID: "wsp_browser", input: { ...input, query: { location } } }) }).toThrow("accepts no Location")
  }
})

test("staged prompt text passes relay validation and v5 request encoding", () => {
  const textUpload = "ycoding-upload://00000000-0000-4000-8000-000000000000"
  const frame = { type: "request" as const, id: "req_1", operation: "session.prompt" as const, sessionID: "ses_browser", input: { id: "msg_1", text: "", textUpload } }
  expect(parseClientMessage(serializeRequest(frame)).ok).toBe(true)
  const prepared = prepareRemoteRequest(frame.operation, { sessionID: frame.sessionID, input: frame.input })
  expect(readWireMessage(prepared.codec.request.schema, prepared.codec.request.decode(prepared.payload))).toMatchObject({ payload: frame.input })
  for (const invalid of ["", "ycoding-upload://not-a-uuid", "ycoding-upload://00000000-0000-1000-8000-000000000000", "data:text/plain;base64,WA==", 1]) {
    expect(parseClientMessage(serializeRequest({ ...frame, input: { ...frame.input, textUpload: invalid } })).ok).toBe(false)
  }
})

test("GLOBAL provider auth requests use global scope when target IDs are omitted without changing machine or explicit scopes", () => {
  const target = { workspace: "wsp_browser" }
  for (const [operation, input] of [
    ["provider.auth.list", { target }],
    ["provider.auth.key", { target, integrationID: "openai", label: "work", key: "sk-synthetic" }],
    ["provider.auth.begin", { target, integrationID: "openai", methodID: "oauth", label: "work", inputs: {} }],
    ["provider.auth.status", { target, integrationID: "openai", attemptID: "con_auth" }],
    ["provider.auth.complete", { target, integrationID: "openai", attemptID: "con_auth", code: "code-synthetic" }],
    ["provider.auth.cancel", { target, integrationID: "openai", attemptID: "con_auth" }],
    ["provider.auth.refresh", { target, integrationID: "openai", label: "work" }],
  ] as const) {
    const prepared = prepareRemoteRequest(operation, { input })
    expect(prepared.scope.target).toEqual({ case: "global", value: { $typeName: "ycoding.v5.Empty" } })
    expect(readWireMessage(prepared.codec.request.schema, prepared.codec.request.decode(prepared.payload))).toEqual({
      payload: input,
    })
  }
  expect(prepareRemoteRequest("dots.get", {}).scope.target).toEqual({
    case: "machine",
    value: { $typeName: "ycoding.v5.Empty" },
  })
  expect(prepareRemoteRequest("session.list", { input: {} }).scope.target).toEqual({
    case: "machine",
    value: { $typeName: "ycoding.v5.Empty" },
  })
  expect(prepareRemoteRequest("catalog.get", { workspaceID: "wsp_browser" }).scope.target).toEqual({
    case: "workspace",
    value: "wsp_browser",
  })
  expect(prepareRemoteRequest("session.snapshot", { sessionID: "ses_browser", input: { limit: 1 } }).scope.target).toEqual({
    case: "session",
    value: "ses_browser",
  })
  expect(prepareRemoteRequest("session.form.list", { sessionID: "ses_browser", input: {} }).scope.target).toEqual({
    case: "form",
    value: "ses_browser",
  })
})

test("global Dots and the Usage dashboard use machine-scoped v5 requests", () => {
  for (const [operation, input] of [
    ["dots.get", undefined],
    ["dots.set", { enabled: true, expectedRevision: 6 }],
    ["usage.dashboard", { refresh: true }],
    ["usage.dashboard", { breakdown: { group: "model" }, refresh: false }],
  ] as const) {
    const prepared = prepareRemoteRequest(operation, { input })
    expect(prepared.scope.target).toEqual({ case: "machine", value: { $typeName: "ycoding.v5.Empty" } })
    if (input) {
      const decoded = readWireMessage(prepared.codec.request.schema, prepared.codec.request.decode(prepared.payload))
      expect(decoded).toMatchObject({ payload: input })
    }
  }
})

test("canonical request preparation places Session IDs, queries and workspace scopes in their declared fields", () => {
  const request = prepareRemoteRequest("session.list", {
    input: { limit: 25, parentID: null, order: "active", workspace: "wsp_browser" },
  })
  const decoded = decodeStrict(session_list_RequestSchema, request.payload)
  expect(decoded.query?.limit).toBe(25n)
  expect(decoded.query?.parentID?.kind.case).toBe("clear")
  expect(request.scope.target).toEqual({ case: "machine", value: { $typeName: "ycoding.v5.Empty" } })
  expect(prepareRemoteRequest("catalog.get", { workspaceID: "wsp_browser" }).scope.target).toEqual({
    case: "workspace",
    value: "wsp_browser",
  })
  expect(() => prepareRemoteRequest("session.subscribe", { sessionID: "ses_browser" })).toThrow(
    "Unknown remote operation",
  )
})

test("Session file reads carry the Session scope and the requested path", () => {
  const input = { path: "/work/project/src/item.txt" }
  const request = prepareRemoteRequest("session.file.read", { sessionID: "ses_browser", input })
  expect(request.scope.target).toEqual({ case: "session", value: "ses_browser" })
  expect(readWireMessage(request.codec.request.schema, request.codec.request.decode(request.payload))).toMatchObject({ params: { sessionID: "ses_browser", ...input } })
  expect(parseClientMessage(serializeRequest({ type: "request", id: "req_1", operation: "session.file.read", sessionID: "ses_browser", input })).ok).toBe(true)
})

test("HTML handoffs carry the requested path in the Session scope", () => {
  const input = { path: "/tmp/results/interactive.html" }
  const request = prepareRemoteRequest("session.file.open", { sessionID: "ses_browser", input })
  expect(request.scope.target).toEqual({ case: "session", value: "ses_browser" })
  expect(readWireMessage(request.codec.request.schema, request.codec.request.decode(request.payload))).toMatchObject({ params: { sessionID: "ses_browser", ...input } })
  expect(parseClientMessage(serializeRequest({ type: "request", id: "req_2", operation: "session.file.open", sessionID: "ses_browser", input })).ok).toBe(true)
})

test("raw upload octets and contiguous byte offsets use the canonical upload payload", () => {
  const request = prepareRemoteRequest("session.attachment.upload", {
    sessionID: "ses_browser",
    input: {
      uploadID: "00000000-0000-4000-8000-000000000000",
      index: 2,
      offset: 42000,
      last: true,
      data: Uint8Array.of(0, 128, 255),
    },
  })
  const decoded = decodeStrict(session_attachment_upload_RequestSchema, request.payload)
  expect(decoded.payload?.data).toEqual(Uint8Array.of(0, 128, 255))
  expect(decoded.payload?.offset).toBe(42000n)
  expect(request.scope.target).toEqual({ case: "session", value: "ses_browser" })
})

test("notice.read encodes its repeated ID payload instead of an object wrapper", () => {
  const prepared = prepareRemoteRequest("notice.read", { input: { ids: ["ntc_1", "ntc_2"] } })
  expect(remotePayloadCodecs.get("notice.read")!.request.decode(prepared.payload)).toMatchObject({
    ids: ["ntc_1", "ntc_2"],
  })
})

test("Session form reads and replies use the declared Form scope and retain the Session owner", () => {
  for (const operation of ["session.form.list", "session.form.reply", "session.form.cancel"]) {
    const prepared = prepareRemoteRequest(operation, {
      sessionID: "ses_browser",
      input: { formID: "frm_browser", answer: { q0: "answer" } },
    })
    expect(prepared.scope.target).toEqual({ case: "form", value: "ses_browser" })
    expect(
      readWireMessage(prepared.codec.request.schema, prepared.codec.request.decode(prepared.payload)),
    ).toMatchObject({ params: { sessionID: "ses_browser" } })
  }
})

test("presentation decoding preserves empty cursor pages, absent quota values and unsafe-integer rejection", () => {
  const value = create(session_list_ResultSchema, {
    data: { data: { items: [] }, cursor: { next: encodeLossless("opaque") } },
  })
  expect(readWireMessage(session_list_ResultSchema, value)).toEqual({ data: { data: [], cursor: { next: "opaque" } } })
  const quota = remotePayloadCodecs.get("providerUsage.list")!.result.schema
  const location = { directory: "/work", project: { id: "prj_browser", directory: "/work" } }
  expect(readWireMessage(quota, writeWireMessage(quota, { location, data: [] }))).toEqual({ location, data: [] })
  expect(() => writeWireMessage(session_list_RequestSchema, { query: { limit: Number.MAX_SAFE_INTEGER + 1 } })).toThrow(
    "Unsafe domain integer",
  )
})

test("a Waiting list query and a page status envelope with lost identifiers cross the wire by label", () => {
  const request = prepareRemoteRequest("session.list", {
    input: { limit: 25, order: "active", status: "waiting", parentID: null },
  })
  expect(
    readWireMessage(session_list_RequestSchema, decodeStrict(session_list_RequestSchema, request.payload)),
  ).toMatchObject({
    query: { order: "active", status: "waiting" },
  })
  const status = { running: ["ses_running"], attention: ["ses_waiting", "ses_lost"], lost: ["ses_lost"] }
  const result = writeWireMessage(session_list_ResultSchema, { data: { data: [], cursor: {}, status } })
  expect(readWireMessage(session_list_ResultSchema, result)).toEqual({ data: { data: [], cursor: {}, status } })
  const noLoss = { running: [], attention: ["ses_waiting"] }
  expect(
    readWireMessage(
      session_list_ResultSchema,
      writeWireMessage(session_list_ResultSchema, { data: { data: [], cursor: {}, status: noLoss } }),
    ),
  ).toEqual({
    data: { data: [], cursor: {}, status: noLoss },
  })
})

test("autonomy state, execution mode, goal acceptance and per-category controls cross the wire without retired controls", () => {
  const codec = remotePayloadCodecs.get("session.autonomy.get")!.result.schema
  const effective = {
    permissions: "auto",
    guardrails: "manual",
    answers: "auto",
    inherited: { permissions: "ses_parent" },
    deferred: true,
    guardrailsEnabled: true,
    execution: "sandboxed",
  }
  const state = {
    mode: "normal",
    permissions: "manual",
    guardrails: "approve_for_me",
    answers: "auto",
    execution: "full_access",
    goal: { text: "Ship", status: "active", iteration: 1, noProgress: 0, maxNoProgress: 3, accepted: 1_700_000_000_000 },
    defer: {},
    effective: { ...effective, guardrails: "approve_for_me" },
  }
  expect(readWireMessage(codec, writeWireMessage(codec, { data: state }))).toEqual({ data: state })
  const setCodec = remotePayloadCodecs.get("session.autonomy.set")!
  for (const input of [{ answers: "manual" }, { permissions: "approve_for_me" }, { permissions: "auto" }, { guardrails: "approve_for_me" }, { guardrails: "auto" }, { permissions: "approve_for_me", guardrails: "manual", answers: "auto" }, { execution: "sandboxed" }, { execution: "full_access" }]) {
    const request = prepareRemoteRequest("session.autonomy.set", { sessionID: "ses_browser", input })
    expect(
      readWireMessage(setCodec.request.schema, decodeStrict(setCodec.request.schema, request.payload)),
    ).toMatchObject({ params: { sessionID: "ses_browser" }, payload: input })
  }
  const defaultsSetCodec = remotePayloadCodecs.get("autonomyDefaults.set")!
  for (const mode of ["manual", "approve_for_me", "auto"] as const) {
    const payload = { permissions: mode, guardrails: mode, answers: mode }
    expect(readWireMessage(defaultsSetCodec.request.schema, writeWireMessage(defaultsSetCodec.request.schema, { payload }))).toEqual({ payload })
  }
  expect(() => writeWireMessage(defaultsSetCodec.request.schema, { payload: { permissions: "yolo" } })).toThrow()
  for (const mode of ["invalid", "yolo"]) expect(() => writeWireMessage(codec, { data: { ...state, permissions: mode } })).toThrow()
  expect(() => writeWireMessage(codec, { data: { ...state, effective: { ...effective, answers: "invalid" } } })).toThrow()
  expect(() => writeWireMessage(codec, { data: { ...state, effective: { ...effective, execution: "unconfined" } } })).toThrow()
  for (const input of [{ autoAnswer: true }, { autoPermission: true }, { autoGuardrail: false }, { yolo: true }, { permissions: "yolo" }, { permissions: "auto", sleep: true }, { execution: "unconfined" }])
    expect(() => prepareRemoteRequest("session.autonomy.set", { sessionID: "ses_browser", input })).toThrow()
})

test("the canonical snapshot wrapper and lossless strings reach the presentation unchanged", () => {
  const schema = remotePayloadCodecs.get("session.snapshot")!.result.schema
  const snapshot = {
    data: {
      sourceEpoch: "source",
      session: {
        id: "ses_browser",
        projectID: "prj_browser",
        title: "A\ud800B",
        cost: 0,
        tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
        time: { created: 1, updated: 1 },
        location: { directory: "/work" },
        scope: "bound",
      },
      messages: [],
      watermark: { type: "log.synced", aggregateID: "ses_browser", seq: 0 },
      oversized: [],
      matches: [],
      outline: [],
    },
  }
  const encoded = encodeRemoteRequest(
    "session.snapshot",
    writeWireMessage(remotePayloadCodecs.get("session.snapshot")!.request.schema, {
      params: { sessionID: "ses_browser" },
      query: { limit: 100 },
    }),
  )
  expect(encoded.byteLength).toBeGreaterThan(0)
  expect(readWireMessage(session_snapshot_ResultSchema, writeWireMessage(schema, snapshot))).toEqual(snapshot)
})

test("public event decoding selects the typed branch rather than parsing a JSON envelope", () => {
  const event = {
    id: "evt_browser",
    created: 1,
    type: "session.text.delta",
    data: { sessionID: "ses_browser", assistantMessageID: "msg_browser", ordinal: 0, delta: "answer" },
  }
  expect(readWireMessage(PublicEventSchema, writeWireMessage(PublicEventSchema, event))).toEqual(event)
})

const breakdown = {
  requests: 2,
  tokens: { input: 10, output: 5, reasoning: 1, cache: { read: 2, write: 3 } },
  cost: { known: 0.5, pricedRequests: 1, unpricedRequests: 1, provenance: "recorded" },
}

test("usage accounting requests carry their ID arrays in the declared query and keep the Session in the params", () => {
  const ids = Array.from({ length: 100 }, (_, index) => `msg_${index}`)
  for (const [operation, field] of [
    ["session.promptCosts", "inputIDs"],
    ["session.taskCosts", "sessionIDs"],
  ] as const) {
    const request = prepareRemoteRequest(operation, { sessionID: "ses_root", input: { [field]: ids } })
    const codec = remotePayloadCodecs.get(operation)!
    const decoded = readWireMessage(codec.request.schema, decodeStrict(codec.request.schema, request.payload)) as {
      params: { sessionID: string }
      query: Record<string, string[]>
    }
    expect(decoded.params.sessionID).toBe("ses_root")
    expect(decoded.query[field]).toEqual(ids)
    expect(request.scope.target).toEqual({ case: "session", value: "ses_root" })
  }
})

test("Session usage reports carry the explicit recursive selector and name the aggregated scope by label", () => {
  const codec = remotePayloadCodecs.get("session.usageReport")!
  for (const scope of ["session", "subtree"] as const) {
    const request = prepareRemoteRequest("session.usageReport", { sessionID: "ses_root", input: { group: "model", scope } })
    expect(readWireMessage(codec.request.schema, decodeStrict(codec.request.schema, request.payload))).toEqual({
      params: { sessionID: "ses_root" },
      query: { group: "model", scope },
      additions: true,
    })
  }
  const unscoped = prepareRemoteRequest("session.usageReport", { sessionID: "ses_root", input: { group: "task" } })
  expect(readWireMessage(codec.request.schema, decodeStrict(codec.request.schema, unscoped.payload))).toEqual({
    params: { sessionID: "ses_root" },
    query: { group: "task" },
    additions: true,
  })
  const metrics = { logical: 1, physical: 2, helpers: 0, continued: 0, fallback: 0, tokens: breakdown.tokens }
  for (const scope of ["session", "family", "subtree", "backend"]) {
    const data = { group: "model", rows: [], total: metrics, rowCount: 0, scope }
    expect(readWireMessage(codec.result.schema, writeWireMessage(codec.result.schema, { data }))).toEqual({ data })
  }
})

test("the native forecast and report requests encode their scope, groups and filters by label", () => {
  const forecast = prepareRemoteRequest("providerUsage.forecast", { input: { localScope: "backend" } })
  const forecastCodec = remotePayloadCodecs.get("providerUsage.forecast")!
  expect(
    readWireMessage(forecastCodec.request.schema, decodeStrict(forecastCodec.request.schema, forecast.payload)),
  ).toEqual({ query: { localScope: "backend" } })
  expect(forecast.scope.target).toEqual({ case: "machine", value: { $typeName: "ycoding.v5.Empty" } })
  const reportCodec = remotePayloadCodecs.get("usage.report")!
  for (const group of [
    "provider",
    "provider-profile-model",
    "provider-model",
    "model-id",
    "profile",
    "prompt",
    "task",
  ]) {
    const input = { group, providerID: "openai", profile: "Work", modelID: "gpt", selectedEffort: "high", limit: 25 }
    const report = prepareRemoteRequest("usage.report", { input })
    expect(
      readWireMessage(reportCodec.request.schema, decodeStrict(reportCodec.request.schema, report.payload)),
    ).toEqual({
      query: input,
      additions: true,
    })
  }
})

test("accounting, forecast and report results decode their breakdowns, dimensions and optional sections", () => {
  const unit = {
    anchor: { sessionID: "ses_root", inputID: "msg_first" },
    status: "so-far",
    attribution: "partial",
    history: "partial",
    total: breakdown,
    main: breakdown,
    children: breakdown,
    helpers: [{ ...breakdown, source: "decision" }],
  }
  const prompt = remotePayloadCodecs.get("session.promptCosts")!.result.schema
  const prompts = { data: { units: [unit], unattributed: breakdown, history: "partial" } }
  expect(readWireMessage(prompt, writeWireMessage(prompt, prompts))).toEqual(prompts)
  const task = remotePayloadCodecs.get("session.taskCosts")!.result.schema
  const { anchor: _anchor, ...taskUnit } = unit
  const tasks = { data: { tasks: [{ sessionID: "ses_child", ...taskUnit }], total: breakdown, history: "retained" } }
  expect(readWireMessage(task, writeWireMessage(task, tasks))).toEqual(tasks)
  const forecast = remotePayloadCodecs.get("providerUsage.forecast")!.result.schema
  const location = { directory: "/work", project: { id: "prj_browser", directory: "/work" } }
  const quota = {
    providerID: "openai",
    windowID: "week",
    unit: "percent",
    source: "provider_api",
    stability: "stable",
    updatedAt: 1,
    state: "insufficient",
    evidence: "insufficient",
    reason: "Warming up",
  }
  for (const data of [
    { asOf: 2, localScope: "backend", localRates: [], quotas: [quota] },
    { asOf: 2, localScope: "backend", quotas: [quota] },
    { asOf: 2, localScope: "backend", localRates: [] },
  ])
    expect(readWireMessage(forecast, writeWireMessage(forecast, { location, data }))).toEqual({ location, data })
  const report = remotePayloadCodecs.get("usage.report")!.result.schema
  const metrics = {
    logical: 1,
    physical: 1,
    helpers: 0,
    continued: 0,
    fallback: 0,
    costCoverage: { pricedRequests: 1, unpricedRequests: 0 },
    tokens: breakdown.tokens,
    cost: 0,
    costProvenance: "recorded",
  }
  const row = (key: string, dimensions: unknown) => ({
    key,
    label: key,
    dimensions,
    ...metrics,
    speed: { generationSamples: 2, providerTimedSamples: 1, observedSamples: 1, samples: 2 },
  })
  const rows = [
    row("a", { group: "provider", providerID: "openai" }),
    row("b", {
      group: "provider-profile-model",
      providerID: "openai",
      profileState: "provider-default",
      modelID: "gpt",
    }),
    row("c", { group: "profile", providerID: "openai", profile: "Work", profileState: "recorded" }),
    row("d", { group: "prompt", anchor: { sessionID: "ses_a", inputID: "msg_a" }, attribution: "complete" }),
    row("e", { group: "task", attribution: "unattributed" }),
  ]
  const { speed: _speed, dimensions: _dimensions, key: _key, label: _label, ...total } = rows[0]!
  const value = { data: { group: "provider", rows, total, rowCount: 5 } }
  expect(readWireMessage(report, writeWireMessage(report, value))).toEqual(value)
})

test("snapshot generation-speed history carries the estimated flag, its model and an unreported reason through the wire", () => {
  const model = { providerID: "openai", id: "speed-model", variant: "high", profile: "work" }
  const measured = { model, tokens: 80, durationNs: 1_000_000_000, tokensPerSecond: 80 }
  const histories = [
    { model, latest: { ...measured, estimated: true }, recent: [measured] },
    { model, latest: measured, recent: [measured, { ...measured, tokens: 40, tokensPerSecond: 40 }] },
    { model, recent: [], unreportedReason: "No usable provider measurement" },
  ]
  const schema = remotePayloadCodecs.get("session.snapshot")!.result.schema
  for (const generationSpeed of histories) {
    const snapshot = {
      data: {
        sourceEpoch: "source",
        session: {
          id: "ses_browser",
          projectID: "prj_browser",
          title: "Speed",
          cost: 0,
          tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
          time: { created: 1, updated: 1 },
          location: { directory: "/work" },
          scope: "bound",
        },
        messages: [],
        watermark: { type: "log.synced", aggregateID: "ses_browser", seq: 0 },
        generationSpeed,
        oversized: [],
        matches: [],
        outline: [],
      },
    }
    expect(readWireMessage(schema, writeWireMessage(schema, snapshot))).toEqual(snapshot)
  }
})

test("coordination.detach encodes machine-scoped params.sessionID from input without a session scope", () => {
  const input = { groupID: "cgrp_release", sessionID: "ses_available" }
  const prepared = prepareRemoteRequest("coordination.detach", { input })
  expect(prepared.scope.target).toEqual({ case: "machine", value: { $typeName: "ycoding.v5.Empty" } })
  expect(
    readWireMessage(prepared.codec.request.schema, decodeStrict(prepared.codec.request.schema, prepared.payload)),
  ).toEqual({ params: input })
  expect(() => prepareRemoteRequest("coordination.detach", { input: { groupID: "cgrp_release" } })).toThrow(
    "Missing required domain field: ycoding.v5.coordination_detach_Request_params.sessionID",
  )
  expect(() =>
    prepareRemoteRequest("session.get", { input: { sessionID: "ses_available" } }),
  ).toThrow("Missing required domain field: ycoding.v5.session_get_Request_params.sessionID")
})

test("Web requests over the connector opt in to the newer answer fields", () => {
  for (const [operation, sessionID, input] of [
    ["session.team.shell.list", "ses_browser", undefined],
    ["incident.recent", undefined, { provider: "openai", model: "gpt" }],
    ["usage.report", undefined, { group: "model" }],
    ["session.usageReport", "ses_browser", { group: "model" }],
  ] as const) {
    const request = prepareRemoteRequest(operation, {
      ...(sessionID === undefined ? {} : { sessionID }),
      ...(input === undefined ? {} : { input }),
    })
    expect(readWireMessage(request.codec.request.schema, request.codec.request.decode(request.payload))).toMatchObject({ additions: true })
  }
})
