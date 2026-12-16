import type { Component } from "../atelier.ts"

export const utf8 = new TextEncoder()
export const size = (text: string) => utf8.encode(text).length
export const unsafe = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069\ud800-\udfff]/gu
export const clean = (text: string) => text.replace(unsafe, "")
export const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
export const field = (value: unknown, limit: number): value is string => typeof value === "string" && size(value) <= limit && !/[\t\n\r]/.test(value) && clean(value) === value
export const decimal = (value: string) => /^-?\d+(?:\.\d+)?$/.test(value) && Number.isFinite(Number(value))
export const fields = new Set(["v", "id", "kind", "title", "text", "columns", "rows", "operation"])
export const simple = new Set(["code", "diff", "tool", "test", "terminal"])
export const data = new Set(["chart", "table", "diagram", "artifact"])
export const malformed = "Malformed UI component"
export const unsupported = "Unsupported UI component"
export const limit = "UI composition limit exceeded"

export function decode(line: string): Component | string {
  let quoted = false
  let escaped = false
  let depth = 0
  for (const char of line) {
    if (escaped) {
      escaped = false
      continue
    }
    if (quoted && char === "\\") escaped = true
    if (char === '"') quoted = !quoted
    if (quoted) continue
    if (char === "{" || char === "[") depth++
    if (char === "}" || char === "]") depth--
    if (depth > 3 || depth < 0) return malformed
  }
  let value: unknown
  try {
    value = JSON.parse(line)
  } catch {
    return malformed
  }
  if (!record(value) || typeof value.v !== "number") return malformed
  if (value.v !== 1) return unsupported
  if (typeof value.kind !== "string") return malformed
  if (!simple.has(value.kind) && !data.has(value.kind)) return unsupported
  if (Object.keys(value).some(key => !fields.has(key)) || typeof value.id !== "string" || !/^[a-zA-Z0-9_.-]{1,64}$/.test(value.id)) return malformed
  if (!field(value.title, 160) || !value.title.trim() || typeof value.text !== "string" || !value.text || size(value.text) > 8192 || clean(value.text) !== value.text) return malformed
  const base = { id: value.id, kind: value.kind, title: value.title, text: value.text }
  if (simple.has(value.kind)) return value.columns === undefined && value.rows === undefined && value.operation === undefined ? { ...base, columns: [], rows: [] } : malformed
  const columns = value.columns
  const rows = value.rows
  if (!Array.isArray(columns) || !columns.length || columns.length > 8 || !columns.every(cell => field(cell, 80) && cell.length)) return malformed
  if (!Array.isArray(rows) || !rows.length || rows.length > 64 || !rows.every(row => Array.isArray(row) && row.length === columns.length && row.every(cell => field(cell, 256)))) return malformed
  if (value.kind === "chart" || value.kind === "diagram") {
    if (columns.length !== 2 || !rows.every(row => row[0] && row[1] && (value.kind !== "chart" || decimal(row[1])))) return malformed
  }
  if (value.kind !== "artifact") return value.operation === undefined ? { ...base, columns, rows } : malformed
  if (typeof value.operation !== "string" || !["add", "subtract", "multiply", "divide"].includes(value.operation) || !decimal(rows[0].at(-1))) return malformed
  return { ...base, columns, rows, operation: value.operation }
}
