import { describe, expect, test } from "bun:test"
import type { AssistantPart, RemoteMessageView } from "../projection"
import { spineLive, spineMark } from "./focus-spine"
import { promptUnits } from "./prompt-units"
import type { TranscriptRow } from "./transcript-rows"

const row = (message: RemoteMessageView): TranscriptRow => ({ kind: "message", id: message.id, message, continued: false })
const tool = (name: string, status: "completed" | "failed" = "completed"): AssistantPart => ({ kind: "tool", callID: `call_${name}`, name, status, content: [] })
const assistant = (id: string, parts: readonly AssistantPart[], error?: string): RemoteMessageView => ({ kind: "assistant", id, parts, created: 1, ...(error === undefined ? {} : { error }) })

const first: RemoteMessageView = { kind: "user", id: "u1", text: "Trace the retry", state: "consumed", created: 1 }
const rows: readonly TranscriptRow[] = [
  row(first),
  { kind: "details", id: "details:u1", details: { unit: promptUnits([first], "idle")[0]!, expanded: false } },
  row(assistant("a_reply", [{ kind: "text", ordinal: 0, text: "Found it." }, tool("apply_patch")])),
  row(assistant("a_tool", [tool("read"), tool("apply_patch")])),
  row(assistant("a_explore", [tool("read"), { kind: "reasoning", ordinal: 0, text: "…" }])),
  row(assistant("a_sub", [tool("subagent")])),
  row(assistant("a_fail", [tool("shell", "failed")])),
  row(assistant("a_error", [], "Provider refused")),
  row({ kind: "shell", id: "sh_ok", shellID: "s1", command: "cargo test", status: "exited", exit: 0, created: 2 }),
  row({ kind: "shell", id: "sh_bad", shellID: "s2", command: "cargo test", status: "exited", exit: 101, created: 3 }),
  row({ kind: "system", id: "sys", text: "Compacted", created: 4 }),
  { kind: "decision", id: "decision:g1", decision: { sessionID: "ses_a", requestID: "g1", created: 4, reply: "once" } },
  row({ kind: "user", id: "u2", text: "Cap it", state: "consumed", created: 5 }),
]

describe("Focus spine", () => {
  test("streamed reply text retains its spine node until the outcome changes", () => {
    const reply = (text: string, error?: string) => spineMark(row(assistant("tail", [{ kind: "text", ordinal: 0, text }], error)))
    expect(reply("One two")).toBe(reply("One"))
    expect(reply("One two", "Failed")).toEqual({ kind: "error" })
    expect(reply("")).toBeUndefined()
  })

  test("each event row gets one node of its kind, and Details, exploration-only and notice rows carry the thread without one", () => {
    expect(rows.flatMap((item) => {
      const mark = spineMark(item)
      return mark ? [[item.id, mark.kind]] : []
    })).toEqual([
      ["u1", "prompt"], ["a_reply", "reply"], ["a_tool", "tool"], ["a_sub", "subagent"], ["a_fail", "error"], ["a_error", "error"],
      ["sh_ok", "tool"], ["sh_bad", "error"], ["decision:g1", "gate"], ["u2", "prompt"],
    ])
  })

  test("the continuous chat marks prompts without numbering them", () => {
    expect(spineMark(rows.at(-1)!)).toEqual({ kind: "prompt" })
  })

  test("the now segment flows only while visible, active and running or waiting", () => {
    expect(spineLive({ active: true, visible: true, running: true, waiting: false })).toBe(true)
    expect(spineLive({ active: true, visible: true, running: false, waiting: true })).toBe(true)
    expect(spineLive({ active: true, visible: true, running: false, waiting: false })).toBe(false)
    expect(spineLive({ active: false, visible: true, running: true, waiting: true })).toBe(false)
    expect(spineLive({ active: true, visible: false, running: true, waiting: true })).toBe(false)
  })
})
