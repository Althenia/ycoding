import { expect, test } from "bun:test"
import { parseAnswerLink } from "./answer-link"

test("parses a percent-encoded companion link into the exact block identity", () => {
  expect(parseAnswerLink("#answer=dev_1/ses%2Fa/msg_%C3%A9/2/cooler%20v2")).toEqual({ deviceID: "dev_1", sessionID: "ses/a", messageID: "msg_é", part: 2, blockID: "cooler v2" })
})

test.each([
  ["#answer=dev_1/ses_a/msg_1/cooler"],
  ["#answer=dev_1/ses_a/msg_1/x/cooler"],
  ["#answer=dev_1/ses_a/msg_1/0/"],
  ["#answer=dev_1/ses_a/msg_%G1/0/cooler"],
  ["#session=dev_1/ses_a/msg_1/0/cooler"],
])("rejects %s", hash => {
  expect(parseAnswerLink(hash)).toBeUndefined()
})
