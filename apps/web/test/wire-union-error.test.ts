import { expect, test } from "bun:test"
import { encodeStrict, PublicEventSchema } from "@ycoding-ai/remote"
import { SessionAdmissionReceiptSchema } from "../../shared/src/protocol/generated/v5/index"
import { readWireMessage, writeWireMessage } from "../src/remote/wire"

const guardrailAsked = {
  id: "evt_1",
  created: 1,
  type: "guardrail.asked",
  data: {
    id: "grq_1",
    rootSessionID: "ses_a",
    sessionID: "ses_a",
    action: "rm -rf build",
    resources: ["build"],
    ruleIDs: ["rule_1"],
    reason: "Deletion",
    standard: true,
  },
}

test("admission receipt kinds and deliveries round-trip without prompt content", () => {
  for (const [type, delivery] of [
    ["user", "steer"],
    ["synthetic", "queue"],
  ]) {
    const receipt = { admittedSeq: 2, id: "msg_receipt", sessionID: "ses_receipt", timeCreated: 10, type, delivery }
    const message = writeWireMessage(SessionAdmissionReceiptSchema, receipt)
    expect(() => encodeStrict(SessionAdmissionReceiptSchema, message)).not.toThrow()
    expect(readWireMessage(SessionAdmissionReceiptSchema, message)).toEqual(receipt)
  }
})

const failureText = (error: unknown): string => {
  if (!(error instanceof Error)) return String(error)
  const nested = error instanceof AggregateError ? error.errors.map(failureText) : []
  return [error.message, ...nested, ...(error.cause === undefined ? [] : [failureText(error.cause)])].join("\n")
}

const encodeFailure = (event: unknown): Error => {
  try {
    writeWireMessage(PublicEventSchema, event)
  } catch (error) {
    if (error instanceof Error) return error
  }
  throw new Error("Expected the event to be rejected")
}

test("a valid domain event encodes through the union and decodes back", () => {
  const message = writeWireMessage(PublicEventSchema, guardrailAsked)
  expect(() => encodeStrict(PublicEventSchema, message)).not.toThrow()
  expect(readWireMessage(PublicEventSchema, message)).toMatchObject({
    type: "guardrail.asked",
    data: { id: "grq_1", ruleIDs: ["rule_1"] },
  })
})

test("a union rejection names the missing required field and the branch that was tried", () => {
  const { ruleIDs: _omitted, ...data } = guardrailAsked.data
  const error = encodeFailure({ ...guardrailAsked, data })
  expect(error.message).toContain("Domain union has no v5 branch")
  const text = failureText(error)
  expect(text).toContain("Missing required domain field: ycoding.v5.PublicEvent_guardrail_asked_data.ruleIDs")
  expect(text).toContain("guardrail_asked")
})

test("a union with no matching branch still reports the generic rejection with its detail attached", () => {
  const error = encodeFailure({ ...guardrailAsked, type: "guardrail.unheard-of" })
  expect(error.message).toContain("Domain union has no v5 branch")
  expect(error.cause).toBeDefined()
})
