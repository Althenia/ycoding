import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { revertReport, undoRefusal } from "../presentation/revert-report"
import { applySessionEvent, createSessionView, readSnapshot } from "../projection"
import { ChangesRestore } from "./changes-restore"

const session = { id: "ses_a", projectID: "prj_a", title: "A", location: { directory: "/w" }, cost: 0,
  tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, time: { created: 1, updated: 1 } }
const skipped = [{ file: "big.bin", reason: "it was changed after the turn, so it was kept" }]
const revert = { messageID: "msg_2", files: [{ file: "src/a.ts", patch: "", additions: 1, deletions: 0, status: "modified" }], skipped }

test("an Undo or Redo result names every restored and every kept file", () => {
  expect(revertReport("undone", ["src/a.ts"], skipped)).toBe(
    "Undone: src/a.ts. Not restored: big.bin (it was changed after the turn, so it was kept).",
  )
  expect(revertReport("redone", ["src/a.ts", "b"], [])).toBe("Redone: src/a.ts, b.")
  expect(revertReport("redone", [], skipped)).toBe(
    "Nothing was redone. Not restored: big.bin (it was changed after the turn, so it was kept).",
  )
  expect(revertReport("undone", [], [])).toBe("Conversation undone. No files changed.")
})

test("a staged Undo keeps its kept files after reload and after the live event", () => {
  const expected = { messageID: "msg_2", files: ["src/a.ts"], skipped }
  expect(readSnapshot({ session: { ...session, revert }, messages: [] })?.revert).toEqual(expected)
  const staged = applySessionEvent(createSessionView("ses_a"), { type: "session.revert.staged", data: { sessionID: "ses_a", revert } }, 1)
  expect(staged.revert).toEqual(expected)
})

test("a turn whose snapshot failed carries the reason after reload and after the live event", () => {
  const reason = "the folder is not a Git repository"
  const loaded = readSnapshot({ session, messages: [
    { id: "msg_3", type: "assistant", content: [], time: { created: 1 }, snapshot: { unavailable: reason } },
  ] })
  expect(loaded?.messages[0]).toMatchObject({ snapshotUnavailable: reason })
  const live = applySessionEvent(createSessionView("ses_a"), { type: "session.step.ended",
    data: { sessionID: "ses_a", assistantMessageID: "msg_3", finish: "stop", snapshotUnavailable: reason } }, 1)
  expect(live.messages[0]).toMatchObject({ snapshotUnavailable: reason })
})

test("the Restore pane lists the files an Undo did not restore with their reasons", () => {
  const html = renderToString(() => (
    <ChangesRestore availability="available" staged={{ messageID: "msg_2", label: "Turn 1", files: ["src/a.ts"], skipped }} />
  ))
  expect(html).toContain("Not restored")
  expect(html).toContain("big.bin")
  expect(html).toContain("it was changed after the turn, so it was kept")
})

test("Undo is not offered when no covered turn has a snapshot, and stays offered when one does", () => {
  const off = { kind: "assistant", id: "msg_3", snapshotUnavailable: "snapshots are turned off" }
  const saved = { kind: "assistant", id: "msg_5" }
  const refusal = "Undo is not available for this turn: snapshots are turned off. Nothing was changed."
  expect(undoRefusal([off], ["msg_3"])).toBe(refusal)
  expect(undoRefusal([saved, off], [])).toBe(refusal)
  expect(undoRefusal([off, saved], ["msg_3", "msg_5"])).toBeUndefined()
  expect(undoRefusal([], [])).toBeUndefined()
})
