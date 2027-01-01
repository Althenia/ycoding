import { describe, expect, test } from "bun:test"
import { boundHistory, FOLLOWING, HistoryChanges, messagePart, READING, readableText, reanchorHistory, shortenPage, textPart, weight, type HistoryEdges, type HistoryWindow } from "./history-window"
import type { RemoteMessageView } from "./projection"

const id = (index: number) => `msg_${String(index).padStart(6, "0")}`
const row = (index: number, text = "text"): RemoteMessageView => ({ kind: "user", id: id(index), created: index, text, state: "consumed" })
const rows = (from: number, to: number, text?: string) => Array.from({ length: to - from }, (_, index) => row(from + index, text))
const bytes = (messages: readonly RemoteMessageView[]) => messages.reduce((sum, message) => sum + weight(message), 0)
const indexes = (history: HistoryWindow) => history.messages.map((message) => Number(message.id.slice(4)))

describe("the loaded part of a long conversation", () => {
  test("a conversation within the limits stays the same object", () => {
    const history = { messages: rows(0, FOLLOWING.rows), before: "cursor" }
    expect(boundHistory(history)).toBe(history)
  })

  test("someone at the newest message keeps only the newest rows and can read on above them", () => {
    const held = boundHistory({ messages: rows(0, 1_000), before: "cursor" })
    expect(held.messages.length).toBeLessThanOrEqual(FOLLOWING.rows)
    expect(held.messages.at(-1)?.id).toBe(id(999))
    expect(held.before).toBe(held.messages[0]!.id)
    expect(held.gap).toBeUndefined()
  })

  test("someone far back keeps the rows around them and the newest ones, with one named gap", () => {
    const held = boundHistory({ messages: rows(0, 2_000) }, id(600))
    const shown = indexes(held)
    const hole = shown.indexOf(Number(held.gap!.slice(4)))
    expect(shown).toContain(599)
    expect(shown).toContain(601)
    expect(hole + 1).toBeLessThanOrEqual(READING.rows)
    expect(shown.length - hole - 1).toBeLessThanOrEqual(FOLLOWING.rows)
    expect(shown[hole + 1]! - shown[hole]!).toBeGreaterThan(1)
    expect(shown.at(-1)).toBe(1_999)
    expect(boundHistory(held, id(600))).toBe(held)
  })

  test("large messages count by size, in every script", () => {
    for (const text of ["x".repeat(500_000), "ก".repeat(500_000), "🌍".repeat(250_000)]) {
      const held = boundHistory({ messages: rows(0, 80, text) }, id(40))
      const hole = held.messages.findIndex((message) => message.id === held.gap)
      expect(indexes(held)).toContain(40)
      expect(bytes(held.messages.slice(0, hole + 1))).toBeLessThanOrEqual(READING.bytes)
      expect(bytes(held.messages.slice(hole + 1))).toBeLessThanOrEqual(FOLLOWING.bytes)
    }
  })

  test("byte-limited replies keep the first visible row and advance the gap with each loaded page", () => {
    const body = "x".repeat(2_031_616)
    const big = (index: number): RemoteMessageView => ({ kind: "assistant", id: id(index), created: index, completed: index + 1, parts: [{ kind: "reasoning", ordinal: 0, text: body }] })
    const anchor = big(689)
    const tail = rows(758, 764)
    let reader = [row(686), big(687), row(688), anchor, row(690), big(691), row(692)]
    for (const next of [693, 697, 701, 705]) {
      const incoming = [big(next), row(next + 1), big(next + 2), row(next + 3)]
      const held = boundHistory({ messages: [...reader, ...incoming, ...tail], gap: id(next + 3), before: reader[0]!.id }, anchor.id)
      const end = held.messages.findIndex((message) => message.id === held.gap)
      expect(held.messages.find((message) => message.id === anchor.id)).toBe(anchor)
      expect(held.messages.slice(end + 1)).toEqual(tail)
      expect(held.gap).toBe(id(next + 3))
      reader = held.messages.slice(0, end + 1)
      expect(reader.slice(reader.indexOf(anchor)).map((message) => message.id)).toEqual(rows(689, next + 4).map((message) => message.id))
      expect(bytes(reader)).toBeLessThanOrEqual(READING.bytes)
      expect(held.before).toBe(reader[0]!.id)
    }
  })

  test("when both page edges are near the reader, earlier and later large rows remain accessible without replacing the anchor or a loaded part", () => {
    const body = "y".repeat(2_031_616)
    const anchor = row(7, body)
    const opened: RemoteMessageView = { kind: "oversized", id: id(8), projected: true, state: "parts", part: { text: "middle", offset: 49_152, total: 100_000 } }
    const span = [...rows(0, 7, body), anchor, opened, ...rows(9, 18, body)]
    const held = boundHistory({ messages: [...span, ...rows(200, 205)], gap: id(17) }, anchor.id)
    expect(indexes(held)).toEqual([...Array.from({ length: 18 }, (_, n) => n), 200, 201, 202, 203, 204])
    expect(held.messages[7]).toBe(anchor)
    expect(held.messages[8]).toBe(opened)
    expect(bytes(held.messages.slice(0, 18))).toBeLessThanOrEqual(READING.bytes)
    for (const [index, item] of held.messages.slice(0, span.length).entries()) {
      if (span[index] !== item) expect(item).toEqual({ kind: "oversized", id: id(index), projected: true, state: "parts" })
    }
    expect(boundHistory(held, anchor.id)).toBe(held)
  })

  test("a device that only reads upwards keeps whole pages, so every edge can be read on from", () => {
    const pages: HistoryEdges = { before: (message) => Number(message.id.slice(4)) % 100 === 0 ? `cursor_${message.id}` : undefined, after: (message) => Number(message.id.slice(4)) % 100 === 99 }
    for (const reader of [0, 99, 100, 150, 199, 474, 700]) {
      const held = boundHistory({ messages: rows(0, 1_000), before: "cursor" }, id(reader), pages)
      expect(indexes(held)).toContain(reader)
      expect(held.messages.length).toBeLessThanOrEqual(READING.rows + FOLLOWING.rows)
      if (held.gap !== undefined) expect(Number(held.gap.slice(4)) % 100).toBe(99)
      expect(held.before).toBe(indexes(held)[0] === 0 ? "cursor" : `cursor_${held.messages[0]!.id}`)
      expect(held.lost).toBeUndefined()
    }
  })

  test("new messages without a cursor stay up to half a page over the limit, then the page has to be read again", () => {
    const none: HistoryEdges = { before: () => undefined, after: () => false }
    const near = { messages: rows(0, 150), before: "cursor" }
    expect(boundHistory(near, undefined, none)).toBe(near)
    const over = boundHistory({ messages: rows(0, 151), before: "cursor" }, undefined, none)
    expect(over.lost).toBe(true)
    expect(over.before).toBeUndefined()
    expect(over.messages.length).toBeLessThanOrEqual(FOLLOWING.rows)
    expect(over.messages.at(-1)?.id).toBe(id(150))
  })

  test("going back to the newest message drops the rows above the gap", () => {
    const back = boundHistory(boundHistory({ messages: rows(0, 2_000) }, id(600)))
    expect(back.gap).toBeUndefined()
    expect(indexes(back)[0]).toBeGreaterThanOrEqual(1_800)
    expect(back.before).toBe(back.messages[0]!.id)
  })

  test("a page edge never rests on a message the device has not stored", () => {
    const pending: RemoteMessageView = { kind: "user", id: "msg_pending", created: 5_000, text: "queued", state: "pending" }
    const held = boundHistory({ messages: [...rows(0, 2_000), pending] }, id(600))
    expect(held.gap).not.toBe(pending.id)
    expect(held.messages.at(-1)).toBe(pending)
  })

  test("live skill events and local notices do not become history cursors", () => {
    const local: RemoteMessageView[] = [
      { kind: "notice", notice: "skill", id: "evt_skill", created: 1, text: "Activated" },
      { kind: "notice", notice: "revert", id: "msg_revert", created: 2, text: "Reverted" },
      { kind: "notice", notice: "guardrail-closed", id: "msg_closed", created: 3, text: "Closed" },
    ]
    const next = [row(0), ...local, row(500)]
    expect(reanchorHistory({ messages: [...next.slice(0, -1), row(4), row(500)], gap: id(4) }, next).gap).toBe(id(0))
  })

  test("a deleted edge moves to the nearest message that is left", () => {
    const messages = [...rows(0, 10), ...rows(500, 510)]
    const next = messages.filter((message) => message.id !== id(9) && message.id !== id(0))
    expect(reanchorHistory({ messages, before: id(0), gap: id(9) }, next)).toEqual({ messages: next, before: id(1), gap: id(8) })
  })
})

describe("a message too large to keep", () => {
  test("a row over the limit and the heaviest rows of a heavy page are read in parts, the others stay whole", () => {
    const large = shortenPage([row(0), row(1, "x".repeat(3 * 1024 * 1024)), row(2)])
    expect(large.map((message) => message.kind)).toEqual(["user", "oversized", "user"])
    const heavy = shortenPage([...rows(0, 9, "x".repeat(600_000)), row(9)])
    expect(bytes(heavy)).toBeLessThanOrEqual(8 * 1024 * 1024)
    expect(heavy.map((message) => message.id)).toEqual(rows(0, 10).map((message) => message.id))
    expect(heavy.at(-1)?.kind).toBe("user")
    const small = rows(0, 10)
    expect(shortenPage(small)).toBe(small)
  })

  test("a queued prompt is never replaced", () => {
    const queued: RemoteMessageView = { kind: "user", id: "msg_queued", created: 1, text: "x".repeat(5 * 1024 * 1024), state: "pending" }
    expect(shortenPage([queued])[0]).toBe(queued)
  })

  test("readable parts keep public tool output and answers but never private reasoning", () => {
    const words = readableText({ kind: "assistant", id: "msg_read", created: 1, completed: 3, parts: [
      { kind: "reasoning", ordinal: 0, text: "private before" },
      { kind: "tool", callID: "call_a", name: "shell", status: "completed", input: { command: "echo __file__" }, content: [{ kind: "text", text: "__file__" }] },
      { kind: "reasoning", ordinal: 1, text: "private after" },
      { kind: "text", ordinal: 0, phase: "final_answer", text: "Saved **the file**." },
    ] })
    expect(words).toBe('shell {"command":"echo __file__"}\n\n__file__\n\nSaved **the file**.')
  })

  test("the whole-message fallback includes the stored shell output but excludes internal tool calls", () => {
    expect(readableText({ kind: "shell", id: "msg_done", shellID: "sh_1", created: 1, command: "printf hello", status: "exited",
      output: { text: "hello", cursor: 5, size: 5, truncated: false } })).toBe("printf hello\n\nhello")
    expect(readableText({ kind: "assistant", id: "msg_hidden", created: 1, parts: [
      { kind: "tool", name: "goal", status: "completed", callID: "call_hidden", content: [{ kind: "text", text: "internal" }] },
      { kind: "tool", name: "skill", status: "completed", callID: "call_active", structured: { alreadyActive: true }, content: [] },
      { kind: "text", ordinal: 0, text: "Visible" },
    ] })).toBe("Visible")
  })

  test("its parts join to the whole text and never split a character", () => {
    const text = "a🌍ก".repeat(40_000)
    const whole = readableText(row(0, text))
    const parts: string[] = []
    for (let at: number | undefined = 0; at !== undefined;) {
      const part: ReturnType<typeof textPart> = textPart(whole, at, messagePart)
      expect(new TextDecoder().decode(new TextEncoder().encode(part.text))).toBe(part.text)
      expect(part.text.length).toBeLessThanOrEqual(messagePart)
      parts.push(part.text)
      at = part.next
    }
    expect(parts.join("")).toBe(text)
    expect(textPart("", 0, messagePart)).toEqual({ text: "", offset: 0, total: 0 })
  })
})

describe("a page that was read before a change", () => {
  const page = rows(0, 3)
  test("leaves out messages deleted since", () => {
    const changes = new HistoryChanges()
    changes.note("session.input.deleted", { inputID: id(1) }, 9)
    expect(changes.settle(page, 8, new Set())?.map((message) => message.id)).toEqual([id(0), id(2)])
    expect(changes.settle(page, 9, new Set())).toHaveLength(3)
  })

  test("is read again after an edit it does not contain, unless the newer row is loaded", () => {
    const changes = new HistoryChanges()
    changes.note("session.text.ended", { assistantMessageID: id(1) }, 9)
    expect(changes.settle(page, 8, new Set())).toBeUndefined()
    expect(changes.settle(page, 8, new Set([id(1)]))).toHaveLength(3)
  })

  test("a stale history page cannot overwrite a newer rating or its removal", () => {
    const changes = new HistoryChanges()
    for (const [seq, rating] of [[7, "up"], [9, undefined]] as const) {
      changes.note("session.message.rated", { messageID: id(1), rating }, seq)
      expect(changes.settle(page, seq - 1, new Set())).toBeUndefined()
      expect(changes.settle(page, seq, new Set())).toHaveLength(3)
      expect(changes.settle(page, seq - 1, new Set([id(1)]))).toHaveLength(3)
    }
  })

  test("is read again after a revert and after more changes than are remembered", () => {
    const reverted = new HistoryChanges()
    reverted.note("session.revert.committed", {}, 9)
    expect(reverted.settle(page, 8, new Set())).toBeUndefined()
    const busy = new HistoryChanges()
    for (let seq = 10; seq < 600; seq += 1) busy.note("session.input.deleted", { inputID: id(seq) }, seq)
    expect(busy.settle(page, 9, new Set())).toBeUndefined()
    expect(busy.settle(page, 600, new Set())).toHaveLength(3)
  })
})
