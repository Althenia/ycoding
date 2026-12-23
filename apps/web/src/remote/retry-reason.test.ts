import { expect, test } from "bun:test"
import { createSessionView, applySessionEvent, readMessageList } from "./projection"
import { promptUnits } from "./ui/prompt-units"
import { liveStatusLine } from "./ui/unit-status"

test("a Step waiting to retry says why the provider refused it", () => {
  const messages = readMessageList({ data: [
    { id: "msg_ask", type: "user", time: { created: 1_000 }, text: "BUSY429 please answer" },
    { id: "msg_answer", type: "assistant", agent: "god", model: { id: "m", providerID: "p" }, time: { created: 2_000 }, content: [] },
  ] })
  const view = applySessionEvent({ ...createSessionView("ses_a"), status: "running", messages }, { id: "evt_retry", type: "session.retry.scheduled", data: { sessionID: "ses_a", assistantMessageID: "msg_answer", attempt: 3, at: 7_000, error: { type: "provider.rate-limit", message: "Provider is busy: too many concurrent requests" } } }, 3_000)
  const unit = promptUnits(view.messages, "running").at(-1)!
  expect(liveStatusLine(unit, 8_000)).toContain("Provider is busy: too many concurrent requests · retry 3")
})

test("once output resumes after a retry the live line names the new activity, not the old refusal", () => {
  const messages = readMessageList({ data: [
    { id: "msg_ask", type: "user", time: { created: 1_000 }, text: "please answer" },
    { id: "msg_answer", type: "assistant", agent: "god", model: { id: "m", providerID: "p" }, time: { created: 2_000 }, content: [] },
  ] })
  const retried = applySessionEvent({ ...createSessionView("ses_a"), status: "running", messages }, { type: "session.retry.scheduled", data: { sessionID: "ses_a", assistantMessageID: "msg_answer", attempt: 2, at: 7_000, error: { code: "rate_limit", message: "Slow down" } } }, 3_000)
  const resumed = applySessionEvent(retried, { type: "session.text.delta", data: { sessionID: "ses_a", assistantMessageID: "msg_answer", ordinal: 0, delta: "Recovered" } }, 8_000)
  expect(liveStatusLine(promptUnits(retried.messages, "running").at(-1)!, 8_000)).toContain("Slow down · retry 2")
  expect(liveStatusLine(promptUnits(resumed.messages, "running").at(-1)!, 8_000)).toEndWith("Writing the answer")
})
