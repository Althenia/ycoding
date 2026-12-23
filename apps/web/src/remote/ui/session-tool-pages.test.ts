import { expect, test } from "bun:test"
import { foldRecallEvents, recallVisible } from "../presentation/cue-recall"
import { promptMapRows, recallPageRows } from "./session-tool-pages"

test("the prompt map lists delivered prompts as numbered turns", () => {
  const rows = promptMapRows([
    { kind: "user", id: "msg_1", text: "Release planning\nmore detail", state: "consumed", delivery: "steer", created: 1 },
    { kind: "assistant", id: "msg_2", created: 2, parts: [] },
    { kind: "user", id: "msg_3", text: "Queued", state: "pending", delivery: "queue", created: 3 },
    { kind: "user", id: "msg_4", text: "Voice previews", state: "consumed", delivery: "steer", created: 4 },
  ] as unknown as Parameters<typeof promptMapRows>[0])
  expect(rows).toEqual([
    { id: "msg_1", title: "Release planning", turn: 1 },
    { id: "msg_4", title: "Voice previews", turn: 2 },
  ])
})

test("the recall view says why nothing was shown", () => {
  const entry = foldRecallEvents([
    { type: "session.recall.recorded", id: "recall_none", created: 20, data: { sessionID: "ses_a", key: "none", trigger: "prompt", methods: [], outcome: "abstained", abstention: "below_threshold", items: [], elapsedMs: 2, injectedTokens: 0 } },
  ]).entries[0]!
  expect(recallPageRows([{ kind: "recall", id: entry.id, entry, created: 20 }]).map((row) => row.title)).toEqual(["Nothing shown: too little evidence"])
  expect(recallVisible(entry)).toBe(false)
})
