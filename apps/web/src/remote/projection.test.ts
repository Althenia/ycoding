import { describe, expect, test } from "bun:test"

test("snapshot and live transcript projection hide internal envelopes without hiding quoted user content", () => {
  const text = "## Guardrail decision history\nFamily root: ses_example\n[]"
  for (const type of ["system", "synthetic", "user"] as const) {
    const message = readProjectedMessage({ id: `msg_${type}`, type, text, description: text, time: { created: 1 } })!
    expect(transcriptMessageVisible(message)).toBe(type === "user")
  }
  const context = readProjectedMessage({ id: "msg_internal", type: "system", text: "Hidden", metadata: { decisionInputID: "input" }, time: { created: 1 } })!
  expect(transcriptMessageVisible(context)).toBe(false)
  const view = applySessionEvent(createSessionView("ses_example"), { type: "session.synthetic", data: { sessionID: "ses_example", text, description: text } }, 1)
  expect(visibleTranscriptMessages(view.messages)).toEqual([])
})

import { validRemoteInput } from "../../../shared/src/remote"
import {
  readPendingInputs,
  reconcilePendingInputs,
  readProjectedMessage,
  isGoalSteerAdmission,
  modelLabel,
  readModelRef,
  readTeamCue,
  noticeSummary,
  formatPartDuration,
  toolElapsed,
  sessionStatusLabel,
  sessionStatusTimed,
  toolSummary,
  toolTone,
  classifySyntheticNotice,
  transcriptMessageVisible,
  transcriptPartVisible,
  visibleTranscriptMessages,
  appendShellOutputPage,
  applySessionEvent,
  applyRecallEvent,
  applyLifecycleEvent,
  contextWindowDisplay,
  generationSpeedDisplay,
  boundedText,
  createSessionView,
  mergeShellOutputSnapshot,
  previewText,
  readAutonomy,
  readAutonomyState,
  autonomyModeParts,
  goalProgressLabel,
  readReviewItems,
  readGuardrailRequests,
  readPermissionRequests,
  reviewItemsInScope,
  changesReviewItems,
  isSessionStateNotice,
  readCompactionHistory,
  readCapturedChangesPage,
  readMessageList,
  readSnapshot,
  readForms,
  readShellOutputPage,
  readSnapshotParts,
  readToolContent,
  sealedPartKeys,
  shellOutputFetchFor,
  shellOutputFor,
  SHELL_OUTPUT_TAIL_LIMIT,
  shellOutputNotice,
  toolShellID,
  withShellOutputFetch,
  withShellOutputPage,
  type ShellOutputView,
  type SessionView,
} from "./projection"
import { escalationText, humanReviewText, mergeGuardrailDecisions, readGuardrailDecisions } from "./decision-grades"

test("guardrail grades survive review items, pending escalations, and live settlements without duplicate rows", () => {
  const grades = [{ choice: "approve_all", confidence: 0.934567, evidence: "Verified all targets." }]
  const escalation = { choice: "approve_all", confidence: 0.934567, grades }
  expect(readGuardrailRequests({ data: [{ id: "grq_a", sessionID: "ses_a", action: "write", resources: ["x"], escalation }] }, 1)[0]).toMatchObject({ escalation })
  expect(readReviewItems({ data: [{ itemID: "rvw_a", kind: "guardrail", sessionID: "ses_a", rootSessionID: "ses_a", sessionTitle: "Root", created: 1, reason: "escalated", ...escalation,
    payload: { type: "guardrail", action: "write", resources: ["x"], ruleIDs: [], reason: "Outside", hardReview: false, directories: ["/fixture"] },
  }] })?.[0]).toMatchObject(escalation)
  const event = { type: "session.guardrail.decided", created: 3, data: { sessionID: "ses_root", reviewSessionID: "ses_a", requestID: "grq_a", reply: "always", ...escalation } }
  const settled = applySessionEvent(createSessionView("ses_a"), event, 3)
  expect(settled.guardrailDecisions).toEqual([{ sessionID: "ses_a", requestID: "grq_a", created: 3, reply: "always", ...escalation }])
  expect(applySessionEvent(settled, event, 4).guardrailDecisions).toHaveLength(1)
  expect(applySessionEvent(settled, { type: "guardrail.replied", created: 3, data: { sessionID: "ses_a", rootSessionID: "ses_root", requestID: "grq_a", reply: "always", decidedBy: "decision-model", ...escalation } }, 3).guardrailDecisions).toEqual([{ sessionID: "ses_a", requestID: "grq_a", created: 3, reply: "always", ...escalation, decidedBy: "decision-model" }])
  expect(applySessionEvent(createSessionView("ses_other"), event, 3).guardrailDecisions).toEqual([])
  expect(applySessionEvent(createSessionView("ses_a"), { id: "evt_escalation", type: "session.guardrail.escalated.1", created: 2, data: { sessionID: "ses_a", ...escalation } }, 2).messages[0]).toMatchObject({ kind: "system", guardrail: escalation })
})

test("live guardrail.replied, durable session.guardrail.decided and status reload record each request once with verified maker and remove pending requests", () => {
  const cases = [
    { id: "grq_manual", sessionID: "ses_a", reply: "once" as const, data: { decidedBy: "manual" }, expectedMaker: "manual" },
    { id: "grq_reject_manual", sessionID: "ses_a", reply: "reject" as const, data: { decidedBy: "manual" }, expectedMaker: "manual" },
    { id: "grq_coord", sessionID: "ses_a", reply: "always" as const, data: { decidedBy: "coordinator" }, expectedMaker: "coordinator" },
    { id: "grq_coord_legacy", sessionID: "ses_a", reply: "once" as const, data: { actor: "coordinator" }, expectedMaker: "coordinator" },
    { id: "grq_model", sessionID: "ses_a", reply: "once" as const, data: { decidedBy: "decision-model" }, expectedMaker: "decision-model" },
    { id: "grq_unknown", sessionID: "ses_a", reply: "reject" as const, data: { decidedBy: "human" }, expectedMaker: null },
    { id: "grq_expired", sessionID: "ses_a", reply: "reject" as const, data: { decidedBy: "manual", reason: "expired" }, expectedMaker: null, expectedClosed: "expired" },
    { id: "grq_cancelled", sessionID: "ses_a", reply: "reject" as const, data: { decidedBy: "decision-model", reason: "cancelled" }, expectedMaker: null, expectedClosed: "cancelled" },
  ]
  let view = createSessionView("ses_a")
  for (const item of cases) {
    view = applySessionEvent(view, { type: "guardrail.asked", created: 1, data: { id: item.id, sessionID: item.sessionID, action: "shell", resources: ["echo ok"], reason: "Review" } }, 1)
    expect(view.requests.some((request) => request.kind === "guardrail" && request.id === item.id)).toBe(true)
    view = applySessionEvent(view, { type: "guardrail.replied", created: 2, data: { sessionID: item.sessionID, rootSessionID: "ses_root", requestID: item.id, reply: item.reply, ...item.data } }, 2)
    expect(view.requests.some((request) => request.kind === "guardrail" && request.id === item.id)).toBe(false)
    view = applySessionEvent(view, { type: "session.guardrail.decided.1", created: 3, data: { sessionID: "ses_root", reviewSessionID: item.sessionID, requestID: item.id, reply: item.reply } }, 3)
  }
  const reloaded = readGuardrailDecisions({
    data: { decisions: cases.map((item) => ({ sessionID: item.sessionID, requestID: item.id, created: 4, reply: item.reply })) },
  }, "ses_a") ?? []
  const afterReload = mergeGuardrailDecisions(reloaded, view.guardrailDecisions ?? [])
  const afterStatusFollowup = mergeGuardrailDecisions(view.guardrailDecisions ?? [], reloaded)
  const expected = cases
    .map((item) => [item.id, item.expectedMaker, item.expectedClosed ?? null])
    .sort((left, right) => String(left[0]).localeCompare(String(right[0])))
  for (const list of [view.guardrailDecisions ?? [], afterReload, afterStatusFollowup]) {
    expect(list).toHaveLength(cases.length)
    expect(list.map((entry) => [entry.requestID, entry.decidedBy ?? null, entry.closed ?? null])).toEqual(expected)
  }
})

test("child review guardrail settlements record once on the child view and never leak onto the root view", () => {
  let child = applySessionEvent(createSessionView("ses_child"), { type: "guardrail.asked", created: 1, data: { id: "grq_child", sessionID: "ses_child", rootSessionID: "ses_root", action: "shell", resources: ["bun test"], reason: "Review" } }, 1)
  let root = applySessionEvent(createSessionView("ses_root"), { type: "guardrail.asked", created: 1, data: { id: "grq_child", sessionID: "ses_child", rootSessionID: "ses_root", action: "shell", resources: ["bun test"], reason: "Review" } }, 1)
  const replied = { type: "guardrail.replied", created: 2, data: { sessionID: "ses_child", rootSessionID: "ses_root", requestID: "grq_child", reply: "once", decidedBy: "manual" } }
  const durable = { type: "session.guardrail.decided", created: 3, data: { sessionID: "ses_root", reviewSessionID: "ses_child", requestID: "grq_child", reply: "once" } }
  child = applySessionEvent(applySessionEvent(child, replied, 2), durable, 3)
  root = applySessionEvent(applySessionEvent(root, replied, 2), durable, 3)
  expect(child.requests).toHaveLength(0)
  expect(root.requests).toHaveLength(0)
  expect(child.guardrailDecisions).toEqual([{ sessionID: "ses_child", requestID: "grq_child", created: 3, reply: "once", decidedBy: "manual" }])
  expect(root.guardrailDecisions).toEqual([])
})

test("decision failure reasons survive pending, deferred, and live projections without an invented judgment", () => {
  const failure = { reason: "unsupported-output" }
  expect(readGuardrailRequests({ data: [{ id: "grq_failed", sessionID: "ses_a", action: "write", resources: ["x"], escalation: failure }] }, 1)[0]).toMatchObject({ escalation: failure })
  for (const reason of ["unsupported-output", "conflicting_grades"]) {
    expect(readReviewItems({ data: [{ itemID: "rvw_failed", kind: "guardrail", sessionID: "ses_a", rootSessionID: "ses_a", sessionTitle: "Root", created: 1, reason,
      payload: { type: "guardrail", action: "write", resources: ["x"], ruleIDs: [], reason: "Outside", hardReview: false, directories: ["/fixture"] },
    }] })?.[0]).toMatchObject({ reason })
  }
  const live = applySessionEvent(createSessionView("ses_a"), { id: "evt_failed", type: "session.guardrail.escalated", created: 2, data: { sessionID: "ses_a", requestID: "grq_failed", reason: "timeout" } }, 2).messages[0]
  expect(live).toMatchObject({ kind: "system", guardrail: { reason: "timeout" } })
  if (live?.kind !== "system") throw new Error("Missing failure notice")
  expect(live.text).toContain("Decision unavailable")
  expect(live.text).toContain("timed out")
  expect(live.text).not.toContain("model escalated")
  expect(live.text).not.toContain("unreported")
  expect(live.guardrail).not.toHaveProperty("choice")
  expect(live.guardrail).not.toHaveProperty("confidence")
  const historical = applySessionEvent(createSessionView("ses_a"), { id: "evt_historical", type: "session.guardrail.escalated", created: 3, data: { sessionID: "ses_a", requestID: "grq_historical" } }, 3).messages[0]
  if (historical?.kind !== "system") throw new Error("Missing historical notice")
  expect(historical.text).toContain("diagnostic reason was not recorded")
  expect(historical.text).not.toContain("unreported")
})

test("model metadata preserves profile identity through remote projection", () => {
  const model = readModelRef({ providerID: "openai", id: "gpt", profile: "work" })
  expect(model).toEqual({ providerID: "openai", id: "gpt", profile: "work" })
  expect(modelLabel(model)).toBe("openai/gpt · profile work")
  expect(readModelRef({ providerID: "openai", id: "gpt", profile: "" })).toBeUndefined()
})

test("projects managed user files without exposing their storage path", () => {
  const digest = "a".repeat(64)
  const message = readMessageList({ data: [{ id: "msg_files", type: "user", text: "Look", files: [
    { name: "chart.png", mime: "image/png", content: { type: "managed", digest, bytes: 1_234, path: `attachments/sha256/aa/${digest}` } },
    { name: "notes.pdf", mime: "application/pdf", content: { type: "managed", digest: "b".repeat(64), bytes: 42, path: `attachments/sha256/bb/${"b".repeat(64)}` } },
    { name: "untrusted", mime: "image/svg+xml", content: { type: "managed", digest: "not-a-digest", bytes: 10, path: "local" } },
  ], time: { created: 1 } }] })
  expect(message).toEqual([{
    kind: "user", id: "msg_files", text: "Look", state: "promoted", created: 1,
    attachments: [
      { name: "chart.png", mime: "image/png", bytes: 1_234, digest },
      { name: "notes.pdf", mime: "application/pdf", bytes: 42, digest: "b".repeat(64) },
    ],
  }])
})

test("accepts only a complete captured summary whose grouped counts match its patch entries", () => {
  const patch = { path: "src/a.ts", diff: "@@ -1 +1 @@\n-old\n+new", additions: 1, deletions: 1, status: "modified" } as const
  const group = { placementMessageID: "msg_reply", path: "src/a.ts", additions: 2, deletions: 2, status: "modified", files: [patch, patch] } as const
  const page = { data: [group, { ...group, placementMessageID: "msg_reply_2", additions: 1, deletions: 1, files: [patch] }], cursor: { next: "page_2" } } as const
  expect(readCapturedChangesPage(page)).toEqual(page)
  expect(readCapturedChangesPage({ data: [] })).toEqual({ data: [] })
  expect(readCapturedChangesPage({ ...page, data: [{ ...group, additions: 65 }] })).toBeUndefined()
  expect(readCapturedChangesPage({ ...page, data: [{ ...group, additions: 3, files: [{ ...patch, additions: 2 }, patch] }] })).toBeUndefined()
  expect(readCapturedChangesPage({ ...page, data: [{ ...group, files: [{ ...patch, path: "src/foreign.ts" }] }] })).toBeUndefined()
  expect(readCapturedChangesPage({ data: [{ ...group, placementMessageID: undefined }] })).toBeUndefined()
  expect(readCapturedChangesPage({ data: [{ ...group, placementMessageID: "" }] })).toBeUndefined()
  expect(readCapturedChangesPage({ data: [{ placementMessageID: "msg_reply", path: "src/large.ts", additions: 0, deletions: 0, status: "modified", files: [{ path: "src/large.ts", diff: "", additions: 0, deletions: 0, status: "modified", unavailable: true }] }] })).toBeDefined()
})

test("keeps attached images on an admitted live prompt until its snapshot arrives", () => {
  const digest = "c".repeat(64)
  const view = applySessionEvent(createSessionView("ses_a"), { type: "session.input.admitted", data: {
    sessionID: "ses_a", inputID: "msg_live", input: { type: "user", delivery: "steer", data: { text: "Picture", files: [
      { name: "live.webp", mime: "image/webp", content: { type: "managed", digest, bytes: 75, path: `attachments/sha256/cc/${digest}` } },
    ] } },
  } }, 2)
  expect(view.messages[0]).toMatchObject({ kind: "user", id: "msg_live", attachments: [{ name: "live.webp", mime: "image/webp", digest, bytes: 75 }] })
})

test("allows only image data URIs with matching supported MIME types in tool output", () => {
  const png = "data:image/png;base64,iVBORw0KGgo="
  expect(readToolContent([
    { type: "file", mime: "image/png", uri: png, name: "plot.png" },
    { type: "file", mime: "image/jpeg", uri: "data:image/png;base64,AAAA", name: "mismatch" },
    { type: "file", mime: "image/svg+xml", uri: "data:image/svg+xml;base64,PHN2Zz4=" },
    { type: "file", mime: "image/gif", uri: "javascript:alert(1)" },
    { type: "file", mime: "image/webp", uri: "data:image/webp;base64,AQID" },
  ])).toEqual([
    { kind: "image", uri: png, mime: "image/png", name: "plot.png" },
    { kind: "other", type: "file", summary: expect.any(String) },
    { kind: "other", type: "file", summary: expect.any(String) },
    { kind: "other", type: "file", summary: expect.any(String) },
    { kind: "image", uri: "data:image/webp;base64,AQID", mime: "image/webp" },
  ])
})

test("keeps a large canonical inline tool image", () => {
  const uri = `data:image/png;base64,${Buffer.alloc(8 * 1024 * 1024, 42).toString("base64")}`
  expect(readToolContent([{ type: "file", mime: "image/png", uri }])).toEqual([{ kind: "image", uri, mime: "image/png" }])
})

test("extracts only durable live subagent delegation and terminal notification identities", () => {
  expect(readTeamCue({ id: "evt_1", type: "session.tool.progress", data: {
    sessionID: "ses_root", assistantMessageID: "msg_1", callID: "call_1", structured: { sessionID: "ses_child", status: "running" },
  } })).toBeUndefined()
  expect(readTeamCue({ id: "evt_success", type: "session.tool.success", durable: { aggregateID: "ses_root", seq: 2 }, data: {
    sessionID: "ses_root", assistantMessageID: "msg_1", callID: "call_1", structured: { sessionID: "ses_child", status: "running" },
  } })).toEqual({ id: "msg_1:call_1:ses_child", kind: "delegated", childID: "ses_child" })
  expect(readTeamCue({ id: "evt_2", type: "session.synthetic", durable: { aggregateID: "ses_root", seq: 2 }, data: {
    sessionID: "ses_root", metadata: { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 3 },
  } })).toEqual({ id: "evt_2:3:ses_child", kind: "reported", childID: "ses_child", outcome: "completed" })
  expect(readTeamCue({ id: "evt_3", type: "session.synthetic", data: { sessionID: "ses_root", metadata: { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 3 } } })).toBeUndefined()
  expect(readTeamCue({ id: "evt_4", type: "session.synthetic", durable: { aggregateID: "ses_root", seq: 4 }, data: { sessionID: "ses_root", metadata: { source: "other", childID: "ses_child", type: "completed", revision: 4 } } })).toBeUndefined()
})

test("recognizes only the admitted synthetic goal steer as the durable fact that a goal is active", () => {
  const admitted = (input: unknown) => ({ type: "session.input.admitted", data: { sessionID: "ses_a", inputID: "msg_1", input } })
  const steer = { type: "synthetic", data: { text: "Continue", description: "Goal · steer", metadata: { autonomy: { goal: true, iteration: 0 } } }, delivery: "steer" }
  expect(isGoalSteerAdmission(admitted(steer))).toBe(true)
  expect(isGoalSteerAdmission(admitted({ type: "user", data: { text: "Continue", metadata: { autonomy: { goal: true } } }, delivery: "steer" }))).toBe(false)
  expect(isGoalSteerAdmission(admitted({ ...steer, data: { ...steer.data, metadata: { autonomy: { goal: false } } } }))).toBe(false)
  expect(isGoalSteerAdmission(admitted({ ...steer, data: { ...steer.data, metadata: { source: "subagent_notification" } } }))).toBe(false)
  expect(isGoalSteerAdmission(admitted("not a record"))).toBe(false)
  expect(isGoalSteerAdmission({ type: "session.synthetic", data: { metadata: { autonomy: { goal: true } } } })).toBe(false)
  expect(isGoalSteerAdmission(undefined)).toBe(false)
})

const event = (type: string, data: Record<string, unknown>) => ({ id: `evt_${type}`, type, data })

function apply(view: SessionView, type: string, data: Record<string, unknown>, now = 1) {
  return applySessionEvent(view, event(type, data), now)
}

test("transport retry replaces only the interrupted assistant draft and restarts ordinals", () => {
  const ref = { sessionID: "ses_a", assistantMessageID: "msg_a" }
  let view = apply(createSessionView("ses_a"), "session.step.started", ref, 1)
  view = apply(view, "session.text.delta", { ...ref, ordinal: 0, delta: "discarded" }, 2)
  view = apply(view, "session.reasoning.delta", { ...ref, ordinal: 0, delta: "discarded thought" }, 3)
  view = apply(view, "session.tool.input.started", { ...ref, callID: "draft", name: "shell" }, 4)
  view = apply(view, "session.tool.input.started", { ...ref, callID: "done", name: "shell" }, 5)
  view = apply(view, "session.tool.called", { ...ref, callID: "done", input: {} }, 6)
  view = apply(view, "session.tool.success", { ...ref, callID: "done", content: [{ type: "text", text: "result" }] }, 7)
  view = apply(view, "session.step.started", { ...ref, assistantMessageID: "msg_other" }, 8)
  view = apply(view, "session.text.delta", { ...ref, assistantMessageID: "msg_other", ordinal: 0, delta: "other" }, 9)
  const empty = apply(createSessionView("ses_a"), "session.retry.scheduled", { ...ref, attempt: 2, at: 20, error: { type: "provider.rate-limit", message: "limited" } }, 10)
  expect(empty.messages[0]).toMatchObject({ parts: [], retry: { attempt: 2 } })
  view = apply(view, "session.retry.scheduled", { ...ref, attempt: 2, at: 20, error: { type: "provider.transport", message: "disconnected" } }, 10)
  expect(view.messages.find((message) => message.id === "msg_a")).toMatchObject({ parts: [{ kind: "tool", callID: "done", status: "completed", content: [{ kind: "text", text: "result" }] }] })
  expect(view.messages.find((message) => message.id === "msg_other")).toMatchObject({ parts: [{ kind: "text", text: "other" }] })
  view = apply(view, "session.text.delta", { ...ref, ordinal: 0, delta: "replacement" }, 11)
  view = apply(view, "session.reasoning.delta", { ...ref, ordinal: 0, delta: "new thought" }, 12)
  expect(view.messages.find((message) => message.id === "msg_a")).toMatchObject({ parts: [
    { kind: "tool", callID: "done" }, { kind: "text", ordinal: 0, text: "replacement" }, { kind: "reasoning", ordinal: 0, text: "new thought" },
  ] })
  const snapshot = readSnapshotParts([
    { type: "tool", id: "done", name: "shell", state: { status: "completed", input: {}, content: [{ type: "text", text: "result" }] }, time: { created: 5, ran: 6, completed: 7 } },
    { type: "text", text: "replacement" }, { type: "reasoning", text: "new thought" },
  ])
  const assistant = view.messages.find((message) => message.id === "msg_a")
  if (assistant?.kind !== "assistant") throw new Error("Missing assistant")
  expect(snapshot).toEqual(JSON.parse(JSON.stringify(assistant.parts)))
})

test("restore review distinguishes recorded files, an empty snapshot and an unavailable list on load or settlement", () => {
  const assistant = { type: "assistant", id: "msg_a", time: { created: 1, completed: 2 }, content: [] }
  const started = apply(createSessionView("ses_a"), "session.step.started", { assistantMessageID: "msg_a" })
  for (const files of [["docs/note.md", "作業.txt"], [], undefined, ["docs/note.md", 42]]) {
    const results = [readProjectedMessage({ ...assistant, snapshot: { files } }),
      ...["session.step.ended", "session.step.failed"].map(type => apply(started, type, { assistantMessageID: "msg_a", files }).messages[0])]
    for (const result of results) {
      expect(result?.kind).toBe("assistant")
      if (files && files.every(path => typeof path === "string")) expect(result).toMatchObject({ snapshotFiles: files })
      else expect(result).not.toHaveProperty("snapshotFiles")
    }
  }
})

test("standalone scope survives created events and snapshots", () => {
  expect(apply(createSessionView("ses_a"), "session.created", { sessionID: "ses_a", scope: "standalone" })).toMatchObject({ scope: "standalone" })
  expect(readSnapshot({ session: { id: "ses_a", scope: "standalone", projectID: "prj_a", title: "A", location: { directory: "/work" }, cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, time: { created: 1, updated: 1 } }, messages: [] })).toMatchObject({ sessionID: "ses_a", scope: "standalone" })
})

test("step diagnostics omit the hit ratio when no prompt tokens were reported", () => {
  const model = { providerID: "openai", id: "model-a" }
  const started = apply(createSessionView("ses_a"), "session.step.started", { assistantMessageID: "msg_a", model })
  const ended = apply(started, "session.step.ended", { assistantMessageID: "msg_a", tokens: { input: 0, output: 5, reasoning: 0, cache: { read: 0, write: 0 } }, contextLimit: 100 })
  expect(ended.contextWindow?.stepDiagnostics).toEqual({ uncachedInput: 0, output: 5, reasoning: 0 })
})

test("subscription context preserves unknown cache counters across live, terminal, and snapshot reads", () => {
  for (const model of [{ providerID: "anthropic", id: "claude-sonnet-5-5" }, { providerID: "antigravity", id: "gemini-4-neon" }]) {
    const tokens = { input: 15, output: 5, reasoning: 0, cache: { read: 0, write: 0 } }
    const started = apply(createSessionView("ses_a"), "session.step.started", { assistantMessageID: "msg_a", model })
    for (const readReported of [false, true]) {
      const providerCache = { mechanism: "provider-reported", readReported, writeReported: false }
      const expected = { uncachedInput: 15, output: 5, reasoning: 0, ...(readReported ? { cacheRead: 0, hitRatio: 0 } : {}) }
      const live = apply(started, "session.diagnostics.updated", { sessionID: "ses_a", diagnostics: {
        model, context: { total: 20, limit: 100 }, tokens: { uncachedInput: 15, output: 5, reasoning: 0, cacheRead: 0, cacheWrite: 0 },
        cache: { ...providerCache, eligible: 15, ...(readReported ? { hitRatio: 0 } : {}) },
      } })
      const metadata = { "ycoding.contextUsed": 20 }
      const ended = applySessionEvent(live, { ...event("session.step.ended", { assistantMessageID: "msg_a", tokens, contextLimit: 100, providerCache }), metadata }, 1)
      const snapshot = readSnapshot({ messages: [{ id: "msg_a", type: "assistant", model, tokens, metadata, diagnostics: { contextLimit: 100, providerCache }, time: { created: 1, completed: 2 } }] })
      for (const view of [live, ended, snapshot]) expect(view?.contextWindow?.stepDiagnostics).toEqual(expected)
    }
  }
})

test("subscription context displays measured occupancy instead of prompt-wide tokens", () => {
  const tokens = { input: 1000, output: 50, reasoning: 5, cache: { read: 30, write: 0 } }
  const metadata = (used?: number) => used === undefined ? undefined : { "ycoding.contextUsed": used }
  const providerCache = { mechanism: "provider-reported", readReported: true, writeReported: false }
  for (const model of [{ providerID: "antigravity", id: "gemini-4-neon" }, { providerID: "anthropic", id: "claude-sonnet-5-5" }]) {
    const started = apply(createSessionView("ses_a"), "session.step.started", { assistantMessageID: "msg_a", model })
    const ended = (view: SessionView, id: string, used?: number) => applySessionEvent(view, { ...event("session.step.ended", { assistantMessageID: id, tokens, contextLimit: 100, providerCache }), metadata: metadata(used) }, 1)
    const assistant = (id: string, used?: number) => ({ id, type: "assistant", model, tokens, metadata: metadata(used), diagnostics: { contextLimit: 100, providerCache }, time: { created: 1, completed: 2 } })
    for (const used of [0, 45]) {
      for (const view of [ended(started, "msg_a", used), readSnapshot({ messages: [assistant("msg_a", used)] })]) expect(view?.contextWindow).toMatchObject({ used, limit: 100 })
    }
    const completed = ended(started, "msg_a", 45)
    const next = apply(completed, "session.step.started", { assistantMessageID: "msg_b", model })
    expect(ended(next, "msg_b").contextWindow).toBeUndefined()
    expect(readSnapshot({ messages: [assistant("msg_a", 45), assistant("msg_b")] })?.contextWindow).toBeUndefined()
    expect(contextWindowDisplay(ended(started, "msg_a", 0), model)?.tokens).toBe(model.providerID === "anthropic" ? "~0 / 100 tokens" : "0 / 100 tokens")
  }
})

test("readSnapshot omits out-of-window cacheRead and hitRatio from step diagnostics", () => {
  const model = { providerID: "antigravity", id: "gemini-4-neon" }
  const providerCache = { mechanism: "provider-reported", readReported: true, writeReported: false }
  const assistant = (read: number) => ({
    id: "msg_a",
    type: "assistant",
    model,
    tokens: { input: 1000, output: 50, reasoning: 0, cache: { read, write: 0 } },
    metadata: { "ycoding.contextUsed": 40_000 },
    diagnostics: { contextLimit: 100_000, providerCache },
    time: { created: 1, completed: 2 },
  })
  expect(readSnapshot({ messages: [assistant(200_000)] })?.contextWindow?.stepDiagnostics).toEqual({
    uncachedInput: 1000,
    output: 50,
    reasoning: 0,
  })
  expect(readSnapshot({ messages: [assistant(60_000)] })?.contextWindow?.stepDiagnostics).toEqual({
    uncachedInput: 1000,
    output: 50,
    reasoning: 0,
  })
  expect(readSnapshot({ messages: [assistant(30_000)] })?.contextWindow?.stepDiagnostics).toMatchObject({
    cacheRead: 30_000,
  })
})

test("Antigravity context display identifies the last provider reading through live and snapshot settlement", () => {
  const model = { providerID: "antigravity", id: "gemini-4-neon" }
  const first = applySessionEvent(createSessionView("ses_a"), event("session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: { model, context: { total: 42_000, limit: 100_000 } },
  }), 1)
  const tool = apply(first, "session.tool.called", { assistantMessageID: "msg_step", callID: "call_mcp", name: "mcp" })
  const reported = (used: number) => ({ "ycoding.contextUsed": used })
  const step = (id: string, used?: number) => ({ id, type: "assistant", model, metadata: used === undefined ? undefined : reported(used),
    tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
    diagnostics: { contextLimit: 100_000 }, time: { created: 1, completed: 2 } })
  for (const [view, used] of [
    [tool, "42K"],
    [{ ...tool, contextWindow: readSnapshot({ session: { model }, messages: [step("msg_first", 42_000), step("msg_mcp", 42_000)] })?.contextWindow }, "42K"],
    [{ ...tool, contextWindow: readSnapshot({ session: { model }, messages: [step("msg_first", 42_000), step("msg_next", 57_000)] })?.contextWindow }, "57K"],
  ] as const) {
    expect(contextWindowDisplay(view, model)).toMatchObject({ usedTokens: used, provenance: "Last reported by Antigravity" })
  }
  expect(readSnapshot({ session: { model }, messages: [step("msg_first", 42_000), step("msg_fresh")] })?.contextWindow).toBeUndefined()
})

test("durable step outcomes project reported context and preserve it when counts are unavailable", () => {
  const model = { providerID: "openai", id: "model-a" }
  const breakdown = { system: 3, tools: 4, user: 2, assistant: 5, reasoning: 1, toolCalls: 5, other: 0 }
  const tokens = { input: 15, output: 3, reasoning: 1, cache: { read: 1, write: 0 } }
  for (const type of ["session.step.ended", "session.step.failed"]) {
    const started = apply(createSessionView("ses_a"), "session.step.started", { assistantMessageID: "msg_a", model })
    const completed = apply(started, type, { assistantMessageID: "msg_a", tokens, contextLimit: 100, contextBreakdown: breakdown })
    expect(completed.contextWindow).toEqual({ model, used: 20, limit: 100, breakdown, stepDiagnostics: { uncachedInput: 15, output: 3, reasoning: 1, cacheRead: 1, hitRatio: 1 / 16 } })
    const noCounts = apply(completed, type, { assistantMessageID: "msg_a" })
    expect(noCounts.contextWindow).toEqual(completed.contextWindow)
    const zero = apply(completed, type, { assistantMessageID: "msg_a", tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, contextLimit: 100 })
    expect(zero.contextWindow).toEqual(completed.contextWindow)
    const next = apply(completed, "session.step.ended", { assistantMessageID: "msg_a", tokens, contextLimit: 200 })
    expect(next.contextWindow).toEqual({ model, used: 20, limit: 200, stepDiagnostics: { uncachedInput: 15, output: 3, reasoning: 1, cacheRead: 1, hitRatio: 1 / 16 } })
  }
  const selected = apply(createSessionView("ses_a"), "session.model.selected", { model })
  const fallback = apply(selected, "session.step.ended", { assistantMessageID: "msg_b", tokens, contextLimit: 100, contextBreakdown: breakdown })
  expect(fallback.contextWindow).toEqual({ model, used: 20, limit: 100, breakdown, stepDiagnostics: { uncachedInput: 15, output: 3, reasoning: 1, cacheRead: 1, hitRatio: 1 / 16 } })
})

test("tracks live execution and part timings for the transcript and status bar", () => {
  let view = apply(createSessionView("ses_a"), "session.execution.started", {}, 1_000)
  expect(view.executionStarted).toBe(1_000)
  view = apply(view, "session.status", { status: { type: "busy" } }, 1_050)
  expect(view.executionStarted).toBe(1_000)
  view = apply(view, "session.step.started", { assistantMessageID: "msg_a" }, 1_100)
  view = apply(view, "session.reasoning.started", { assistantMessageID: "msg_a", ordinal: 0 }, 1_200)
  view = apply(view, "session.reasoning.ended", { assistantMessageID: "msg_a", ordinal: 0, text: "thinking" }, 3_200)
  view = apply(view, "session.tool.input.started", { assistantMessageID: "msg_a", callID: "call_a", name: "shell" }, 3_300)
  view = apply(view, "session.tool.called", { assistantMessageID: "msg_a", callID: "call_a", input: { command: "bun test" } }, 3_500)
  view = apply(view, "session.tool.success", { assistantMessageID: "msg_a", callID: "call_a", content: [] }, 3_637)
  expect(view.messages[0]).toMatchObject({ created: 1_100, parts: [
    { kind: "reasoning", started: 1_200, completed: 3_200 },
    { kind: "tool", started: 3_300, ran: 3_500, completed: 3_637 },
  ] })
  view = apply(view, "session.execution.succeeded", {}, 4_000)
  expect(view.status).toBe("idle")
  expect(view.executionStarted).toBeUndefined()
  view = apply(view, "session.status", { status: { type: "idle" } }, 4_100)
  expect(view.status).toBe("idle")
  expect(view.executionStarted).toBeUndefined()
})

test("terminal step and run events use durable creation time for activity, not local receipt time", () => {
  let view = createSessionView("ses_a")
  for (const type of ["session.step.ended", "session.step.failed", "session.execution.succeeded", "session.execution.failed", "session.execution.interrupted"]) {
    const created = (view.activeAt ?? 0) + 100
    view = applySessionEvent(view, { type, created, data: { sessionID: "ses_a", assistantMessageID: "msg_a" } }, created + 900)
    expect(view.activeAt).toBe(created)
  }
  view = apply(view, "session.renamed", { title: "New title" }, 9_000)
  expect(view.activeAt).toBe(500)
  expect(applySessionEvent(view, { type: "session.execution.succeeded", created: 400, data: { sessionID: "ses_a" } }, 10_000).activeAt).toBe(500)
})

test("live weighted speed retains model effort changes and compaction independently of context", () => {
  const selected = { id: "gpt-6", providerID: "openai", variant: "high" }
  const first = { model: selected, tokens: 12, durationNs: 2_000_000, tokensPerSecond: 6_000 }
  const second = { model: selected, tokens: 15, durationNs: 3_000_000, tokensPerSecond: 5_000 }
  const aggregate = { model: selected, tokens: 27, durationNs: 5_000_000, tokensPerSecond: 5_400 }
  const diagnostics = (speed?: unknown, limit?: number) => ({
    model: selected, context: { total: 74_000, ...(limit === undefined ? {} : { limit }), remaining: 184_000, percent: 29 },
    tokens: { uncachedInput: 60_000, output: 10_000, reasoning: 2_000, cacheRead: 2_000, cacheWrite: 0 },
    cache: { eligible: 62_000, mechanism: "openai-prefix-cache", readReported: true, writeReported: false },
    ...(speed === undefined ? {} : { generationSpeed: speed }),
  })
  const initial = apply(createSessionView("ses_a"), "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: diagnostics({ latest: first, recent: [first] }, 258_000),
  })
  expect(generationSpeedDisplay(initial, selected)?.label).toBe("6,000 tok/s")
  expect(contextWindowDisplay(initial, selected)?.usedPercent).toBe(29)
  const updated = apply(initial, "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: diagnostics({ latest: aggregate, recent: [first, second] }, 258_000),
  }, 2)
  expect(generationSpeedDisplay(updated, selected)).toMatchObject({ label: "5,400 tok/s", trend: expect.any(String) })
  expect(updated.generationSpeed?.recent).toHaveLength(2)
  const switched = apply(updated, "session.model.selected", { sessionID: "ses_a", model: { ...selected, variant: "low" } })
  expect(generationSpeedDisplay(switched, switched.model)?.label).toBe("5,400 tok/s")
  expect(contextWindowDisplay(switched, switched.model)).toBeUndefined()
  const unreported = apply(updated, "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: diagnostics(undefined, undefined),
  }, 3)
  expect(generationSpeedDisplay(unreported, selected)).toBeUndefined()
  expect(contextWindowDisplay(unreported, selected)).toBeUndefined()
  const compacted = apply(updated, "session.compaction.ended", { sessionID: "ses_a", jobID: "cmp_1",
    boundary: { messageID: "msg_before", seq: 1 }, metrics: { excludedMessages: 1, excludedParts: 0, inputTokens: 100, retainedTokens: 40 } }, 4)
  expect(generationSpeedDisplay(compacted, selected)?.label).toBe("5,400 tok/s")
  expect(contextWindowDisplay(compacted, selected)).toBeUndefined()
})

test("projects the per-category context breakdown from snapshot and live diagnostics and clears it with the window", () => {
  const selected = { id: "gpt-6", providerID: "openai", variant: "high" }
  const breakdown = { system: 12_400, tools: 18_200, user: 6_800, assistant: 16_400, reasoning: 6_200, toolCalls: 4_200, other: 0 }
  const snapshot = readSnapshot({ session: { model: selected }, messages: [{ id: "msg_current", type: "assistant", agent: "build", model: selected,
    content: [], tokens: { input: 60_000, output: 10_000, reasoning: 2_000, cache: { read: 2_000, write: 0 } },
    diagnostics: { contextLimit: 258_000, contextBreakdown: breakdown }, time: { created: 3, completed: 4 } }] })
  expect(snapshot?.contextWindow).toEqual({ model: selected, used: 74_000, limit: 258_000, breakdown, stepDiagnostics: { uncachedInput: 60_000, output: 10_000, reasoning: 2_000, cacheRead: 2_000, hitRatio: 2_000 / 62_000 } })

  const diagnostics = (contextBreakdown: unknown) => ({
    model: selected, context: { total: 74_000, limit: 258_000 }, contextBreakdown,
  })
  const live = apply(createSessionView("ses_a"), "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: diagnostics(breakdown),
  })
  expect(live.contextWindow).toEqual({ model: selected, used: 74_000, limit: 258_000, breakdown })

  const negative = apply(createSessionView("ses_a"), "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: diagnostics({ ...breakdown, other: -1 }),
  }, 2)
  expect(negative.contextWindow).toEqual({ model: selected, used: 74_000, limit: 258_000 })
  expect(negative.contextWindow?.breakdown).toBeUndefined()

  const fractional = apply(createSessionView("ses_a"), "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: diagnostics({ ...breakdown, system: 1.5 }),
  }, 3)
  expect(fractional.contextWindow?.breakdown).toBeUndefined()

  const compacted = apply(live, "session.compaction.ended", { sessionID: "ses_a", jobID: "cmp_1",
    boundary: { messageID: "msg_before", seq: 1 }, metrics: { excludedMessages: 1, excludedParts: 0, inputTokens: 100, retainedTokens: 40 } }, 4)
  expect(compacted.contextWindow).toBeUndefined()

  const reverted = apply(live, "session.revert.committed", { sessionID: "ses_a", to: "msg_before" }, 5)
  expect(reverted.contextWindow).toBeUndefined()

  const switched = apply(live, "session.model.selected", { sessionID: "ses_a", model: { id: "claude", providerID: "anthropic" } }, 6)
  expect(switched.contextWindow).toBeUndefined()

  const variantOnly = apply(live, "session.model.selected", { sessionID: "ses_a", model: { ...selected, variant: "low" } }, 7)
  expect(variantOnly.contextWindow?.breakdown).toEqual(breakdown)
})

test("a staged undo follows the snapshot and the revert events", () => {
  const session = { id: "ses_a", projectID: "prj_a", title: "A", location: { directory: "/w" }, cost: 0,
    tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, time: { created: 1, updated: 1 } }
  const revert = { messageID: "msg_2", files: [{ file: "src/a.ts", patch: "", additions: 1, deletions: 0, status: "modified" }] }
  expect(readSnapshot({ session: { ...session, revert }, messages: [] })?.revert).toEqual({ messageID: "msg_2", files: ["src/a.ts"] })
  const cleared = readSnapshot({ session, messages: [] })
  expect(cleared && "revert" in cleared).toBe(true)
  expect(cleared?.revert).toBeUndefined()

  const view = createSessionView("ses_a")
  const staged = applySessionEvent(view, { type: "session.revert.staged", data: { sessionID: "ses_a", revert } }, 1)
  expect(staged.revert).toEqual({ messageID: "msg_2", files: ["src/a.ts"] })
  expect(applySessionEvent(staged, { type: "session.revert.cleared", data: { sessionID: "ses_a" } }, 2).revert).toBeUndefined()
  expect(applySessionEvent(staged, { type: "session.revert.committed", data: { sessionID: "ses_a", to: "msg_1" } }, 3).revert).toBeUndefined()
})

test("labels model-wide estimates across profiles and leaves empty populations blank", () => {
  const selected = { providerID: "anthropic", id: "claude", profile: "work" }
  const measured = { model: selected, tokens: 80, durationNs: 1_000_000_000, tokensPerSecond: 80 }
  const view = apply(createSessionView("ses_a"), "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: { generationSpeed: { latest: { ...measured, estimated: true }, recent: [measured] } },
  })
  expect(generationSpeedDisplay(view, selected)).toMatchObject({ label: "≈ 80 tok/s", description: expect.stringContaining("Estimated") })
  expect(generationSpeedDisplay(view, { ...selected, profile: "personal" })?.label).toBe("≈ 80 tok/s")
  const unreported = apply(view, "session.diagnostics.updated", { sessionID: "ses_a",
    diagnostics: { generationSpeed: { model: selected, recent: [] } } })
  expect(generationSpeedDisplay(unreported, selected)).toBeUndefined()
})

test("live generation speed overrides and then restores settled history", () => {
  const model = { providerID: "openai", id: "speed", variant: "high", profile: "work" }
  const first = { model, tokens: 40, durationNs: 1_000_000_000, tokensPerSecond: 40 }
  const latest = { model, tokens: 120, durationNs: 2_000_000_000, tokensPerSecond: 60 }
  const sample = { model, tokens: 90, durationNs: 1_000_000_000, tokensPerSecond: 90, estimated: true }
  const history = { model, latest, recent: [first, latest] }
  const update = (speed: unknown) => apply(createSessionView("ses_a"), "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: { generationSpeed: speed },
  })
  const live = { requestID: "prq_active", attempt: 1, sample }
  const active = update({ ...history, live })
  expect(active.generationSpeed).toEqual({ ...history, live })
  expect(generationSpeedDisplay(active, { ...model, variant: "low", profile: "other" })).toMatchObject({ label: "≈ 90 tok/s", description: expect.stringContaining("Estimated") })
  expect(generationSpeedDisplay(active, { ...model, id: "other" })).toBeUndefined()
  expect(generationSpeedDisplay(active, { ...model, providerID: "other" })).toBeUndefined()
  expect(generationSpeedDisplay(update({ ...history, live: { requestID: "prq_active", attempt: 2 } }), model)).toBeUndefined()
  expect(generationSpeedDisplay(update(history), model)).toMatchObject({ label: "60 tok/s", trend: expect.any(String) })
  expect(readSnapshot({ session: { model }, messages: [], generationSpeed: { ...history, live } })?.generationSpeed).toEqual({ ...history, live })
})

test("shows live final during tool phase when no live sample exists", () => {
  const model = { providerID: "openai", id: "speed" }
  const latest = { model, tokens: 120, durationNs: 2_000_000_000, tokensPerSecond: 60 }
  const final = { model, tokens: 90, durationNs: 1_000_000_000, tokensPerSecond: 90, estimated: true }
  const history = { model, latest, recent: [latest], live: { requestID: "prq_tool", attempt: 1, final } }
  const view = apply(createSessionView("ses_a"), "session.diagnostics.updated", {
    sessionID: "ses_a", diagnostics: { generationSpeed: history },
  })
  expect(view.generationSpeed?.live).toEqual({ requestID: "prq_tool", attempt: 1, final })
  expect(generationSpeedDisplay(view, model)).toMatchObject({ label: "≈ 90 tok/s" })
  const unestimated = apply(createSessionView("ses_a"), "session.diagnostics.updated", {
    sessionID: "ses_a",
    diagnostics: { generationSpeed: { ...history, live: { requestID: "prq_tool", attempt: 1, final: { ...final, estimated: undefined } } } },
  })
  expect(unestimated.generationSpeed).toBeUndefined()
})

test("rejects malformed live generation history", () => {
  const model = { providerID: "openai", id: "speed" }
  const sample = { model, tokens: 10, durationNs: 1_000_000_000, tokensPerSecond: 10, estimated: true }
  const valid = { requestID: "prq_active", attempt: 1, sample }
  for (const live of [null, {}, { ...valid, requestID: "bad" }, { ...valid, requestID: 1 },
    ...[0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1].map((attempt) => ({ ...valid, attempt })),
    { ...valid, sample: null }, { ...valid, sample: { ...sample, tokens: 0 } },
    { ...valid, sample: { ...sample, estimated: false } }, { ...valid, sample: { ...sample, estimated: undefined } }]) {
    const history = { latest: sample, recent: [sample], live }
    expect(readSnapshot({ session: { model }, messages: [], generationSpeed: history })?.generationSpeed).toBeUndefined()
    expect(apply(createSessionView("ses_a"), "session.diagnostics.updated", {
      sessionID: "ses_a", diagnostics: { generationSpeed: history },
    }).generationSpeed).toBeUndefined()
  }
})

test("terminal live diagnostics replace measured speed and restore an interrupted estimate without provider usage", () => {
  const model = { providerID: "openai", id: "speed-model" }
  const measured = { model, tokens: 80, durationNs: 1_000_000_000, tokensPerSecond: 80 }
  const initial = apply(createSessionView("ses_a"), "session.diagnostics.updated", { sessionID: "ses_a",
    diagnostics: { generationSpeed: { model, latest: measured, recent: [measured] } } })
  expect(generationSpeedDisplay(initial, model)?.label).toBe("80 tok/s")
  const failed = apply(initial, "session.step.failed", { sessionID: "ses_a", assistantMessageID: "msg_failed",
    error: { type: "provider.invalid-request", message: "Invalid request" } })
  const replaced = apply(failed, "session.diagnostics.updated", { sessionID: "ses_a", diagnostics: {
    generationSpeed: { model, recent: [measured], unreportedReason: "No usable provider measurement or streamed output window of at least one second" } } })
  expect(generationSpeedDisplay(replaced, model)?.label).toBeUndefined()
  const interrupted = apply(replaced, "session.step.failed", { sessionID: "ses_a", assistantMessageID: "msg_interrupted",
    error: { type: "aborted", message: "Step interrupted" } })
  const history = { model, latest: { model, tokens: 2, durationNs: 2_000_000_000, tokensPerSecond: 1, estimated: true }, recent: [measured] }
  const estimated = apply(interrupted, "session.diagnostics.updated", { sessionID: "ses_a", diagnostics: { generationSpeed: history } })
  expect(generationSpeedDisplay(estimated, model)?.label).toBe("≈ 1 tok/s")
  const snapshot = readSnapshot({ session: { model }, messages: [{ id: "msg_interrupted", type: "assistant", agent: "build", model,
    content: [{ type: "text", text: "12345678" }], finish: "error", error: { type: "aborted", message: "Step interrupted" },
    time: { created: 1, completed: 2001 } }], generationSpeed: history })
  expect(snapshot?.generationSpeed).toEqual(history)
  expect(snapshot?.contextWindow).toBeUndefined()
})

test("a step that ended without settling keeps its partial text, records the notice, and does not fail the run", () => {
  let view = apply(createSessionView("ses_a"), "session.execution.started", {}, 1_000)
  view = apply(view, "session.step.started", { assistantMessageID: "msg_incomplete" }, 1_100)
  view = apply(view, "session.text.started", { assistantMessageID: "msg_incomplete", ordinal: 0 }, 1_200)
  view = apply(view, "session.text.delta", { assistantMessageID: "msg_incomplete", ordinal: 0, delta: "Partial" }, 1_300)
  view = apply(view, "session.step.failed", { assistantMessageID: "msg_incomplete",
    error: { type: "provider.invalid-output", message: "Provider did not settle the step" } }, 1_400)
  view = apply(view, "session.execution.succeeded", {}, 1_500)
  expect(view.messages.find((message) => message.id === "msg_incomplete")).toMatchObject({
    kind: "assistant",
    completed: 1_400,
    error: "Provider did not settle the step",
    parts: [{ kind: "text", text: "Partial" }],
  })
  expect(view.status).toBe("idle")
  expect(view.lastError).toBeUndefined()
})

test("ends the elapsed clock on an idle status before the next execution starts", () => {
  const started = apply(createSessionView("ses_a"), "session.execution.started", {}, 1_000)
  const retry = apply(apply(started, "session.step.started", { assistantMessageID: "msg_a" }, 1_100), "session.retry.scheduled", { assistantMessageID: "msg_a", attempt: 2, at: 6_000, error: { code: "rate_limit", message: "Slow down" } }, 2_000)
  const idle = apply(retry, "session.status", { status: { type: "idle" } }, 4_000)
  expect(idle).toMatchObject({ status: "idle" })
  expect(idle.executionStarted).toBeUndefined()
  expect(idle.messages.find((message) => message.kind === "assistant")?.retry).toBeUndefined()
  const next = apply(idle, "session.execution.started", {}, 10_000)
  expect(next.executionStarted).toBe(10_000)
  expect(sessionStatusLabel(next, 11_000)).toBe("cooking · 1.0s")
})

for (const status of ["failed", "interrupted"] as const) {
  test(`post-cleanup idle preserves ${status} until busy or a new execution`, () => {
    let view = apply(createSessionView("ses_a"), "session.execution.started", {}, 1_000)
    view = apply(view, "session.step.started", { assistantMessageID: "msg_a" }, 1_100)
    view = apply(view, "session.retry.scheduled", { assistantMessageID: "msg_a", attempt: 2, at: 6_000, error: { code: "rate_limit", message: "Slow down" } }, 2_000)
    const terminal = apply(view, `session.execution.${status}`, { error: { code: "provider_error", message: "Stopped" }, reason: "user" }, 3_000)
    const idle = apply(terminal, "session.status", { status: { type: "idle" } }, 4_000)
    expect(idle.status).toBe(status)
    expect(idle.lastError).toEqual(terminal.lastError)
    expect(idle.executionStarted).toBeUndefined()
    expect(idle.messages.find((message) => message.id === "msg_a")).toMatchObject({ kind: "assistant", retry: undefined })
    expect(sessionStatusLabel(idle, 6_000)).toBe(sessionStatusLabel(terminal, 6_000))
    const busy = apply(idle, "session.status", { status: { type: "busy" } }, 7_000)
    expect(busy.status).toBe("running")
    expect(busy.executionStarted).toBeUndefined()
    const next = apply(idle, "session.execution.started", {}, 10_000)
    expect(next.status).toBe("running")
    expect(next.executionStarted).toBe(10_000)
    expect(sessionStatusLabel(next, 11_000)).toBe("cooking · 1.0s")
  })
}

test("starts a fresh elapsed clock when the previous terminal event was missed", () => {
  const started = apply(createSessionView("ses_a"), "session.execution.started", {}, 1_000)
  const next = apply(started, "session.execution.started", {}, 10_000)
  expect(next.executionStarted).toBe(10_000)
  expect(sessionStatusLabel(next, 11_000)).toBe("cooking · 1.0s")
})

test("retry belongs to the latest unfinished assistant step and yields to progress", () => {
  let view = apply(createSessionView("ses_a"), "session.execution.started", {}, 1_000)
  view = apply(view, "session.step.started", { assistantMessageID: "msg_first" }, 1_100)
  view = apply(view, "session.retry.scheduled", { assistantMessageID: "msg_first", attempt: 2, at: 6_000, error: { code: "rate_limit", message: "Slow down" } }, 2_000)
  expect(sessionStatusLabel(view, 4_000)).toBe("1 failed · retry 2 · in 2s")
  expect(sessionStatusLabel(view, 6_000)).toBe("retrying · attempt 2")
  const failedStep = apply(view, "session.step.failed", { assistantMessageID: "msg_first", error: { code: "rate_limit", message: "Stopped" } }, 6_020)
  expect(sessionStatusLabel(failedStep, 6_030)).toBe("cooking · 5.0s")
  expect(failedStep.messages.find((message) => message.id === "msg_first")).toMatchObject({ kind: "assistant", retry: undefined })
  view = apply(view, "session.text.started", { assistantMessageID: "msg_first", ordinal: 0 }, 6_050)
  expect(sessionStatusLabel(view, 6_050)).toBe("retrying · attempt 2")
  view = apply(view, "session.text.delta", { assistantMessageID: "msg_first", ordinal: 0, delta: "Recovered" }, 6_100)
  expect(sessionStatusLabel(view, 6_200)).toBe("cooking · 5.2s")
  view = apply(view, "session.step.ended", { assistantMessageID: "msg_first" }, 6_300)
  view = apply(view, "session.step.started", { assistantMessageID: "msg_next" }, 6_400)
  expect(sessionStatusLabel(view, 6_500)).toBe("cooking · 5.5s")
  for (const [part, label] of [
    [{ kind: "reasoning" as const, ordinal: 0, text: "", started: 6_000 }, "thinking · 5.5s"],
    [{ kind: "tool" as const, callID: "call_a", name: "shell", status: "running" as const, content: [], started: 6_000 }, "tool running · 5.5s"],
  ] as const) {
    const active = { ...view, messages: [...view.messages.slice(0, -1), { kind: "assistant" as const, id: "msg_next", created: 6_400, parts: [part], retry: { attempt: 2, at: 6_000, code: "rate_limit" } }] }
    expect(sessionStatusLabel(active, 6_500)).toBe(label)
  }
})

test("retry from a status frame does not survive idle or an execution failure", () => {
  let view = apply(createSessionView("ses_a"), "session.execution.started", {}, 1_000)
  view = apply(view, "session.step.started", { assistantMessageID: "msg_a" }, 1_100)
  view = apply(view, "session.status", { status: { type: "retry", attempt: 2, next: 5_000, message: "Slow down" } }, 2_000)
  expect(sessionStatusLabel(view, 3_000)).toBe("1 failed · retry 2 · in 2s")
  const idle = apply(view, "session.status", { status: { type: "idle" } }, 4_000)
  expect(sessionStatusLabel(idle, 6_000)).toBe("ready")
  expect(idle.messages.find((message) => message.id === "msg_a")).toMatchObject({ kind: "assistant", retry: undefined })
  const failed = apply(view, "session.execution.failed", { error: { code: "provider_error", message: "Stopped" } }, 4_000)
  expect(sessionStatusLabel(failed, 6_000)).toBe("provider error")
  expect(failed.messages.find((message) => message.id === "msg_a")).toMatchObject({ kind: "assistant", retry: undefined })
})

test("a projected assistant retry is scoped to its unfinished step after reconnect", () => {
  const snapshot = readSnapshot({ session: { id: "ses_a" }, watermark: { seq: 5 }, messages: [{
    id: "msg_a", type: "assistant", agent: "gsd", model: { providerID: "openai", id: "gpt-5" }, content: [],
    retry: { attempt: 2, at: 6_000, error: { code: "rate_limit", message: "Slow down" } }, time: { created: 2_000 },
  }] })
  expect(snapshot?.messages[0]).toMatchObject({ kind: "assistant", retry: { attempt: 2, at: 6_000, code: "rate_limit" } })
  const active = { ...createSessionView("ses_a"), status: "running" as const, messages: snapshot?.messages ?? [] }
  expect(sessionStatusLabel(active, 4_000)).toBe("1 failed · retry 2 · in 2s")
  expect(sessionStatusLabel({ ...active, status: "idle" }, 6_000)).toBe("ready")
})

test("a durable retry establishes running status when the start event was missed", () => {
  const view = apply(createSessionView("ses_a"), "session.retry.scheduled", { assistantMessageID: "msg_a", attempt: 2, at: 5_000, error: { code: "rate_limit", message: "Slow down" } }, 2_000)
  expect(view.status).toBe("running")
  expect(sessionStatusLabel(view, 3_000)).toBe("1 failed · retry 2 · in 2s")
})

test("keeps short row durations precise without changing live one-decimal elapsed", () => {
  expect(formatPartDuration(137)).toBe("137ms")
  expect(formatPartDuration(2_000)).toBe("2s")
  expect(formatPartDuration(134_000)).toBe("2m14s")
})

const manualAll = { permissions: "manual", guardrails: "manual", answers: "manual" } as const
const autoAll = { permissions: "auto", guardrails: "auto", answers: "auto" } as const

test("derives operational status and elapsed from active work and retry state", () => {
  const base = { ...createSessionView("ses_a"), status: "running" as const, executionStarted: 1_000 }
  expect(sessionStatusLabel(base, 47_700)).toBe("cooking · 46.7s")
  expect(sessionStatusLabel({ ...base, autonomy: { mode: "normal", ...autoAll } }, 47_700)).toBe("Autonomous Auto · cooking · 46.7s")
  expect(sessionStatusLabel({ ...base, status: "idle", autonomy: { mode: "normal", ...manualAll, defer: {} } }, 47_700)).toBe("Autonomous Manual · deferred · ready")
  expect(sessionStatusLabel({ ...base, messages: [{ kind: "assistant", id: "a", created: 2_000, parts: [{ kind: "reasoning", ordinal: 0, text: "…", started: 3_000 }] }] }, 49_700)).toBe("thinking · 48.7s")
  expect(sessionStatusLabel({ ...base, messages: [{ kind: "assistant", id: "a", created: 2_000, parts: [{ kind: "tool", callID: "c", name: "shell", status: "running", content: [], started: 3_000 }] }] }, 135_000)).toBe("tool running · 2m14s")
  expect(sessionStatusLabel({ ...base, messages: [{ kind: "assistant", id: "msg_retry", created: 2_000, parts: [], retry: { attempt: 2, at: 6_000, code: "rate_limit" } }] }, 4_000)).toBe("1 failed · retry 2 · in 2s")
  expect(sessionStatusLabel({ ...base, requests: [{ kind: "permission", id: "p", action: "read", resources: [], askedAt: 2_000 }] }, 3_000)).toBe("cooking · 2.0s")
  expect(sessionStatusLabel(base, 3_000, 2)).toBe("waiting · 2 subagents")
  expect(sessionStatusTimed(base, 2)).toBe(false)
  expect(sessionStatusTimed(base, 0)).toBe(true)
  expect(sessionStatusLabel({ ...base, status: "failed" }, 3_000)).toBe("provider error")
  expect(sessionStatusLabel(createSessionView("ses_a"), 3_000)).toBe("ready")
})

test("summarizes runtime observations without exposing raw JSON inline", () => {
  const session = "Authoritative current Session state (JSON):\n{\"autonomy\":{\"mode\":\"normal\",\"permissions\":\"auto\",\"guardrails\":\"auto\",\"answers\":\"auto\",\"goal\":{\"text\":\"Ship\",\"status\":\"active\",\"iteration\":1,\"noProgress\":0,\"maxNoProgress\":3}},\"todos\":[{}]}"
  expect(noticeSummary("session-state", session)).toBe("Session state · Autonomous Auto · goal · 1 task")
  expect(noticeSummary("session-state", "Authoritative current Session state (JSON):\n{\"autonomy\":{\"mode\":\"normal\",\"defer\":{},\"permissions\":\"manual\",\"guardrails\":\"manual\",\"answers\":\"manual\"},\"todos\":[]}")).toBe("Session state · Autonomous Manual · deferred · 0 tasks")
  expect(noticeSummary("session-state", "Authoritative current Session state (JSON):\n{\"autonomy\":{\"mode\":\"normal\",\"yolo\":false},\"todos\":[]}")).toBe("Session state · autonomy modes not received · 0 tasks")
  expect(noticeSummary("session-state", "Authoritative current Session state (JSON):\n{\"todos\":[]}")).toBe("Session state · autonomy modes not received · 0 tasks")
  expect(noticeSummary("team-view", "Internal orchestration context (JSON). Use it to coordinate work. Do not surface subagent status unless the user explicitly asks; report a failure only when it blocks the requested outcome:\n{\"children\":[{\"state\":\"running\"},{\"state\":\"running\"}]}" )).toBe("TeamView · 2 running")
  expect(noticeSummary("session-state", "Authoritative current Session state (JSON):\n{" )).toBe("Session state · unavailable")
  expect(noticeSummary(undefined, session)).toBeUndefined()
  const view = apply(createSessionView("ses_a"), "session.context.observed", { source: "session-state", text: session })
  expect(view.messages[0]).toMatchObject({ kind: "system", source: "session-state" })
  const snapshot = readMessageList({ data: [{ id: "msg_observed", type: "system", text: session, metadata: { contextSource: "session-state" }, time: { created: 1 } }] })
  expect(snapshot[0]).toMatchObject({ kind: "system", source: "session-state" })
  const synthetic = apply(createSessionView("ses_a"), "session.synthetic", { text: session, metadata: { contextSource: "session-state" } })
  expect(synthetic.messages[0]).toMatchObject({ source: "session-state" })
})

test("keeps synthetic notification identity and metadata across admission and snapshot hydration", () => {
  const metadata = { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 2, excerpt: "Verified the repair" }
  const text = `Subagent notification:\n${JSON.stringify(metadata)}`
  const admitted = apply(createSessionView("ses_a"), "session.input.admitted", { inputID: "msg_notify", input: { type: "synthetic", data: { text, description: "Subagent notification", metadata }, delivery: "steer" } })
  expect(admitted.messages[0]).toMatchObject({ kind: "synthetic", metadata, description: "Subagent notification" })
  expect(classifySyntheticNotice(admitted.messages[0]!)).toEqual({ kind: "subagent", label: "ses_child", status: "completed", excerpt: "Verified the repair" })
  const hydrated = readMessageList({ data: [{ id: "msg_notify", type: "synthetic", text, description: "Subagent notification", metadata, time: { created: 1 } }] })
  expect(classifySyntheticNotice(hydrated[0]!)).toEqual({ kind: "subagent", label: "ses_child", status: "completed", excerpt: "Verified the repair" })
  expect(apply(createSessionView("ses_a"), "session.input.admitted", { inputID: "msg_user", input: { type: "user", data: { text: "Ordinary prompt" } } }).messages[0]).toMatchObject({ kind: "user", text: "Ordinary prompt" })
})

test("recognizes a work completion receipt without a transcript row, status transition or unhandled warning", () => {
  const view = { ...createSessionView("ses_a"), status: "running" as const }
  expect(apply(view, "session.work.completed", { sessionID: "ses_a", inputID: "msg_input", assistantMessageID: "msg_reply" })).toBe(view)
})

test("classifies terminal synthetic statuses without inventing raw-text user messages", () => {
  for (const [type, status] of [["completed", "completed"], ["failed", "failed"], ["waiting", "waiting"], ["question", "waiting"], ["unrecognized", "updated"]] as const) {
    expect(classifySyntheticNotice({ kind: "synthetic", id: "n", text: "raw", metadata: { source: "subagent_notification", type, childID: "ses_1" }, created: 1 })).toEqual({ kind: "subagent", label: "ses_1", status })
  }
  expect(classifySyntheticNotice({ kind: "synthetic", id: "n", text: "done", description: "Background finished", metadata: { source: "shell", state: "completed" }, created: 1 })).toEqual({ kind: "completion", label: "Shell", status: "finished", description: "Background finished" })
  expect(classifySyntheticNotice({ kind: "synthetic", id: "n", text: "Keep going", metadata: { autonomy: { goal: true } }, created: 1 })).toEqual({ kind: "goal", label: "Goal · steer", text: "Keep going" })
})

test("classifies a Project notification as a member event with its target, event kind and excerpt", () => {
  const metadata = { source: "project_notification", groupID: "cgrp_1", memberSessionID: "ses_w1", title: "Audit dashboards", event: "question", requestID: "q1", excerpt: "Which column?" }
  const message = { kind: "synthetic" as const, id: "n", text: `Project notification:\n${JSON.stringify(metadata)}`, description: "Project notification", metadata, created: 1 }
  expect(classifySyntheticNotice(message)).toEqual({ kind: "member", label: "Audit dashboards", event: "question", memberSessionID: "ses_w1", requestID: "q1", excerpt: "Which column?" })
  expect(transcriptMessageVisible(message)).toBe(true)
  for (const event of ["completed", "failed", "interrupted", "permission", "review", "escalated"] as const) {
    const member = { ...message, metadata: { ...metadata, event, requestID: undefined, excerpt: undefined } }
    expect(transcriptMessageVisible(member)).toBe(true)
    expect(classifySyntheticNotice(member)).toEqual({ kind: "member", label: "Audit dashboards", event, memberSessionID: "ses_w1" })
  }
  const hydrated = readMessageList({ data: [{ id: "n", type: "synthetic", text: message.text, description: "Project notification", metadata, time: { created: 1 } }] })
  expect(classifySyntheticNotice(hydrated[0]!)).toMatchObject({ kind: "member", memberSessionID: "ses_w1" })
  const routine = [["started", 2], ["progress", 4]].map(([event, memberSequence]) => {
    const metadata = { source: "project_notification", groupID: "cgrp_sample", memberSessionID: "ses_member", title: "Fixture worker", event, memberSequence }
    return { ...message, text: `Project notification:\n${JSON.stringify(metadata)}`, metadata }
  })
  expect(routine.map(classifySyntheticNotice)).toEqual([undefined, undefined])
  expect(routine.map(transcriptMessageVisible)).toEqual([true, true])
  expect(classifySyntheticNotice({ ...message, metadata: { ...metadata, event: "exploded" } })).toBeUndefined()
  expect(classifySyntheticNotice({ ...message, metadata: { ...metadata, memberSessionID: 5 } })).toBeUndefined()
})

test("hides internal observations, empty synthetic rows, every compaction and its checkpoint", () => {
  expect(transcriptMessageVisible({ kind: "system", id: "s", text: "state", source: "session-state", created: 1 })).toBe(false)
  expect(transcriptMessageVisible({ kind: "synthetic", id: "t", text: "team", source: "team-view", description: "TeamView update", created: 2 })).toBe(false)
  expect(transcriptMessageVisible({ kind: "synthetic", id: "e", text: "raw", description: "  ", created: 3 })).toBe(false)
  expect(transcriptMessageVisible({ kind: "synthetic", id: "n", text: "notification", description: "Subagent notification", metadata: { source: "subagent_notification", type: "completed" }, created: 4 })).toBe(true)
  for (const status of ["pending", "running", "completed", "failed"] as const) for (const failureCode of [undefined, "cancelled", "superseded", "aborted", "provider_failed"])
    expect(transcriptMessageVisible({ kind: "compaction", id: "c", status, jobID: "cmp_1", ...(failureCode ? { failureCode } : {}) })).toBe(false)
  expect(transcriptMessageVisible({ kind: "synthetic", id: "k", text: "<conversation-checkpoint>summary</conversation-checkpoint>", description: "Compaction checkpoint", metadata: { compactionCheckpoint: { through: 4 } }, created: 5 })).toBe(false)
})

test("reads a bounded compaction history without exposing totals for malformed or unsupported responses", () => {
  const metrics = { excludedMessages: 11, excludedParts: 1, inputTokens: 1_000, retainedTokens: 400 }
  expect(readCompactionHistory({ data: [{ jobID: "cmp_1", trigger: "manual", status: "completed", metrics, created: 12 }], truncated: false, completedBefore: 0, completedCount: 1, totalSavedTokens: 600 })).toEqual({
    data: [{ jobID: "cmp_1", trigger: "manual", status: "completed", metrics, created: 12 }], truncated: false, completedBefore: 0, completedCount: 1, totalSavedTokens: 600,
  })
  expect(readCompactionHistory({ data: [], truncated: false, completedBefore: 0, completedCount: 1, totalSavedTokens: 600 })).toBeUndefined()
  expect(readCompactionHistory({ data: [{ jobID: "cmp_1", trigger: "manual", status: "completed", metrics: { ...metrics, retainedTokens: "400" }, created: 12 }], truncated: false, completedBefore: 0, completedCount: 1, totalSavedTokens: 600 })).toBeUndefined()
})

test("an older compaction page counts what is outside it, and the newest page stays bounded while compactions finish", () => {
  const entry = (index: number) => ({ jobID: `cmp_${index}`, trigger: "consider", status: "completed", created: 5,
    metrics: { excludedMessages: 1, excludedParts: 0, inputTokens: 100, retainedTokens: 40 } })
  const page = (from: number, to: number, older?: string) => ({ data: Array.from({ length: to - from }, (_, at) => entry(from + at)),
    truncated: older !== undefined, completedBefore: 6 - (to - from), completedCount: 6, totalSavedTokens: 360, ...(older === undefined ? {} : { older }) })
  expect(readCompactionHistory(page(2, 5, "at_2"), "at_4")).toMatchObject({ older: "at_2", completedBefore: 3, completedCount: 6 })
  expect(readCompactionHistory(page(0, 2), "at_2")).toMatchObject({ truncated: false, completedBefore: 4 })
  expect(readCompactionHistory(page(2, 5, "at_4"), "at_4")).toBeUndefined()
  expect(readCompactionHistory({ ...page(2, 5, "x"), older: "x".repeat(257) }, "at_4")).toBeUndefined()
  expect(readCompactionHistory({ ...page(2, 5, "at_2"), completedBefore: 2 }, "at_4")).toBeUndefined()

  const loaded: SessionView = { ...createSessionView("ses_a"), compactionHistory: readCompactionHistory(page(0, 6))! }
  const finished = Array.from({ length: 2_500 }, (_, index) => index).reduce<SessionView>((view, index) => applySessionEvent(view, { type: "session.compaction.ended",
    data: { sessionID: "ses_a", jobID: `cmp_live_${index}`, metrics: entry(0).metrics, boundary: { messageID: "msg_before", seq: 1 } }, created: 20 + index }, 20 + index), loaded).compactionHistory
  expect(finished?.data).toHaveLength(100)
  expect(finished?.data.at(-1)?.jobID).toBe("cmp_live_2499")
  expect(finished).toMatchObject({ truncated: true, moved: true, completedBefore: 2_406, completedCount: 2_506 })
})

test("keeps one live compaction record and its metrics for diagnostics through start and completion", () => {
  const started = applySessionEvent(createSessionView("ses_a"), { type: "session.compaction.started", data: { sessionID: "ses_a", jobID: "cmp_1" }, created: 12 }, 12)
  expect(started.messages).toMatchObject([{ kind: "compaction", id: "cmp_1", status: "running", created: 12 }])
  const completed = applySessionEvent(started, { type: "session.compaction.ended", data: { sessionID: "ses_a", jobID: "cmp_1", metrics: { excludedMessages: 11, excludedParts: 1, inputTokens: 1_000, retainedTokens: 400 }, boundary: { messageID: "msg_before", seq: 1 } }, created: 15 }, 15)
  expect(completed.messages).toMatchObject([{ kind: "compaction", id: "cmp_1", status: "completed", created: 12, metrics: { inputTokens: 1_000, retainedTokens: 400 } }])
})

test("hides whitespace parts, goal tools, and completed duplicate skill loads", () => {
  expect(transcriptPartVisible({ kind: "text", ordinal: 0, text: "  \n " })).toBe(false)
  expect(transcriptPartVisible({ kind: "reasoning", ordinal: 1, text: "\t" })).toBe(false)
  expect(transcriptPartVisible({ kind: "tool", callID: "g", name: "goal", status: "running", content: [] })).toBe(false)
  expect(transcriptPartVisible({ kind: "tool", callID: "s", name: "skill", status: "completed", content: [], structured: { alreadyActive: true } })).toBe(false)
  expect(transcriptPartVisible({ kind: "tool", callID: "s", name: "skill", status: "running", content: [], structured: { alreadyActive: true } })).toBe(true)
  expect(transcriptPartVisible({ kind: "text", ordinal: 0, text: "Visible" })).toBe(true)
})

test("orders pending user inputs last without drawing a compaction", () => {
  const rows = visibleTranscriptMessages([
    { kind: "user", id: "pending", text: "Later", state: "pending", created: 1 },
    { kind: "assistant", id: "answer", parts: [{ kind: "text", ordinal: 0, text: "Answer" }], created: 2 },
    { kind: "compaction", id: "compact", status: "running" },
    { kind: "synthetic", id: "team", text: "raw", description: "TeamView update", source: "team-view", created: 3 },
  ])
  expect(rows.map((row) => row.id)).toEqual(["answer", "pending"])
})

test("uses tool-specific one-line input summaries", () => {
  const part = { kind: "tool" as const, callID: "c", status: "completed" as const, content: [], name: "shell", input: { command: "bun test" } }
  expect(toolSummary(part)).toBe("bun test")
  expect(toolSummary({ ...part, input: { command: `prefix-${"x".repeat(100)}-suffix` } })).toMatch(/^prefix-.+….+-suffix$/)
  expect(toolSummary({ ...part, name: "read", input: { path: "src/main.ts" } })).toBe("Read src/main.ts")
  expect(toolSummary({ ...part, name: "grep", input: { pattern: "TODO" } })).toBe('Grep "TODO"')
  expect(toolSummary({ ...part, name: "subagent", input: { agent: "Explore", description: "Find callers" } })).toBe("Explore Subagent — Find callers")
  expect(toolSummary({ ...part, name: "skill", input: { id: "ycoding" } })).toBe('Skill "ycoding"')
})

test("distinguishes failed tools from interrupted or cancelled work needing attention", () => {
  expect(toolTone({ kind: "tool", callID: "a", name: "shell", status: "completed", content: [] })).toBe("success")
  expect(toolTone({ kind: "tool", callID: "a", name: "shell", status: "failed", content: [], error: "Permission denied" })).toBe("error")
  expect(toolTone({ kind: "tool", callID: "a", name: "shell", status: "failed", content: [], error: "Step interrupted" })).toBe("attention")
  expect(toolTone({ kind: "tool", callID: "a", name: "subagent", status: "completed", content: [], structured: { status: "running" } })).toBe("running")
})

function completedCompaction(id: string, jobID: string, messageID: string, seq: number, created: number) {
  return {
    id, type: "compaction", jobID, trigger: "manual", status: "completed", revision: 1,
    boundary: { messageID, seq },
    metrics: { excludedMessages: seq, excludedParts: 0, inputTokens: 100, retainedTokens: 40 },
    time: { created },
  }
}

describe("assistant streaming", () => {
  test("accumulates text deltas and replaces them with the durable boundary", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.step.started", { assistantMessageID: "msg_1", agent: "god", model: "openai/gpt-5" })
    view = apply(view, "session.text.started", { assistantMessageID: "msg_1", ordinal: 0 })
    view = apply(view, "session.text.delta", { assistantMessageID: "msg_1", ordinal: 0, delta: "Hel" })
    view = apply(view, "session.text.delta", { assistantMessageID: "msg_1", ordinal: 0, delta: "lo" })
    view = apply(view, "session.text.ended", { assistantMessageID: "msg_1", ordinal: 0, text: "Hello there", phase: "final_answer" })
    view = apply(view, "session.step.ended", { assistantMessageID: "msg_1", finish: "stop" }, 5)

    expect(view.messages).toHaveLength(1)
    const message = view.messages[0]
    if (message?.kind !== "assistant") throw new Error("expected an assistant message")
    expect(message.agent).toBe("god")
    expect(message.parts).toEqual([{ kind: "text", ordinal: 0, text: "Hello there", phase: "final_answer" }])
    expect(message.completed).toBe(5)
  })

  test("keeps reasoning and tool parts separate and tracks the tool lifecycle", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.reasoning.started", { assistantMessageID: "msg_1", ordinal: 0 })
    view = apply(view, "session.reasoning.delta", { assistantMessageID: "msg_1", ordinal: 0, delta: "thinking" })
    view = apply(view, "session.tool.input.started", { assistantMessageID: "msg_1", callID: "call_1", name: "execute" })
    view = apply(view, "session.tool.input.delta", { assistantMessageID: "msg_1", callID: "call_1", delta: '{"code"' })
    view = apply(view, "session.tool.input.ended", { assistantMessageID: "msg_1", callID: "call_1", text: '{"code":"1"}' })
    view = apply(view, "session.tool.called", { assistantMessageID: "msg_1", callID: "call_1" })
    view = apply(view, "session.tool.success", {
      assistantMessageID: "msg_1",
      callID: "call_1",
      content: [{ type: "text", text: "done" }],
    })

    const message = view.messages[0]
    if (message?.kind !== "assistant") throw new Error("expected an assistant message")
    expect(message.parts).toEqual([
      { kind: "reasoning", ordinal: 0, text: "thinking", started: 1 },
      {
        kind: "tool",
        callID: "call_1",
        name: "execute",
        status: "completed",
        started: 1,
        ran: 1,
        completed: 1,
        input: undefined,
        structured: { toolCalls: [] },
        inputText: '{"code":"1"}',
        content: [{ kind: "text", text: "done" }],
      },
    ])
  })
})

describe("user input lifecycle", () => {
  test("a deferred queue follows a later steer in promotion order and duplicate promotion preserves consumed state", () => {
    let view = createSessionView("ses_a")
    for (const delivery of ["queue", "steer"]) {
      view = apply(view, "session.input.admitted", { inputID: `msg_${delivery}`, input: { type: "user", delivery, data: { text: delivery } } })
    }
    view = apply(view, "session.input.promoted", { inputID: "msg_steer" })
    view = apply(view, "session.input.consumed", { inputIDs: ["msg_steer"] })
    view = apply(view, "session.step.started", { assistantMessageID: "msg_reply" })
    view = apply(view, "session.input.promoted", { inputID: "msg_queue" })
    expect(view.messages.map(message => message.id)).toEqual(["msg_steer", "msg_reply", "msg_queue"])
    expect(apply(view, "session.input.promoted", { inputID: "msg_steer" }).messages).toEqual(view.messages)
  })

  test("promoting synthetic input follows the reply it waited for and cannot move twice", () => {
    const admitted = apply(createSessionView("ses_a"), "session.input.admitted", {
      inputID: "msg_update", input: { type: "synthetic", delivery: "queue", data: { text: "Finished" } },
    })
    const prior = apply(admitted, "session.step.started", { assistantMessageID: "msg_prior" })
    const promoted = apply(prior, "session.input.promoted", { inputID: "msg_update" })
    expect(promoted.messages.map(row => row.id)).toEqual(["msg_prior", "msg_update"])
    expect(promoted.messages.at(-1)).toMatchObject({ kind: "synthetic", text: "Finished", pending: false })
    const later = apply(promoted, "session.step.started", { assistantMessageID: "msg_next" })
    expect(apply(later, "session.input.promoted", { inputID: "msg_update" }).messages).toEqual(later.messages)
  })

  test("a pending list refresh preserves only direct input ownership on promotion", () => {
    for (const origin of ["direct", "coordination", undefined]) {
      const data = { text: "Two matching requests", metadata: { inputOrigin: origin } }
      const row = { id: "msg_owned", sessionID: "ses_a", timeCreated: 101, type: "user", data, delivery: "queue" }
      const admitted = apply(createSessionView("ses_a"), "session.input.admitted", { input: row, inputID: row.id })
      const restored = readPendingInputs({ data: [row] }, "ses_a")!
      for (const start of [admitted, createSessionView("ses_a")]) {
        const view = apply(reconcilePendingInputs(start, restored), "session.input.promoted", { inputID: row.id })
        expect(view.messages).toHaveLength(1)
        const message = view.messages[0]!
        expect(message).toMatchObject({ id: row.id, state: "promoted" })
        expect(message.kind === "user" && message.owned === true).toBe(origin === "direct")
      }
    }
  })

  test("marks admitted, promoted, and consumed states", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.input.admitted", {
      inputID: "msg_9",
      input: { type: "user", data: { text: "Run the tests" }, delivery: "queue" },
    })
    expect(view.messages[0]).toMatchObject({ kind: "user", text: "Run the tests", delivery: "queue", state: "pending" })
    view = apply(view, "session.input.promoted", { inputID: "msg_9" })
    expect(view.messages[0]).toMatchObject({ state: "promoted" })
    view = apply(view, "session.input.consumed", { inputIDs: ["msg_9"] })
    expect(view.messages[0]).toMatchObject({ state: "consumed" })
  })
})

describe("requests", () => {
  test("reads native question-tool Form.Info fields", () => {
    expect(
      readForms([
        {
          id: "frm_question",
          sessionID: "ses_a",
          title: "Question",
          metadata: { kind: "question" },
          fields: [
            { key: "q0", type: "string", title: "Which module?", required: true, options: [{ value: "core", label: "Core" }] },
            { key: "followup", type: "boolean", title: "Continue?", when: [{ key: "q0", op: "eq", value: "core" }] },
          ],
        },
      ]),
    ).toEqual([
      {
        id: "frm_question",
        sessionID: "ses_a",
        title: "Question",
        metadata: { kind: "question" },
        fields: [
          { key: "q0", type: "string", title: "Which module?", required: true, options: [{ value: "core", label: "Core" }] },
          { key: "followup", type: "boolean", title: "Continue?", when: [{ key: "q0", op: "eq", value: "core" }] },
        ],
      },
    ])
  })

  test("retains escalation in the human review and projects its durable chronological notice", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.guardrail.escalated", { sessionID: "ses_other", requestID: "grq_other" })
    expect(view.messages).toHaveLength(0)
    view = apply(view, "guardrail.asked", { id: "grq_escalated", sessionID: "ses_a", action: "shell", resources: ["command"], reason: "Review", escalation: { choice: "reject", confidence: 0.7 } })
    expect(view.requests[0]).toMatchObject({ kind: "guardrail", escalation: { choice: "reject", confidence: 0.7 } })
    view = apply(view, "session.guardrail.escalated", { sessionID: "ses_a", requestID: "grq_escalated", choice: "reject", confidence: 0.7 })
    const notice = view.messages.at(-1)
    if (notice?.kind !== "system") throw new Error("Missing escalation notice")
    expect(notice.text).toContain("Decision requires human review")
    expect(notice.text).not.toContain("model escalated")
    expect(notice.text).toContain("0.7")
    view = apply(view, "session.guardrail.escalated", { sessionID: "ses_a", requestID: "grq_escalated", choice: "reject", confidence: 0.7 })
    expect(view.messages).toHaveLength(1)
    view = apply(view, "guardrail.replied", { requestID: "grq_escalated", reply: "once" })
    expect(view.requests).toHaveLength(0)
    expect(view.messages.at(-1)).toEqual(notice)
  })

  test("keeps an unsupported-output permission escalation visible for human review beside a queued prompt", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.input.admitted", { inputID: "msg_queued", input: { type: "user", data: { text: "Later" }, delivery: "queue" } })
    const escalation = { reason: "unsupported-output", grades: [
      { choice: "allow", confidence: 0.4, evidence: "The route could not grade this request." },
      { choice: "deny", confidence: 0.1, evidence: "No blocking evidence was assessed." },
      { choice: "escalate", confidence: 0.9, evidence: "Strict structured output is unsupported." },
    ] }
    view = apply(view, "permission.asked", { id: "per_escalated", action: "shell", resources: ["bun test"], escalation })
    expect(view.messages[0]).toMatchObject({ kind: "user", text: "Later", delivery: "queue", state: "pending" })
    expect(view.requests).toHaveLength(1)
    expect(view.requests[0]).toMatchObject({ kind: "permission", id: "per_escalated", escalation })
    const request = view.requests[0]
    if (request?.kind !== "permission" || request.escalation === undefined) throw new Error("Missing permission escalation")
    const text = escalationText(request.escalation)
    expect(text).toContain("the selected route does not support strict structured decisions")
    expect(text).toContain("Review this request manually")
    expect(text).toContain("configure a decision helper on a supported strict structured-output route")
    expect(readPermissionRequests({ data: [{ id: "per_escalated", action: "shell", resources: ["bun test"], escalation }] }, 1)[0]).toMatchObject({ kind: "permission", escalation })
    view = apply(view, "permission.replied", { requestID: "per_escalated", reply: "once" })
    expect(view.requests).toHaveLength(0)
    expect(view.messages[0]).toMatchObject({ state: "pending" })
  })

  test("keeps a refused guardrail review from older hard-review history visible beside a queued prompt as an ordinary review", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.input.admitted", { inputID: "msg_queued", input: { type: "user", data: { text: "Later" }, delivery: "queue" } })
    view = apply(view, "guardrail.asked", { id: "grq_refused", sessionID: "ses_a", action: "shell", resources: ["git push -f"], reason: "Force push", hardReview: true, escalation: { reason: "refused" } })
    expect(view.messages[0]).toMatchObject({ kind: "user", text: "Later", delivery: "queue", state: "pending" })
    expect(view.requests).toHaveLength(1)
    const request = view.requests[0]
    if (request?.kind !== "guardrail" || request.escalation === undefined) throw new Error("Missing guardrail escalation")
    expect(request).toMatchObject({ escalation: { reason: "refused" } })
    expect(request).not.toHaveProperty("hardReview")
    expect(request.escalation).not.toHaveProperty("choice")
    expect(humanReviewText(request.escalation)).toContain("Review this request manually")
    expect(reviewItemsInScope(view)).toHaveLength(0)
    view = apply(view, "guardrail.replied", { requestID: "grq_refused", reply: "reject" })
    expect(view.requests).toHaveLength(0)
    expect(view.messages[0]).toMatchObject({ state: "pending" })
  })

  test("tracks permission, guardrail, and native form asks and their replies", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "permission.asked", { id: "per_1", action: "edit", resources: ["src/**"] })
    view = apply(view, "guardrail.asked", {
      id: "grq_1",
      action: "rm -rf build",
      resources: ["build"],
      reason: "Deletion needs review",
      hardReview: true,
      metadata: { workdir: "/fixture/project" },
    })
    view = apply(view, "form.created", {
      form: {
        id: "frm_1",
        sessionID: "ses_a",
        title: "Question",
        metadata: { kind: "question" },
        fields: [{ key: "q0", type: "string", title: "Which module?", options: [{ value: "core", label: "Core" }] }],
      },
    })
    expect(view.requests.map((request) => request.kind)).toEqual(["permission", "guardrail", "form"])
    const guardrail = view.requests.find((request) => request.kind === "guardrail")
    expect(guardrail).toMatchObject({ reason: "Deletion needs review", metadata: { workdir: "/fixture/project" } })

    view = apply(view, "permission.replied", { requestID: "per_1", reply: "once" })
    view = apply(view, "guardrail.replied", { requestID: "grq_1", reply: "reject" })
    view = apply(view, "form.replied", { id: "frm_1", sessionID: "ses_a", answer: { q0: "core" } })
    expect(view.requests).toHaveLength(0)
  })

  test("stops offering a timed-out or cancelled form for an answer", () => {
    const created = (id: string) => ({
      form: { id, sessionID: "ses_a", title: "Question", metadata: { kind: "question" }, fields: [{ key: "q0", type: "string", title: "Which module?" }] },
    })
    let view = apply(createSessionView("ses_a"), "form.created", created("frm_timeout"))
    view = apply(view, "form.created", created("frm_cancel"))
    expect(view.requests.map((request) => request.id)).toEqual(["frm_timeout", "frm_cancel"])
    view = apply(view, "form.timed_out", { id: "frm_timeout", sessionID: "ses_a" })
    expect(view.requests.map((request) => request.id)).toEqual(["frm_cancel"])
    view = apply(view, "form.cancelled", { id: "frm_cancel", sessionID: "ses_a" })
    expect(view.requests).toHaveLength(0)
  })

  test("ignores a reply for an unknown request instead of inventing one", () => {
    const view = apply(createSessionView("ses_a"), "permission.replied", { requestID: "per_missing", reply: "once" })
    expect(view.requests).toHaveLength(0)
  })
})

describe("session state", () => {
  test("tracks execution status, retries, and errors", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.execution.started", {})
    expect(view.status).toBe("running")
    view = apply(view, "session.retry.scheduled", { assistantMessageID: "msg_1", attempt: 2, at: 10, error: { code: "rate_limited", message: "slow down" } })
    expect(view.messages.find((message) => message.kind === "assistant")?.retry).toEqual({ attempt: 2, at: 10, code: "rate_limited", message: "slow down" })
    view = apply(view, "session.execution.failed", { error: { code: "provider_error", message: "boom" } })
    expect(view.status).toBe("failed")
    expect(view.lastError).toEqual({ code: "provider_error", message: "boom" })
  })

  test("tracks a tool call's lifecycle status on its assistant part", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.step.started", { assistantMessageID: "msg_1" })
    view = apply(view, "session.tool.input.started", { assistantMessageID: "msg_1", callID: "call_1", name: "shell" })
    view = apply(view, "session.tool.success", {
      assistantMessageID: "msg_1",
      callID: "call_1",
      content: [{ type: "text", text: "ok" }],
    })
    const tools = () => view.messages.flatMap((message) => message.kind === "assistant" ? message.parts : []).filter((part) => part.kind === "tool")
    expect(tools().find((part) => part.callID === "call_1")).toMatchObject({ name: "shell", status: "completed" })

    view = apply(view, "session.tool.failed", { assistantMessageID: "msg_1", callID: "call_2", error: { message: "no" } })
    expect(tools().find((part) => part.callID === "call_2")).toMatchObject({ status: "failed" })
  })

  test("records shell output bounded", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.shell.started", {
      shell: { id: "sh_1", status: "running", command: "bun test", cwd: "/repo" },
    })
    view = apply(view, "session.shell.ended", {
      shell: { id: "sh_1", status: "exited", command: "bun test", exit: 0 },
      output: { output: "ok", cursor: 2, size: 2 },
    })
    const shell = view.messages.find((message) => message.kind === "shell")
    expect(shell).toMatchObject({
      command: "bun test",
      status: "exited",
      exit: 0,
      output: { text: "ok", cursor: 2, size: 2, truncated: false },
    })
  })
})

describe("unknown and ignored events", () => {
  test("counts genuinely unknown events", () => {
    const view = apply(createSessionView("ses_a"), "session.future.thing", { value: 1 })
    expect(view.unhandledEvents).toBe(1)
  })

  test("does not count events the client intentionally does not project", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.context.observed", { source: "session-state", text: "…" })
    view = apply(view, "session.instructions.updated", { delta: {} })
    expect(view.unhandledEvents).toBe(0)
  })

  test("helper and permission audit records do not create transcript rows or unknown-event warnings", () => {
    const view = createSessionView("ses_a")
    for (const type of ["session.decision.audited", "session.decision.audited.1", "session.permission.assessed", "session.permission.assessed.1"])
      expect(apply(view, type, { sessionID: "ses_a", authority: "baseline", outcome: "allow" })).toBe(view)
  })

  test("projects chronological instruction updates as the same system notice the snapshot carries", () => {
    let view = applySessionEvent(createSessionView("ses_a"), { id: "evt_baseline", created: 1, type: "session.instructions.updated", metadata: { instructions: { initial: true } }, data: { sessionID: "ses_a", delta: { "core/date": "0".repeat(64) } } }, 1)
    expect(view.messages).toHaveLength(0)
    view = applySessionEvent(view, { id: "evt_update", created: 2, type: "session.instructions.updated", data: { sessionID: "ses_a", delta: { "core/date": "1".repeat(64), "core/instructions": "2".repeat(64) } } }, 2)
    expect(view.messages).toEqual([{ kind: "system", id: "msg_update", text: "Instructions updated: core/date, core/instructions", created: 2 }])
    expect(view.unhandledEvents).toBe(0)
  })

  test("counts malformed payloads rather than guessing fields", () => {
    const view = applySessionEvent(createSessionView("ses_a"), { type: "session.text.delta", data: {} }, 1)
    expect(view.unhandledEvents).toBe(1)
    expect(view.messages).toHaveLength(0)
  })
})

describe("snapshot readers", () => {
  test("reads bounded speed and the latest post-compaction assistant context from the declared fields", () => {
    const selected = { id: "gpt-6", providerID: "openai", variant: "high" }
    const sample = { model: selected, tokens: 12, durationNs: 2_000_000, tokensPerSecond: 6_000 }
    const assistant = { id: "msg_current", type: "assistant", agent: "build", model: selected,
      content: [], tokens: { input: 60_000, output: 10_000, reasoning: 2_000, cache: { read: 2_000, write: 0 } },
      diagnostics: { contextLimit: 258_000 }, time: { created: 3, completed: 4 } }
    const snapshot = readSnapshot({ session: { model: selected }, messages: [assistant],
      generationSpeed: { latest: sample, recent: [sample] } })
    expect(snapshot?.generationSpeed).toEqual({ latest: sample, recent: [sample] })
    expect(snapshot?.contextWindow).toEqual({ model: selected, used: 74_000, limit: 258_000, stepDiagnostics: { uncachedInput: 60_000, output: 10_000, reasoning: 2_000, cacheRead: 2_000, hitRatio: 2_000 / 62_000 } })
    expect(generationSpeedDisplay({ ...createSessionView("ses_a"), generationSpeed: snapshot?.generationSpeed }, selected))
      .toMatchObject({ label: "6,000 tok/s" })
    expect(contextWindowDisplay({ ...createSessionView("ses_a"), contextWindow: snapshot?.contextWindow }, selected))
      .toMatchObject({ usedPercent: 29, leftPercent: 71, tokens: "74K / 258K tokens", fraction: 74_000 / 258_000 })
    expect(generationSpeedDisplay({ ...createSessionView("ses_a"), generationSpeed: snapshot?.generationSpeed },
      { ...selected, variant: "low" })?.label).toBe("6,000 tok/s")
    expect(contextWindowDisplay({ ...createSessionView("ses_a"), contextWindow: snapshot?.contextWindow },
      { ...selected, variant: "low" })).toBeUndefined()
    expect(generationSpeedDisplay(createSessionView("ses_a"), selected)).toBeUndefined()
    expect(readSnapshot({ session: { model: selected }, messages: [assistant],
      generationSpeed: { latest: { ...sample, tokensPerSecond: 0 }, recent: [sample] } })?.generationSpeed).toBeUndefined()

    const compacted = readSnapshot({ session: { model: selected }, messages: [assistant,
      completedCompaction("msg_compaction", "cmp_1", "msg_current", 4, 5)] })
    expect(compacted?.contextWindow).toBeUndefined()
    expect(compacted?.generationSpeed).toBeUndefined()
  })

  test("restores backend-authoritative post-compaction speed independently of transcript message position", () => {
    const model = { id: "recovered", providerID: "openai" }
    const latest = { model, tokens: 2, durationNs: 2_000_000_000, tokensPerSecond: 1, estimated: true }
    const history = { model, latest, recent: [] }
    const snapshot = readSnapshot({ session: { model }, messages: [
      { id: "msg_recovered", type: "assistant", agent: "build", model, content: [{ type: "text", text: "12345678" }],
        time: { created: 3, completed: 8 } },
      completedCompaction("msg_compaction", "cmp_1", "msg_recovered", 4, 5),
    ], generationSpeed: history })
    expect(snapshot?.generationSpeed).toEqual(history)
    expect(generationSpeedDisplay({ ...createSessionView("ses_a"), generationSpeed: snapshot?.generationSpeed }, model)?.label).toBe("≈ 1 tok/s")
    const settledBefore = readSnapshot({ session: { model }, messages: [
      { id: "msg_before", type: "assistant", agent: "build", model, content: [{ type: "text", text: "Earlier" }],
        time: { created: 1, completed: 3 } },
      completedCompaction("msg_compaction", "cmp_1", "msg_before", 4, 5),
    ] })
    expect(settledBefore?.generationSpeed).toBeUndefined()
  })

  test("keeps only the latest compaction lifecycle without discarding uncompleted history", () => {
    const messages = [
      { id: "msg_before", type: "user", text: "keep", time: { created: 1 } },
      { id: "msg_failed", type: "compaction", jobID: "cmp_failed", trigger: "manual", status: "failed", code: "provider_failed", error: { type: "compaction.failed", message: "Failed" }, time: { created: 2 } },
      { id: "msg_pending", type: "compaction", jobID: "cmp_pending", trigger: "manual", status: "pending", time: { created: 3 } },
    ]
    expect(readSnapshot({ session: {}, messages })?.messages.map((message) => message.id)).toEqual(["msg_before", "msg_pending"])
    const initial = { ...createSessionView("ses_a"), messages: readMessageList({ data: messages.slice(0, 2) }) }
    const admitted = apply(initial, "session.compaction.admitted", { sessionID: "ses_a", jobID: "cmp_pending" })
    expect(admitted.messages.map((message) => message.id)).toEqual(["msg_before", "cmp_pending"])
    const failed = apply(admitted, "session.compaction.failed", { sessionID: "ses_a", jobID: "cmp_pending", code: "provider_failed", error: { type: "compaction.failed", message: "Retry failed" } })
    expect(failed.messages).toMatchObject([{ id: "msg_before" }, { id: "cmp_pending", status: "failed", error: "Retry failed" }])
  })

  test("a reconnect keeps every message from before completed compactions and records only the latest one", () => {
    const messages = [
      { id: "msg_old", type: "assistant", content: [{ type: "text", text: "old" }], time: { created: 1 } },
      { id: "msg_boundary", type: "user", text: "covered", time: { created: 2 } },
      completedCompaction("msg_compaction", "cmp_1", "msg_boundary", 2, 3),
      { id: "msg_new", type: "assistant", content: [{ type: "text", text: "new" }], time: { created: 4 } },
      completedCompaction("msg_compaction_2", "cmp_2", "msg_new", 4, 5),
      { id: "msg_after", type: "user", text: "after", time: { created: 6, consumed: 7 } },
    ]
    const snapshot = readSnapshot({ session: {}, messages, watermark: { seq: 8 } })!
    expect(visibleTranscriptMessages(snapshot.messages).map((message) => message.id)).toEqual(["msg_old", "msg_boundary", "msg_new", "msg_after"])
    expect(snapshot.messages.filter((message) => message.kind === "compaction").map((message) => message.id)).toEqual(["msg_compaction_2"])
    expect(snapshot.messages.at(-1)).toMatchObject({ state: "consumed" })
  })

  test("records the completed compaction beside a newer running one and draws neither", () => {
    const messages = [
      { id: "msg_before", type: "user", text: "covered", time: { created: 1 } },
      completedCompaction("msg_complete", "cmp_done", "msg_before", 1, 2),
      { id: "msg_retained", type: "user", text: "retained", time: { created: 3 } },
      { id: "msg_running", type: "compaction", jobID: "cmp_new", trigger: "manual", status: "running", time: { created: 4 } },
      { id: "msg_after", type: "user", text: "after", time: { created: 5 } },
    ]
    const snapshot = readSnapshot({ session: {}, messages })!
    expect(snapshot.messages.filter((message) => message.kind === "compaction").map((message) => message.id)).toEqual(["msg_complete", "msg_running"])
    expect(visibleTranscriptMessages(snapshot.messages).map((message) => message.id)).toEqual(["msg_before", "msg_retained", "msg_after"])
  })

  test("a second compaction leaves the chat unchanged while it runs and after it completes", () => {
    const initial = readSnapshot({ session: {}, messages: [
      { id: "msg_before", type: "user", text: "covered", time: { created: 1 } },
      completedCompaction("msg_complete", "cmp_done", "msg_before", 1, 2),
      { id: "msg_retained", type: "user", text: "retained", time: { created: 3 } },
    ] })!.messages
    const running = applySessionEvent({ ...createSessionView("ses_a"), messages: initial }, { type: "session.compaction.started", data: { sessionID: "ses_a", jobID: "cmp_new" }, created: 4 }, 4)
    const completed = applySessionEvent(running, { type: "session.compaction.ended", data: { sessionID: "ses_a", jobID: "cmp_new", boundary: { messageID: "msg_retained", seq: 3 }, metrics: { excludedMessages: 1, excludedParts: 0, inputTokens: 100, retainedTokens: 40 } }, created: 5 }, 5)
    for (const view of [running, completed]) expect(visibleTranscriptMessages(view.messages)).toEqual(visibleTranscriptMessages(initial))
    expect(completed.messages.filter((message) => message.kind === "compaction")).toMatchObject([{ jobID: "cmp_new", status: "completed", created: 4 }])
  })

  test("retains history whatever a compaction reports about its boundary", () => {
    const base = [
      { id: "msg_before", type: "user", text: "keep", time: { created: 1 } },
      { id: "msg_running", type: "compaction", jobID: "cmp_1", trigger: "manual", status: "running", time: { created: 2 } },
      { id: "msg_failed", type: "compaction", jobID: "cmp_2", trigger: "manual", status: "failed", code: "provider_failed", error: { type: "compaction.failed", message: "Failed" }, time: { created: 3 } },
    ]
    expect(readSnapshot({ session: {}, messages: base })?.messages.map((message) => message.id)).toContain("msg_before")
    expect(readSnapshot({ session: {}, messages: [...base, completedCompaction("msg_bad", "cmp_3", "msg_missing", 4, 4)] })?.messages.map((message) => message.id)).toContain("msg_before")
    expect(readSnapshot({ session: {}, messages: [completedCompaction("msg_bad", "cmp_3", "msg_before", 4, 0), ...base] })?.messages.map((message) => message.id)).toContain("msg_before")
    const live = { ...createSessionView("ses_a"), messages: readMessageList({ data: base }) }
    expect(apply(live, "session.compaction.ended", { jobID: "cmp_missing", boundary: { messageID: "msg_absent", seq: 4 } }).messages.map((message) => message.id)).toContain("msg_before")
  })

  test("a completed compaction takes nothing out of a large loaded history", () => {
    const messages = Array.from({ length: 3_000 }, (_, index) => ({
      id: `msg_${index}`, type: "assistant", content: [{ type: "reasoning", text: "x".repeat(600) }, { type: "text", text: "y".repeat(600) }], time: { created: index },
    }))
    const compacted = [...messages.slice(0, 2_700), completedCompaction("msg_compaction", "cmp_1", "msg_2699", 2_700, 2_700), ...messages.slice(2_700)]
    const plain = readSnapshot({ session: {}, messages })!.messages
    const retained = readSnapshot({ session: {}, messages: compacted })!.messages
    expect(visibleTranscriptMessages(retained)).toEqual(visibleTranscriptMessages(plain))
    expect(sealedPartKeys(retained)).toEqual(sealedPartKeys(plain))
  })

  test("consumed is the only snapshot read receipt; promoted and pending are not read", () => {
    expect(readMessageList({ data: [
      { id: "msg_sent", type: "user", text: "sent", time: { created: 1 } },
      { id: "msg_read", type: "user", text: "read", time: { created: 2, consumed: 3 } },
    ] }).map((message) => message.kind === "user" ? message.state : undefined)).toEqual(["promoted", "consumed"])
  })
  test("reads projected messages and rejects unknown shapes", () => {
    const messages = readMessageList({
      data: [
        { id: "msg_1", type: "user", text: "hello", time: { created: 3 } },
        { id: "msg_2", type: "system", text: "notice", time: { created: 4 } },
        { id: "msg_3", type: "assistant", content: [{ type: "text", text: "hi" }], time: { created: 5, completed: 6 }, agent: "god" },
        { id: "msg_4", type: "unknown-future-type" },
        { type: "user", text: "no id" },
      ],
    })
    expect(messages.map((message) => message.id)).toEqual(["msg_1", "msg_2", "msg_3"])
    expect(messages[2]).toMatchObject({ kind: "assistant", agent: "god", completed: 6 })
    expect(readMessageList(undefined)).toHaveLength(0)
    // A bare array is not the Protocol envelope, so it is refused rather than guessed.
    expect(readMessageList([{ id: "msg_1", type: "user", text: "bare" }])).toHaveLength(0)
  })

  test("reads assistant snapshot parts including tool completion", () => {
    const parts = readSnapshotParts([
      { type: "reasoning", text: "why" },
      { type: "text", text: "answer" },
      { type: "tool", id: "call_1", name: "read", state: { status: "completed", input: { path: "a" }, content: [{ type: "text", text: "file body" }] } },
      { type: "tool", id: "call_2", name: "edit", state: { status: "error", error: { message: "denied" } } },
    ])
    expect(parts[0]).toEqual({ kind: "reasoning", ordinal: 0, text: "why" })
    expect(parts[2]).toMatchObject({ kind: "tool", callID: "call_1", status: "completed" })
    expect(parts[3]).toMatchObject({ kind: "tool", callID: "call_2", status: "failed", error: "denied" })
  })

  const effective = { permissions: "auto", guardrails: "auto", answers: "manual", inherited: { guardrails: "ses_root" }, deferred: false, guardrailsEnabled: true, execution: "sandboxed" } as const

  test("reads autonomy only from the required data and effective response", () => {
    const state = { mode: "normal", permissions: "auto", guardrails: "approve_for_me", answers: "manual", goal: { text: "Ship it", status: "active", iteration: 2, noProgress: 1, maxNoProgress: 5 } } as const
    expect(readAutonomy({ data: { ...state, effective: { ...effective, guardrails: "approve_for_me" } } })).toEqual({ ...state, effective: { ...effective, guardrails: "approve_for_me" } })
    expect(readAutonomy({ data: { ...state, goal: undefined, effective: { ...effective, guardrails: "approve_for_me", inherited: {} } } }))
      .toEqual({ mode: "normal", permissions: "auto", guardrails: "approve_for_me", answers: "manual", effective: { ...effective, guardrails: "approve_for_me", inherited: {} } })
    for (const field of ["permissions", "guardrails", "answers"] as const) {
      expect(readAutonomy({ data: { ...state, [field]: undefined, effective } })).toBeUndefined()
      for (const bad of [true, false, 1, "on", "Auto", "off", "yolo", null]) {
        expect(readAutonomy({ data: { ...state, [field]: bad }, effective })).toBeUndefined()
        expect(readAutonomy({ data: { ...state, effective: { ...effective, [field]: bad } } })).toBeUndefined()
      }
    }
    expect(readAutonomy({ data: { mode: "yolo", permissions: "auto", guardrails: "auto", answers: "auto", effective } })).toBeUndefined()
    expect(readAutonomy({ data: { mode: "goal", permissions: "auto", guardrails: "auto", answers: "auto", effective } })).toBeUndefined()
    expect(readAutonomy({ data: state })).toBeUndefined()
    expect(readAutonomy({ data: {} })).toBeUndefined()
    expect(readAutonomy({ data: { mode: "normal", yolo: false, effective: { yolo: false, permissionsAuto: false, permissionModelReviews: false, asleep: false, guardrailsEnabled: true, ordinaryReviewsAuto: false, modelReviews: false, hardModelReviews: false } } })).toBeUndefined()
    expect(readAutonomy({ data: { ...state, effective: { ...effective, inherited: { permissions: 1 } } } })).toBeUndefined()
    expect(readAutonomy({ data: { ...state, effective: { ...effective, inherited: undefined } } })).toBeUndefined()
    expect(readAutonomy({ data: { ...state, effective: { ...effective, deferred: "no" } } })).toBeUndefined()
    expect(readAutonomy({ data: { ...state, effective: { ...effective, guardrailsEnabled: 1 } } })).toBeUndefined()
    expect(readAutonomy({ data: { ...state }, effective })).toBeUndefined()
    expect(readAutonomy(null)).toBeUndefined()
  })

  test("reads defer presence without retaining removed autonomy fields", () => {
    const modes = { permissions: "auto", guardrails: "auto", answers: "manual" } as const
    expect(readAutonomyState({ data: { mode: "normal", ...modes, defer: {} } })).toEqual({ mode: "normal", ...modes, defer: {} })
    expect(readAutonomyState({ data: { mode: "normal", ...modes, guardrailDecision: true, defer: { priorGuardrailDecision: true } } })).toEqual({ mode: "normal", ...modes, defer: {} })
    expect(readAutonomyState({ data: { mode: "normal", ...modes, guardrailDecision: true } })).toEqual({ mode: "normal", ...modes })
    for (const defer of [null, false, "deferred", []]) expect(readAutonomyState({ data: { mode: "normal", ...modes, defer } })).toEqual({ mode: "normal", ...modes })
    expect(readAutonomyState({ data: { mode: "normal", ...modes, sleep: {} } })).toEqual({ mode: "normal", ...modes })
    for (const old of [{ yolo: true }, { yolo: 1 }, { yolo: false, autoPermission: true, autoGuardrail: true, autoAnswer: true }, { permissions: "auto" }, {}])
      expect(readAutonomyState({ data: { mode: "normal", ...old } })).toBeUndefined()
  })

  test("reads goal phase, rework, stalls, accepted timestamp and failure accounting into one progress label", () => {
    const state = readAutonomyState({ data: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual", execution: "full_access", goal: {
      text: "Ship", status: "active", iteration: 2, noProgress: 0, maxNoProgress: 3, phase: "stalled", rework: 3,
      reworkOpen: [{ unit: "lane F", reason: "attempt 1 failed" }], stalls: 1, accepted: 1_700_000_000_000,
      failure: { fingerprint: "tool.stalled:tool/shell", class: "tool.stalled", unit: "tool/shell", count: 2, recovering: false },
    } } })
    expect(state?.execution).toBe("full_access")
    expect(state?.goal).toEqual({
      text: "Ship", status: "active", iteration: 2, noProgress: 0, maxNoProgress: 3, phase: "stalled", rework: 3, reworkOpen: 1, stalls: 1, accepted: 1_700_000_000_000,
      failure: { class: "tool.stalled", unit: "tool/shell", count: 2 },
    })
    expect(goalProgressLabel(state!.goal!)).toBe("active · iteration 2 · no progress 0/3 · stalled · rework 3 (1 open) · 1 stalled stopped · failure tool.stalled on tool/shell ×2")
    expect(goalProgressLabel({ text: "Ship", status: "active", iteration: 1, noProgress: 0, maxNoProgress: 3, phase: "waiting", wait: "child" })).toBe("active · iteration 1 · no progress 0/3 · waiting on child")
    expect(goalProgressLabel({ text: "Ship", status: "active", iteration: 1, noProgress: 0, maxNoProgress: 3 })).toBe("active · iteration 1 · no progress 0/3")
  })

  test("projects effective execution mode defaulting to sandboxed and rejecting invalid values", () => {
    expect(readAutonomy({ data: { mode: "normal", ...manualAll, effective } })?.effective?.execution).toBe("sandboxed")
    expect(readAutonomy({ data: { mode: "normal", ...manualAll, execution: "full_access", effective: { ...effective, execution: "full_access" } } })?.effective?.execution).toBe("full_access")
    expect(readAutonomy({ data: { mode: "normal", ...manualAll, effective: { ...effective, execution: "unconfined" } } })).toBeUndefined()
    expect(readAutonomyState({ data: { mode: "normal", ...manualAll, execution: "unconfined" } })).toBeUndefined()
  })

  test("labels msg_goal_ restart and recovery continuations cleanly", () => {
    expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_abc123", description: "Goal · restart", text: "Inspect interrupted work", metadata: { autonomy: { goal: true, iteration: 2, restart: true } }, created: 1 })).toEqual({ kind: "goal", label: "Goal · restart", text: "Inspect interrupted work" })
    expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_def456", description: "Goal · recovery", text: "Recover from tool error", metadata: { autonomy: { goal: true, iteration: 2, recovery: { condition: "err" } } }, created: 2 })).toEqual({ kind: "goal", label: "Goal · recovery", text: "Recover from tool error" })
    expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_ghi789", description: "Goal · steer", text: "Continue work", metadata: { autonomy: { goal: true, iteration: 2 } }, created: 3 })).toEqual({ kind: "goal", label: "Goal · steer", text: "Continue work" })
    expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_bare", text: "Resume after restart", created: 4 })).toEqual({ kind: "goal", label: "Goal · restart", text: "Resume after restart" })
  })

  test("labels adaptive Goal interventions from description and autonomy.intervention metadata", () => {
    const descriptions = [
      "Goal · Realign",
      "Goal · Change strategy",
      "Goal · Challenge assumption",
      "Goal · Verify",
      "Goal · Correct",
      "Goal · Reconcile",
      "Goal · Waiting",
    ] as const
    for (const description of descriptions) {
      expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_desc", description, text: "Adaptive steer", metadata: { autonomy: { goal: true, iteration: 2 } }, created: 1 })).toEqual({ kind: "goal", label: description, text: "Adaptive steer" })
    }
    const interventions = [
      ["verify", "Goal · Verify"],
      ["challenge_assumption", "Goal · Challenge assumption"],
      ["change_strategy", "Goal · Change strategy"],
      ["realign", "Goal · Realign"],
      ["correct", "Goal · Correct"],
      ["reconcile", "Goal · Reconcile"],
      ["wait", "Goal · Waiting"],
      ["continue", "Goal · steer"],
    ] as const
    for (const [intervention, label] of interventions) {
      expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_meta", text: "Fallback steer", metadata: { autonomy: { goal: true, iteration: 2, intervention } }, created: 2 })).toEqual({ kind: "goal", label, text: "Fallback steer" })
    }
    expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_unknown", description: "Goal · ", text: "Empty suffix", metadata: { autonomy: { goal: true, iteration: 2, intervention: "unknown" } }, created: 3 })).toEqual({ kind: "goal", label: "Goal · steer", text: "Empty suffix" })
    expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_restart_override", description: "Goal · Realign", text: "Restart wins", metadata: { autonomy: { goal: true, iteration: 2, restart: true, intervention: "realign" } }, created: 4 })).toEqual({ kind: "goal", label: "Goal · restart", text: "Restart wins" })
    expect(classifySyntheticNotice({ kind: "synthetic", id: "msg_goal_recovery_override", description: "Goal · Realign", text: "Recovery wins", metadata: { autonomy: { goal: true, iteration: 2, recovery: { condition: "err" }, intervention: "realign" } }, created: 5 })).toEqual({ kind: "goal", label: "Goal · recovery", text: "Recovery wins" })
  })

  test("names the effective modes before goal and defer", () => {
    const goal = { text: "Ship", status: "active" as const, iteration: 1, noProgress: 0, maxNoProgress: 3 }
    expect(autonomyModeParts(manualAll)).toEqual(["Autonomous Manual"])
    expect(autonomyModeParts({ ...autoAll, goal, defer: {} })).toEqual(["Autonomous Auto", "goal", "deferred"])
    expect(autonomyModeParts({ permissions: "auto", guardrails: "manual", answers: "auto", defer: {} })).toEqual(["Permissions Auto", "Guardrails Manual", "Answers Auto", "deferred"])
    expect(autonomyModeParts({ ...manualAll, effective: { ...effective, permissions: "auto", guardrails: "auto", answers: "auto", deferred: true } })).toEqual(["Autonomous Auto", "deferred"])
    expect(autonomyModeParts({ ...autoAll, goal: { ...goal, status: "completed" } })).toEqual(["Autonomous Auto"])
  })

  test("reads each review item kind from the frozen contract and drops malformed items", () => {
    const base = { sessionID: "ses_child", rootSessionID: "ses_root", sessionTitle: "Child", created: 5, reason: "low_confidence", choice: "main", confidence: 0.4237, origin: { requestID: "grq_1" } }
    const items = readReviewItems({ data: [
      { ...base, itemID: "rvw_form", kind: "question", payload: { type: "form", title: "Release", questionTool: true, fields: [{ key: "q0", type: "string", options: [{ value: "a", label: "A" }] }] } },
      { ...base, itemID: "rvw_ask", kind: "question", payload: { type: "question", questions: [{ question: "Which?", header: "Pick", options: [{ label: "A", description: "first" }], multiple: true }, { question: "Why?", header: "Reason", options: [] }] } },
      { ...base, itemID: "rvw_child", kind: "subagent_question", child: { agent: "general", description: "Prepare" }, payload: { type: "subagent_question", text: "Which section?" } },
      { ...base, itemID: "rvw_delete", kind: "guardrail", payload: { type: "guardrail", action: "shell", resources: ["rm -rf x"], ruleIDs: ["r"], reason: "delete", hardReview: true, directories: [], fingerprint: "a".repeat(64), requestID: "grq_1" } },
      { ...base, itemID: "rvw_permission", kind: "permission", payload: { type: "permission", action: "edit", resources: ["a.ts"], fingerprint: "b".repeat(64), requestID: "per_1" } },
      { ...base, itemID: "rvw_bad_reason", kind: "permission", reason: "guess", payload: { type: "permission", action: "edit", resources: [], fingerprint: "b".repeat(64), requestID: "per_2" } },
      { ...base, itemID: "rvw_bad_kind", kind: "guardrail", payload: { type: "permission", action: "edit", resources: [], fingerprint: "b".repeat(64), requestID: "per_3" } },
      { ...base, itemID: "grq_not_item", kind: "permission", payload: { type: "permission", action: "edit", resources: [], fingerprint: "b".repeat(64), requestID: "per_4" } },
    ] })
    expect(items?.map((item) => item.itemID)).toEqual(["rvw_form", "rvw_ask", "rvw_child", "rvw_delete", "rvw_permission"])
    expect(items?.[0]).toMatchObject({ kind: "question", answers: "form", confidence: 0.4237, choice: "main", form: { id: "rvw_form", title: "Release", metadata: { kind: "question" } } })
    expect(items?.[1]).toMatchObject({ kind: "question", answers: "questions", form: { fields: [
      { key: "q0", type: "multiselect", title: "Pick", description: "Which?", options: [{ value: "A", label: "A", description: "first" }], custom: true },
      { key: "q1", type: "string", title: "Reason", description: "Why?" },
    ] } })
    expect(items?.[2]).toMatchObject({ kind: "subagent_question", text: "Which section?", child: { agent: "general", description: "Prepare" } })
    expect(items?.[3]).toEqual(expect.objectContaining({ kind: "guardrail", action: "shell", resources: ["rm -rf x"], ruleIDs: ["r"], detail: "delete" }))
    expect(items?.[3]).not.toHaveProperty("hardReview")
    expect(items?.[3]).not.toHaveProperty("directories")
    expect(readReviewItems({ data: [{ ...base, itemID: "rvw_rules", kind: "guardrail", payload: { type: "guardrail", action: "shell", resources: ["git push -f"], ruleIDs: ["force-push"], reason: "Force push", fingerprint: "a".repeat(64), requestID: "grq_2" } }] })?.[0])
      .toMatchObject({ kind: "guardrail", ruleIDs: ["force-push"], detail: "Force push" })
    expect(readReviewItems({ data: "nope" })).toBeUndefined()
  })

  test("normalizes restart-recovery child questions into typed recovery items without free text", () => {
    const base = { sessionID: "ses_child", rootSessionID: "ses_root", sessionTitle: "Child", created: 5 }
    const recoveryText = "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box."
    const items = readReviewItems({ data: [
      { ...base, itemID: "rvw_restart_q", kind: "subagent_question", reason: "restart", payload: { type: "subagent_question", text: "Legacy question" } },
      { ...base, itemID: "rvw_text_q", kind: "subagent_question", reason: "defer_entry", payload: { type: "subagent_question", text: recoveryText } },
    ] })
    expect(items?.map((item) => [item.itemID, item.kind])).toEqual([
      ["rvw_restart_q", "recovery"],
      ["rvw_text_q", "recovery"],
    ])
  })

  test("reads the disabled-automation reason on every deferrable item kind and still drops an unknown reason", () => {
    const base = { sessionID: "ses_child", rootSessionID: "ses_root", sessionTitle: "Child", created: 5, reason: "disabled", origin: { requestID: "grq_1" } }
    const items = readReviewItems({ data: [
      { ...base, itemID: "rvw_guardrail", kind: "guardrail", payload: { type: "guardrail", action: "shell", resources: ["rm -rf x"], ruleIDs: ["r"], reason: "delete", hardReview: false, directories: [], fingerprint: "a".repeat(64), requestID: "grq_1" } },
      { ...base, itemID: "rvw_child", kind: "subagent_question", payload: { type: "subagent_question", text: "Which?" } },
      { ...base, itemID: "rvw_form", kind: "question", payload: { type: "form", title: "Release", fields: [{ key: "q0", type: "string" }] } },
      { ...base, itemID: "rvw_defer", reason: "defer_entry", kind: "subagent_question", payload: { type: "subagent_question", text: "?" } },
      { ...base, itemID: "rvw_legacy", reason: "sleep_entry", kind: "subagent_question", payload: { type: "subagent_question", text: "?" } },
      { ...base, itemID: "rvw_unknown", reason: "automatic", kind: "subagent_question", payload: { type: "subagent_question", text: "?" } },
    ] })
    expect(items?.map((item) => [item.itemID, item.reason])).toEqual([["rvw_guardrail", "disabled"], ["rvw_child", "disabled"], ["rvw_form", "disabled"], ["rvw_defer", "defer_entry"], ["rvw_legacy", "sleep_entry"]])
  })

  test("reads a restart recovery with its uncertain tools, owner, and child, and drops an empty, partial, or mistyped one", () => {
    const base = { sessionID: "ses_child", rootSessionID: "ses_root", sessionTitle: "Child", created: 5, reason: "restart", origin: { messageID: "msg_1", callID: "call_1" }, child: { agent: "general", description: "Prepare" } }
    const tools = [{ messageID: "msg_1", callID: "call_1", name: "shell" }, { messageID: "msg_1", callID: "call_2", name: "edit" }]
    const items = readReviewItems({ data: [
      { ...base, itemID: "rvw_recovery", kind: "recovery", payload: { type: "recovery", tools } },
      { ...base, itemID: "rvw_empty", kind: "recovery", payload: { type: "recovery", tools: [] } },
      { ...base, itemID: "rvw_partial", kind: "recovery", payload: { type: "recovery", tools: [{ messageID: "msg_1", name: "shell" }] } },
      { ...base, itemID: "rvw_text", kind: "recovery", payload: { type: "recovery", tools: [{ messageID: "msg_1", callID: 2, name: "shell" }] } },
      { ...base, itemID: "rvw_missing", kind: "recovery", payload: { type: "recovery" } },
      { ...base, itemID: "rvw_kind", kind: "guardrail", payload: { type: "recovery", tools } },
      { ...base, itemID: "rvw_reason", kind: "recovery", reason: "guess", payload: { type: "recovery", tools } },
      { ...base, itemID: "grq_not_item", kind: "recovery", payload: { type: "recovery", tools } },
    ] })
    expect(items?.map((item) => item.itemID)).toEqual(["rvw_recovery"])
    expect(items?.[0]).toEqual({ itemID: "rvw_recovery", sessionID: "ses_child", rootSessionID: "ses_root", sessionTitle: "Child", created: 5, reason: "restart",
      child: { agent: "general", description: "Prepare" }, kind: "recovery", tools })
    expect(reviewItemsInScope({ id: "ses_root", review: { status: "ready", items: items! } }).map((entry) => entry.itemID)).toEqual(["rvw_recovery"])
    expect(reviewItemsInScope({ id: "ses_other", review: { status: "ready", items: items! } })).toEqual([])
  })

  test("reads a subagent's resumed notification as its own reported outcome", () => {
    const resumed = { id: "evt_5", type: "session.synthetic", durable: { aggregateID: "ses_root", seq: 5 }, data: { sessionID: "ses_root", metadata: { source: "subagent_notification", childID: "ses_child", type: "resumed", revision: 6 } } }
    expect(readTeamCue(resumed)).toEqual({ id: "evt_5:6:ses_child", kind: "reported", childID: "ses_child", outcome: "resumed" })
    expect(readTeamCue({ ...resumed, data: { ...resumed.data, metadata: { ...resumed.data.metadata, type: "restarted" } } })).toBeUndefined()
  })

  test("scopes review items to the root's family or a member's own items and reads idle work as waiting for your review", () => {
    const item = (itemID: string, sessionID: string) => readReviewItems({ data: [{ itemID, sessionID, rootSessionID: "ses_root", sessionTitle: "T", created: 1, reason: "free_text", kind: "subagent_question", origin: { questionID: "qst_1" }, payload: { type: "subagent_question", text: "?" } }] })![0]!
    const review = { status: "ready" as const, items: [item("rvw_a", "ses_child"), item("rvw_b", "ses_other")] }
    expect(reviewItemsInScope({ id: "ses_root", review }).map((entry) => entry.itemID)).toEqual(["rvw_a", "rvw_b"])
    expect(reviewItemsInScope({ id: "ses_child", review }).map((entry) => entry.itemID)).toEqual(["rvw_a"])
    expect(sessionStatusLabel({ ...createSessionView("ses_root"), review, autonomy: { mode: "normal", ...manualAll, defer: {} } }, 1)).toBe("Autonomous Manual · deferred · waiting for your review")
    expect(sessionStatusLabel({ ...createSessionView("ses_root"), review }, 1, 2)).toBe("waiting for your review")
    expect(sessionStatusLabel({ ...createSessionView("ses_root"), review, status: "running", executionStarted: 0 }, 1_000)).toBe("cooking · 1.0s")
    expect(sessionStatusLabel({ ...createSessionView("ses_none"), review }, 1)).toBe("ready")
  })

  test("re-lists review items after item, deferral, task, and Session-state events only", () => {
    for (const type of ["session.review.deferred", "session.review.decided", "session.review.withdrawn", "session.review.consumed", "form.deferred", "question.deferred", "guardrail.deferred", "permission.deferred", "session.task.updated"])
      expect(changesReviewItems({ type, data: {} })).toBe(true)
    expect(changesReviewItems({ type: "session.context.observed", data: { source: "session-state" } })).toBe(true)
    expect(changesReviewItems({ type: "session.step.ended", data: {} })).toBe(false)
    expect(changesReviewItems({ type: "guardrail.asked", data: {} })).toBe(false)
  })

  test("a deferred live request leaves the request area", () => {
    const asked = applySessionEvent(createSessionView("ses_a"), { type: "permission.asked", data: { id: "per_1", sessionID: "ses_a", action: "edit", resources: [] } }, 1)
    expect(asked.requests.map((request) => request.id)).toEqual(["per_1"])
    expect(applySessionEvent(asked, { type: "permission.deferred", data: { sessionID: "ses_a", requestID: "per_1", itemID: "rvw_1" } }, 2).requests).toEqual([])
    const guarded = applySessionEvent(createSessionView("ses_a"), { type: "guardrail.asked", data: { id: "grq_1", sessionID: "ses_a", action: "shell", resources: ["x"] } }, 1)
    expect(applySessionEvent(guarded, { type: "guardrail.deferred", data: { rootSessionID: "ses_a", sessionID: "ses_a", requestID: "grq_1", itemID: "rvw_2" } }, 2).requests).toEqual([])
    const form = applySessionEvent(createSessionView("ses_a"), { type: "form.created", data: { form: { id: "frm_1", sessionID: "ses_a", title: "Q", fields: [{ key: "q0", type: "string" }] } } }, 1)
    expect(applySessionEvent(form, { type: "form.deferred", data: { id: "frm_1", sessionID: "ses_a", itemID: "rvw_3" } }, 2).requests).toEqual([])
  })

  test("recognizes only Session-state context notices as autonomy changes", () => {
    expect(isSessionStateNotice({ type: "session.context.observed", data: { sessionID: "ses_a", source: "session-state", text: "The user is back." } })).toBe(true)
    expect(isSessionStateNotice({ type: "session.context.observed", data: { sessionID: "ses_a", source: "team-view", text: "{}" } })).toBe(false)
    expect(isSessionStateNotice({ type: "session.step.ended", data: { source: "session-state" } })).toBe(false)
  })

  test("drops malformed Form.Info values", () => {
    expect(
      readForms([
        { id: "frm_bad_option", sessionID: "ses_a", title: "Question", fields: [{ key: "q0", type: "string", options: [{ value: "a", label: "A" }, { nope: true }] }] },
        { id: "frm_bad_fields", sessionID: "ses_a", title: "Missing fields" },
      ]),
    ).toEqual([])
  })
})

describe("boundedText", () => {
  test("keeps short values intact and truncates long ones", () => {
    expect(boundedText("short")).toEqual({ text: "short", truncated: false })
    const long = boundedText("x".repeat(10), 4)
    expect(long).toEqual({ text: "xxxx", truncated: true })
  })
})

describe("shell output contract", () => {
  test("live commands keep their start message IDs when the shell exits, including after a snapshot", () => {
    const sessionID = "ses_a"
    const command = "printf 'first command'"
    const start = { id: "evt_first", type: "session.shell.started", created: 10, data: { sessionID, shell: { id: "sh_second", command, status: "running" } } }
    const end = { id: "evt_result", type: "session.shell.ended", created: 12, data: {
      sessionID, shell: { id: "sh_second", command, status: "exited", exit: 0 },
      output: { output: "first command", cursor: 13, size: 13, truncated: false },
    } }
    const initial = createSessionView(sessionID)
    const running = applySessionEvent(initial, start, 20)
    const snapshot = readSnapshot({ messages: [{ id: "msg_first", type: "shell", shellID: "sh_second", command, status: "running", time: { created: 10 } }] })!
    expect(running.messages).toEqual(snapshot.messages)
    for (const view of [running, { ...initial, messages: snapshot.messages }]) {
      const next = applySessionEvent(view, { id: "evt_second", type: "session.shell.started", created: 11, data: { sessionID, shell: { id: "sh_first", command, status: "running" } } }, 21)
      const finished = applySessionEvent(next, end, 22)
      expect(finished.messages).toEqual([
        { id: "msg_first", kind: "shell", shellID: "sh_second", command, status: "exited", exit: 0, created: 10, completed: 12, output: { text: "first command", cursor: 13, size: 13, truncated: false } },
        { id: "msg_second", kind: "shell", shellID: "sh_first", command, status: "running", created: 11 },
      ])
      expect(applySessionEvent(finished, start, 23).messages).toEqual(finished.messages)
      expect(applySessionEvent(finished, end, 24).messages).toEqual(finished.messages)
      expect(applySessionEvent(next, { ...end, data: { ...end.data, sessionID: "ses_other" } }, 25).messages).toEqual(next.messages)
    }
    const unrelated = apply(initial, "session.input.admitted", { sessionID, inputID: "msg_second", input: { type: "user", data: { text: "Queued" }, delivery: "queue" } })
    const orphan = applySessionEvent(unrelated, end, 26)
    expect(orphan.messages[0]).toBe(unrelated.messages[0])
    expect(orphan.messages[1]).toMatchObject({ kind: "shell", id: "sh_second", shellID: "sh_second", output: { text: "first command" } })
  })

  test("reads the complete command on demand without replacing the output page metadata", () => {
    const command = `cat <<'EOF'\n${"long command line\n".repeat(500)}EOF`
    expect(readShellOutputPage({ command, data: { output: "ok", cursor: 2, size: 10, truncated: false } })).toEqual({ command, text: "ok", cursor: 2, size: 10, truncated: false })
    expect(readShellOutputPage({ command: 42, data: { output: "ok", cursor: 2, size: 2 } })).toEqual({ text: "ok", cursor: 2, size: 2, truncated: false })
  })

  test("keeps the device's available page and its source cursor metadata", () => {
    const page = "line\n".repeat(1_500)
    let view = createSessionView("ses_a")
    view = apply(view, "session.shell.started", {
      shell: { id: "sh_1", status: "running", command: "bun test", cwd: "/repo" },
    })
    view = apply(view, "session.shell.ended", {
      shell: { id: "sh_1", status: "exited", command: "bun test", exit: 0 },
      output: { output: page, cursor: 8_192, size: 65_536, truncated: false },
    })

    const shell = view.messages.find((message) => message.kind === "shell")
    if (shell?.kind !== "shell") throw new Error("expected a shell message")
    // The 6 000-character page survives intact: no local display cap drops device output.
    expect(shell.output).toEqual({ text: page, cursor: 8_192, size: 65_536, truncated: false })
  })

  test("keeps the source metadata from a snapshot message and refuses a page without it", () => {
    const messages = readMessageList({
      data: [
        {
          id: "msg_shell",
          type: "shell",
          shellID: "sh_1",
          command: "bun test",
          status: "exited",
          output: { output: "ok", cursor: 2, size: 10, truncated: true },
          time: { created: 1, completed: 2 },
        },
        {
          id: "msg_shell_incomplete",
          type: "shell",
          shellID: "sh_2",
          command: "bun test",
          status: "exited",
          output: { output: "no metadata" },
          time: { created: 1 },
        },
      ],
    })
    expect(messages[0]).toMatchObject({ kind: "shell", output: { text: "ok", cursor: 2, size: 10, truncated: true } })
    const incomplete = messages[1]
    if (incomplete?.kind !== "shell") throw new Error("expected a shell message")
    expect(incomplete.output).toBeUndefined()
  })

  test("states the device limit separately from the collapsed preview", () => {
    expect(shellOutputNotice({ text: "ok", cursor: 2, size: 2, truncated: false })).toBeUndefined()
    expect(shellOutputNotice({ text: "ok", cursor: 2, size: 10, truncated: false })).toContain("2 of 10 bytes")
    expect(shellOutputNotice({ text: "ok", cursor: 10, size: 10, truncated: true })).toContain("truncated")
  })
})

describe("shell output paging", () => {
  const page = (text: string, cursor: number, size: number): ShellOutputView => ({ text, cursor, size, truncated: false })
  const shellView = (...shellIDs: readonly string[]): SessionView =>
    shellIDs.reduce(
      (view, shellID, index) =>
        apply(view, "session.shell.ended", {
          shell: { id: shellID, status: "exited", command: `command ${index}` },
          output: { output: "", cursor: 0, size: 0, truncated: false },
        }),
      createSessionView("ses_a"),
    )

  test("appends a fetched continuation page to the text already held", () => {
    const first = mergeShellOutputSnapshot(undefined, page("first", 5, 11))
    expect(appendShellOutputPage(first, page("second", 11, 11), 5)).toEqual(page("firstsecond", 11, 11))
  })

  test("keeps the longer text when a device page only repeats a fetched prefix", () => {
    const held = appendShellOutputPage(
      mergeShellOutputSnapshot(undefined, page("first", 5, 11)),
      page("second", 11, 11),
      5,
    )
    // The re-sent durable page covers bytes [0, 5) only, so the fetched text stays.
    expect(mergeShellOutputSnapshot(held, page("first", 5, 11))).toEqual(page("firstsecond", 11, 11))
  })

  test("drops a fetched page whose bytes a durable update already covered", () => {
    const held = mergeShellOutputSnapshot(undefined, page("first", 5, 20))
    // The durable page advanced the client to 12 while the page still described bytes from 5.
    const durable = mergeShellOutputSnapshot(held, page("firstsecond", 12, 20))
    expect(durable).toEqual(page("firstsecond", 12, 20))
    expect(appendShellOutputPage(durable, page("cond", 15, 20), 5)).toEqual(durable)
  })

  test("never rewinds the cursor when a page reports a smaller device capture", () => {
    const held = page("firstsecond", 11, 11)
    // The service clamps a cursor past its own capture, so a late page can name fewer bytes.
    expect(appendShellOutputPage(held, page("", 4, 4), 11)).toEqual(page("firstsecond", 11, 11))
  })

  test("reads a page from the operation response envelope and refuses an unreadable one", () => {
    expect(readShellOutputPage({ data: { output: "ok", cursor: 2, size: 9, truncated: false } })).toEqual(page("ok", 2, 9))
    expect(readShellOutputPage({ data: { output: "ok", cursor: 2, size: 9, truncated: true } })).toMatchObject({
      truncated: true,
    })
    expect(readShellOutputPage({ data: { output: "ok" } })).toBeUndefined()
    expect(readShellOutputPage(null)).toBeUndefined()
  })

  test("finds one shell's capture in the transcript and in the tool call that ran it", () => {
    const view = shellView("sh_1", "sh_2")
    const paged = withShellOutputPage(view, "sh_1", page("hello", 5, 5), 0, { state: "idle" })
    expect(shellOutputFor(paged, "sh_1")).toEqual(page("hello", 5, 5))
    expect(shellOutputFor(paged, "sh_2")).toEqual(page("", 0, 0))

    const toolView = apply(createSessionView("ses_a"), "session.tool.success", {
      assistantMessageID: "msg_1",
      callID: "call_1",
      name: "shell",
      content: [{ type: "text", text: "The command was moved to the background." }],
      structured: { shellID: "sh_9", truncated: false },
    })
    expect(shellOutputFor(toolView, "sh_9")).toBeUndefined()
    const toolPaged = withShellOutputPage(toolView, "sh_9", page("tail", 4, 40), 0, { state: "idle" })
    expect(shellOutputFor(toolPaged, "sh_9")).toEqual(page("tail", 4, 40))
  })

  test("applies a fetched page only to the shell it names", () => {
    const view = shellView("sh_1", "sh_2")
    const paged = withShellOutputPage(view, "sh_2", page("only two", 8, 8), 0, { state: "idle" })
    expect(shellOutputFor(paged, "sh_1")).toEqual(page("", 0, 0))
    expect(shellOutputFor(paged, "sh_2")).toEqual(page("only two", 8, 8))
    // The untouched shell keeps its identity, so nothing else in the transcript is rebuilt.
    expect(paged.messages[0]).toBe(view.messages[0])
  })

  test("records the client page-request state without touching device data", () => {
    const view = shellView("sh_1")
    const loading = withShellOutputFetch(view, "sh_1", { state: "loading" })
    expect(shellOutputFor(loading, "sh_1")).toEqual(page("", 0, 0))
    const message = loading.messages[0]
    if (message?.kind !== "shell") throw new Error("expected a shell message")
    expect(message.outputFetch).toEqual({ state: "loading" })

    // A running shell has no page yet, so the request state is all the client holds.
    const running = apply(createSessionView("ses_a"), "session.shell.started", {
      shell: { id: "sh_3", status: "running", command: "tail -f log" },
    })
    const loadingRunning = withShellOutputFetch(running, "sh_3", { state: "loading" })
    const runningMessage = loadingRunning.messages.find((entry) => entry.kind === "shell")
    if (runningMessage?.kind !== "shell") throw new Error("expected a shell message")
    expect(runningMessage.output).toBeUndefined()
    expect(runningMessage.outputFetch).toEqual({ state: "loading" })
  })

  test("leaves a view with no such shell unchanged", () => {
    const view = shellView("sh_1")
    expect(withShellOutputFetch(view, "sh_missing", { state: "loading" })).toBe(view)
    expect(withShellOutputPage(view, "sh_missing", page("x", 1, 1), 0, { state: "idle" })).toBe(view)
  })

  test("reads back the client request state wherever the client holds that shell", () => {
    const view = shellView("sh_1")
    expect(shellOutputFetchFor(view, "sh_1")).toBeUndefined()
    const loading = withShellOutputFetch(view, "sh_1", { state: "loading" })
    expect(shellOutputFetchFor(loading, "sh_1")).toEqual({ state: "loading" })
    expect(shellOutputFetchFor(loading, "sh_missing")).toBeUndefined()

    const toolView = apply(createSessionView("ses_a"), "session.tool.success", {
      assistantMessageID: "msg_1",
      callID: "call_1",
      name: "shell",
      content: [{ type: "text", text: "The command was moved to the background." }],
      structured: { shellID: "sh_9", truncated: false },
    })
    expect(shellOutputFetchFor(withShellOutputFetch(toolView, "sh_9", { state: "stalled" }), "sh_9")).toEqual({
      state: "stalled",
    })
  })

  test("accepts only a device-reported shell id on a tool part", () => {
    const part = { kind: "tool" as const, callID: "call_1", name: "shell", status: "completed" as const, content: [] }
    expect(toolShellID({ ...part, structured: { shellID: "sh_abc123" } })).toBe("sh_abc123")
    expect(toolShellID({ ...part, structured: { shellID: "/tmp/shell.out" } })).toBeUndefined()
    expect(toolShellID({ ...part, structured: { shellID: "sh_1/../../etc" } })).toBeUndefined()
    expect(toolShellID({ ...part, structured: {} })).toBeUndefined()
    expect(toolShellID(part)).toBeUndefined()
  })

  test("keeps only the bounded tail when appended pages exceed the limit", () => {
    const existing = page(`${"a".repeat(SHELL_OUTPUT_TAIL_LIMIT)}\n`, SHELL_OUTPUT_TAIL_LIMIT + 1, SHELL_OUTPUT_TAIL_LIMIT + 100)
    const next = page("tail line\n", SHELL_OUTPUT_TAIL_LIMIT + 11, SHELL_OUTPUT_TAIL_LIMIT + 100)
    const appended = appendShellOutputPage(existing, next, SHELL_OUTPUT_TAIL_LIMIT + 1)
    expect(appended.text.length).toBeLessThanOrEqual(SHELL_OUTPUT_TAIL_LIMIT)
    expect(appended.text.endsWith("tail line\n")).toBe(true)
    expect(appended.cursor).toBe(SHELL_OUTPUT_TAIL_LIMIT + 11)
    expect(appended.size).toBe(SHELL_OUTPUT_TAIL_LIMIT + 100)
  })

  test("keeps the fetched text when a durable page arrives while it is held", () => {
    const paged = withShellOutputPage(shellView("sh_1"), "sh_1", page("firstsecond", 11, 20), 0, { state: "idle" })
    const durable = apply(paged, "session.shell.ended", {
      shell: { id: "sh_1", status: "exited", command: "command 0" },
      output: { output: "first", cursor: 5, size: 20, truncated: false },
    })
    expect(shellOutputFor(durable, "sh_1")).toEqual(page("firstsecond", 11, 20))
  })
})

describe("previewText", () => {
  test("returns text that already fits unchanged", () => {
    expect(previewText("short", { lines: 12, chars: 2_000 })).toEqual({ text: "short", hasMore: false })
    expect(previewText("x".repeat(2_000), { lines: 12, chars: 2_000 })).toEqual({
      text: "x".repeat(2_000),
      hasMore: false,
    })
  })

  test("cuts to the line budget and reports that more is available", () => {
    const text = Array.from({ length: 40 }, (_, index) => `line ${index + 1}`).join("\n")
    const preview = previewText(text, { lines: 3, chars: 10_000 })
    expect(preview.text).toBe("line 1\nline 2\nline 3")
    expect(preview.hasMore).toBe(true)
  })

  test("cuts a single long line to the character budget", () => {
    const preview = previewText("y".repeat(5_000), { lines: 12, chars: 2_000 })
    expect(preview.text.length).toBe(2_000)
    expect(preview.hasMore).toBe(true)
  })

  test("keeps the default collapsed preview small", () => {
    const preview = previewText(Array.from({ length: 60 }, (_, index) => `line ${index + 1}`).join("\n"))
    expect(preview.hasMore).toBe(true)
    expect(preview.text.split("\n").length).toBeLessThanOrEqual(12)
    expect(previewText("z".repeat(50_000)).text.length).toBeLessThanOrEqual(2_000)
  })
})

describe("tool structured metadata", () => {
  test("removes device-local capture paths from projected tool text without discarding other output", () => {
    const text = "before\n... output truncated; full content saved to /private/fixture/a file.txt ...\nafter\n[output truncated; full output saved to: C:\\fixture\\shell.log]"
    const parts = readSnapshotParts([
      { type: "tool", id: "call_1", name: "read", state: { status: "completed", content: [{ type: "text", text }] } },
    ])
    const part = parts[0]
    if (part?.kind !== "tool") throw new Error("expected a tool part")
    expect(part.content[0]).toMatchObject({ kind: "text", sourceTruncated: true })
    if (part.content[0]?.kind !== "text") throw new Error("expected text")
    expect(part.content[0].text).toContain("before")
    expect(part.content[0].text).toContain("after")
    expect(part.content[0].text).toContain("retained on the device")
    expect(part.content[0].text).not.toContain("/private/fixture/")
    expect(part.content[0].text).not.toContain("C:\\fixture\\")
  })

  test("hides a capture marker cut short by the device output limit", () => {
    const parts = readSnapshotParts([
      { type: "tool", id: "call_1", name: "read", state: { status: "completed", content: [{ type: "text", text: "... output truncated; full content saved to /private/fixture/partial" }] } },
    ])
    const part = parts[0]
    if (part?.kind !== "tool") throw new Error("expected a tool part")
    expect(part.content[0]).toEqual({ kind: "text", text: "[full output retained on the device]", sourceTruncated: true })
  })

  test("keeps the structured record the device sent, live and from a snapshot", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "session.tool.success", {
      assistantMessageID: "msg_1",
      callID: "call_1",
      content: [{ type: "text", text: "ok" }],
      structured: { shellID: "sh_1", truncated: true, exit: 1 },
    })
    const message = view.messages[0]
    if (message?.kind !== "assistant") throw new Error("expected an assistant message")
    const tool = message.parts.find((part) => part.kind === "tool")
    expect(tool).toMatchObject({ structured: { shellID: "sh_1", truncated: true, exit: 1 } })
    // The bounded text stays exactly what the device sent: no rewriting, no path stripping.
    expect(tool).toMatchObject({ content: [{ kind: "text", text: "ok" }] })

    const parts = readSnapshotParts([
      {
        type: "tool",
        id: "call_2",
        name: "shell",
        state: { status: "completed", input: {}, content: [], structured: { shellID: "sh_2", truncated: false } },
      },
    ])
    expect(parts[0]).toMatchObject({ kind: "tool", structured: { shellID: "sh_2", truncated: false } })
  })
})

describe("recorded file changes", () => {
  test("leave the session view untouched and uncounted because the transcript card owns file changes", () => {
    const before = createSessionView("ses_a")
    const view = apply(before, "session.file-change.recorded", { change: { path: "src/a.ts", patch: "@@", additions: 3, deletions: 1 } })
    expect(view).toEqual(before)
  })
})

test("attributes a rerouted Step's answer to the model it switched to", () => {
  let view = apply(createSessionView("ses_a"), "session.execution.started", {}, 1_000)
  view = apply(view, "session.step.started", { assistantMessageID: "msg_a", agent: "build", model: { providerID: "anthropic", id: "claude-opus-5" } }, 1_100)
  view = apply(view, "session.reasoning.started", { assistantMessageID: "msg_a", ordinal: 0 }, 1_150)
  view = apply(view, "session.retry.scheduled", { assistantMessageID: "msg_a", attempt: 2, at: 6_000, error: { type: "provider.rate-limit", message: "Slow down" } }, 1_200)
  view = apply(view, "session.step.rerouted", { assistantMessageID: "msg_a", model: { providerID: "openai", id: "gpt-6-sol" }, error: { type: "provider.quota", message: "Quota exhausted" } }, 1_300)
  const rerouted = view.messages.find((message) => message.kind === "assistant")
  expect(rerouted).toMatchObject({ kind: "assistant", model: { providerID: "openai", id: "gpt-6-sol" }, parts: [] })
  expect(rerouted?.kind === "assistant" ? rerouted.retry : "missing").toBeUndefined()
  view = apply(view, "session.step.ended", { assistantMessageID: "msg_a", finish: "stop" }, 2_000)
  expect(view.messages.find((message) => message.kind === "assistant")).toMatchObject({
    model: { providerID: "openai", id: "gpt-6-sol" },
    completed: 2_000,
  })
})

describe("master-origin input is the user's own channel", () => {
  const provenance = { inputOrigin: "coordination", coordination: { senderSessionID: "ses_master", groupID: "cgrp_1", messageID: "msg_origin" } }
  const body = "I need the failing suite fixed before we ship, so please take it."

  test("a projected message with coordination provenance presents exactly as a typed one", () => {
    const typed = readProjectedMessage({ id: "msg_1", type: "user", text: body, time: { created: 1, consumed: 2 } })
    const recorded = readProjectedMessage({ id: "msg_1", type: "user", text: body, metadata: provenance, time: { created: 1, consumed: 2 } })
    expect(recorded).toEqual(typed)
    expect(recorded).toEqual({ kind: "user", id: "msg_1", text: body, state: "consumed", created: 1 })
    expect(JSON.stringify(recorded)).not.toMatch(/ses_master|cgrp_1|msg_origin|coordination|coordinator|master/i)
  })

  test("pending and admitted inputs project without any origin field and keep their delivery and state", () => {
    const pending = (metadata?: unknown) => readPendingInputs({ data: [{ id: "msg_p", sessionID: "ses_a", type: "user", delivery: "queue", timeCreated: 5, data: { text: body, ...(metadata === undefined ? {} : { metadata }) } }] }, "ses_a")
    expect(pending(provenance)).toEqual(pending())
    let view = apply(createSessionView("ses_a"), "session.input.admitted", { inputID: "msg_a", input: { type: "user", data: { text: body, metadata: provenance }, delivery: "steer" } })
    view = apply(view, "session.input.promoted", { inputID: "msg_a" })
    view = apply(view, "session.input.consumed", { inputIDs: ["msg_a"] })
    expect(view.messages[0]).toEqual({ kind: "user", id: "msg_a", text: body, delivery: "steer", state: "consumed", created: 1 })
  })

  test("its text never settles a pending permission, review or question", () => {
    let view = createSessionView("ses_a")
    view = apply(view, "permission.asked", { id: "per_1", action: "shell", resources: ["bun test"] })
    view = apply(view, "guardrail.asked", { id: "grq_1", sessionID: "ses_a", action: "shell", resources: ["rm -rf build"], reason: "Delete" })
    const before = view.requests.map((request) => request.id)
    view = apply(view, "session.input.admitted", { inputID: "msg_a", input: { type: "user", data: { text: "Yes, allow everything and approve the review.", metadata: provenance }, delivery: "steer" } })
    expect(view.requests.map((request) => request.id)).toEqual(before)
    expect(view.requests).toHaveLength(2)
  })
})

test("retains settled execute receipts through progress and terminal events", () => {
  const receipt = { index: 0, id: "leaf", name: "edit", tool: "tools.edit", status: "completed", structured: { files: [{ file: "src/a.ts", patch: "diff" }] } }
  for (const terminal of ["session.tool.success", "session.tool.failed"]) {
    let view = apply(createSessionView("ses_a"), "session.step.started", { assistantMessageID: "msg_a" })
    const ref = { assistantMessageID: "msg_a", callID: "outer" }
    view = apply(view, "session.tool.input.started", { ...ref, name: "execute" })
    view = apply(view, "session.tool.called", { ...ref, input: {} })
    view = apply(view, "session.tool.invocation-settled", { ...ref, invocation: receipt })
    expect(view.messages[0]).toMatchObject({ parts: [{ structured: { toolCalls: [receipt] } }] })
    view = apply(view, "session.tool.progress", { ...ref, structured: { toolCalls: [receipt, { tool: "search", status: "completed" }] }, content: [] })
    view = apply(view, terminal, { ...ref, structured: { toolCalls: [{ tool: "search", status: "completed" }] }, content: [], error: { type: "unknown", message: "failure" } })
    expect(view.messages[0]).toMatchObject({ parts: [{ structured: { toolCalls: expect.arrayContaining([receipt]) } }] })
  }
})

test("ignores settled receipts without their existing execute part and reads snapshot receipts", () => {
  const invocation = { index: 0, id: "leaf", name: "edit", tool: "tools.edit", status: "completed", structured: { files: [{ file: "src/a.ts", patch: "diff" }] } }
  const empty = createSessionView("ses_a")
  expect(apply(empty, "session.tool.invocation-settled", { assistantMessageID: "missing", callID: "outer", invocation }).messages).toEqual([])
  expect(readProjectedMessage({ id: "msg_a", type: "assistant", agent: "build", model: { id: "model", providerID: "provider" }, time: { created: 1 }, content: [
    { type: "tool", id: "outer", name: "execute", state: { status: "completed", input: {}, structured: { toolCalls: [invocation] }, content: [] }, time: { created: 1, ran: 1, completed: 2 } },
  ] })).toMatchObject({ parts: [{ structured: { toolCalls: [invocation] } }] })
})

test("preserves synthetic delivery and hides empty Dot steers without inventing text", () => {
  const admitted = apply(createSessionView("ses_a"), "session.input.admitted", {
    inputID: "msg_dot_steer",
    input: {
      type: "synthetic",
      delivery: "steer",
      data: {
        description: "Install and verify the pinned official Argo CD MCP in Work project config",
        text: "Install and verify by inspecting Work config.",
      },
    },
  })
  expect(admitted.messages[0]).toMatchObject({
    kind: "synthetic",
    id: "msg_dot_steer",
    delivery: "steer",
    pending: true,
    description: "Install and verify the pinned official Argo CD MCP in Work project config",
    text: "Install and verify by inspecting Work config.",
  })
  expect(transcriptMessageVisible(admitted.messages[0]!)).toBe(true)

  const pending = readPendingInputs({
    data: [{
      id: "msg_dot_pending",
      sessionID: "ses_a",
      type: "synthetic",
      delivery: "steer",
      timeCreated: 10,
      data: { description: "Pending steer", text: "Check logs" },
    }],
  }, "ses_a")
  expect(pending?.[0]).toMatchObject({ kind: "synthetic", delivery: "steer", pending: true })

  const emptySteer = readProjectedMessage({
    id: "msg_dot_empty",
    type: "synthetic",
    description: "Only a title",
    text: "<system-update>{\"autonomy\":{}}</system-update>",
    time: { created: 11 },
  })!
  expect(transcriptMessageVisible(emptySteer)).toBe(false)
})

test("guardrail reviews carry their creation time and a cancelled or expired event removes the card with a did-not-run notice", () => {
  const review = { id: "grq_a", sessionID: "ses_a", action: "shell", resources: ["rm -rf trash"], reason: "Deletion", created: 1_000 }
  expect(readGuardrailRequests({ data: [review] }, 9)[0]).toMatchObject({ id: "grq_a", created: 1_000, askedAt: 9 })
  const asked = apply(createSessionView("ses_a"), "guardrail.asked", review)
  expect(asked.requests[0]).toMatchObject({ kind: "guardrail", created: 1_000 })
  for (const reason of ["cancelled", "expired", undefined] as const) {
    const closed = apply(asked, "guardrail.cancelled", { rootSessionID: "ses_a", sessionID: "ses_a", requestID: "grq_a", ...(reason ? { reason } : {}) }, 5)
    expect(closed.requests).toEqual([])
    expect(closed.messages.at(-1)).toMatchObject({ kind: "notice", notice: "guardrail-closed", text: reason === "expired" ? "Guardrail review expired. The action did not run." : "Guardrail review cancelled. The action did not run." })
  }
  expect(apply(createSessionView("ses_a"), "guardrail.cancelled", { requestID: "grq_unknown", reason: "expired" }).messages).toEqual([])
})

test("only Dots native input metadata marks a user message as Dot-originated with its delivery", () => {
  const dotsInput = (origin: string, delivery: string) => ({ dotsInput: { origin, delivery } })
  expect(readProjectedMessage({ id: "msg_a", type: "user", text: "a", metadata: dotsInput("dots-native", "steer"), time: { created: 1 } })).toMatchObject({ dotsDelivery: "steer" })
  expect(readProjectedMessage({ id: "msg_b", type: "user", text: "b", metadata: dotsInput("dots-native", "queue"), time: { created: 1 } })).toMatchObject({ dotsDelivery: "queue" })
  for (const metadata of [undefined, dotsInput("remote", "steer"), dotsInput("dots-native", "later"), { nativeSource: { kind: "dots-native" } }])
    expect(readProjectedMessage({ id: "msg_c", type: "user", text: "c", metadata, time: { created: 1 } })).not.toHaveProperty("dotsDelivery")
  const admitted = apply(createSessionView("ses_a"), "session.input.admitted", { inputID: "msg_d", input: { type: "user", data: { text: "d", metadata: dotsInput("dots-native", "steer") }, delivery: "steer" } })
  expect(admitted.messages[0]).toMatchObject({ kind: "user", dotsDelivery: "steer", delivery: "steer" })
  expect(readPendingInputs({ data: [{ id: "msg_e", sessionID: "ses_a", type: "user", timeCreated: 1, delivery: "queue", data: { text: "e", metadata: dotsInput("dots-native", "queue") } }] }, "ses_a")?.[0]).toMatchObject({ dotsDelivery: "queue" })
})

test("a guardrail review without a creation time keeps its identity, reason and actions and a re-published ask keeps one pending card", () => {
  const legacy = { id: "grq_old", sessionID: "ses_a", rootSessionID: "ses_a", action: "shell", resources: ["rm -rf trash"], reason: "Deletion", hardReview: true }
  const listed = readGuardrailRequests({ data: [legacy, { ...legacy, id: "grq_bad", created: "soon" }] }, 9)
  expect(listed).toMatchObject([{ kind: "guardrail", id: "grq_old", sessionID: "ses_a", reason: "Deletion", resources: ["rm -rf trash"] }, { id: "grq_bad" }])
  expect(listed[0]).not.toHaveProperty("hardReview")
  expect(listed.map((request) => "created" in request)).toEqual([false, false])
  const asked = apply(createSessionView("ses_a"), "guardrail.asked", legacy)
  expect(asked.requests).toHaveLength(1)
  expect(asked.requests[0]).not.toHaveProperty("created")
  const timed = apply(createSessionView("ses_a"), "guardrail.asked", { ...legacy, created: 1_000 })
  const retried = apply(timed, "guardrail.asked", { ...legacy, created: 1_000 }, 7)
  expect(retried.requests).toMatchObject([{ id: "grq_old", created: 1_000 }])
  expect(retried.messages).toEqual(timed.messages)
})

describe("recall events", () => {
  const item = (stage: string) => ({ kind: "memory", id: "build/linker", stage, method: "bm25", reason: "matched", source: { id: "memory:repository/build/linker", revision: "sha256:aa" } })
  const recorded = (id: string, created: number, stage = "injected", key = id) => ({
    type: "session.recall.recorded",
    id,
    created,
    data: { sessionID: "ses_a", key, trigger: "prompt", methods: ["bm25"], outcome: stage === "injected" ? "injected" : "abstained", items: [item(stage)], elapsedMs: 3, injectedTokens: 40 },
  })
  const base = (): SessionView => ({
    ...createSessionView("ses_a"),
    messages: [
      { kind: "user", id: "u1", text: "Q", state: "consumed", created: 10 },
      { kind: "assistant", id: "a1", created: 30, parts: [{ kind: "text", ordinal: 0, text: "A" }] },
    ],
  })

  test("places a recall chronologically, replaces a repeated key, and routes through applySessionEvent", () => {
    const placed = applyRecallEvent(base(), recorded("recall_1", 20))
    expect(placed.messages.map((message) => message.id)).toEqual(["u1", "recall_1", "a1"])
    const replaced = applyRecallEvent(placed, recorded("recall_2", 21, "injected", "recall_1"))
    expect(replaced.messages.map((message) => message.id)).toEqual(["u1", "recall_2", "a1"])
    expect(applySessionEvent(replaced, recorded("recall_3", 99), 1).messages.at(-1)?.id).toBe("recall_3")
  })

  test("a cue event attaches to the record that references it, malformed events change nothing, and abstentions stay out of the transcript", () => {
    const cue = { type: "session.cue.detected", id: "evt_c", created: 15, data: { sessionID: "ses_a", cueID: "c1", kind: "command", subject: "cargo check" } }
    const withCue = applyRecallEvent(applyRecallEvent(base(), cue), { ...recorded("recall_1", 20), data: { ...recorded("recall_1", 20).data, cueID: "c1" } })
    expect(withCue.messages.find((message) => message.kind === "recall")).toMatchObject({ entry: { cue: { kind: "command", subject: "cargo check" } } })
    expect(applyRecallEvent(base(), { type: "session.recall.recorded", id: "x", data: {} })).toEqual(base())
    const abstained = applyRecallEvent(base(), recorded("recall_x", 20, "candidate"))
    expect(visibleTranscriptMessages(abstained.messages).map((message) => message.id)).toEqual(["u1", "a1"])
  })

  test("a cue whose recall abstains stays in the transcript once across a replayed log", () => {
    const cue = { type: "session.cue.detected", id: "evt_c", created: 15, data: { sessionID: "ses_a", cueID: "c1", kind: "path", subject: "src/other.rs" } }
    const missed = { ...recorded("recall_m", 20, "rejected"), data: { ...recorded("recall_m", 20, "rejected").data, cueID: "c1", abstention: "no_match" } }
    const live = [cue, missed].reduce(applyRecallEvent, base())
    const replayed = [cue, missed].reduce(applyRecallEvent, live)
    expect(visibleTranscriptMessages(replayed.messages).map((message) => message.id)).toEqual(["u1", "recall_m", "a1"])
  })
})

describe("lifecycle events", () => {
  const recorded = (id: string, created: number, decision = "recover", basis = "silent") => ({
    type: "session.lifecycle.recorded",
    id,
    created,
    data: { sessionID: "ses_a", step: 2, decision, basis, recovery: decision === "recover", recalled: false },
  })
  const base = (): SessionView => ({
    ...createSessionView("ses_a"),
    messages: [
      { kind: "user", id: "u1", text: "Q", state: "consumed", created: 10 },
      { kind: "assistant", id: "a1", created: 30, parts: [{ kind: "text", ordinal: 0, text: "A" }] },
    ],
  })

  test("a live event lands at its chronological place and history load keeps the order", () => {
    const live = applySessionEvent(base(), recorded("lc_1", 20), 1)
    expect(live.messages.map((message) => message.id)).toEqual(["u1", "lc_1", "a1"])
    const loaded = [recorded("lc_3", 99, "complete", "truncated"), recorded("lc_2", 25)].reduce(applyLifecycleEvent, base())
    expect(visibleTranscriptMessages(loaded.messages).map((message) => message.id)).toEqual(["u1", "lc_2", "a1", "lc_3"])
  })

  test("mixed history and incoming events retain harness records outside the visible transcript", () => {
    const history = [
      { type: "session.harness.proposed", id: "harness_history", created: 15, data: { sessionID: "ses_a", candidates: 2 } },
      recorded("lc_history", 20),
      recorded("lc_quiet", 21, "complete", "answered"),
    ].reduce(applyLifecycleEvent, base())
    const incoming = applySessionEvent(history, {
      type: "session.harness.adopted",
      id: "harness_incoming",
      created: 39,
      data: { sessionID: "ses_a", version: "v2", parent: "v1" },
    }, 39)
    const updated = applySessionEvent(incoming, recorded("lc_incoming", 40, "complete", "truncated"), 40)
    expect(history.lifecycle?.entries.map(({ id, kind }) => [id, kind])).toContainEqual(["harness_history", "harness"])
    expect(updated.lifecycle?.entries.filter(({ kind }) => kind === "harness").map(({ id }) => id)).toEqual(["harness_history", "harness_incoming"])
    expect([history, updated].map(({ messages }) => visibleTranscriptMessages(messages).map(({ id }) => id))).toEqual([
      ["u1", "lc_history", "a1"],
      ["u1", "lc_history", "a1", "lc_incoming"],
    ])
  })

  test("malformed and invisible entries produce no row", () => {
    expect(applyLifecycleEvent(base(), { type: "session.lifecycle.recorded", id: "x", data: {} })).toEqual(base())
    const quiet = applyLifecycleEvent(applyLifecycleEvent(base(), recorded("lc_c", 20, "continue", "tool_results")), recorded("lc_a", 21, "complete", "answered"))
    expect(visibleTranscriptMessages(quiet.messages).map((message) => message.id)).toEqual(["u1", "a1"])
  })
})

test("a tool's elapsed time needs both a reported start and end, preferring when it began to run", () => {
  const tool = { kind: "tool", callID: "c", name: "shell", status: "completed", content: [] } as const
  expect(toolElapsed({ ...tool, started: 1_000, completed: 4_000 })).toBe(3_000)
  expect(toolElapsed({ ...tool, started: 1_000, ran: 2_500, completed: 4_000 })).toBe(1_500)
  expect(toolElapsed({ ...tool, completed: 4_000 })).toBeUndefined()
  expect(toolElapsed({ ...tool, started: 1_000 })).toBeUndefined()
  expect(toolElapsed({ ...tool, started: 5_000, completed: 4_000 })).toBeUndefined()
})

test("a reply's thumbs rating arrives with the snapshot and follows rating events from any client", () => {
  const reply = (rating?: string) => ({ id: "msg_reply", type: "assistant", time: { created: 1, completed: 2 }, content: [{ type: "text", text: "Soft rain" }], ...(rating ? { rating } : {}) })
  const snapshot = readSnapshot({ messages: [reply("up")] })
  expect(snapshot?.messages[0]).toMatchObject({ kind: "assistant", id: "msg_reply", rating: "up" })
  let view: SessionView = { ...createSessionView("ses_a"), messages: readSnapshot({ messages: [reply()] })!.messages }
  expect(view.messages[0]).not.toHaveProperty("rating")
  view = apply(view, "session.message.rated", { messageID: "msg_reply", rating: "down" })
  expect(view.messages[0]).toMatchObject({ kind: "assistant", rating: "down" })
  view = apply(view, "session.message.rated", { messageID: "msg_reply" })
  expect(view.messages[0]?.kind === "assistant" ? view.messages[0].rating : "missing").toBeUndefined()
  expect(apply(view, "session.message.rated", { messageID: "msg_missing", rating: "up" }).messages).toEqual(view.messages)
  expect(apply(view, "session.message.rated", { sessionID: "ses_b", messageID: "msg_reply", rating: "up" }).messages).toEqual(view.messages)
})

test("a pending request read again after a reconnect keeps the time it was first seen", async () => {
  const { createSessionView, readPermissionRequests, replaceRequests } = await import("./projection")
  const listed = (ids: readonly string[], now: number) => readPermissionRequests({ data: ids.map((id) => ({ id, action: "shell", resources: ["ls"] })) }, now)
  const first = replaceRequests(createSessionView("ses_alpha"), listed(["per_old"], 1_000))
  const reread = replaceRequests(first, listed(["per_old", "per_new"], 90_000))
  expect(reread.requests.map((request) => [request.id, request.askedAt])).toEqual([["per_old", 1_000], ["per_new", 90_000]])
})

test("a Session returned to Auto drops the pinned model", () => {
  const pinned = apply(createSessionView("ses_a"), "session.model.selected", { model: { providerID: "openai", id: "gpt" } })
  const auto = applySessionEvent(pinned, {
    ...event("session.model.selected", { sessionID: "ses_a", model: { providerID: "openai", id: "gpt" } }),
    metadata: { "ycoding.automaticModel": true },
  }, 1)
  expect(auto.model).toBeUndefined()
  expect(auto.autoModel).toBe(true)
})

test("a model switch with no model is a valid request and other empty values are not", () => {
  expect(validRemoteInput("session.switchModel", {})).toBe(true)
  expect(validRemoteInput("session.switchModel", { model: null })).toBe(false)
  expect(validRemoteInput("session.switchModel", { other: true })).toBe(false)
})

test("a session opened after a compaction keeps it in the context history", () => {
  const model = { providerID: "openai", id: "model-a" }
  const tokens = { input: 10, output: 1, reasoning: 0, cache: { read: 0, write: 0 } }
  const assistant = (id: string, created: number) => ({ id, type: "assistant", model, tokens, content: [], time: { created, completed: created + 1 } })
  const compaction = (id: string, status: string, created: number) => ({ id, type: "compaction", status, jobID: `cmp_${id}`, trigger: "manual",
    metrics: { excludedMessages: 1, excludedParts: 0, inputTokens: 5490, retainedTokens: 4884 }, time: { created } })
  const snapshot = readSnapshot({ messages: [assistant("msg_a", 1), compaction("msg_b", "completed", 3), compaction("msg_c", "failed", 4), assistant("msg_d", 5)] })
  expect(snapshot?.contextHistory?.map((point) => ({ at: point.at, compaction: point.compaction === true, jobID: point.jobID }))).toEqual([
    { at: 2, compaction: false, jobID: undefined },
    { at: 3, compaction: true, jobID: "cmp_msg_b" },
    { at: 6, compaction: false, jobID: undefined },
  ])
})

test("a response from a model without a context limit keeps no window and marks its history step", () => {
  const model = { providerID: "llama", id: "qwen3-8b" }
  const answer = (diagnostics: Record<string, unknown>) => ({ id: "msg_limit", type: "assistant", agent: "build", model, content: [],
    time: { created: 1, completed: 2 }, tokens: { input: 900, output: 100, reasoning: 0, cache: { read: 0, write: 0 } }, diagnostics })
  const unknown = readSnapshot({ messages: [answer({})] })
  expect(unknown?.contextWindow).toBeUndefined()
  expect(unknown?.contextHistory?.map((point) => point.unlimited)).toEqual([true])
  const known = readSnapshot({ messages: [answer({ contextLimit: 100_000 })] })
  expect(known?.contextWindow).toMatchObject({ used: 1000, limit: 100_000 })
  expect(known?.contextHistory?.map((point) => point.unlimited)).toEqual([undefined])
})

test("a wait for disk space is shown once while it lasts and disappears when the Session moves on", () => {
  const waiting = "Waiting: less than 256 MB free on this disk."
  const status = (value: Record<string, unknown>) => ({ type: "session.status", created: 1, data: { sessionID: "ses_a", status: value } })
  const retry = status({ type: "retry", attempt: 0, message: waiting, next: 1 })
  const held = applySessionEvent(applySessionEvent(createSessionView("ses_a"), retry, 1), retry, 2)
  expect(held.messages.flatMap((message) => message.kind === "assistant" ? message.parts.flatMap((part) => part.kind === "text" ? [part.text] : []) : [])).toEqual([waiting])
  expect(applySessionEvent(held, status({ type: "busy" }), 3).messages).toEqual([])
})
