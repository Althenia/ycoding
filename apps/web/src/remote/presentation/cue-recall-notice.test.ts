import { expect, test } from "bun:test"
import { sessionToolPrerequisite } from "../ui/session-tool-nav"
import { emptyRecall, foldRecallEvents, recallHint, recallNotice, recallReading } from "./cue-recall"

test("the recall view names missing older entries once and says nothing when complete", () => {
  const whole = { ...emptyRecall, whole: true }
  expect(recallNotice(whole, false)).toBeUndefined()
  expect(recallNotice(whole, true)).toBe("Older recalls are not listed here.")
  expect(recallNotice({ ...whole, leftOut: true }, false)).toBe("Older recalls are not listed here.")
})

const recorded = { id: "evt_recall", type: "session.recall.recorded", created: 1, data: { key: "key", trigger: "prompt", outcome: "injected", elapsedMs: 4, injectedTokens: 12, items: [], methods: [] } }
const read = { type: "session.recall.older_read" }
const missing = { type: "session.recall.older_missing" }
const noneHint = "No recall events recorded in this session yet."
const noneSources = "No recall sources are recorded in this Session yet. Recall entries appear after Cue & Recall runs."

test("a recall history still being read with nothing held never says there are none", () => {
  expect(recallHint(emptyRecall)).toBe("Recalls are still loading")
  expect(sessionToolPrerequisite(80, emptyRecall)).toBe("Recalls are still loading")
})

test("a recall history still being read counts what it holds", () => {
  const state = foldRecallEvents([recorded])
  expect(recallHint(state)).toBe("Still loading recalls · 1 so far")
  expect(recallReading(state)).toBe("Still loading recalls · 1 so far")
})

test("a recall history read to the end says none only when it is empty", () => {
  const empty = foldRecallEvents([read])
  expect(recallHint(empty)).toBe(noneHint)
  expect(sessionToolPrerequisite(80, empty)).toBe(noneSources)
  const held = foldRecallEvents([recorded, read])
  expect(recallReading(held)).toBeUndefined()
  expect(recallHint(held)).toBe("1 recall event · 0 cues")
})

test("a failed recall read says so and keeps what was read", () => {
  const empty = foldRecallEvents([missing])
  expect(recallHint(empty)).toBe("Recalls could not be read")
  expect(sessionToolPrerequisite(80, empty)).toBe("Recalls could not be read")
  const held = foldRecallEvents([recorded, missing])
  expect(recallReading(held)).toBe("Some recalls could not be read.")
  expect(recallHint(held)).toBe("1 recall event · 0 cues · Some recalls could not be read.")
  expect(recallHint(foldRecallEvents([read], held))).toBe("1 recall event · 0 cues")
})
