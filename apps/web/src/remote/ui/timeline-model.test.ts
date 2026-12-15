import { describe, expect, test } from "bun:test"
import { createRoot, createSignal } from "solid-js"
import type { AssistantPart, RemoteMessageView } from "../projection"
import { promptUnits } from "./prompt-units"
import { createTimelineHistory } from "./timeline"
import { historyKey, historyMatches, relativeStamp, swimlanes, timelineLive, timelineScrollTarget } from "./timeline-model"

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

describe("Timeline swimlanes", () => {
  test("history separates two messages that reuse a local call ID and rejects a genuinely ambiguous event", () => {
    const nodes = ["first", "second"].map(messageID => ({ id: "tool:check", label: "Tests", unitID: "u", messageID, column: 0, kind: "tool", state: "done" } as const))
    const range = { from: historyKey(nodes[0]!), through: historyKey(nodes[1]!), filter: "all" } as const
    expect(historyMatches(nodes, range).events).toEqual(nodes)
    expect(historyMatches([...nodes, nodes[1]!], range).events).toEqual([])
  })
  test("Timeline orders untimed work by its recording, not a parallel child's future return", () => {
    const events: readonly RemoteMessageView[] = [messages[0]!,
      { kind: "assistant", id: "launch", created: t0, parts: [subagent("fork", "child", "completed", t0, t0 + 9000)] },
      { kind: "assistant", id: "work", created: t0 + 1000, completed: t0 + 3000, parts: [
        tool("edit", "edit", "completed", t0, { started: undefined, completed: undefined }),
        { kind: "text", ordinal: 0, text: "Updated." },
      ] },
    ]
    const result = swimlanes({ units: promptUnits(events), messages: events, tasks: [], changes: [], gates: [] })
    expect(result.nodes.map(node => node.id)).toEqual(["prompt:u1", "fork:fork", "tool:edit", "reply:work:0", "merge:fork"])
    expect(result.nodes[2]?.at).toBeUndefined()
  })

  test("Timeline keeps untimed work in its Step and separates reply failures from tool outcomes", () => {
    const events: readonly RemoteMessageView[] = [messages[0]!,
      { kind: "assistant", id: "work", created: t0, completed: t0 + 5000, parts: [
        tool("check", "shell", "completed", t0, { structured: { exit: 1 } }),
        { kind: "text", ordinal: 0, text: "The check failed." },
      ] },
      { kind: "assistant", id: "retry", created: t0 + 6000, error: "Provider unavailable", parts: [
        tool("recheck", "shell", "completed", t0, { started: undefined, completed: undefined, structured: { exit: 0 } }),
      ] },
    ]
    const result = swimlanes({ units: promptUnits(events), messages: events, tasks: [], changes: [], gates: [] })
    expect(result.nodes.slice(1).map(node => [node.id, node.state, node.at])).toEqual([
      ["tool:check", "failed", 0], ["reply:work:0", "done", 5000], ["tool:recheck", "done", undefined], ["reply:retry:error", "failed", undefined],
    ])
  })

  test("Timeline does not turn unknown or still running calls into settled outcomes", () => {
    const events: readonly RemoteMessageView[] = [messages[0]!, { kind: "assistant", id: "work", created: t0, parts: [
      tool("unknown", "edit", "completed", t0, { status: "unknown" }),
      tool("live", "shell", "completed", t0, { structured: { status: "running" } }),
      tool("ordinary", "edit", "completed", t0, { structured: { status: "running" } }),
    ] }]
    const result = swimlanes({ units: promptUnits(events), messages: events, tasks: [], changes: [], gates: [] })
    expect(result.nodes.slice(1).map(node => node.state)).toEqual(["interrupted", "running", "done"])
  })
  test("tool actions are distinct without exposing command arguments, paths or unreported timings", () => {
    const events: readonly RemoteMessageView[] = [messages[0]!, { kind: "assistant", id: "work", created: t0, parts: [
      tool("a", "shell", "completed", t0, { input: { command: "cargo test --token PRIVATE" }, ran: t0 + 3000 }),
      tool("b", "shell", "running", t0 + 6000, { input: { command: "PRIVATE=abcd custom" } }),
      tool("c", "edit", "failed", t0 + 7000, { input: { path: "PRIVATE" }, error: "PRIVATE" }),
    ] }, { kind: "shell", id: "d", shellID: "d", created: t0 + 13000, command: "git status PRIVATE", status: "exited", exit: 1 }]
    const result = swimlanes({ units: promptUnits(events, "idle"), messages: events, tasks: [], changes: [], gates: [] })
    expect(result.nodes.filter(node => node.check).map(node => node.id)).toEqual(["tool:a"])
    expect(result.nodes.filter(node => node.kind === "tool").map((node) => [node.label, node.summary, node.state])).toEqual([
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
    const result = swimlanes({ units: promptUnits(events, "idle"), messages: events, tasks: [], changes: [], gates: [] })
    expect(result.nodes.filter(node => node.kind === "tool").map((node) => [node.summary, node.state])).toEqual([
      ["Tool 1 · Shell · 5s · exit 0", "done"],
      ["Tool 2 · Shell · 5s · exit 2", "failed"],
      ["Tool 3 · Shell · 5s · timed out", "failed"],
      ["Tool 4 · Shell · 5s · memory limit · exit 137", "failed"],
      ["Tool 5 · 5s", "done"],
      ["Tool 6 · Shell · 5s", "done"],
    ])
  })

  const lanes = () => swimlanes({
    units: promptUnits(messages, "running"),
    messages,
    tasks: [{ sessionID: "ses_a", state: "completed", agent: "researcher" }, { sessionID: "ses_b", state: "running", agent: "researcher" }],
    changes: [{ placementMessageID: "a1", files: [{ path: "src/reconnect.rs", additions: 4, deletions: 1 }] }],
    gates: [{ key: "q1", kind: "subagent_question", title: "Subagent question", sessionID: "ses_b" }],
  })

  test("each subagent forks its own lane, a settled one merges back, a running one stays open to the end", () => {
    const result = lanes()
    expect(result.nodes.map((node) => [node.kind, node.column])).toEqual([
      ["prompt", 0], ["tool", 0], ["fork", 0], ["fork", 0], ["reply", 0], ["artifact", 0], ["merge", 0], ["tool", 0], ["gate", 2],
    ])
    const [root, first, second] = result.lanes
    expect(root).toMatchObject({ id: "root", column: 0, from: 0, to: 8, state: "running" })
    expect(first).toMatchObject({ id: "fork:sa", column: 1, from: 2, to: 6, merged: true, state: "done" })
    expect(second).toMatchObject({ id: "fork:sb", column: 2, from: 3, to: 8, merged: false, state: "running" })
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
    const result = swimlanes({ units: promptUnits(sequential, "idle"), messages: sequential, tasks: [], changes: [], gates: [] })
    expect(result.lanes.slice(1).map((lane) => [lane.id, lane.column, lane.from, lane.to])).toEqual([["fork:x", 1, 1, 2], ["fork:y", 1, 3, 4]])
  })
})

describe("continuous Timeline", () => {
  test("all prompts and events share a thread, including prompts without replies and an earlier child still waiting", () => {
    const events: readonly RemoteMessageView[] = [...messages,
      { kind: "user", id: "u2", text: "Next", state: "consumed", created: t0 + 100_000 },
      { kind: "user", id: "u3", text: "Last", state: "consumed", created: t0 + 110_000 },
      { kind: "assistant", id: "a3", created: t0 + 111_000, parts: [tool("z", "edit", "running", t0 + 112_000)] },
    ]
    const result = swimlanes({ units: promptUnits(events, "running"), messages: events, tasks: [], changes: [], gates: [{ key: "q", kind: "permission", title: "Permission", sessionID: "ses_b" }] })
    expect(result.nodes.filter(node => node.kind === "prompt").map(node => node.messageID)).toEqual(["u1", "u2", "u3"])
    expect(result.nodes.slice(-4).map(node => node.kind)).toEqual(["prompt", "prompt", "tool", "gate"])
    expect(result.nodes.at(-2)).toMatchObject({ unitID: "u3", messageID: "a3", at: 2000, summary: "Tool 1" })
    expect(result.nodes.at(-1)).toMatchObject({ gateKey: "q", column: 2 })
    expect(result.lanes[0]).toMatchObject({ from: 0, to: result.nodes.length - 1 })
  })

  test("forks lanes for active pre-compaction subagents whose launch tool is outside the resident window", () => {
    const compacted: readonly RemoteMessageView[] = [
      { kind: "assistant", id: "a_post", created: t0 + 2_000, parts: [tool("t1", "shell", "completed", t0 + 2_100, { completed: t0 + 2_200 })] },
    ]
    const tasks = [
      { sessionID: "ses_r1", agent: "zeus", description: "Worker 1", state: "running", startedAt: t0 + 400, updatedAt: t0 + 500 },
      { sessionID: "ses_old", agent: "zeus", description: "Old", state: "completed", startedAt: t0 + 100, updatedAt: t0 + 200 },
    ]
    const result = swimlanes({ units: promptUnits(compacted, "running"), messages: compacted, tasks, changes: [], gates: [] })
    expect(result.nodes.filter((node) => node.kind === "fork").map((node) => node.sessionID)).toEqual(["ses_r1"])
    expect(result.lanes.map((lane) => lane.id)).toEqual(["root", "fork:ses_r1"])
  })

  test("loops run only while visible and something runs or waits", () => {
    expect(timelineLive({ visible: true, running: true, waiting: false })).toBe(true)
    expect(timelineLive({ visible: true, running: false, waiting: true })).toBe(true)
    expect(timelineLive({ visible: true, running: false, waiting: false })).toBe(false)
    expect(timelineLive({ visible: false, running: true, waiting: true })).toBe(false)
  })
})

describe("Timeline history inspection", () => {
  const history: readonly RemoteMessageView[] = [messages[0]!, {
    kind: "assistant", id: "work", created: t0, parts: [
      tool("before", "shell", "completed", t0, { input: { command: "bun test" }, structured: { exit: 0 } }),
      tool("edit", "edit", "completed", t0 + 6_000),
      tool("after", "shell", "completed", t0 + 12_000, { input: { command: "bun test" }, structured: { exit: 1 } }),
    ],
  }]
  const graph = swimlanes({ units: promptUnits(history), messages: history, tasks: [], gates: [{ key: "q", kind: "question", title: "Question" }],
    changes: [{ placementMessageID: "work", files: [{ path: "src/page.ts", additions: 2, deletions: 1 }] }] })
  const first = graph.nodes.find(node => node.id === "tool:before")!
  const last = graph.nodes.find(node => node.id === "tool:after")!
  const range = { from: historyKey(first), through: historyKey(last), filter: "checks" } as const

  test("Timeline rejects pending gates as range endpoints even while they remain visible", () => {
    expect(historyMatches(graph.nodes, { ...range, through: historyKey(graph.nodes.at(-1)!) })).toEqual({ events: [], error: "Range unavailable. Choose another endpoint or return to live." })
  })

  test("inspection revalidates the exact choice against the active range, filter and source", () => createRoot(dispose => {
    const [scope, setScope] = createSignal("session/source")
    const state = createTimelineHistory(scope)
    state.toggle(graph.nodes)
    state.update(range)
    const key = historyKey(first)
    expect(state.inspect(graph.nodes, key)).toBe(first)
    expect(state.inspect([{ ...first, messageID: "different" }, last], key)).toBeUndefined()
    state.update({ filter: "failed" })
    expect(state.inspect(graph.nodes, key)).toBeUndefined()
    expect(state.inspect(graph.nodes, historyKey(last))).toBe(last)
    state.toggle(graph.nodes)
    expect(state.inspect(graph.nodes, historyKey(last))).toBeUndefined()
    state.toggle(graph.nodes)
    setScope("session/new-source")
    expect(state.inspect(graph.nodes, historyKey(last))).toBeUndefined()
    state.toggle(graph.nodes)
    state.reset()
    expect(state.inspect(graph.nodes, key)).toBeUndefined()
    dispose()
  }))

  test("filters an inclusive range by recorded outcome without cutting the graph or its pending decision", () => {
    const ids = graph.nodes.map(node => node.id)
    expect(historyMatches(graph.nodes, range).events.map(node => node.id)).toEqual(["tool:before", "tool:after"])
    expect(historyMatches(graph.nodes, { ...range, filter: "failed" }).events.map(node => node.id)).toEqual(["tool:after"])
    expect(historyMatches(graph.nodes, { ...range, filter: "changes" }).events).toEqual([])
    expect(historyMatches(graph.nodes, { ...range, filter: "all", from: range.through }).events).toEqual([last])
    expect(graph.nodes.map(node => node.id)).toEqual(ids)
    expect(graph.nodes[graph.lanes[0]!.to]?.gateKey).toBe("q")
  })

  test("does not widen or retarget history after prepend, append, replacement or reordering", () => {
    const older = { ...first, id: "tool:older" }
    const newer = { ...last, id: "tool:newer" }
    expect(historyMatches([older, ...graph.nodes, newer], range).events).toEqual([first, last])
    expect(historyMatches([last, first], range).error).toBeDefined()
    expect(historyMatches([first, newer], range).error).toBeDefined()
    expect(historyMatches([first, { ...last, messageID: "replacement" }], range).error).toBeDefined()
    expect(historyMatches([first, last, last], range).error).toBeDefined()
    expect(historyMatches([first, last, { ...last, messageID: "another" }], range).error).toBeDefined()
  })

  test("keeps a closed inspection within its source and clears both bounds on return to live", () => createRoot(dispose => {
    const [source, setSource] = createSignal("device/session/source")
    const state = createTimelineHistory(source)
    state.toggle(graph.nodes)
    expect(state.current()?.through).toBe(historyKey(graph.nodes.at(-2)!))
    state.update(range)
    state.toggle(graph.nodes)
    expect(state.current()?.expanded).toBe(false)
    state.toggle([...graph.nodes, { ...last, id: "tool:another" }])
    expect(state.current()).toMatchObject({ ...range, expanded: true })
    setSource("device/session/next-source")
    expect(state.current()).toBeUndefined()
    state.toggle(graph.nodes)
    expect(state.current()?.filter).toBe("all")
    state.reset()
    expect(state.current()).toBeUndefined()
    dispose()
  }))
})

test("a long running Timeline keeps row identities stable, even across resumed delegations and streamed text", () => {
  const history: readonly RemoteMessageView[] = Array.from({ length: 80 }, (_, index) => [
    { kind: "user", id: `u${index}`, text: `Review ${index}`, state: "consumed", created: t0 + 10 * index },
    { kind: "assistant", id: `a${index}`, created: t0 + 10 * index + 1, parts: [subagent(`call${index}`, "ses_resumed", "completed", t0 + 10 * index + 2, t0 + 10 * index + 3)] },
  ] as const).flat()
  const frame = (text: string) => {
    const messages: readonly RemoteMessageView[] = [...history, { kind: "assistant", id: "tail", created: t0 + 800, parts: [{ kind: "text", ordinal: 0, text }] }]
    return swimlanes({ units: promptUnits(messages, "running"), messages, tasks: [], changes: [], gates: [] })
  }
  const first = frame("Streaming")
  const ids = first.nodes.map(row => row.id)
  expect(new Set(ids).size).toBe(241)
  expect(new Set(first.lanes.map(lane => lane.id)).size).toBe(81)
  expect(frame("Streaming more").nodes.map(row => row.id)).toEqual(ids)
  expect(first.lanes.every(lane => lane.column <= 1)).toBe(true)
})

test("content resizes leave a Timeline reader alone, and following writes only until the bottom is reached", () => {
  const reading = { scrollTop: 640, clientHeight: 700, scrollHeight: 4800 }
  for (const scrollHeight of [4800, 4864, 8064]) {
    expect(timelineScrollTarget({ ...reading, scrollHeight }, false)).toBeUndefined()
  }
  expect(timelineScrollTarget(reading, true)).toBe(4100)
  expect(timelineScrollTarget({ ...reading, scrollTop: 4100 }, true)).toBeUndefined()
  expect(timelineScrollTarget({ ...reading, scrollTop: 4100, scrollHeight: 4864 }, true)).toBe(4164)
})
