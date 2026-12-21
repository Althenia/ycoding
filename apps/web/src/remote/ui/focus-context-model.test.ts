import { expect, test } from "bun:test"
import {
  arcDashLength,
  buildContextCategories,
  buildEmptyContextCategories,
  buildContextTurns,
  buildMeasuredSegments,
  buildRingArcs,
  compactTokens,
  formatDeltaTokens,
  parseScreenNumber,
  resolveContextSource,
} from "./focus-context-model"
import { applySessionEvent, createSessionView, readSnapshot, type ContextPoint, type RemoteMessageView } from "../projection"

test("five-category breakdown reconciles exactly with backend totals before rounding", () => {
  const breakdown = {
    system: 12_000,
    tools: 7_000,
    user: 41_000,
    assistant: 58_000,
    reasoning: 12_000,
    toolCalls: 74_000,
    other: 18_500,
  }
  const messages: RemoteMessageView[] = [
    {
      kind: "assistant",
      id: "msg_1",
      created: 1_000,
      parts: [
        {
          kind: "tool",
          callID: "t1",
          name: "shell",
          status: "completed",
          content: [{ kind: "text", text: "a".repeat(400) }],
        },
        {
          kind: "tool",
          callID: "t2",
          name: "grep",
          status: "completed",
          content: [{ kind: "text", text: "b".repeat(200) }],
        },
      ],
    },
  ]
  const result = buildContextCategories(breakdown, messages, "Ship v2")
  expect(result.total).toBe(222_500)
  expect(result.categories.map((item) => item.label)).toEqual([
    "Conversation",
    "Tool results",
    "Source files",
    "Memory",
    "Instructions",
  ])
  const sum = result.categories.reduce((acc, item) => acc + (item.tokens ?? 0), 0)
  expect(sum).toBe(222_500)

  const conv = result.categories[0]!
  expect(conv.tokens).toBe(111_000)
  expect(conv.children.reduce((acc, child) => acc + (child.tokens ?? 0), 0)).toBe(111_000)

  const toolGroup = result.categories[1]!
  expect(toolGroup.tokens).toBe(74_000)
  expect(toolGroup.estimated).toBe(true)
  expect(toolGroup.children.find((child) => child.label === "Shell output")?.tokens).toBeGreaterThan(0)
  expect(toolGroup.children.find((child) => child.label === "Search results")?.tokens).toBeGreaterThan(0)
  expect(toolGroup.children.reduce((acc, child) => acc + (child.tokens ?? 0), 0)).toBe(74_000)

  const files = result.categories[2]!
  expect(files.tokens).toBe(18_500)
  expect(files.gapNote).toBeDefined()

  const memory = result.categories[3]!
  expect(memory.tokens).toBeUndefined()
  expect(memory.gapNote).toBeDefined()

  const instructions = result.categories[4]!
  expect(instructions.tokens).toBe(19_000)
  expect(instructions.children.reduce((acc, child) => acc + (child.tokens ?? 0), 0)).toBe(19_000)
  expect(instructions.children.some((child) => child.label.includes("Session goal"))).toBe(true)
})

test("tool breakdown reports an honest measurement gap when no loaded tool parts exist", () => {
  const result = buildContextCategories(
    { system: 100, tools: 50, user: 200, assistant: 300, reasoning: 0, toolCalls: 500, other: 0 },
    [],
  )
  const toolGroup = result.categories[1]!
  expect(toolGroup.tokens).toBe(500)
  expect(toolGroup.gapNote).toBeDefined()
  expect(toolGroup.children.every((child) => child.tokens === undefined)).toBe(true)
})

test("turn history never infers compaction from a lower token count alone", () => {
  const points: ContextPoint[] = [
    { at: 1_000, used: 200_000, limit: 500_000, model: "openai/a" },
    { at: 2_000, used: 90_000, limit: 500_000, model: "openai/a" },
    { at: 3_000, used: 110_000, limit: 500_000, model: "openai/a" },
  ]
  const chart = buildContextTurns(points, undefined)
  expect(chart.compactionIndexes).toEqual([])
  expect(chart.turns.every((turn) => !turn.isCompaction)).toBe(true)
})

test("actual compaction event pairs real metrics for before, after and delta", () => {
  const points: ContextPoint[] = [
    { at: 1_000, used: 240_000, limit: 500_000, model: "openai/a" },
    { at: 2_000, compaction: true, model: "openai/a" },
    { at: 3_000, used: 136_000, limit: 500_000, model: "openai/a" },
  ]
  const history = {
    data: [
      {
        jobID: "cmp_1",
        trigger: "auto",
        status: "completed" as const,
        created: 2_000,
        metrics: { excludedMessages: 4, excludedParts: 12, inputTokens: 239_000, retainedTokens: 135_000 },
      },
    ],
    truncated: false,
    completedBefore: 0,
    completedCount: 1,
    totalSavedTokens: 104_000,
  }
  const chart = buildContextTurns(points, history)
  expect(chart.compactionIndexes).toEqual([1])
  const mark = chart.turns[1]!
  expect(mark.isCompaction).toBe(true)
  expect(mark.compaction?.beforeTokens).toBe(239_000)
  expect(mark.compaction?.afterTokens).toBe(135_000)
  expect(mark.compaction?.deltaTokens).toBe(-104_000)
  expect(mark.compaction?.source).toBe("metrics")
  expect(compactTokens(104_000)).toBe("104k")
  expect(compactTokens(2_700_000)).toBe("2.7M")
})

test("agent context source switching falls back safely when selected subagent exits", () => {
  const tasks = [
    { sessionID: "ses_child_1", description: "Atlas", state: "running" as const },
    { sessionID: "ses_child_2", description: "Iris", state: "completed" as const },
  ]
  expect(resolveContextSource(undefined, "ses_parent", tasks)).toEqual({ kind: "parent", id: "ses_parent" })
  expect(resolveContextSource("ses_child_1", "ses_parent", tasks)).toMatchObject({ kind: "child", id: "ses_child_1" })
  const missing = resolveContextSource("ses_deleted", "ses_parent", tasks)
  expect(missing).toEqual({ kind: "missing", previousID: "ses_deleted" })
})

test("ycoding-screen parser validates 1-based screen numbers safely", () => {
  expect(parseScreenNumber(14)).toBe(14)
  expect(parseScreenNumber(41)).toBe(41)
  expect(parseScreenNumber({ screen: 17 })).toBe(17)
  expect(parseScreenNumber(117)).toBe(117)
  expect(parseScreenNumber(129)).toBe(129)
  expect(parseScreenNumber(135)).toBe(135)
  expect(parseScreenNumber(0)).toBeUndefined()
  expect(parseScreenNumber(136)).toBeUndefined()
  expect(parseScreenNumber(14.5)).toBeUndefined()
  expect(parseScreenNumber("14")).toBeUndefined()
  expect(parseScreenNumber(null)).toBeUndefined()
})

test("empty five-category breakdown keeps all v3 categories with explicit undefined tokens and gap notes", () => {
  const result = buildEmptyContextCategories("No context measurements yet.")
  expect(result.total).toBe(0)
  expect(result.maxTokens).toBe(1)
  expect(result.categories.map((item) => item.label)).toEqual([
    "Conversation",
    "Tool results",
    "Source files",
    "Memory",
    "Instructions",
  ])
  for (const category of result.categories) {
    expect(category.tokens).toBeUndefined()
    expect(category.gapNote).toBe("No context measurements yet.")
    expect(category.children.length).toBeGreaterThanOrEqual(2)
    expect(category.children.every((child) => child.tokens === undefined)).toBe(true)
  }
  expect(result.categories[1]!.children.map((child) => child.label)).toEqual([
    "Shell output",
    "Search results",
  ])
})

test("measured plot segments split across unmeasured turns instead of plotting zero", () => {
  const segments = buildMeasuredSegments([
    { x: 5, y: 40, used: 100_000 },
    { x: 100, y: 30, used: 150_000 },
    { x: 190, y: undefined, used: undefined },
    { x: 280, y: 50, used: 75_000 },
  ])
  expect(segments).toEqual([
    [
      { x: 5, y: 40, used: 100_000 },
      { x: 100, y: 30, used: 150_000 },
    ],
    [{ x: 280, y: 50, used: 75_000 }],
  ])
})

test("ring arcs match v3 preview proportions when reconciled and never overflow when breakdown exceeds measured used", () => {
  const v3Categories = [
    { id: "conversation" as const, toneVar: "var(--yc-accent-graphic)", tokens: 111_000 },
    { id: "tools" as const, toneVar: "var(--yc-note-graphic)", tokens: 74_000 },
    { id: "files" as const, toneVar: "var(--yc-warning-graphic)", tokens: 46_000 },
    { id: "memory" as const, toneVar: "var(--yc-info-graphic)", tokens: 25_000 },
    { id: "instructions" as const, toneVar: "var(--yc-danger-graphic)", tokens: 19_000 },
  ]
  const exact = buildRingArcs(v3Categories, 275_000, 275_000, 500_000)
  expect(exact.map((arc) => Number(arc.len.toFixed(2)))).toEqual([22.2, 14.8, 9.2, 5, 3.8])
  expect(exact.reduce((sum, arc) => sum + arc.len, 0)).toBeCloseTo(55, 6)
  expect(exact.map((arc) => Number(arc.offset.toFixed(2)))).toEqual([0, 22.2, 37, 46.2, 51.2])

  const mismatched = buildRingArcs(
    [
      { id: "conversation" as const, toneVar: "var(--yc-accent-graphic)", tokens: 251_812 },
      { id: "tools" as const, toneVar: "var(--yc-note-graphic)", tokens: 90_000 },
      { id: "files" as const, toneVar: "var(--yc-warning-graphic)", tokens: 10_000 },
      { id: "memory" as const, toneVar: "var(--yc-info-graphic)", tokens: undefined },
      { id: "instructions" as const, toneVar: "var(--yc-danger-graphic)", tokens: 60_000 },
    ],
    411_812,
    276_408,
    500_000,
  )
  const totalSweep = mismatched.reduce((sum, arc) => sum + arc.len, 0)
  expect(totalSweep).toBeCloseTo((276_408 / 500_000) * 100, 5)
  expect(totalSweep).toBeLessThan(56)

  const overLimit = buildRingArcs(v3Categories, 275_000, 620_000, 500_000)
  expect(overLimit.reduce((sum, arc) => sum + arc.len, 0)).toBeCloseTo(100, 6)
  expect(buildRingArcs(v3Categories, 275_000, 0, 500_000)).toEqual([])
  expect(buildRingArcs(v3Categories, 0, 275_000, 500_000)).toEqual([])
  expect(buildRingArcs(v3Categories, 275_000, 275_000, 0)).toEqual([])

  expect(arcDashLength(22.2)).toBeCloseTo(21.54, 4)
  expect(arcDashLength(0.4)).toBeLessThanOrEqual(0.4)
  expect(arcDashLength(0.4)).toBeGreaterThan(0)
  expect(arcDashLength(0.05)).toBe(0.05)
})

test("tool apportionment separates read/other tools from search results and reconciles exact integer remainders", () => {
  const messages: RemoteMessageView[] = [
    {
      kind: "assistant",
      id: "msg_1",
      created: 1_000,
      parts: [
        { kind: "tool", callID: "t1", name: "shell", status: "completed", content: [{ kind: "text", text: "x".repeat(40) }] },
        { kind: "tool", callID: "t2", name: "grep", status: "completed", content: [{ kind: "text", text: "y".repeat(40) }] },
        { kind: "tool", callID: "t3", name: "read", status: "completed", content: [{ kind: "text", text: "z".repeat(40) }] },
      ],
    },
  ]
  const result = buildContextCategories(
    { system: 0, tools: 0, user: 0, assistant: 0, reasoning: 0, toolCalls: 10, other: 0 },
    messages,
  )
  const toolGroup = result.categories[1]!
  expect(toolGroup.children.map((child) => child.label)).toEqual([
    "Shell output",
    "Search results",
    "File reads & other tools",
  ])
  expect(toolGroup.children.map((child) => child.tokens)).toEqual([4, 3, 3])
  expect(toolGroup.children.reduce((acc, child) => acc + (child.tokens ?? 0), 0)).toBe(10)

  const zeroResult = buildContextCategories(
    { system: 100, tools: 0, user: 50, assistant: 50, reasoning: 0, toolCalls: 0, other: 0 },
    [],
  )
  expect(zeroResult.categories[1]!.children.map((child) => child.tokens)).toEqual([0, 0])
  expect(zeroResult.categories[2]!.children.find((child) => child.label === "Attached files")?.tokens).toBe(0)
})

test("memory discloses real recall receipt tokens without double-counting and avoids W170 forbidden wording", () => {
  const result = buildContextCategories(
    { system: 10_000, tools: 5_000, user: 4_000, assistant: 6_000, reasoning: 0, toolCalls: 0, other: 0 },
    [],
    "Ship v3 context parity",
    {
      cues: { cue_1: { id: "cue_1", kind: "task" } },
      entries: [
        {
          id: "rec_1",
          key: "k1",
          created: 1_000,
          trigger: "prompt",
          methods: ["bm25"],
          outcome: "injected",
          items: [
            { kind: "memory", id: "mem_1", stage: "injected", method: "bm25", reason: "match", source: { id: "doc_1", revision: "1" }, tokens: 800 },
            { kind: "skill", id: "sk_1", stage: "injected", method: "cue", reason: "match", source: { id: "sk_1", revision: "1" }, tokens: 440 },
          ],
          elapsedMs: 12,
          injectedTokens: 1_240,
        },
      ],
    },
    "active",
  )
  const memory = result.categories[3]!
  expect(memory.tokens).toBeUndefined()
  const retrieved = memory.children.find((child) => child.label === "Retrieved references")
  expect(retrieved?.tokens).toBe(1_240)
  expect(retrieved?.gapNote).toContain("double-counting")
  expect(result.categories.reduce((sum, item) => sum + (item.tokens ?? 0), 0)).toBe(25_000)

  const allNotes = result.categories
    .flatMap((group) => [group.gapNote, ...group.children.map((child) => child.gapNote)])
    .filter((note): note is string => note !== undefined)
    .join(" ")
  expect(allNotes).not.toMatch(/Not reported|costCoverage|observedGenerationDurationNs|incomplete|unreported/i)

  const instructions = result.categories[4]!
  expect(instructions.children.find((child) => child.label.includes("Ship v3 context parity"))?.gapNote).toContain("Workspace rules")
})

test("formatDeltaTokens marks negative reductions with unicode minus and positive deltas with plus", () => {
  expect(formatDeltaTokens(-104_000)).toBe("−104k")
  expect(formatDeltaTokens(4_500)).toBe("+4.5k")
  expect(formatDeltaTokens(0)).toBe("0")
})

test("current-window tool estimates exclude pre-compaction output, pending calls and unreported output", () => {
  const breakdown = { system: 0, tools: 0, user: 0, assistant: 0, reasoning: 0, toolCalls: 300, other: 0 }
  const messages: RemoteMessageView[] = [
    { kind: "assistant", id: "old", created: 1, parts: [{ kind: "tool", callID: "s", name: "shell", status: "completed", content: [{ kind: "text", text: "x".repeat(800) }] }] },
    { kind: "compaction", id: "cut", status: "completed", created: 2 },
    { kind: "assistant", id: "current", created: 3, parts: [
      { kind: "tool", callID: "r", name: "read", status: "running", inputText: "a long request", content: [] },
      { kind: "tool", callID: "q", name: "shell", status: "completed", inputText: "nothing written", content: [] },
    ] },
  ]
  expect(buildContextCategories(breakdown, messages).categories[1]!.children.every(child => child.tokens === undefined)).toBe(true)
  const search: RemoteMessageView = { kind: "assistant", id: "found", created: 4, parts: [{ kind: "tool", callID: "g", name: "grep", status: "completed", content: [{ kind: "text", text: "match" }] }] }
  expect(buildContextCategories(breakdown, [...messages, search]).categories[1]!.children.map(child => child.tokens)).toEqual([0, 300])
})

test("unrelated jobs and model or measurement gaps cannot supply a compaction delta", () => {
  const marker = { at: 2_000, compaction: true } as const
  const first = { at: 1_000, used: 200, limit: 500, model: "a" }
  const end = { at: 4_000, used: 80, limit: 500, model: "a" }
  const history = { data: [{ jobID: "other", created: 2_500, status: "completed" as const, trigger: "automatic", metrics: { inputTokens: 5_000, retainedTokens: 1_000, excludedMessages: 2, excludedParts: 3 } }], completedCount: 1, completedBefore: 0, truncated: false, totalSavedTokens: 4_000 }
  const detail = buildContextTurns([first, marker, end], history).turns[1]!.compaction
  expect(detail?.source).toBe("adjacent")
  expect(detail?.deltaTokens).toBe(-120)
  expect(detail?.jobID).toBeUndefined()
  for (const next of [{ ...end, model: "b" }, { ...end, limit: 100 }, { at: 3_000 }, { ...marker, at: 3_000 }]) {
    const turn = buildContextTurns([first, marker, next, end], undefined).turns[1]!
    expect(turn.compaction?.source).toBe("unavailable")
    expect(turn.used).toBeUndefined()
  }
})

test("live and reopened context keep same-time compactions bound to their jobs despite a reversed history", () => {
  const metrics = { inputTokens: 90, retainedTokens: 40, excludedMessages: 2, excludedParts: 3 }
  const jobs = [{ jobID: "first", metrics }, { jobID: "second" }, { jobID: "missing" }]
  const messages = jobs.map(job => ({ ...job, id: job.jobID, type: "compaction", status: "completed", time: { created: 10, completed: 20 } }))
  const snapshot = readSnapshot({ messages })
  const live = jobs.reduce((view, job) => applySessionEvent(view, { type: "session.compaction.ended", created: 20, data: { sessionID: "ses_a", ...job } }, 20), createSessionView("ses_a"))
  const history = { data: ["second", "third"].map(jobID => ({ jobID, created: 20, trigger: "auto", status: "completed" as const, metrics: { ...metrics, inputTokens: 140 } })), completedCount: 2, completedBefore: 0, truncated: false, totalSavedTokens: 200 }
  for (const points of [snapshot?.contextHistory, live.contextHistory]) {
    const turns = buildContextTurns(points ?? [], history).turns
    expect(turns.map(turn => [turn.compaction?.jobID, turn.compaction?.deltaTokens])).toEqual([["first", -50], ["second", -100], ["missing", undefined]])
    expect(turns[2]?.used).toBeUndefined()
  }
  expect(buildContextTurns([{ at: 20, compaction: true }], history).turns[0]?.compaction?.source).toBe("unavailable")
})
