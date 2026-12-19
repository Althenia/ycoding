import { describe, expect, test } from "bun:test"
import {
  countPasteLines,
  formatPasteLabel,
  formatPastePreview,
  mergeCollapsedPastes,
  normalizePasteText,
  shouldCollapsePaste,
} from "./paste-collapse"

const lines = (count: number) => Array.from({ length: count }, (_, index) => `line ${index + 1}`).join("\n")

describe("paste-collapse helpers", () => {
  test("normalizes line endings and counts lines accurately", () => {
    expect(normalizePasteText("a\r\nb\rc\nd")).toBe("a\nb\nc\nd")
    expect(countPasteLines("")).toBe(0)
    expect(countPasteLines("single line")).toBe(1)
    expect(countPasteLines("a\r\nb\rc")).toBe(3)
  })

  test("collapses only when line count exceeds the configured threshold and never disables collapsing", () => {
    expect(shouldCollapsePaste("plain words", "5")).toBe(false)
    expect(shouldCollapsePaste(lines(5), "5")).toBe(false)
    expect(shouldCollapsePaste(lines(6), "5")).toBe(true)
    expect(shouldCollapsePaste(lines(10), "10")).toBe(false)
    expect(shouldCollapsePaste(lines(11), "10")).toBe(true)
    expect(shouldCollapsePaste(lines(25), "25")).toBe(false)
    expect(shouldCollapsePaste(lines(26), "25")).toBe(true)
    expect(shouldCollapsePaste(lines(100), "never")).toBe(false)
  })

  test("formats label and preview and merges collapsed pastes with draft text", () => {
    expect(formatPasteLabel(12)).toBe("Pasted 12 lines")
    expect(formatPastePreview("\n  first meaningful line  \nsecond")).toBe("first meaningful line")
    expect(formatPastePreview("x".repeat(90)).length).toBeLessThanOrEqual(73)
    expect(formatPastePreview("x".repeat(90)).endsWith("…")).toBe(true)
    expect(mergeCollapsedPastes([], "hello")).toBe("hello")
    expect(mergeCollapsedPastes([{ text: "block 1" }, { text: "block 2" }], "")).toBe("block 1\n\nblock 2")
    expect(mergeCollapsedPastes([{ text: "block 1" }], "explain this")).toBe("block 1\n\nexplain this")
  })
})
