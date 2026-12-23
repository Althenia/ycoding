import { expect, test } from "bun:test"
import { requireSession, validRemoteInput } from "../src/remote/index"
import { prepareRemoteRequest } from "../src/remote/wire"

test("diff and undo operations are Session-scoped and never carry a Location", () => {
  for (const operation of ["vcs.branch", "vcs.diff", "session.revert.stage", "session.revert.clear"] as const)
    expect(requireSession(operation)).toBe(true)
  expect(validRemoteInput("vcs.branch", undefined)).toBe(true)
  expect(validRemoteInput("vcs.branch", { location: { directory: "/w" } })).toBe(false)
  expect(validRemoteInput("vcs.diff", { mode: "working", context: 3 })).toBe(true)
  expect(validRemoteInput("vcs.diff", { mode: "branch", location: { directory: "/w" } })).toBe(false)
  expect(validRemoteInput("session.revert.stage", { messageID: "msg_a", staged: "" })).toBe(true)
  expect(validRemoteInput("session.revert.stage", { messageID: "msg_a", staged: "other" })).toBe(false)
  expect(validRemoteInput("session.revert.clear", { staged: "msg_a" })).toBe(true)
  expect(validRemoteInput("session.revert.clear", { staged: "" })).toBe(false)
})

test("diff and undo requests encode for one Session", () => {
  for (const [operation, input] of [
    ["vcs.branch", undefined],
    ["vcs.diff", { mode: "branch", context: 3 }],
    ["session.revert.stage", { messageID: "msg_a", staged: "" }],
    ["session.revert.clear", { staged: "msg_a" }],
  ] as const) {
    const prepared = prepareRemoteRequest(operation, { sessionID: "ses_a", ...(input === undefined ? {} : { input }) })
    expect(prepared.scope.target.case).toBe("session")
  }
})
