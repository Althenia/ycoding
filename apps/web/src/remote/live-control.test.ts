import { expect, test } from "bun:test"
import { readInteractionStatus } from "./interaction-control"
import { boardLive } from "./live-control"
import { applySessionEvent, classifySyntheticNotice, createSessionView, isDotSteerSynthetic, readMessageList, transcriptMessageVisible, type RemoteMessageView } from "./projection"
import { boardLayout } from "./ui/board-model"
import { promptUnits } from "./ui/prompt-units"
import { swimlanes } from "./ui/timeline-model"

const generation = "cf3aa01e-85ca-42fd-af3a-dd706075cb34"
const t0 = 1_000_000
const fact = (kind: string, extra: Record<string, unknown> = {}) =>
  ({ kind, generation, intent: 2, time: t0 + 1_000, control: "attended", summary: "Parallel jobs slider", ...extra })
const synthetic = (id: string, liveControl: Record<string, unknown>): RemoteMessageView =>
  ({ kind: "synthetic", id, text: "Live control", description: "Live control", metadata: { liveControl }, created: liveControl.time as number })

test("a live-control fact is a concise transcript notice, never a steer prompt", () => {
  const live = applySessionEvent(createSessionView("ses_a"), { type: "session.synthetic", id: "msg_fact", data: { sessionID: "ses_a", text: "Correction accepted", description: "Live control", metadata: { liveControl: fact("correction", { source: "typed", anchor: { messageID: "msg_prompt" } }) } } }, t0).messages[0]!
  expect(isDotSteerSynthetic(live)).toBe(false)
  expect(classifySyntheticNotice(live)).toEqual({ kind: "liveControl", label: "Live control · Typed correction", summary: "Parallel jobs slider", state: "done" })
  const hydrated = readMessageList({ data: [{ id: "msg_fact", type: "synthetic", text: "Outcome", description: "Live control", metadata: { liveControl: fact("outcome", { outcome: "dispatched" }) }, time: { created: 1 } }] })
  expect(classifySyntheticNotice(hydrated[0]!)).toEqual({ kind: "liveControl", label: "Live control · Sent, not yet verified", summary: "Parallel jobs slider", state: "waiting" })
  const invalid = synthetic("msg_bad", fact("replay"))
  expect(classifySyntheticNotice(invalid)).toBeUndefined()
  expect(isDotSteerSynthetic(invalid)).toBe(false)
  expect(transcriptMessageVisible(invalid)).toBe(false)
  expect(transcriptMessageVisible(live)).toBe(true)
  const messages: readonly RemoteMessageView[] = [
    { kind: "user", id: "u1", text: "Find the build settings", state: "consumed", created: t0 },
    synthetic("f1", fact("instruction", { source: "spoken" })),
  ]
  expect(promptUnits(messages).map((unit) => unit.messageIDs)).toEqual([["u1", "f1"]])
})

test("Timeline keeps offered, dispatched and verified live-control facts distinct and read-only", () => {
  const messages: readonly RemoteMessageView[] = [
    { kind: "user", id: "u1", text: "Find the build settings", state: "consumed", created: t0 },
    synthetic("f1", fact("instruction", { source: "spoken", time: t0 + 100 })),
    synthetic("f2", fact("approval", { time: t0 + 200 })),
    synthetic("f3", fact("outcome", { outcome: "dispatched", time: t0 + 300 })),
    synthetic("f4", fact("outcome", { outcome: "verified", time: t0 + 400 })),
    synthetic("f5", fact("pause", { reason: "user_takeover", time: t0 + 500 })),
    synthetic("f6", fact("termination", { scope: "control", reason: "stopped", time: t0 + 600 })),
  ]
  const nodes = swimlanes({ units: promptUnits(messages), messages, tasks: [], changes: [], gates: [] }).nodes.slice(1)
  expect(nodes.map((node) => [node.kind, node.label, node.state, node.messageID, node.at])).toEqual([
    ["control", "Live control · Spoken instruction", "done", "f1", 100],
    ["control", "Live control · Approved on the Mac", "done", "f2", 200],
    ["control", "Live control · Sent, not yet verified", "waiting", "f3", 300],
    ["control", "Live control · Verified", "done", "f4", 400],
    ["control", "Live control · Paused · Stepped back", "waiting", "f5", 500],
    ["control", "Live control · Stopped control", "interrupted", "f6", 600],
  ])
  expect(nodes.every((node) => node.summary === "Parallel jobs slider")).toBe(true)
})

test("Board shows one live task on its anchored prompt with target, step and pending decisions", () => {
  const messages: readonly RemoteMessageView[] = [
    { kind: "user", id: "u1", text: "Find the build settings", state: "consumed", created: t0 },
    { kind: "assistant", id: "a1", created: t0 + 10, parts: [{ kind: "text", ordinal: 0, text: "Looking." }] },
    { kind: "user", id: "u2", text: "Unrelated question", state: "consumed", created: t0 + 20 },
  ]
  const status = readInteractionStatus({
    state: "paused", platform: "macos", generation, label: "Selected macOS window", reason: "user_takeover", control: "attended", machine: "Build Mac",
    task: { intent: 3, step: "drag 40%", outcome: "offered", anchor: { messageID: "u1", agent: "zeus" }, pendingDecisions: 1 },
  })
  if (!status) throw new Error("status")
  const live = boardLive(status, "Fallback")
  expect(live).toEqual({
    anchorMessageID: "u1", state: "paused",
    label: "macOS control paused · Selected macOS window · Work with me · Stepped back",
    machine: "Controlling Build Mac", detail: "Step drag 40% · Offered · 1 decision pending on the Mac",
  })
  const board = boardLayout({ units: promptUnits(messages), tasks: [], changes: [], gates: [], olderHistory: false, live })
  const sheets = board.groups.flatMap((group) => group.lanes.flatMap((lane) => lane.sheets.map((sheet) => [group.id, sheet.kind, sheet.id])))
  expect(sheets.filter(([, kind]) => kind === "live")).toEqual([["u1", "live", "live:u1"]])
  expect(board.links.some((link) => link.to === "live:u1" && link.from === "agent:u1")).toBe(true)
  expect(boardLive(readInteractionStatus({ state: "stopped", platform: "macos", generation, reason: "stopped", cleanup: "complete" })!, "Fallback")).toBeUndefined()
  const unanchored = boardLayout({ units: promptUnits(messages), tasks: [], changes: [], gates: [], olderHistory: false, live: { ...live!, anchorMessageID: undefined } })
  expect(unanchored.groups.flatMap((group) => group.lanes.flatMap((lane) => lane.sheets)).filter((sheet) => sheet.kind === "live").map((sheet) => sheet.id)).toEqual(["live:u2"])
})
