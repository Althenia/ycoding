import { expect, test } from "bun:test"
import { AtelierStream } from "@ycoding-ai/remote/atelier"
import { createSessionView, type RemoteMessageView } from "../../projection"
import { answerChips, answerContextBlocked, attachChip, clearAnswerChips, partChip } from "./answer-context"
import { setAnswerOwner } from "./block-state"

const source = '```ycoding-ui\n{"v":2,"op":"create","id":"b","kind":"simulator","title":"T","fallback":"f","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":1}],"nodes":[{"id":"y","label":"Y","expr":{"ref":"x"}}],"views":[{"id":"v","type":"values","items":["y"]}],"scene":{"units":"mm","parts":[{"id":"p1","label":"Part One","shape":{"type":"box","size":[1,1,1]}}]}}\n```'
const spec = AtelierStream.compile(source).blocks[0]!.spec
const msg = (id: string): RemoteMessageView => ({ kind: "assistant", id, parts: [{ kind: "text", ordinal: 0, text: source }], created: 1 })
const view = (sessionID: string, ...ids: string[]) => ({ ...createSessionView(sessionID), messages: ids.map(msg) })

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
