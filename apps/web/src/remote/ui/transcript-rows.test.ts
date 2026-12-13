import { expect, test } from "bun:test"
import { applySessionEvent, createSessionView, type RemoteMessageView } from "../projection"
import type { GuardrailDecisionView } from "../decision-grades"
import { foldRecallEvents } from "../presentation/cue-recall"
import { outputFirstMessages, promptUnits } from "./prompt-units"
import { transcriptHistory, transcriptRows, type TranscriptRow } from "./transcript-rows"

const decision = (requestID: string, created: number, reply: GuardrailDecisionView["reply"] = "reject"): GuardrailDecisionView => ({ sessionID: "ses_a", requestID, created, reply })
const user = (id: string, created: number): Extract<RemoteMessageView, { kind: "user" }> => ({ kind: "user", id, created, text: id, state: "consumed" })
const keys = (messages: readonly RemoteMessageView[], decisions: readonly GuardrailDecisionView[]) => transcriptRows(messages, decisions).map((row) => row.id)

test("a streamed tail changes only its own rendered message across 100 folded prompt units", () => {
  const history = Array.from({ length: 100 }, (_, index) => [user(`u${index}`, index * 2 + 1), {
    kind: "assistant", id: `a${index}`, created: index * 2 + 2, completed: index * 2 + 3,
    parts: [{ kind: "reasoning", ordinal: 0, text: "thinking" }, { kind: "text", ordinal: 1, text: `**Reply ${index}**` }],
  }] as const).flat()
  const tail = { kind: "assistant", id: "tail", created: 202, parts: [{ kind: "text", ordinal: 0, text: "One" }] } as const
  const view = { ...createSessionView("ses_a"), messages: [...history, user("last", 201), tail] }
  const render = (messages: readonly RemoteMessageView[], previous: readonly TranscriptRow[] = [], expand = false) => {
    const shaped = outputFirstMessages(messages, promptUnits(messages, "running"), (id) => expand && id === "u1")
    return transcriptRows(shaped.messages, [], shaped.details, previous)
  }
  const first = render(view.messages)
  const changed = applySessionEvent(view, { type: "session.text.delta", data: { assistantMessageID: "tail", ordinal: 0, delta: " two" } }, 203)
  const next = render(changed.messages, first)
  expect(next.at(-1)).toMatchObject({ kind: "message", message: { parts: [{ text: "One two" }] } })
  expect(next.filter((row, i) => row.kind === "message" && row !== first[i]).map((row) => row.id)).toEqual(["tail"])
  expect(next.slice(0, 300).every((row, i) => row === first[i])).toBe(true)
  const expanded = render([user("older", 0), ...changed.messages], next, true)
  expect(expanded.find((row) => row.id === "a1")).toMatchObject({ message: { parts: [{ kind: "reasoning" }, { kind: "text" }] } })
  expect(expanded.find((row) => row.id === "a50")).toBe(next.find((row) => row.id === "a50"))
  expect(render(changed.messages, next)).toBe(next)
})

test("closed prompt history survives deltas and pending input but not earlier edits, promotion or trimming", () => {
  const first = user("first", 1)
  const active = user("active", 2)
  const text = (value: string): RemoteMessageView => ({ kind: "assistant", id: "reply", created: 3, parts: [{ kind: "text", ordinal: 0, text: value }] })
  const queued = user("queued", 4)
  const earlier = transcriptHistory([first, active, text("one")], [])
  expect(earlier).toEqual([first])
  const current = [first, active, text("one two")]
  expect(transcriptHistory([...current, { ...queued, state: "pending" }], earlier)).toBe(earlier)
  expect(transcriptHistory([{ ...first, text: "changed" }, active], earlier)).toEqual([{ ...first, text: "changed" }])
  expect(transcriptHistory([...current, queued], earlier)).toEqual(current)
  expect(transcriptHistory([active, text("one two")], earlier)).toEqual([])
})

test("places hydrated rejections before later messages and leaves queued input last", () => {
  expect(keys([user("before", 1), user("later", 9), { ...user("queued", 2), kind: "user", text: "queued", state: "pending" }], [decision("one", 3), decision("two", 4)]))
    .toEqual(["before", "guardrail:one", "guardrail:two", "later", "queued"])
})

test("renders no settled row without resident chat, including while only pending input or a compaction is resident", () => {
  expect(keys([], [decision("retained", 3)])).toEqual([])
  expect(keys([{ ...user("queued", 2), state: "pending" }], [decision("retained", 3)])).toEqual(["queued"])
  expect(keys([{ kind: "compaction", id: "compact", status: "running", created: 1 }], [decision("retained", 3)])).toEqual(["compact"])
})

test("approved decisions never render while a rejection interleaves chronologically", () => {
  const decisions = [decision("once", 3, "once"), decision("blocked", 4), decision("always", 5, "always")]
  expect(keys([user("before", 1), user("later", 9)], decisions)).toEqual(["before", "guardrail:blocked", "later"])
  expect(keys([user("before", 1), user("later", 9)], [decision("once", 3, "once"), decision("always", 5, "always")])).toEqual(["before", "later"])
})

test("a rejection older than the first resident message is omitted and one at or after it renders", () => {
  expect(keys([user("first", 10), user("second", 20)], [decision("older", 9), decision("at", 10), decision("between", 15)])).toEqual(["guardrail:at", "first", "guardrail:between", "second"])
})

test("live replied and durable decided events yield one row per request before later text", () => {
  let view = createSessionView("ses_a")
  for (const type of ["guardrail.replied", "session.guardrail.decided"]) view = applySessionEvent(view, { type, created: 3, data: { ...decision("one", 3), reviewSessionID: "ses_a", decidedBy: "decision-model" } }, 3)
  expect(keys([user("early", 1), user("later", 9)], view.guardrailDecisions ?? [])).toEqual(["early", "guardrail:one", "later"])
  expect(view.guardrailDecisions).toHaveLength(1)
})

test("five settlements during a completed tool precede later untimed text with one final segment", () => {
  const messages: readonly RemoteMessageView[] = [{ kind: "assistant", id: "assistant", created: 1, completed: 20, parts: [
    { kind: "tool", callID: "call", name: "shell", status: "completed", started: 2, completed: 10, content: [] },
    { kind: "text", ordinal: 1, text: "Later response" },
  ] }]
  const rows = transcriptRows(messages, Array.from({ length: 5 }, (_, index) => decision(`review${index}`, 3 + index)))
  expect(rows.map((row) => row.id)).toEqual(["assistant", ...Array.from({ length: 5 }, (_, index) => `guardrail:review${index}`), "assistant:text:1"])
  expect(rows.filter((row) => row.kind === "message").map((row) => ({ id: row.message.id, continued: row.continued, parts: row.message.kind === "assistant" ? row.message.parts.map((part) => part.kind) : [] })))
    .toEqual([{ id: "assistant", continued: true, parts: ["tool"] }, { id: "assistant", continued: false, parts: ["text"] }])
})

test("overlapping tools preserve the latest completion before later untimed text", () => {
  const messages: readonly RemoteMessageView[] = [{ kind: "assistant", id: "assistant", created: 1, completed: 40, parts: [
    { kind: "tool", callID: "slow", name: "read", status: "completed", started: 2, completed: 30, content: [] },
    { kind: "tool", callID: "fast", name: "read", status: "completed", started: 3, completed: 10, content: [] },
    { kind: "text", ordinal: 2, text: "After both tools" },
  ] }]
  expect(keys(messages, [decision("overlap", 25)])).toEqual(["assistant", "guardrail:overlap", "assistant:text:2"])
})

test("settled rows start at the first resident chat message, so compacted history and checkpoints hide covered rejections only in display", () => {
  const decisions = [decision("covered", 3), decision("retained", 12)]
  const completed: RemoteMessageView = { kind: "compaction", id: "compact", status: "completed", boundaryMessageID: "covered", created: 20 }
  const checkpoint: RemoteMessageView = { kind: "synthetic", id: "checkpoint", text: "summary", metadata: { compactionCheckpoint: { through: 4 } }, created: 20 }
  for (const marker of [completed, checkpoint]) {
    expect(keys([marker, user("retained", 10)], decisions)).toEqual([...(marker.kind === "compaction" ? ["compact"] : []), "retained", "guardrail:retained"])
    expect(keys([marker], decisions)).toEqual(marker.kind === "compaction" ? ["compact"] : [])
  }
  expect(decisions.map((item) => item.requestID)).toEqual(["covered", "retained"])
  expect(keys([{ ...completed, status: "running" }, user("retained", 10)], decisions)).toEqual(["compact", "retained", "guardrail:retained"])
})

test("a recall entry keeps its chronological place between the prompt and the reply", () => {
  const entry = foldRecallEvents([{ type: "session.recall.recorded", id: "recall_1", created: 2, data: { sessionID: "ses_a", key: "k", trigger: "prompt", methods: ["bm25"], outcome: "injected", elapsedMs: 1, injectedTokens: 5, items: [{ kind: "memory", id: "build/linker", stage: "injected", method: "bm25", reason: "", source: { id: "memory:repository/build/linker", revision: "r1" } }] } }]).entries[0]!
  const assistant: RemoteMessageView = { kind: "assistant", id: "reply", created: 3, parts: [{ kind: "text", ordinal: 0, text: "Done" }] }
  expect(keys([user("prompt", 1), { kind: "recall", id: "recall_1", entry, created: 2 }, assistant], [])).toEqual(["prompt", "recall_1", "reply"])
})
