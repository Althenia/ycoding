import { expect, test } from "bun:test"
import { editConcurrencyLimit } from "./projects"

test("typing a limit into an unlimited Project keeps the typed number", () => {
  const draft = { capped: false, limit: "1", dirty: false }
  const input = { value: "2" }
  const bound = () => { input.value = draft.capped ? draft.limit : "" }
  editConcurrencyLimit(input, {
    capped: value => { draft.capped = value; bound() },
    limit: value => { draft.limit = value; if (draft.capped) bound() },
    dirty: value => { draft.dirty = value },
  })
  expect(draft).toEqual({ capped: true, limit: "2", dirty: true })
  expect(input.value).toBe("2")
})
