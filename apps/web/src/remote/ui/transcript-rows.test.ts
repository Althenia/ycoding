import { expect, test } from "bun:test"
import { applySessionEvent, createSessionView, type RemoteMessageView } from "../projection"
import type { GuardrailDecisionView } from "../decision-grades"
import { foldRecallEvents } from "../presentation/cue-recall"
import { transcriptRows, unansweredID, type TranscriptRow } from "./transcript-rows"

const decision = (requestID: string, created: number, reply: GuardrailDecisionView["reply"] = "reject"): GuardrailDecisionView => ({ sessionID: "ses_a", requestID, created, reply })
const user = (id: string, created: number): Extract<RemoteMessageView, { kind: "user" }> => ({ kind: "user", id, created, text: id, state: "consumed" })
const keys = (messages: readonly RemoteMessageView[], decisions: readonly GuardrailDecisionView[]) => transcriptRows(messages, decisions).map((row) => row.id)

test("a streamed tail changes only its own rendered message across 100 unfolded prompt units", () => {
  const history = Array.from({ length: 100 }, (_, index) => [user(`u${index}`, index * 2 + 1), {
    kind: "assistant", id: `a${index}`, created: index * 2 + 2, completed: index * 2 + 3,
    parts: [{ kind: "reasoning", ordinal: 0, text: "thinking" }, { kind: "text", ordinal: 1, text: `**Reply ${index}**` }],
  }] as const).flat()
  const tail = { kind: "assistant", id: "tail", created: 202, parts: [{ kind: "text", ordinal: 0, text: "One" }] } as const
  const view = { ...createSessionView("ses_a"), messages: [...history, user("last", 201), tail] }
  const render = (messages: readonly RemoteMessageView[], previous: readonly TranscriptRow[] = []) => transcriptRows(messages, [], previous)
  const first = render(view.messages)
  const changed = applySessionEvent(view, { type: "session.text.delta", data: { assistantMessageID: "tail", ordinal: 0, delta: " two" } }, 203)
  const next = render(changed.messages, first)
  expect(next.at(-1)).toMatchObject({ kind: "message", message: { parts: [{ text: "One two" }] } })
  expect(next.filter((row, i) => row.kind === "message" && row !== first[i]).map((row) => row.id)).toEqual(["tail"])
  expect(next.slice(0, 201).every((row, i) => row === first[i])).toBe(true)
})

test("places hydrated rejections before later messages and leaves queued input last", () => {
  expect(keys([user("before", 1), user("later", 9), { ...user("queued", 2), kind: "user", text: "queued", state: "pending" }], [decision("one", 3), decision("two", 4)]))
    .toEqual(["before", "guardrail:one", "guardrail:two", "later", "queued"])
})

test("renders no settled row without resident chat, including while only pending input or a compaction is loaded", () => {
  expect(keys([], [decision("retained", 3)])).toEqual([])
  expect(keys([{ ...user("queued", 2), state: "pending" }], [decision("retained", 3)])).toEqual(["queued"])
  expect(keys([{ kind: "compaction", id: "compact", status: "running", created: 1 }], [decision("retained", 3)])).toEqual([])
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

test("settled rejections start at the first loaded chat message and a compaction moves none of them", () => {
  const decisions = [decision("unloaded", 3), decision("covered", 11), decision("retained", 22)]
  const chat = [user("before", 10), user("after", 20)]
  const plain = keys(chat, decisions)
  expect(plain).toEqual(["before", "guardrail:covered", "after", "guardrail:retained"])
  const checkpoint: RemoteMessageView = { kind: "synthetic", id: "checkpoint", text: "summary", metadata: { compactionCheckpoint: { through: 4 } }, created: 2 }
  for (const status of ["pending", "running", "completed", "failed"] as const) {
    const marker: RemoteMessageView = { kind: "compaction", id: "compact", status, boundaryMessageID: "before", created: 2 }
    for (const messages of [[marker, ...chat], [chat[0]!, marker, chat[1]!], [...chat, marker], [checkpoint, ...chat, marker]]) expect(keys(messages, decisions)).toEqual(plain)
    expect(keys([marker], decisions)).toEqual([])
  }
})

test("items restored after a compaction add no row", () => {
  const entry = foldRecallEvents([{ type: "session.recall.recorded", id: "recall_2", created: 2, data: { sessionID: "ses_a", key: "k", trigger: "compaction", methods: ["bm25"], outcome: "restored", elapsedMs: 1, injectedTokens: 5, items: [{ kind: "skill", id: "build", stage: "restored", method: "bm25", reason: "", source: { id: "skill:build", revision: "r1" } }] } }]).entries[0]!
  expect(keys([user("prompt", 1), { kind: "recall", id: "recall_2", entry, created: 2 }], [])).toEqual(["prompt"])
})

test("a recall entry keeps its chronological place between the prompt and the reply", () => {
  const entry = foldRecallEvents([{ type: "session.recall.recorded", id: "recall_1", created: 2, data: { sessionID: "ses_a", key: "k", trigger: "prompt", methods: ["bm25"], outcome: "injected", elapsedMs: 1, injectedTokens: 5, items: [{ kind: "memory", id: "build/linker", stage: "injected", method: "bm25", reason: "", source: { id: "memory:repository/build/linker", revision: "r1" } }] } }]).entries[0]!
  const assistant: RemoteMessageView = { kind: "assistant", id: "reply", created: 3, parts: [{ kind: "text", ordinal: 0, text: "Done" }] }
  expect(keys([user("prompt", 1), { kind: "recall", id: "recall_1", entry, created: 2 }, assistant], [])).toEqual(["prompt", "recall_1", "reply"])
})

test("a silent step draws no row while work runs and is named once nothing is left", () => {
  const silent = { kind: "assistant", id: "silent", created: 2, completed: 3, finish: "stop", parts: [] } as const
  const messages = [user("ask", 1), silent]
  expect(transcriptRows(messages, [], [], true).map((row) => row.id)).toEqual(["ask"])
  expect(unansweredID(messages, true)).toBeUndefined()
  expect(transcriptRows(messages, [], [], false).map((row) => row.id)).toEqual(["ask", "silent"])
  expect(unansweredID(messages, false)).toBe("silent")
  const answered = [...messages, { kind: "assistant", id: "answer", created: 4, completed: 5, finish: "stop", parts: [{ kind: "text", ordinal: 0, text: "Done" }] }] as const
  expect(transcriptRows(answered, []).map((row) => row.id)).toEqual(["ask", "answer"])
})
