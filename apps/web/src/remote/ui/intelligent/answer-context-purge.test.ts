import { expect, test } from "bun:test"
import { AtelierStream } from "@ycoding-ai/remote/atelier"
import { purgeAnswers } from "../../answer-purge"
import { createSessionView, type RemoteMessageView } from "../../projection"
import { answerChips, attachChip, partChip, scenarioChip } from "./answer-context"
import { setAnswerOwner } from "./block-state"

const source = '```ycoding-ui\n{"v":2,"op":"create","id":"b","kind":"simulator","title":"T","fallback":"f","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":1}],"nodes":[{"id":"y","label":"Y","expr":{"ref":"x"}}],"views":[{"id":"v","type":"values","items":["y"]}],"scene":{"units":"mm","parts":[{"id":"p1","label":"Part One","shape":{"type":"box","size":[1,1,1]}}]}}\n```'
const spec = AtelierStream.compile(source).blocks[0]!.spec
const msg = (id: string): RemoteMessageView => ({ kind: "assistant", id, parts: [{ kind: "text", ordinal: 0, text: source }], created: 1 })
const view = (sessionID: string, msgID: string) => ({ ...createSessionView(sessionID), messages: [msg(msgID)] })

test("purging a session removes its answer chips while keeping sibling session chips", () => {
  setAnswerOwner({ accountID: "acct", deviceID: "dev_p", sessionID: "ses_one" })
  attachChip(scenarioChip({ messageID: "msg_1", ordinal: 0, blockID: "b", revision: 1, spec }, { x: 4 }))
  attachChip(partChip({ messageID: "msg_1", ordinal: 0, blockID: "b", revision: 1, spec }, "p1"))

  setAnswerOwner({ accountID: "acct", deviceID: "dev_p", sessionID: "ses_two" })
  attachChip(scenarioChip({ messageID: "msg_2", ordinal: 0, blockID: "b", revision: 1, spec }, { x: 7 }))

  expect(answerChips(view("ses_one", "msg_1"))).toHaveLength(2)
  expect(answerChips(view("ses_two", "msg_2"))).toHaveLength(1)

  purgeAnswers("dev_p", "ses_one")
  expect(answerChips(view("ses_one", "msg_1"))).toHaveLength(0)
  expect(answerChips(view("ses_two", "msg_2"))).toHaveLength(1)
  purgeAnswers("dev_p", "ses_two")
  setAnswerOwner(undefined)
})
