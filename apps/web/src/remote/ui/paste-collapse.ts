import type { PasteCollapseMode } from "./workspace-display"

export type CollapsedPaste = {
  readonly id: string
  readonly text: string
  readonly lineCount: number
  readonly expanded: boolean
}

export function normalizePasteText(text: string): string {
  return text.replace(/\r\n?/g, "\n")
}

export function countPasteLines(text: string): number {
  const normalized = normalizePasteText(text)
  if (normalized.length === 0) return 0
  return normalized.split("\n").length
}

export function shouldCollapsePaste(text: string, mode: PasteCollapseMode): boolean {
  if (mode === "never") return false
  return countPasteLines(text) > Number(mode)
}

export function formatPasteLabel(lineCount: number): string {
  return `Pasted ${lineCount} ${lineCount === 1 ? "line" : "lines"}`
}

export function formatPastePreview(text: string): string {
  const firstLine = normalizePasteText(text)
    .split("\n")
    .map((line) => line.trim())
    .find((line) => line.length > 0) ?? ""
  return firstLine.length > 72 ? `${firstLine.slice(0, 72)}…` : firstLine
}

export function mergeCollapsedPastes(pastes: readonly { readonly text: string }[], draftText: string): string {
  if (pastes.length === 0) return draftText
  const blocks = pastes.map((item) => item.text)
  if (!draftText.trim()) return blocks.join("\n\n")
  return [...blocks, draftText].join("\n\n")
}
