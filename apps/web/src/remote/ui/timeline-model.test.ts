import { describe, expect, test } from "bun:test"
import type { AssistantPart, RemoteMessageView } from "../projection"
import { promptUnits } from "./prompt-units"
import { relativeStamp, riverSegments, swimlanes, timelineLive } from "./timeline-model"

const t0 = 1_000_000
const tool = (callID: string, name: string, status: "completed" | "running" | "failed", started: number, extra: Partial<Extract<AssistantPart, { kind: "tool" }>> = {}): AssistantPart =>
  ({ kind: "tool", callID, name, status, content: [], started, ...(status === "running" ? {} : { completed: started + 5_000 }), ...extra })
const subagent = (callID: string, sessionID: string, status: "completed" | "running", started: number, completed?: number): AssistantPart =>
  ({ kind: "tool", callID, name: "subagent", status, content: [], input: { agent: "researcher", description: `Audit ${sessionID}` }, structured: { sessionID, status }, started, ...(completed === undefined ? {} : { completed }) })

const messages: readonly RemoteMessageView[] = [
  { kind: "user", id: "u1", text: "Check the transports", state: "consumed", created: t0 },
  { kind: "assistant", id: "a1", agent: "YCoding Agent", created: t0 + 1_000, parts: [
    tool("read", "read", "completed", t0 + 2_000),
    tool("patch", "apply_patch", "completed", t0 + 4_000, { input: { path: "src/reconnect.rs" } }),
    subagent("sa", "ses_a", "completed", t0 + 10_000, t0 + 70_000),
    subagent("sb", "ses_b", "running", t0 + 12_000),
    { kind: "text", ordinal: 5, text: "Both audits are underway.\nMore below." },
  ] },
  { kind: "shell", id: "sh1", shellID: "sh1", command: "cargo test", status: "exited", exit: 0, created: t0 + 90_000 },
]

const unit = () => promptUnits(messages, "running")[0]!

describe("Timeline swimlanes", () => {
  test("tool actions are distinct without exposing command arguments, paths or unreported timings", () => {
    const events: readonly RemoteMessageView[] = [messages[0]!, { kind: "assistant", id: "work", created: t0, parts: [
      tool("a", "shell", "completed", t0, { input: { command: "cargo test --token PRIVATE" }, ran: t0 + 3000 }),
      tool("b", "shell", "running", t0 + 6000, { input: { command: "PRIVATE=abcd custom" } }),
      tool("c", "edit", "failed", t0 + 7000, { input: { path: "PRIVATE" }, error: "PRIVATE" }),
    ] }, { kind: "shell", id: "d", shellID: "d", created: t0 + 13000, command: "git status PRIVATE", status: "exited", exit: 1 }]
    const result = swimlanes({ unit: promptUnits(events, "idle")[0]!, messages: events, tasks: [], changes: [], gates: [] })
    expect(result.nodes.map((node) => [node.label, node.summary, node.state])).toEqual([
      ["Run tests", "Tool 1 · Shell · 2s", "done"],
      ["Run command", "Tool 2 · Shell", "running"],
      ["Edit file", "Tool 3 · 5s", "failed"],
      ["Check working tree", "Tool 4 · Shell · exit 1", "failed"],
    ])
  })

  test("completed shell calls report real process outcomes without accepting unrelated or malformed metadata", () => {
    const events: readonly RemoteMessageView[] = [messages[0]!, { kind: "assistant", id: "work", created: t0, parts: [
      tool("a", "shell", "completed", t0, { structured: { exit: 0 } }),
      tool("b", "shell", "completed", t0, { structured: { exit: 2 } }),
      tool("c", "shell", "completed", t0, { structured: { timeout: true } }),
      tool("d", "shell", "completed", t0, { structured: { memoryLimit: true, exit: 137 } }),
      tool("e", "edit", "completed", t0, { structured: { exit: 1, timeout: true } }),
      tool("f", "shell", "completed", t0, { structured: { exit: "PRIVATE", memoryLimit: "false", timeout: false } }),
    ] }]
    const result = swimlanes({ unit: promptUnits(events, "idle")[0]!, messages: events, tasks: [], changes: [], gates: [] })
    expect(result.nodes.map((node) => [node.summary, node.state])).toEqual([
      ["Tool 1 · Shell · 5s · exit 0", "done"],
      ["Tool 2 · Shell · 5s · exit 2", "failed"],
      ["Tool 3 · Shell · 5s · timed out", "failed"],
      ["Tool 4 · Shell · 5s · memory limit · exit 137", "failed"],
      ["Tool 5 · 5s", "done"],
      ["Tool 6 · Shell · 5s", "done"],
    ])
  })

  const lanes = () => swimlanes({
    unit: unit(),
    messages,
    tasks: [{ sessionID: "ses_a", state: "completed", agent: "researcher" }, { sessionID: "ses_b", state: "running", agent: "researcher" }],
    changes: [{ placementMessageID: "a1", files: [{ path: "src/reconnect.rs", additions: 4, deletions: 1 }] }],
    gates: [{ key: "q1", kind: "subagent_question", title: "Subagent question", sessionID: "ses_b" }],
  })

  test("each subagent forks its own lane, a settled one merges back, a running one stays open to the end", () => {
    const result = lanes()
    expect(result.nodes.map((node) => [node.kind, node.column])).toEqual([
      ["tool", 0], ["fork", 0], ["fork", 0], ["reply", 0], ["artifact", 0], ["merge", 0], ["tool", 0], ["gate", 2],
    ])
    const [root, first, second] = result.lanes
    expect(root).toMatchObject({ id: "root", column: 0, from: 0, to: 7, state: "running" })
    expect(first).toMatchObject({ id: "ses_a", column: 1, from: 1, to: 5, merged: true, state: "done" })
    expect(second).toMatchObject({ id: "ses_b", column: 2, from: 2, to: 7, merged: false, state: "running" })
    expect(result.running).toBe(true)
  })

  test("exploration calls stay out, times read from the unit start, and nothing is invented for untimed events", () => {
    const result = lanes()
    expect(result.nodes.some((node) => node.id === "tool:read")).toBe(false)
    expect(result.nodes.find((node) => node.id === "tool:patch")?.at).toBe(4_000)
    expect(result.nodes.find((node) => node.kind === "gate")?.at).toBeUndefined()
    expect(result.nodes.find((node) => node.kind === "reply")).toMatchObject({ label: "YCoding Agent", summary: "Both audits are underway.", messageID: "a1" })
    expect(relativeStamp(4_000)).toBe("+0:04")
    expect(relativeStamp(100_000)).toBe("+1:40")
    expect(relativeStamp(3_725_000)).toBe("+1:02:05")
  })

  test("a lane column frees after its merge and the next fork reuses it", () => {
    const sequential: readonly RemoteMessageView[] = [
      messages[0]!,
      { kind: "assistant", id: "a2", created: t0 + 1_000, parts: [subagent("x", "ses_x", "completed", t0 + 2_000, t0 + 3_000), subagent("y", "ses_y", "completed", t0 + 5_000, t0 + 6_000)] },
    ]
    const result = swimlanes({ unit: promptUnits(sequential, "idle")[0]!, messages: sequential, tasks: [], changes: [], gates: [] })
    expect(result.lanes.slice(1).map((lane) => [lane.id, lane.column, lane.from, lane.to])).toEqual([["ses_x", 1, 0, 1], ["ses_y", 1, 2, 3]])
  })
})

describe("Timeline river", () => {
  test("segments are proportional to reported durations, equal otherwise, and the newest waits on a pending decision", () => {
    const units = promptUnits([
      { kind: "user", id: "p1", text: "One", state: "consumed", created: t0 },
      { kind: "assistant", id: "r1", parts: [], created: t0 + 1_000, completed: t0 + 60_000 },
      { kind: "user", id: "p2", text: "Two", state: "consumed", created: t0 + 120_000 },
      { kind: "assistant", id: "r2", parts: [], created: t0 + 121_000 },
    ], "running")
    const segments = riverSegments(units, true, t0 + 150_000)
    expect(segments.map((segment) => [segment.label, segment.state, segment.weight])).toEqual([["One", "done", 60_000], ["Two", "waiting", 30_000]])
    const unknown = riverSegments(promptUnits([{ kind: "user", id: "p", text: "Lost", state: "consumed", created: t0 }], "idle"), false, t0)
    expect(unknown.map((segment) => [segment.weight, segment.duration])).toEqual([[1, undefined]])
  })

  test("a running or waiting unit's share stops at 1.5 times the median finished unit and is marked capped", () => {
    const units = promptUnits([
      { kind: "user", id: "p1", text: "One", state: "consumed", created: t0 },
      { kind: "assistant", id: "r1", parts: [], created: t0 + 1_000, completed: t0 + 10_000 },
      { kind: "user", id: "p2", text: "Two", state: "consumed", created: t0 + 20_000 },
      { kind: "assistant", id: "r2", parts: [], created: t0 + 21_000, completed: t0 + 50_000 },
      { kind: "user", id: "p3", text: "Three", state: "consumed", created: t0 + 60_000 },
      { kind: "assistant", id: "r3", parts: [], created: t0 + 61_000, completed: t0 + 61_500 },
      { kind: "user", id: "p4", text: "Four", state: "consumed", created: t0 + 70_000 },
      { kind: "assistant", id: "r4", parts: [], created: t0 + 71_000 },
    ], "running")
    const segments = riverSegments(units, true, t0 + 900_000)
    expect(segments.map((segment) => [segment.state, segment.weight, segment.capped])).toEqual([["done", 10_000, false], ["done", 30_000, false], ["done", 1_500, false], ["waiting", 15_000, true]])
    expect(segments.at(-1)?.duration).toBe(830_000)
    const short = riverSegments(units, false, t0 + 75_000)
    expect(short.at(-1)).toMatchObject({ state: "running", weight: 5_000, capped: false })
  })

  test("loops run only while visible and something runs or waits", () => {
    expect(timelineLive({ visible: true, running: true, waiting: false })).toBe(true)
    expect(timelineLive({ visible: true, running: false, waiting: true })).toBe(true)
    expect(timelineLive({ visible: true, running: false, waiting: false })).toBe(false)
    expect(timelineLive({ visible: false, running: true, waiting: true })).toBe(false)
  })
})
