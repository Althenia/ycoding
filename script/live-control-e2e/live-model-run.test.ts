import { expect, test } from "bun:test"
import { modelRef, verdict, providerRequests, toolTrace } from "./live-model-run"

test("a provider/model:variant selector becomes the Session model reference, with an optional profile", () => {
  expect(modelRef("openai/gpt-6.1-terra-fast:low", undefined)).toEqual({ providerID: "openai", id: "gpt-6.1-terra-fast", variant: "low" })
  expect(modelRef("openai/gpt-6.1-terra-fast:low", "lostq901"))
    .toEqual({ providerID: "openai", id: "gpt-6.1-terra-fast", variant: "low", profile: "lostq901" })
  expect(modelRef("local/canned-planner", undefined)).toEqual({ providerID: "local", id: "canned-planner" })
  expect(() => modelRef("gpt-6.1-terra-fast", undefined)).toThrow("--model must be provider/model[:variant]")
})

test("the request count is the number of model Steps the Session started, per model that answered", () => {
  const log = [
    { type: "session.step.started", data: { sessionID: "ses_a" } },
    { type: "session.step.ended", data: { sessionID: "ses_a" } },
    { type: "session.step.started", data: { sessionID: "ses_a" } },
    { type: "session.synthetic", data: { sessionID: "ses_a" } },
  ].map((event) => `data: ${JSON.stringify(event)}`).join("\n\n")
  const messages = JSON.stringify({ data: [
    { type: "user", text: "change the parallel jobs to six" },
    { type: "assistant", model: { providerID: "openai", id: "gpt-6.1-terra-fast" } },
    { type: "assistant", model: { providerID: "openai", id: "gpt-6.1-terra-fast" } },
  ] })
  expect(providerRequests(log, messages)).toEqual({ steps: 2, models: { "openai/gpt-6.1-terra-fast": 2 } })
})

test("the cycle passes only when the slider reached the spoken value and live control verified it", () => {
  expect(verdict(6, ["ready 1 window 2", "jobs 6"], "verified")).toEqual({ pass: true, problems: [] })
  expect(verdict(6, ["ready 1 window 2", "jobs 6"], "dispatched")).toEqual({ pass: false, problems: ["outcome dispatched, expected verified"] })
  expect(verdict(6, ["ready 1 window 2", "jobs 5"], undefined))
    .toEqual({ pass: false, problems: ["slider never reached 6 (last: jobs 5)", "outcome none, expected verified"] })
})

test("the evidence lists each interaction call the model made with what live control answered", () => {
  const log = [
    { type: "session.tool.called", data: { callID: "c1", input: { operation: "perform", action: { type: "drag", positionPercent: 40 } } } },
    { type: "session.tool.success", data: { callID: "c1", structured: { type: "result", result: { outcome: "refused", reason: "confirmation_required" } } } },
    { type: "session.tool.called", data: { callID: "c2", input: { operation: "confirm", action: { type: "drag", positionPercent: 40 } } } },
    { type: "session.tool.success", data: { callID: "c2", structured: { type: "confirmation_pending" } } },
    { type: "session.tool.called", data: { callID: "c3", input: { operation: "status" } } },
    { type: "session.tool.failed", data: { callID: "c3", type: "tool.execution", message: "Tools are disabled" } },
    { type: "session.step.started", data: {} },
  ].map((event) => `data: ${JSON.stringify(event)}`).join("\n\n")
  expect(toolTrace(log)).toEqual(["perform drag 40% -> refused confirmation_required", "confirm drag 40% -> confirmation_pending", "status -> error Tools are disabled"])
})
