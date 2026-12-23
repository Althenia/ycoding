import { expect, test } from "bun:test"
import { toolComponent } from "@ycoding-ai/remote/atelier"
import { capturedPartPatches } from "./presentation/file-change-summary"
import { hasNativeToolDetail } from "./ui/conversation"

const patch = "--- /dev/null\n+++ b/notes.txt\n@@ -0,0 +1 @@\n+hello\n"
const structured = { files: [{ file: "notes.txt", patch, status: "added" }] }

test("a completed write call counts as a captured change", () => {
  const files = capturedPartPatches({ type: "tool", id: "call_1", name: "write", state: { status: "completed", input: {}, structured } })
  expect(files.map((file) => [file.path, file.additions, file.status])).toEqual([["notes.txt", 1, "created"]])
})

test("a write result is shown as file changes", () => {
  expect(toolComponent("write", {}, structured, "")).toMatchObject({ kind: "diff", title: "File changes", text: patch })
})

test("a write call opens its own detail in the conversation", () => {
  expect(hasNativeToolDetail("write")).toBe(true)
  expect(hasNativeToolDetail("shell")).toBe(false)
})
