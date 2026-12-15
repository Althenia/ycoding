import { describe, expect, test } from "bun:test"
import { applySessionEvent, createSessionView, readSnapshotParts, toolSummary, toolTone, type AssistantPart, type RemoteMessageView } from "../projection"
import { isMcpTool, toolSourceLabel } from "../presentation/tool-display"
import { toolInputDisplay, toolNestedInvocations, toolStatusLabel } from "./conversation"
import { canUndoOrEditMessage, clampOverlayPosition, draftWithEditedMessage, messageCopyText, shouldOpenMessageOverlay } from "../view-model"

type ToolPart = Extract<AssistantPart, { kind: "tool" }>

const baseTool = (overrides: Partial<ToolPart> = {}): ToolPart => ({
  kind: "tool",
  callID: "call_1",
  name: "read",
  status: "completed",
  content: [],
  ...overrides,
})

describe("tool-call display and projection", () => {
  test("a completed shell invocation is not a successful check when its recorded exit failed", () => {
    const failed = baseTool({ name: "shell", status: "completed", structured: { exit: 1 } })
    expect(toolTone(failed)).toBe("error")
    expect(toolStatusLabel(failed)).toBe("Failed · exit 1")
    expect(toolTone({ ...failed, name: "bash", structured: { exit: 0, timeout: true } })).toBe("error")
    expect(toolTone({ ...failed, structured: { exit: 0 } })).toBe("success")
    expect(toolTone({ ...failed, name: "read" })).toBe("success")
    expect(toolStatusLabel({ ...failed, structured: {} })).toBe("Completed")
  })

  test("labels MCP and provider-executed tools from the durable fields", () => {
    const mcp = baseTool({ name: "mcp__github__list_issues" })
    expect(toolSummary(mcp)).toBe("Github · List Issues")
    expect(toolSourceLabel(mcp.name, mcp.structured, mcp.providerExecuted)).toBe("MCP")
    expect(isMcpTool(mcp.name, mcp.structured)).toBe(true)

    const connector = baseTool({ name: "chatgpt_github_list_issues_0123456789ab", structured: { connector: "github", connectorLabel: "GitHub", tool: "list_issues" } })
    expect(toolSourceLabel(connector.name, connector.structured, undefined)).toBe("MCP · GitHub")

    const builtin = baseTool({ name: "read", input: { path: "src/app.ts" } })
    expect(isMcpTool(builtin.name, builtin.structured)).toBe(false)
    expect(toolSourceLabel(builtin.name, builtin.structured, undefined)).toBeUndefined()

    const hosted = baseTool({ name: "web_search", providerExecuted: true })
    expect(toolSourceLabel(hosted.name, hosted.structured, hosted.providerExecuted)).toBe("Provider")
    expect(toolTone(hosted)).toBe("success")
  })

  test("never reports an unrecognized snapshot status as completed", () => {
    const parts = readSnapshotParts([
      { type: "tool", id: "c1", name: "web_search", executed: true, state: { status: "completed", content: [] } },
      { type: "tool", id: "c2", name: "custom_op", state: { status: "queued_remote", content: [] } },
      { type: "tool", id: "c3", name: "shell", state: { status: "error", error: { message: "boom" }, content: [] } },
    ])
    expect(parts[0]).toMatchObject({ kind: "tool", status: "completed", providerExecuted: true })
    expect(parts[1]).toMatchObject({ kind: "tool", status: "unknown", rawStatus: "queued_remote" })
    expect(toolStatusLabel(parts[1] as ToolPart)).toBe("queued_remote")
    expect(toolTone(parts[1] as ToolPart)).toBe("attention")
    expect(parts[2]).toMatchObject({ kind: "tool", status: "failed" })
  })

  test("marks provider-executed calls from live events", () => {
    let view = createSessionView("ses_1")
    view = applySessionEvent(view, { type: "session.tool.called", data: { assistantMessageID: "msg_1", callID: "call_1", name: "web_search", input: { q: "x" }, executed: true } }, 10)
    view = applySessionEvent(view, { type: "session.tool.failed", data: { assistantMessageID: "msg_1", callID: "call_1", executed: true, error: { message: "denied" } }, }, 20)
    const assistant = view.messages[0]
    if (assistant?.kind !== "assistant") throw new Error("expected assistant")
    expect(assistant.parts[0]).toMatchObject({ kind: "tool", status: "failed", providerExecuted: true, error: "denied", input: { q: "x" } })
  })

  test("prefers pretty-printed input once settled and extracts nested invocations", () => {
    const streaming = baseTool({ status: "streaming", inputText: "{\"path\":\"a", input: { path: "a" } })
    expect(toolInputDisplay(streaming)).toBe("{\"path\":\"a")

    const settled = baseTool({ status: "completed", inputText: "{\"path\":\"a.ts\"}", input: { path: "a.ts" } })
    expect(toolInputDisplay(settled)).toBe(JSON.stringify({ path: "a.ts" }, null, 2))

    const nested = baseTool({
      name: "execute",
      structured: {
        toolCalls: [
          { id: "sub_1", index: 0, name: "mcp__docs__search", tool: "search", status: "completed", input: { q: "tables" } },
        ],
      },
    })
    expect(toolNestedInvocations(nested)).toEqual([
      { id: "sub_1", outerCallID: "call_1", name: "mcp__docs__search", status: "completed", input: { q: "tables" } },
    ])
  })
})

describe("message bubble overlay actions and agent clipboard", () => {
  test("produces canonical copyable Markdown for every agent and user message kind", () => {
    const userMsg: RemoteMessageView = { kind: "user", id: "u1", text: "Fix the bug", state: "pending", delivery: "queue", created: 1 }
    expect(messageCopyText(userMsg)).toBe("Fix the bug")

    const assistantText: RemoteMessageView = { kind: "assistant", id: "a1", agent: "supervisor", parts: [{ kind: "text", ordinal: 0, text: "Done." }], created: 2 }
    expect(messageCopyText(assistantText)).toBe("Done.")

    const toolOnly: RemoteMessageView = {
      kind: "assistant",
      id: "a2",
      agent: "subagent",
      parts: [baseTool({ name: "mcp__git__status", content: [{ kind: "text", text: "clean" }] })],
      created: 3,
    }
    expect(messageCopyText(toolOnly)).toContain("**Git · Status** (completed)")
    expect(messageCopyText(toolOnly)).toContain("clean")

    const errorOnly: RemoteMessageView = { kind: "assistant", id: "a3", parts: [], error: "Provider timeout", created: 4 }
    expect(messageCopyText(errorOnly)).toBe("Error: Provider timeout")

    const peerMsg: RemoteMessageView = { kind: "synthetic", id: "s1", text: "Member finished check", description: "Update", created: 5 }
    expect(messageCopyText(peerMsg)).toBe("Member finished check")
  })

  test("gates Undo and Edit strictly on admitted pending user messages", () => {
    const pending: RemoteMessageView = { kind: "user", id: "u1", text: "Queued", state: "pending", delivery: "queue", created: 1 }
    const promoted: RemoteMessageView = { kind: "user", id: "u2", text: "Running", state: "promoted", delivery: "steer", created: 2 }
    const consumed: RemoteMessageView = { kind: "user", id: "u3", text: "Done", state: "consumed", delivery: "steer", created: 3 }
    const assistant: RemoteMessageView = { kind: "assistant", id: "a1", parts: [], created: 4 }

    expect(canUndoOrEditMessage(pending)).toBe(true)
    expect(canUndoOrEditMessage(pending, new Set(["u1"]))).toBe(false)
    expect(canUndoOrEditMessage(promoted)).toBe(false)
    expect(canUndoOrEditMessage(consumed)).toBe(false)
    expect(canUndoOrEditMessage(assistant)).toBe(false)
  })

  test("keeps an unsent composer draft when an edited message returns to it", () => {
    expect(draftWithEditedMessage("", "Queued")).toBe("Queued")
    expect(draftWithEditedMessage("  ", "Queued")).toBe("Queued")
    expect(draftWithEditedMessage("typing", "Queued")).toBe("Queued\n\ntyping")
    expect(draftWithEditedMessage("Queued more", "Queued")).toBe("Queued more")
  })

  test("distinguishes click from drag/selection/interactive targets and clamps overlay to viewport", () => {
    expect(shouldOpenMessageOverlay({ distancePx: 2, selectionCollapsed: true, interactiveTarget: false })).toBe(true)
    expect(shouldOpenMessageOverlay({ distancePx: 12, selectionCollapsed: true, interactiveTarget: false })).toBe(false)
    expect(shouldOpenMessageOverlay({ distancePx: 1, selectionCollapsed: false, interactiveTarget: false })).toBe(false)
    expect(shouldOpenMessageOverlay({ distancePx: 0, selectionCollapsed: true, interactiveTarget: true })).toBe(false)

    expect(clampOverlayPosition({ x: 10, y: 10, width: 200, height: 44, viewportWidth: 400, viewportHeight: 300 })).toEqual({ left: 8, top: 18 })
    expect(clampOverlayPosition({ x: 395, y: 295, width: 200, height: 44, viewportWidth: 400, viewportHeight: 300 })).toEqual({ left: 192, top: 243 })
  })
})
