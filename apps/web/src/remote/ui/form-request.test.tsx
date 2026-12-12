import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { FormAssessment } from "./form-request"

const provenance = ["automatically answered", "answered by", "answered via", "answer source", "Dots delegation", "coordinator", "Goal agent", "native Dots"]

test("a Form without a pending assessment renders no answer provenance", () => {
  expect(renderToString(() => <FormAssessment value={undefined} />)).toBe("")
})

test("a pending assessment keeps its pending cues and names no answer source", () => {
  const html = renderToString(() => <FormAssessment grades value={{ mode: "auto", sourceSessionID: "ses_parent", fields: [{ key: "q0", status: "assessed", reason: "The narrower scope is supported.", recommendation: ["Active only"], grades: [{ choice: "Active only", confidence: 0.9, evidence: "Only the active Session needs a refresh." }] }] }} />)
  for (const cue of ["Answers Auto", "Assessed", "awaiting an authorized client decision", "Recommended: Active only", "confidence 0.9"]) expect(html).toContain(cue)
  for (const label of provenance) expect(html).not.toContain(label)
})

test("the transcript shows a settled question's answer without its assessment or answer source", async () => {
  const conversation = await Bun.file(new URL("./conversation.tsx", import.meta.url)).text()
  expect(conversation).toContain("<Show when={!answered()}><FormAssessment")
  expect(conversation).not.toMatch(/structured\?\.source|structured\?\.automatic/)
})
