import { describe, expect, test } from "bun:test"
import { applySessionEvent, createSessionView, readMessageList, readSnapshot, type AssistantPart, type RemoteMessageView } from "../projection"
import { activityLabel, promptUnits } from "./prompt-units"
import { liveStatusLine } from "./unit-status"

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
  test("a corrected answer is the one final answer, live and after a reconnect, and its draft is not repeated", () => {
    const answers = [["msg_draft", "Ports are eighty"], ["msg_fixed", "[80]"]] as const
    const events = [
      ["session.input.admitted", { inputID: "msg_ask", input: { type: "user", data: { text: "Return only JSON" }, delivery: "steer" } }],
      ["session.input.promoted", { inputID: "msg_ask" }],
      ["session.execution.started", {}],
      ...answers.flatMap(([assistantMessageID, value]) => [
        ["session.step.started", { assistantMessageID, agent: "build" }],
        ["session.text.started", { assistantMessageID, ordinal: 0 }],
        ["session.text.ended", { assistantMessageID, ordinal: 0, text: value }],
        ["session.step.ended", { assistantMessageID, finish: "stop" }],
      ] as const),
      ["session.execution.succeeded", {}],
    ] as const
    const live = events.reduce((view, [type, data], index) => applySessionEvent(view, { type, data: { sessionID: "ses_a", ...data } }, index + 1), createSessionView("ses_a"))
    const stored = readSnapshot({ session: { id: "ses_a" }, watermark: { seq: 12 }, messages: [
      { id: "msg_ask", type: "user", text: "Return only JSON", time: { created: 1 } },
      ...answers.map(([id, value], index) => ({ id, type: "assistant", agent: "build", content: [{ type: "text", text: value }], finish: "stop", time: { created: 4 + index * 4, completed: 7 + index * 4 } })),
    ] })
    for (const messages of [live.messages, stored?.messages ?? []]) {
      const units = promptUnits(messages, live.status)
      expect(units).toHaveLength(1)
      expect(units[0]).toMatchObject({ status: "done", final: { messageID: "msg_fixed", ordinal: 0, text: "[80]" } })
      expect(messages.flatMap((message) => message.kind === "assistant" ? message.parts.flatMap((part) => part.kind === "text" ? [part.text] : []) : [])).toEqual(["Ports are eighty", "[80]"])
    }
  })
  test("Timeline recovery does not promote a failed partial answer over the successful retry", () => {
    const failed = assistant("failed", [text(0, "Partial", "final_answer")], 2, { error: "Response interrupted" })
    const retry = assistant("retry", [text(0, "Checks failed.")], 4)
    const [unit] = promptUnits([user("u", "Check", 1), failed, retry])
    expect(unit?.final).toEqual({ messageID: "retry", ordinal: 0, text: "Checks failed." })
    expect(unit?.status).toBe("done")
    expect(unit?.error).toBeUndefined()
    expect(promptUnits([failed])[0]).toMatchObject({ status: "failed", error: "Response interrupted", partial: { messageID: "failed", ordinal: 0, text: "Partial" } })
    expect(promptUnits([failed])[0]?.final).toBeUndefined()
  })
  test("a tool or later empty Step cannot promote commentary or earlier prose into the closing answer", () => {
    const prompt = user("u", "Run checks", 1)
    const read = tool("inspect", "read")
    for (const messages of [
      [assistant("a", [text(0, "Checking", "commentary")], 2)],
      [assistant("a", [text(0, "Before the tool", "final_answer"), read], 2)],
      [assistant("a", [text(0, "Before the tool")], 2), assistant("b", [read], 4)],
      [assistant("a", [text(0, "Prior prose")], 2), assistant("b", [reasoning(0), text(1, " \u200b\u2060 ")], 4)],
      [assistant("a", [read, text(1, "Still checking", "commentary")], 2)],
    ]) {
      const unit = promptUnits([prompt, ...messages])[0]!
      expect(unit.final).toBeUndefined()
      expect(unit.partial).toBeUndefined()
    }
    const answer = assistant("b", [text(0, "Checking", "commentary"), read, text(1, "Ready")], 4)
    expect(promptUnits([prompt, assistant("a", [text(0, "Older", "final_answer")], 2), answer])[0]?.final).toEqual({ messageID: "b", ordinal: 1, text: "Ready" })
  })

  test("a stopped or failed execution retains only the most recent partial and never publishes a final answer", () => {
    const messages = [user("u", "Go", 1), assistant("a", [text(0, "First")], 2, { error: "First attempt failed" }), assistant("b", [text(0, "Second", "final_answer")], 4)]
    for (const status of ["interrupted", "failed"] as const) {
      const unit = promptUnits(messages, status)[0]!
      expect(unit.status).toBe(status)
      expect(unit.final).toBeUndefined()
      expect(unit.partial).toEqual({ messageID: "b", ordinal: 0, text: "Second" })
      expect(unit.error).toBeUndefined()
    }
    expect(promptUnits([...messages, user("next", "Continue", 6)], "failed")[0]?.final?.text).toBe("Second")
  })

  test("typed internal-only empty Steps keep the settled reply across hydration, but never mask a failure or a new prompt", () => {
    const prompt = user("u", "Check", 1)
    const settled = assistant("answer", [text(0, "Ready", "final_answer")], 2)
    const notices = ["progress", "handback", "completed"].flatMap((type, index) => readMessageList({ data: [
      { type: "synthetic", id: `n${index}`, text: "Update", metadata: { source: "subagent_notification", type, childID: "ses_sub" }, time: { created: 4 + 3 * index } },
      { type: "assistant", id: `quiet${index}`, content: [], time: { created: 5 + 3 * index, completed: 6 + 3 * index } },
    ] }))
    const messages = [prompt, settled, ...notices]
    expect(promptUnits(messages)).toHaveLength(1)
    expect(promptUnits(messages)[0]?.messageIDs).toEqual(["u", "answer", "n0", "quiet0", "n1", "quiet1", "n2", "quiet2"])
    expect(promptUnits(messages)[0]?.final).toEqual({ messageID: "answer", ordinal: 0, text: "Ready" })
    expect(promptUnits(messages, "failed", "Provider unavailable")[0]?.final).toBeUndefined()
    expect(promptUnits([...messages.slice(0, -1), assistant("failed", [], 11, { error: "Provider unavailable" })])[0]?.error).toBe("Provider unavailable")
    expect(promptUnits([prompt, settled, user("u2", "Continue", 4), ...notices]).at(-1)?.final).toBeUndefined()
    expect(promptUnits([prompt, settled, { kind: "synthetic", id: "n", delivery: "queue", description: "Update", text: "Subagent notification", created: 4 }, assistant("quiet", [], 5)])[0]?.final).toBeUndefined()
    for (const earlier of [assistant("aside", [text(0, "Looking", "commentary")], 2), assistant("failed", [text(0, "Partial")], 2, { error: "Refused" }), assistant("pre", [text(0, "Checking"), tool("inspect", "read")], 2)]) {
      expect(promptUnits([prompt, earlier, ...notices])[0]?.final).toBeUndefined()
    }
  })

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

  test("keeps reported agent commands, exit codes, and unknown input on the Board", () => {
    const [unit] = promptUnits([user("u", "Run checks", 1), assistant("a", [
      tool("s1", "shell", "completed", { command: "bun run lint && bun run typecheck" }, { exit: 0 }),
      tool("s2", "shell", "running"),
    ], 2)], "running")
    expect(unit?.shells).toEqual([
      { id: "s1", eventID: "tool:s1", messageID: "a", command: "bun run lint && bun run typecheck", status: "completed", exit: 0 },
      { id: "s2", eventID: "tool:s2", messageID: "a", status: "running" },
    ])
  })

  test("retains the exact attempt across retries and deduplicates only a reported shell correlation", () => {
    const input = { command: "bun test" }
    const [unit] = promptUnits([user("u", "Check", 1), assistant("a", [
      tool("failed", "shell", "completed", input, { exit: 1 }),
      tool("retry", "bash", "completed", input, { exit: 0 }),
      tool("background", "shell", "completed", input, { shellID: "sh_1" }),
    ], 2), { kind: "shell", id: "record", shellID: "sh_1", ...input, status: "exited", exit: 2, created: 3 },
    assistant("b", [tool("retry", "shell", "completed", input, { timeout: true, exit: "invalid" })], 4)])
    expect(unit?.shells.map(shell => [shell.eventID, shell.messageID, shell.exit])).toEqual([
      ["tool:failed", "a", 1], ["tool:retry", "a", 0], ["shell:record", "record", 2], ["tool:retry", "b", undefined],
    ])
    expect(unit?.shells.at(-1)?.timeout).toBe(true)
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
    expect(activityLabel(part("shell", { command: "cd fixture && bun test selection.test.ts" }))).toBe("Running bun test")
    expect(activityLabel(part("shell", { command: "custom fixture-argument" }))).toBe("Running a command")
    expect(activityLabel(part("grep", { pattern: "x" }))).toBe("Searching for x")
  })
})
