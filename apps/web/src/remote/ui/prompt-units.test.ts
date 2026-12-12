import { describe, expect, test } from "bun:test"
import type { AssistantPart, RemoteMessageView } from "../projection"
import { activityLabel, outputFirstMessages, promptUnits } from "./prompt-units"
import { liveStatusLine } from "./output-first"

const user = (id: string, text: string, created: number): RemoteMessageView => ({ kind: "user", id, text, state: "consumed", created })
const assistant = (id: string, parts: readonly AssistantPart[], created: number, extra: Partial<Extract<RemoteMessageView, { kind: "assistant" }>> = {}): RemoteMessageView =>
  ({ kind: "assistant", id, parts, created, completed: created + 1, ...extra })
const text = (ordinal: number, value: string, phase?: "commentary" | "final_answer"): AssistantPart => ({ kind: "text", ordinal, text: value, ...(phase ? { phase } : {}) })
const reasoning = (ordinal: number): AssistantPart => ({ kind: "reasoning", ordinal, text: "considering", started: 1, completed: 2 })
const tool = (callID: string, name: string, status: "completed" | "failed" | "running" = "completed", input: Record<string, unknown> = {}, structured?: Record<string, unknown>): Extract<AssistantPart, { kind: "tool" }> =>
  ({ kind: "tool", callID, name, status, content: [], input, ...(structured ? { structured } : {}) })

const session: readonly RemoteMessageView[] = [
  user("u1", "Fix the parser", 10),
  assistant("a1", [reasoning(0), tool("r1", "read", "completed", { path: "src/parse.ts" }), text(1, "Looking at the parser first.")], 11),
  assistant("a2", [tool("e1", "edit", "completed", { path: "src/parse.ts" }), tool("s1", "subagent", "completed", { agent: "zeus", description: "Write tests" }, { sessionID: "ses_child" }), text(2, "Fixed the parser and added tests.")], 13),
  user("u2", "Now run the suite", 20),
  assistant("a3", [tool("g1", "grep", "failed", { pattern: "TODO" }), text(0, "The suite failed.")], 21, { error: "provider stopped" }),
]

describe("prompt units", () => {
  test("keep the prompt's reported attachments whole so images can use the transcript's image read", () => {
    const attachments = [{ name: "shot.png", mime: "image/png", bytes: 12, digest: "sha256:a" }, { name: "notes.pdf", mime: "application/pdf", bytes: 3, digest: "sha256:b" }]
    const [unit] = promptUnits([{ ...user("u1", "Look", 1), attachments } as RemoteMessageView, assistant("a1", [text(0, "Seen")], 2)])
    expect(unit?.attachments).toEqual(attachments)
  })

  test("group a prompt through the Step before the next prompt", () => {
    const units = promptUnits(session)
    expect(units.map((unit) => ({ id: unit.id, prompt: unit.prompt, messages: unit.messageIDs, steps: unit.steps, tools: unit.tools }))).toEqual([
      { id: "u1", prompt: "Fix the parser", messages: ["u1", "a1", "a2"], steps: 2, tools: 3 },
      { id: "u2", prompt: "Now run the suite", messages: ["u2", "a3"], steps: 1, tools: 1 },
    ])
  })

  test("take the last assistant text as the final answer and read children from durable subagent parts", () => {
    const [first, second] = promptUnits(session)
    expect(first?.final).toEqual({ messageID: "a2", ordinal: 2, text: "Fixed the parser and added tests." })
    expect(first?.children).toEqual([{ sessionID: "ses_child", agent: "zeus", description: "Write tests" }])
    expect(first?.status).toBe("done")
    expect(first?.recent.map((tool) => [tool.summary, tool.tone])).toEqual([["Edit src/parse.ts", "success"]])
    expect(second?.status).toBe("failed")
    expect(second?.error).toBe("provider stopped")
  })

  test("a prompt that never got a reply is interrupted, never done", () => {
    expect(promptUnits([user("u", "Go", 1)], "idle").map((unit) => unit.status)).toEqual(["interrupted"])
    expect(promptUnits([user("u", "Go", 1)], "running").map((unit) => unit.status)).toEqual(["running"])
  })

  test("prefer a reported final_answer phase over a later commentary text", () => {
    const [unit] = promptUnits([user("u", "Go", 1), assistant("a", [text(0, "Answer", "final_answer"), text(1, "aside", "commentary")], 2)])
    expect(unit?.final?.ordinal).toBe(0)
  })

  test("a leading run without a resident prompt is its own unit, and pending inputs are not units", () => {
    const units = promptUnits([assistant("a0", [text(0, "earlier")], 1), user("u", "Next", 2), { kind: "user", id: "p", text: "queued", state: "pending", delivery: "queue", created: 3 }])
    expect(units.map((unit) => [unit.id, unit.promptID])).toEqual([["a0", undefined], ["u", "u"]])
  })

  test("the last unit of a running Session is running and names its current activity in plain words", () => {
    const units = promptUnits([user("u", "Edit", 1_000), assistant("a", [tool("e", "edit", "running", { path: "apps/tui/src/board.rs" })], 1_001, { completed: undefined })], "running")
    expect(units.at(-1)?.status).toBe("running")
    expect(units.at(-1)?.activity).toBe("Editing apps/tui/src/board.rs")
    expect(liveStatusLine(units.at(-1)!, 63_000)).toBe("1m02s · 1 step · Editing apps/tui/src/board.rs")
  })

  test("activity labels follow the tool kind", () => {
    const part = (name: string, input: Record<string, unknown>) => tool("c", name, "running", input)
    expect(activityLabel(part("read", { path: "a.ts" }))).toBe("Reading a.ts")
    expect(activityLabel(part("shell", { command: "cargo test" }))).toBe("Running cargo test")
    expect(activityLabel(part("grep", { pattern: "x" }))).toBe("Searching for x")
  })
})

describe("output-first split", () => {
  const units = promptUnits(session)
  const folded = outputFirstMessages(session, units, () => false)

  test("folds reasoning, exploration tools and interim text, keeping outcomes and failures", () => {
    const parts = (id: string) => folded.messages.find((message) => message.id === id)
    expect(parts("a1")).toBeUndefined()
    const edited = parts("a2")
    expect(edited?.kind === "assistant" && edited.parts.map((part) => part.kind === "tool" ? part.name : part.kind)).toEqual(["edit", "subagent", "text"])
    const failed = parts("a3")
    expect(failed?.kind === "assistant" && failed.parts.map((part) => part.kind === "tool" ? `${part.name}:${part.status}` : part.kind)).toEqual(["grep:failed", "text"])
    expect(folded.messages.map((message) => message.id)).toEqual(["u1", "a2", "u2", "a3"])
  })

  test("offers Details for every unit with folded process", () => {
    expect([...folded.details.entries()].map(([id, entry]) => [id, entry.expanded, entry.unit.hidden])).toEqual([["u1", false, 3]])
  })

  test("an expanded unit passes through with its full progression", () => {
    const open = outputFirstMessages(session, units, (id) => id === "u1")
    expect(open.messages.filter((message) => message.id === "a1" || message.id === "a2")).toEqual(session.filter((message) => message.id === "a1" || message.id === "a2"))
    expect(open.details.get("u1")?.expanded).toBe(true)
  })

  test("a running unit hides its in-flight calls and keeps its settled outcomes and Details", () => {
    const live = [user("u", "Edit", 1), assistant("a", [tool("e", "edit", "completed", { path: "x" }), tool("s", "shell", "running", { command: "make" })], 2, { completed: undefined })]
    const shaped = outputFirstMessages(live, promptUnits(live, "running"), () => false)
    const message = shaped.messages.find((entry) => entry.id === "a")
    expect(message?.kind === "assistant" && message.parts.map((part) => part.kind === "tool" ? part.callID : part.kind)).toEqual(["e"])
    expect(shaped.details.get("u")?.unit.status).toBe("running")
  })
})
