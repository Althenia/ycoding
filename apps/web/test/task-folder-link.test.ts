import { expect, test } from "bun:test"
import { isTaskArtifactPath } from "../src/remote/artifact"

test("a task folder root is a managed link and the shared tasks directory is not", () => {
  expect(isTaskArtifactPath("~/.ycoding/data/tasks/ses_owner/")).toBe(true)
  expect(isTaskArtifactPath("/Users/alice/.ycoding/data/tasks/ses_owner")).toBe(true)
  expect(isTaskArtifactPath("~/.ycoding/data/tasks/ses_owner/report.md")).toBe(true)
  expect(isTaskArtifactPath("~/.ycoding/data/tasks/")).toBe(false)
})
