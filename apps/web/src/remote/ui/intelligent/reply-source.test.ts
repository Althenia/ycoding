import { expect, test } from "bun:test"
import { createSessionView, type RemoteMessageView } from "../../projection"
import { answerBlocks } from "./answer"
import { answerChips, attachChip, scenarioChip } from "./answer-context"
import { setAnswerOwner } from "./block-state"
import { captureReplySources, holdReplySources, replySource } from "./reply-source"

const fence = '```ycoding-ui\n{"v":2,"op":"create","id":"b","kind":"simulator","title":"T","fallback":"f","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":1}],"nodes":[{"id":"y","label":"Y","expr":{"ref":"x"}}],"views":[{"id":"v","type":"values","items":["y"]}]}\n```'
const assistant = (id: string): RemoteMessageView => ({ kind: "assistant", id, parts: [{ kind: "text", ordinal: 0, text: fence }], created: 1 })
const user = (id: string): RemoteMessageView => ({ kind: "user", id, text: "ask", state: "consumed", created: 2 })
const viewOf = (session: string, prompt: string) => ({ ...createSessionView(session), messages: [assistant("msg_src"), user(prompt), assistant("msg_reply")] })

test("a held source binds only to its exact prompt, Session and device and never to another message's block", () => {
  setAnswerOwner({ accountID: "acct", deviceID: "dev", sessionID: "ses_a" })
  const view = viewOf("ses_a", "msg_prompt")
  const block = answerBlocks("msg_src", 0, fence)[0]!
  attachChip(scenarioChip({ messageID: "msg_src", ordinal: 0, blockID: "b", revision: 1, spec: block.spec }, { x: 5 }))
  holdReplySources(captureReplySources("msg_prompt", view, answerChips(view)))

  expect(replySource(view, "msg_reply", "b")?.values).toEqual({ x: 5 })
  expect(replySource(viewOf("ses_a", "msg_other"), "msg_reply", "b")).toBeUndefined()
  expect(replySource(viewOf("ses_b", "msg_prompt"), "msg_reply", "b")).toBeUndefined()
  expect(replySource(view, "msg_src", "b")).toBeUndefined()
  expect(replySource(view, "msg_reply", "other")).toBeUndefined()
  expect(replySource({ ...view, sourceEpoch: "replacement" }, "msg_reply", "b")).toBeUndefined()
  setAnswerOwner({ accountID: "acct", deviceID: "dev", sessionID: "ses_b" })
  expect(replySource(view, "msg_reply", "b")).toBeUndefined()
  setAnswerOwner({ accountID: "acct", deviceID: "dev2", sessionID: "ses_a" })
  expect(replySource(view, "msg_reply", "b")).toBeUndefined()
  setAnswerOwner(undefined)
})
