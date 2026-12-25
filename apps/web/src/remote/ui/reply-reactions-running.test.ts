import { describe, expect, test } from "bun:test"
import type { RemoteMessageView } from "../projection"
import { showsReactions } from "./reply-reactions"

const prompt = (id: string): RemoteMessageView => ({ kind: "user", id, text: id, delivery: "steer", state: "promoted", created: 1 })
const reply = (id: string): RemoteMessageView => ({ kind: "assistant", id, parts: [{ kind: "text", ordinal: 0, text: "Done." }], created: 2, completed: 3 })

describe("Reply thumbs and retry while the Session runs", () => {
  const messages = [prompt("msg_1"), reply("msg_2"), prompt("msg_3"), reply("msg_4")]

  test("wait for the open turn to settle, so the live activity line has nothing to cover", () => {
    expect(showsReactions(messages, "msg_4", true)).toBe(false)
    expect(showsReactions(messages, "msg_4", false)).toBe(true)
  })

  test("stay on an earlier turn's reply", () => {
    expect(showsReactions(messages, "msg_2", true)).toBe(true)
  })
})
