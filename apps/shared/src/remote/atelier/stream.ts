import type { Component } from "../atelier.ts"
import { decode as decodeLegacy, unsupported } from "./legacy.ts"
import { apply as applyPatch, isFault, limits, record as decodeRecord, validate, type Fault, type IssueCode, type Spec, type UiRecord } from "./spec.ts"

export * as AtelierStream from "./stream.ts"

export type Segment =
  | { readonly type: "text"; readonly text: string }
  | { readonly type: "block"; readonly id: string }
  | { readonly type: "legacy"; readonly index: number }
  | { readonly type: "issue"; readonly index: number }
  | { readonly type: "pending" }

export type Issue = { readonly code: IssueCode; readonly block?: string; readonly path: string }
export type BlockState = { readonly type: "open" } | { readonly type: "final" } | { readonly type: "invalid"; readonly reason: string }
export type Block = { readonly id: string; readonly revision: number; readonly state: BlockState; readonly spec: Spec; readonly issue?: number }
export type Compiled = { readonly segments: readonly Segment[]; readonly blocks: readonly Block[]; readonly legacy: readonly Component[]; readonly issues: readonly Issue[] }

const marker = "```ycoding-ui"
const textLimit = 256 * 1024
const legacyRecords = 16
const legacyBytes = 64 * 1024
const legacyLine = 16 * 1024
const utf8 = new TextEncoder()
const size = (text: string) => utf8.encode(text).length
const blankLine = (text: string) => /^[ \t]*$/.test(text)
const isMap = (value: unknown): value is { readonly [key: string]: unknown } => !!value && typeof value === "object" && !Array.isArray(value)

type Fence = { readonly type: "prose" } | { readonly type: "example"; readonly delimiter: string; readonly width: number } | { readonly type: "interface"; readonly attempts: number }

export function fence(line: string): { readonly delimiter: string; readonly width: number; readonly rest: string } | undefined {
  const content = line.replace(/^ +/, "")
  const delimiter = content[0]
  if (line.length - content.length > 3 || (delimiter !== "`" && delimiter !== "~")) return undefined
  const rest = content.replace(delimiter === "`" ? /^`+/ : /^~+/, "")
  const width = content.length - rest.length
  return width >= 3 && !(delimiter === "`" && rest.includes("`")) ? { delimiter, width, rest } : undefined
}

function depth(line: string): number {
  const state = { quoted: false, escaped: false, current: 0, deepest: 0 }
  for (const char of line) {
    if (state.escaped) state.escaped = false
    else if (char === "\\" && state.quoted) state.escaped = true
    else if (char === '"') state.quoted = !state.quoted
    else if (state.quoted) continue
    else if (char === "{" || char === "[") {
      state.current += 1
      state.deepest = Math.max(state.deepest, state.current)
    } else if (char === "}" || char === "]") state.current = Math.max(0, state.current - 1)
  }
  return state.deepest
}

function parse(line: string): unknown {
  try {
    return JSON.parse(line)
  } catch {
    return undefined
  }
}

export function compile(text: string): Compiled {
  const compiler = new Compiler()
  compiler.push(text)
  return compiler.finish()
}

export class Compiler {
  private segments: Segment[] = []
  private blocks: Block[] = []
  private legacy: Component[] = []
  private issues: Issue[] = []
  private state: Fence = { type: "prose" }
  private line = ""
  private high = ""
  private readonly decoder = new TextDecoder("utf-8", { ignoreBOM: true })
  private textBytes = 0
  private legacyCount = 0
  private legacySize = 0
  private records = 0
  private recordBytes = 0
  private exhausted = false

  pushBytes(bytes: Uint8Array) {
    this.push(this.decoder.decode(bytes, { stream: true }))
  }

  push(text: string) {
    const joined = this.high + text
    const last = joined.charCodeAt(joined.length - 1)
    const held = last >= 0xd800 && last <= 0xdbff
    this.high = held ? joined.slice(-1) : ""
    const input = held ? joined.slice(0, -1) : joined
    const pieces = input.split("\n")
    pieces.slice(0, -1).forEach(piece => {
      const line = (this.line + piece).replace(/\r$/, "")
      this.line = ""
      this.consume(line, true)
    })
    this.line += pieces[pieces.length - 1]!
  }

  snapshot(): Compiled {
    const segments = [...this.segments]
    if (this.state.type === "interface") segments.push({ type: "pending" })
    if (this.state.type === "example") appendText(segments, this.line)
    if (this.state.type === "prose") {
      const content = this.line.replace(/^ +/, "")
      const opener = this.line.length - content.length <= 3 && (content.startsWith("`") || content.startsWith("~"))
      if (!opener) appendText(segments, this.line.replace(/\r+$/, ""))
    }
    return { segments, blocks: [...this.blocks], legacy: [...this.legacy], issues: [...this.issues] }
  }

  finish(): Compiled {
    const tail = this.decoder.decode() + (this.high ? "\ufffd" : "")
    this.high = ""
    if (tail) this.push(tail)
    if (this.line && this.state.type !== "interface") {
      const line = this.line.replace(/\r$/, "")
      this.line = ""
      this.consume(line, false)
    }
    if (this.state.type === "interface") this.issue("partial", undefined, "fence", true)
    return { segments: this.segments, blocks: this.blocks, legacy: this.legacy, issues: this.issues }
  }

  private issue(code: IssueCode, block: string | undefined, path: string, inline: boolean): number {
    const index = this.issues.length
    this.issues.push(block === undefined ? { code, path } : { code, block, path })
    if (inline) this.segments.push({ type: "issue", index })
    return index
  }

  private consume(line: string, newline: boolean) {
    this.textBytes += size(line) + (newline ? 1 : 0)
    if (this.textBytes > textLimit && !this.exhausted) {
      this.exhausted = true
      this.issue("limit", undefined, "text", false)
    }
    const state = this.state
    if (state.type === "prose" && line === marker) {
      this.state = { type: "interface", attempts: 0 }
      return
    }
    if (state.type === "prose") {
      const opened = fence(line)
      if (opened) this.state = { type: "example", delimiter: opened.delimiter, width: opened.width }
      appendText(this.segments, newline ? line + "\n" : line)
      return
    }
    if (state.type === "example") {
      const closing = fence(line)
      if (closing && closing.delimiter === state.delimiter && closing.width >= state.width && /^[ \t]*$/.test(closing.rest)) this.state = { type: "prose" }
      appendText(this.segments, newline ? line + "\n" : line)
      return
    }
    if (line === "```") {
      if (state.attempts === 0) this.issue("malformed", undefined, "fence", true)
      this.state = { type: "prose" }
      return
    }
    if (blankLine(line)) return
    this.state = { type: "interface", attempts: state.attempts + 1 }
    if (!this.exhausted) this.record(line)
  }

  private record(line: string) {
    if (size(line) > limits.recordBytes) {
      this.issue("limit", undefined, "record", true)
      return
    }
    const value = depth(line) <= limits.nesting ? parse(line) : undefined
    if (value === undefined) {
      this.issue("malformed", undefined, "record", true)
      return
    }
    const version = isMap(value) && Object.prototype.hasOwnProperty.call(value, "v") ? value.v : undefined
    if (version === 1) return this.legacyRecord(line)
    if (version === 2) return this.current(line, value)
    this.issue(typeof version === "number" ? "unsupported" : "malformed", undefined, "$.v", true)
  }

  private legacyRecord(line: string) {
    this.legacyCount += 1
    this.legacySize += size(line)
    if (this.legacyCount > legacyRecords || this.legacySize > legacyBytes) {
      this.exhausted = true
      this.issue("limit", undefined, "legacy", true)
      return
    }
    if (size(line) > legacyLine) {
      this.issue("limit", undefined, "legacy", true)
      return
    }
    const component = decodeLegacy(line)
    if (typeof component !== "string" && this.legacy.every(item => item.id !== component.id)) {
      this.segments.push({ type: "legacy", index: this.legacy.length })
      this.legacy.push(component)
      return
    }
    this.issue(component === unsupported ? "unsupported" : "malformed", undefined, "legacy", true)
  }

  private current(line: string, value: unknown) {
    this.records += 1
    this.recordBytes += size(line)
    if (this.records > limits.records || this.recordBytes > limits.totalBytes) {
      this.exhausted = true
      this.issue("limit", undefined, "records", true)
      return
    }
    const map = isMap(value) ? value : {}
    const read = (key: string) => Object.prototype.hasOwnProperty.call(map, key) && typeof map[key] === "string" && !/[\ud800-\udfff]/u.test(map[key]) ? map[key] : undefined
    const id = read("id")
    const named = id !== undefined && read("op") !== "create" && this.blocks.some(block => block.id === id) ? id : undefined
    const decoded = decodeRecord(value)
    if (isFault(decoded)) return this.reject(decoded, named)
    this.apply(decoded)
  }

  private reject(fault: Fault, block: string | undefined) {
    const index = this.issue(fault.code, block, fault.path, block === undefined)
    if (block !== undefined) this.blocks = this.blocks.map(item => item.id === block ? { ...item, issue: index } : item)
  }

  private apply(change: UiRecord) {
    const id = change.id
    const position = this.blocks.findIndex(block => block.id === id)
    const fault = (code: IssueCode): Fault => ({ code, path: id })
    if (position < 0) {
      if (change.op !== "create") return this.reject(fault("reference"), undefined)
      if (this.blocks.length >= limits.blocks) return this.reject(fault("limit"), undefined)
      const invalid = validate(change.spec)
      if (invalid) {
        this.issue(invalid.code, id, invalid.path, true)
        return
      }
      this.segments.push({ type: "block", id })
      this.blocks.push({ id, revision: 1, state: { type: "open" }, spec: change.spec })
      return
    }
    const block = this.blocks[position]!
    const outcome = ((): { readonly spec: Spec; readonly revision: number; readonly state: BlockState } | Fault => {
      if (change.op === "create") return fault("duplicate")
      if (change.base !== block.revision) return fault("revision")
      if (change.op === "invalidate" && block.state.type !== "invalid") return { spec: block.spec, revision: block.revision, state: { type: "invalid", reason: change.reason } }
      if (change.op === "finalize" && block.state.type === "open") return { spec: block.spec, revision: block.revision, state: { type: "final" } }
      if (change.op === "patch" && block.state.type === "open") {
        const next = applyPatch(block.spec, change.patch)
        return validate(next) ?? { spec: next, revision: block.revision + 1, state: { type: "open" } }
      }
      return fault("transition")
    })()
    if ("code" in outcome) return this.reject(outcome, id)
    this.blocks = this.blocks.map((item, index) => index === position ? { id, ...outcome } : item)
  }
}

function appendText(segments: Segment[], content: string) {
  if (!content) return
  const last = segments[segments.length - 1]
  if (last?.type === "text") {
    segments[segments.length - 1] = { type: "text", text: last.text + content }
    return
  }
  segments.push({ type: "text", text: content })
}
