import { describe, expect, test } from "bun:test"
import type { AssistantPart } from "../projection"
import { groupAssistantParts, summarizeToolGroup } from "./tool-grouping"

type ToolPart = Extract<AssistantPart, { kind: "tool" }>

const tool = (callID: string, overrides: Partial<ToolPart> = {}): ToolPart => ({
  kind: "tool",
  callID,
  name: "read",
  status: "completed",
  content: [],
  ...overrides,
})

const reasoning = (ordinal: number, text: string): AssistantPart => ({
  kind: "reasoning",
  ordinal,
  text,
})

const text = (ordinal: number, body: string): AssistantPart => ({
  kind: "text",
  ordinal,
  text: body,
})

describe("tool-grouping", () => {
  test("generated images stay with their owning calls between adjacent runs of grouped tools", () => {
    const direct = tool("image", { name: "image_gen", status: "running" })
    const nested = tool("wrapper", { name: "execute", structured: { toolCalls: [{ name: "image_gen", id: "nested", index: 0, status: "failed" }] } })
    const groups = groupAssistantParts([tool("one"), tool("two"), direct, nested, tool("three"), tool("four")], "grouped")
    expect(groups.map(group => group.key)).toEqual(["tool-group:one", "tool:image", "tool:wrapper", "tool-group:three"])
    expect(groups[1]?.parts).toEqual([direct])
    expect(groups[2]?.parts).toEqual([nested])
  })

  test("subscription videos: native and nested jobs remain visible beside grouped steps", () => {
    const parts = [tool("read"), tool("direct", { name: "video_gen" }), tool("nested", { name: "execute", structured: { toolCalls: [{ name: "video_gen" }] } }), tool("one"), tool("two")]
    expect(groupAssistantParts(parts, "grouped").map(group => group.key)).toEqual(["tool:read", "tool:direct", "tool:nested", "tool-group:one"])
  })

  test("groups consecutive non-interactive tools when mode is grouped and keeps separate mode ungrouped", () => {
    const parts: AssistantPart[] = [
      reasoning(0, "Checking"),
      reasoning(1, "Files"),
      tool("t1", { name: "read", started: 100, completed: 350 }),
      tool("t2", { name: "grep", started: 350, completed: 600 }),
      text(1, "Done."),
      tool("t3", { name: "edit" }),
    ]

    const grouped = groupAssistantParts(parts, "grouped")
    expect(grouped.map((entry) => entry.kind)).toEqual(["reasoning", "tool-group", "text", "tool"])
    expect(grouped[0]!.parts).toHaveLength(2)
    expect(grouped[1]!.key).toBe("tool-group:t1")
    expect(grouped[1]!.parts.map((part) => (part as ToolPart).callID)).toEqual(["t1", "t2"])
    expect(grouped[3]!.parts.map((part) => (part as ToolPart).callID)).toEqual(["t3"])

    const separate = groupAssistantParts(parts, "separate")
    expect(separate.map((entry) => entry.kind)).toEqual(["reasoning", "tool", "tool", "text", "tool"])
  })

  test("excludes question and decision tools from grouping so forms and grades stay visible", () => {
    const parts: AssistantPart[] = [
      tool("t1", { name: "read" }),
      tool("t2", { name: "question" }),
      tool("t3", { name: "grep" }),
      tool("t4", { name: "decision" }),
      tool("t5", { name: "edit" }),
      tool("t6", { name: "shell" }),
    ]

    const grouped = groupAssistantParts(parts, "grouped")
    expect(grouped.map((entry) => entry.kind)).toEqual(["tool", "tool", "tool", "tool", "tool-group"])
    expect(grouped[4]!.parts.map((part) => (part as ToolPart).callID)).toEqual(["t5", "t6"])
  })

  test("summarizes tone, counts, and duration for grouped tools", () => {
    const done = summarizeToolGroup([
      tool("t1", { status: "completed", started: 100, completed: 400 }),
      tool("t2", { status: "completed", started: 400, completed: 900 }),
    ])
    expect(done.label).toBe("2 tool calls")
    expect(done.status).toBe("2 completed")
    expect(done.tone).toBe("success")
    expect(done.durationMs).toBe(800)

    const failed = summarizeToolGroup([
      tool("t1", { status: "completed" }),
      tool("t2", { status: "failed" }),
    ])
    expect(failed.tone).toBe("error")
    expect(failed.status).toBe("1 failed · 1 completed")

    const running = summarizeToolGroup([
      tool("t1", { status: "completed" }),
      tool("t2", { status: "running" }),
    ])
    expect(running.tone).toBe("running")
    expect(running.status).toBe("1 running · 1 completed")
  })
})
