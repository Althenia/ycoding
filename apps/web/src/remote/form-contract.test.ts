import { expect, test } from "bun:test"
import type { FormAssessment, FormFieldAssessment } from "./presentation/contracts"
import { applySessionEvent, createSessionView, readFormAssessment, readForms, type FormView } from "./projection"

test("native form readers retain validation, input hints and multiselect constraints", () => {
  const form = { id: "frm_native", sessionID: "ses_a", title: "Inputs", fields: [
    { key: "name", type: "string", required: true, minLength: 2, maxLength: 20, pattern: "[a-z]+", format: "email", placeholder: "Your email" },
    { key: "tags", type: "multiselect", options: [], custom: true, minItems: 1, maxItems: 3, default: ["first"] },
  ] } satisfies FormView
  expect(readForms([form])).toEqual([form])
})

test("created forms cannot fabricate a request from malformed or other-Session data", () => {
  const view = createSessionView("ses_a")
  for (const form of [null, { id: "frm_other", sessionID: "ses_b", title: "Other", fields: [{key: "x", type: "string"}] }]) {
    expect(applySessionEvent(view, {type: "form.created", data: {form}}, 1).requests).toEqual([])
  }
})

test("one malformed field rejects the form rather than silently dropping an answer requirement", () => {
  expect(readForms([{ id: "frm_bad", sessionID: "ses_a", title: "Bad", fields: [
    {key: "valid", type: "string"}, {key: "unknown", type: "unsupported", required: true},
  ] }])).toEqual([])
})

test("question assessments survive reads and live updates without reviving settled or other-Session forms", () => {
  const assessment = { mode: "yolo" as const, sourceSessionID: "ses_parent", fields: [{ key: "q0", status: "assessed" as const, reason: "One compatible set.",
    grades: [{ choice: "local", confidence: 0.91, evidence: "Fits local-only work." }], recommendation: ["local"],
  }] }
  const form = { id: "frm_assessment", sessionID: "ses_a", title: "Question", fields: [{ key: "q0", type: "string", options: [{ value: "local", label: "Local" }] }], assessment } satisfies FormView
  expect(readForms([form])).toEqual([form])
  const pending = applySessionEvent(createSessionView("ses_a"), { type: "form.created", data: { form: { ...form, assessment: undefined } } }, 1)
  const updated = applySessionEvent(pending, { type: "form.assessed", data: { id: form.id, sessionID: "ses_a", assessment } }, 2)
  expect(updated.requests).toMatchObject([{ kind: "form", form: { assessment } }])
  expect(applySessionEvent(pending, { type: "form.assessed", data: { id: form.id, sessionID: "ses_other", assessment } }, 2)).toEqual(pending)
  const settled = applySessionEvent(updated, { type: "form.replied", data: { id: form.id, sessionID: "ses_a", answer: { q0: "local" } } }, 3)
  expect(applySessionEvent(settled, { type: "form.assessed", data: { id: form.id, sessionID: "ses_a", assessment } }, 4).requests).toEqual([])
})

test("assessment readers reject malformed bounded grades rather than displaying invented values", () => {
  const grade = { choice: "a", confidence: 0.9, evidence: "Reported evidence." }
  const field: FormFieldAssessment = { key: "q0", status: "assessed", reason: "Supported.", grades: [grade], recommendation: ["a"] }
  const assessment: FormAssessment = { mode: "approve_for_me", sourceSessionID: "ses_source", fields: [field] }
  for (const invalid of [null, { ...assessment, mode: "enabled" }, { ...assessment, sourceSessionID: 42 },
    ...[{ ...field, status: "allowed" }, { ...field, reason: " " }, { ...field, reason: "x".repeat(501) }, { ...field, grades: {} }, { ...field, recommendation: [1] },
      ...[-0.1, 1.1, Infinity, NaN].map(confidence => ({ ...field, grades: [{ ...grade, confidence }] })),
      ...["", " ", "x".repeat(501)].map(evidence => ({ ...field, grades: [{ ...grade, evidence }] })),
    ].map(field => ({ ...assessment, fields: [field] })),
  ]) expect(readFormAssessment(invalid)).toBeUndefined()
  expect(readFormAssessment(assessment)).toEqual(assessment)
})

