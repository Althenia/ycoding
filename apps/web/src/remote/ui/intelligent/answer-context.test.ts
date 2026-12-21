import { expect, test } from "bun:test"
import { AtelierStream } from "@ycoding-ai/remote/atelier"
import { createSessionView, type RemoteMessageView } from "../../projection"
import { answerChips, answerContextBlocked, answerTargetsCurrent, attachChip, clearAnswerChips, partChip } from "./answer-context"
import { setAnswerOwner } from "./block-state"

const source = '```ycoding-ui\n{"v":2,"op":"create","id":"b","kind":"simulator","title":"T","fallback":"f","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":1}],"nodes":[{"id":"y","label":"Y","expr":{"ref":"x"}}],"views":[{"id":"v","type":"values","items":["y"]}],"scene":{"units":"mm","parts":[{"id":"p1","label":"Part One","shape":{"type":"box","size":[1,1,1]}}]}}\n```'
const spec = AtelierStream.compile(source).blocks[0]!.spec
const msg = (id: string): RemoteMessageView => ({ kind: "assistant", id, parts: [{ kind: "text", ordinal: 0, text: source }], created: 1 })
const view = (sessionID: string, ...ids: string[]) => ({ ...createSessionView(sessionID), messages: ids.map(msg) })

test("a queued target rechecks the captured source even after the composer released the chip", () => {
  const owner = { accountID: "acct", deviceID: "dev_send", sessionID: "ses_send", sourceEpoch: "first" }
  const snapshot = { ...view(owner.sessionID, "msg_camera"), sourceEpoch: owner.sourceEpoch }
  setAnswerOwner(owner)
  attachChip(partChip({ messageID: "msg_camera", ordinal: 0, blockID: "b", revision: 1, spec }, "p1"))
  const sent = answerChips(snapshot)
  expect(sent).toHaveLength(1)
  clearAnswerChips(sent)
  expect(answerTargetsCurrent(snapshot, sent)).toBe(true)
  expect(answerTargetsCurrent({ ...snapshot, id: "ses_other" }, sent)).toBe(false)
  expect(answerTargetsCurrent({ ...snapshot, sourceEpoch: "other" }, sent)).toBe(false)
  const changed: RemoteMessageView = { kind: "assistant", id: "msg_camera", created: 1, parts: [{ kind: "text", ordinal: 0, text: source + '\n```ycoding-ui\n{"v":2,"op":"patch","id":"b","base":1,"title":"Updated"}\n```' }] }
  expect(answerTargetsCurrent({ ...snapshot, messages: [changed] }, sent)).toBe(false)
  setAnswerOwner({ ...owner, sessionID: "ses_other" })
  expect(answerTargetsCurrent(snapshot, sent)).toBe(false)
  setAnswerOwner({ ...owner, deviceID: "another" })
  expect(answerTargetsCurrent(snapshot, sent)).toBe(false)
  setAnswerOwner(undefined)
})

test("a replaced source keeps its old answer draft blocked until explicit retargeting", () => {
  const current = { ...view("ses_epoch", "msg_camera"), sourceEpoch: "new" }
  const origin = { messageID: "msg_camera", ordinal: 0, blockID: "b", revision: 1, spec }
  const owner = { accountID: "acct", deviceID: "dev_epoch", sessionID: current.id }
  setAnswerOwner({ ...owner, sourceEpoch: "old" })
  attachChip(partChip(origin, "p1"))
  const first = answerChips(current)
  setAnswerOwner({ ...owner, sourceEpoch: "new" })
  expect(answerChips(current)).toHaveLength(1)
  expect(answerContextBlocked(current)).toBe(true)
  attachChip(partChip(origin, "p1"))
  clearAnswerChips(first)
  expect(answerChips(current)).toHaveLength(1)
  expect(answerContextBlocked(current)).toBe(false)
  clearAnswerChips(answerChips(current))
  setAnswerOwner(undefined)
})

test("same message and part IDs on another machine cannot replace or clear a retained draft", () => {
  const current = view("ses_shared", "msg_camera")
  const origin = { messageID: "msg_camera", ordinal: 0, blockID: "b", revision: 1, spec }
  const select = (deviceID: string) => setAnswerOwner({ accountID: "acct", deviceID, sessionID: current.id })
  select("dev_A")
  attachChip(partChip(origin, "p1"))
  const first = answerChips(current)
  select("dev_B")
  expect(answerChips(current)).toHaveLength(0)
  attachChip(partChip(origin, "p1"))
  clearAnswerChips(first)
  expect(answerChips(current).map(chip => chip.deviceID)).toEqual(["dev_B"])
  select("dev_A")
  expect(answerChips(current)).toHaveLength(0)
  select("dev_B")
  clearAnswerChips(answerChips(current))
  setAnswerOwner(undefined)
})

test("an attached part whose answer left the conversation stays listed in its Session and holds sending until removed", () => {
  setAnswerOwner({ accountID: "acct", deviceID: "dev_r", sessionID: "ses_regen" })
  attachChip(partChip({ messageID: "msg_old", ordinal: 0, blockID: "b", revision: 1, spec }, "p1"))
  expect(answerContextBlocked(view("ses_regen", "msg_old"))).toBe(false)

  const regenerated = view("ses_regen", "msg_new")
  expect(answerChips(regenerated).map(chip => chip.label)).toEqual(["Part · Part One"])
  expect(answerContextBlocked(regenerated)).toBe(true)
  expect(answerChips(view("ses_other", "msg_new"))).toHaveLength(0)

  clearAnswerChips(answerChips(regenerated))
  expect(answerChips(regenerated)).toHaveLength(0)
  expect(answerContextBlocked(regenerated)).toBe(false)
  setAnswerOwner(undefined)
})
