import { expect, test } from "bun:test"
import { readBranchHeads, readRevisionDiff } from "./revision-diff"

test("a working diff result becomes one row per file and keeps an omitted patch unavailable", () => {
  const files = readRevisionDiff({ data: [
    { file: "src/new.ts", patch: "@@ -0,0 +1 @@\n+a", additions: 1, deletions: 0, status: "added" },
    { file: "big.bin", patch: "", additions: 0, deletions: 0, status: "modified" },
  ] }, "working")
  expect(files).toEqual([
    { placementMessageID: "working", path: "src/new.ts", additions: 1, deletions: 0, status: "created",
      files: [{ path: "src/new.ts", additions: 1, deletions: 0, status: "created", diff: "@@ -0,0 +1 @@\n+a" }] },
    { placementMessageID: "working", path: "big.bin", additions: 0, deletions: 0, status: "modified",
      files: [{ path: "big.bin", additions: 0, deletions: 0, status: "modified", diff: "", unavailable: true }] },
  ])
})

test("a diff or branch result with a missing field is rejected", () => {
  expect(readRevisionDiff({ data: [{ file: "a", additions: 0, deletions: 0, status: "modified" }] }, "branch")).toBeUndefined()
  expect(readRevisionDiff({}, "branch")).toBeUndefined()
  expect(readBranchHeads({ data: { current: "feature", default: "main" } })).toEqual({ current: "feature", default: "main" })
  expect(readBranchHeads({ data: {} })).toEqual({})
  expect(readBranchHeads(undefined)).toBeUndefined()
})
