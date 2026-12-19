import { expect, test } from "bun:test"
import {
  buildContextCategories,
  buildEmptyContextCategories,
  buildContextTurns,
  buildMeasuredSegments,
  compactTokens,
  parseScreenNumber,
  resolveContextSource,
} from "./focus-context-model"
import type { ContextPoint, RemoteMessageView } from "../projection"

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
