import type { AssistantPart, OversizedMessage, RemoteMessageView } from "./projection"
import { mediaLabels } from "./presentation/media-results"

type Limit = { readonly rows: number; readonly bytes: number }

/** Rows around the reader. */
export const READING: Limit = { rows: 200, bytes: 16 * 1024 * 1024 }
/** The newest rows, which stay loaded wherever the reader is. */
export const FOLLOWING: Limit = { rows: 100, bytes: 8 * 1024 * 1024 }
/** One row and one page. A larger row is read part by part. */
const ROW = 4 * 1024 * 1024
const PAGE = 8 * 1024 * 1024
/** Text of one part of a very large message: bytes from a current device, characters from an older one. */
export const messagePart = 48 * 1024
/** How far the newest rows may pass their limit while no row offers a cursor to read on from. */
const SLACK: Limit = { rows: FOLLOWING.rows * 3 / 2, bytes: FOLLOWING.bytes * 3 / 2 }
const REMEMBERED = 512
const READER_NEIGHBORS = 32

/** Messages in order. `gap` names the last message above rows that are not loaded. */
export type HistoryWindow = {
  readonly messages: readonly RemoteMessageView[]
  readonly before?: string
  readonly gap?: string
  /** Rows left the top and no cursor leads back to them until the newest page is read again. */
  readonly lost?: true
}

/** Where the device can read on: the cursor for the page above a message, and whether it can read the page below one. */
export type HistoryEdges = {
  readonly before: (message: RemoteMessageView) => string | undefined
  readonly after: (message: RemoteMessageView) => boolean
}

const weights = new WeakMap<object, number>()

/** Bytes one value can hold in memory, counting two for every UTF-16 unit. */
export function measure(value: unknown): number {
  if (typeof value === "string") return 16 + value.length * 2
  if (typeof value !== "object" || value === null) return 8
  return Object.entries(value).reduce((sum, entry) => sum + entry[0].length * 2 + 16 + measure(entry[1]), 32)
}

/** `measure` of one message, remembered because rows are never changed in place. */
export function weight(message: RemoteMessageView): number {
  const known = weights.get(message)
  if (known !== undefined) return known
  const size = measure(message)
  weights.set(message, size)
  return size
}

function stored(message: RemoteMessageView): boolean {
  if (!message.id.startsWith("msg_")) return false
  if (message.kind === "user") return message.state !== "pending"
  if (message.kind === "synthetic") return message.pending !== true
  if (message.kind === "oversized") return message.projected
  if (message.kind === "notice") return message.notice === "skill" || message.notice === "agent-switched" || message.notice === "model-switched"
  return message.kind === "assistant" || message.kind === "shell" || message.kind === "system"
}

/** The row that stands for a message too large to keep loaded. Its text is read in parts. */
export const inParts = (message: Pick<RemoteMessageView, "id">): OversizedMessage => ({ kind: "oversized", id: message.id, projected: true, state: "parts" })

export const messageReader = (message: RemoteMessageView | undefined) =>
  message?.kind === "oversized" ? message : message?.kind === "assistant" ? message.shortened : undefined

/** Replaces every stored row above the row limit. */
export function shortenRows(messages: readonly RemoteMessageView[]): readonly RemoteMessageView[] {
  if (!messages.some((message) => weight(message) > ROW && stored(message))) return messages
  return messages.map((message) => weight(message) > ROW && stored(message) ? inParts(message) : message)
}

function shortenTo(rows: readonly RemoteMessageView[], budget: number, anchor?: number): readonly RemoteMessageView[] {
  let excess = rows.reduce((sum, message) => sum + weight(message), 0) - budget
  if (excess <= 0) return rows
  const candidates = rows.flatMap((message, index) => {
    if (index === anchor || message.kind === "oversized" || !stored(message)) return []
    if (anchor !== undefined && message.kind !== "user" && !(message.kind === "assistant" && message.completed !== undefined)) return []
    const part = inParts(message)
    const saved = weight(message) - weight(part) - (anchor === undefined ? 0 : 2 * messagePart)
    return saved > 0 ? [{ index, part, saved }] : []
  })
  if (candidates.length === 0) return rows
  const result = [...rows]
  for (const item of candidates.toSorted((a, b) => b.saved - a.saved)) {
    result[item.index] = item.part
    excess -= item.saved
    if (excess <= 0) break
  }
  return result
}

/** The page with its heaviest rows replaced until it fits the page limit. */
export function shortenPage(messages: readonly RemoteMessageView[]): readonly RemoteMessageView[] {
  return shortenTo(shortenRows(messages), PAGE)
}

/** The readable text of one message in order, for a device that can only send it whole. */
export function readableText(message: RemoteMessageView): string {
  if (message.kind === "assistant") return message.parts.flatMap(part => {
    if (part.kind !== "tool") return part.kind === "text" ? [part.text] : []
    if (!publicTool(part)) return []
    const media = mediaLabels(part)
    if (media.length) return media
    return [`${part.name} ${part.inputText ?? JSON.stringify(part.input ?? {})}`,
      ...part.content.flatMap(item => item.kind === "text" ? [item.text] : item.kind === "image" ? [item.name ?? item.mime] : item.type === "file" ? [item.summary] : []),
      part.error ?? ""]
  }).filter(Boolean).join("\n\n")
  if (message.kind === "shell") return [message.command, message.output?.text].filter(Boolean).join("\n\n")
  return "text" in message && typeof message.text === "string" ? message.text : ""
}

export function publicTool(part: Extract<AssistantPart, { kind: "tool" }>) {
  return part.name !== "goal" && (part.name !== "skill" || part.status !== "completed" || part.structured?.alreadyActive !== true)
}

export type MessagePart = {
  readonly text: string
  readonly offset: number
  readonly next?: number
  readonly total: number
  readonly revision?: string
  readonly found?: number
  readonly foundEnd?: number
  readonly match?: { readonly start: number; readonly end: number }
}

const position = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const utf8 = new TextEncoder()
const decoder = new TextDecoder("utf-8", { ignoreBOM: true })

export function readMessagePart(value: unknown, wanted: number, search = false): MessagePart | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const [text, offset, next, total, revision, found, foundEnd] = ["text", "offset", "next", "total", "revision", "found", "foundEnd"].map((key): unknown => Reflect.get(value, key))
  if (typeof text !== "string" || text.length > messagePart + 3 || typeof revision !== "string" || !revision || utf8.encode(revision).length > 64 ||
    !position(offset) || !position(total) || offset > total || next !== undefined && !position(next)) return undefined
  const bytes = utf8.encode(text)
  const end = offset + bytes.length
  if (end > total || end < total && !bytes.length || next !== (end < total ? end : undefined) || decoder.decode(bytes) !== text) return undefined
  const part = { text, offset, total, revision, ...(next === undefined ? {} : { next }) }
  if (!search) {
    const start = Math.min(total, wanted)
    const within = start - offset
    if (found !== undefined || foundEnd !== undefined || within < 0 || within > 3 || within && (bytes[within]! & 0xc0) !== 0x80 || end > start + messagePart) return undefined
    return part
  }
  if (!position(found) || !position(foundEnd) || found < offset || foundEnd <= found || foundEnd > end || end > offset + messagePart + 3) return undefined
  const startByte = found - offset
  const endByte = foundEnd - offset
  if ((bytes[startByte]! & 0xc0) === 0x80 || (bytes[endByte]! & 0xc0) === 0x80) return undefined
  const start = decoder.decode(bytes.subarray(0, startByte)).length
  return { ...part, found, foundEnd, match: { start, end: start + decoder.decode(bytes.subarray(startByte, endByte)).length } }
}

/** One part of `text`, never inside a character. */
export function textPart(text: string, offset: number, limit: number): MessagePart {
  const boundary = (at: number) => {
    const end = Math.max(0, Math.min(text.length, at))
    const unit = text.charCodeAt(end)
    return end > 0 && unit >= 0xdc00 && unit <= 0xdfff ? end - 1 : end
  }
  const start = boundary(offset)
  const end = boundary(offset + limit)
  return { text: text.slice(start, end), offset: start, ...(end < text.length ? { next: end } : {}), total: text.length }
}

const anchor = (message: RemoteMessageView) => message.kind === "compaction" ? message.id.startsWith("msg_") : stored(message)

/** A device with the current contract reads on from any message it has stored. */
export const storedEdges: HistoryEdges = { before: (message) => anchor(message) ? message.id : undefined, after: anchor }

const place = (messages: readonly RemoteMessageView[], id?: string) => id === undefined ? -1 : messages.findIndex((message) => message.id === id)

const firstCursor = (messages: readonly RemoteMessageView[], edges: HistoryEdges) => {
  const first = messages.find((message) => edges.before(message) !== undefined)
  return first === undefined ? undefined : edges.before(first)
}
export const lastEdge = (messages: readonly RemoteMessageView[], edges: HistoryEdges) => messages.findLast(edges.after)?.id

const anyEdge: HistoryEdges = { before: (message) => message.id, after: () => true }

const fits = (messages: readonly RemoteMessageView[], limit: Limit) =>
  messages.length <= limit.rows && messages.reduce((sum, message) => sum + weight(message), 0) <= limit.bytes

/**
 * The range next to `reader` that stays: what three quarters of `limit` hold, with both ends moved to
 * rows the device can read on from, or the page the reader is in. Nothing when neither fits.
 */
function around(messages: readonly RemoteMessageView[], reader: number, limit: Limit, edges: HistoryEdges): { readonly start: number; readonly end: number } | undefined {
  if (fits(messages, limit)) return { start: 0, end: messages.length }
  let start = reader
  let end = reader + 1
  let bytes = weight(messages[reader]!)
  let older = start > 0
  let newer = end < messages.length
  while (older || newer) {
    const up = older && (!newer || reader - start <= end - reader)
    const next = weight(messages[up ? start - 1 : end]!)
    if (end - start >= limit.rows * 3 / 4 || bytes + next > limit.bytes * 3 / 4) {
      if (up) older = false
      else newer = false
      continue
    }
    bytes += next
    if (up) start -= 1
    else end += 1
    older &&= start > 0
    newer &&= end < messages.length
  }
  const within = (from: number, to: number) => fits(messages.slice(from, to), limit)
  const top = (index: number) => index === 0 || edges.before(messages[index]!) !== undefined
  const bottom = (index: number) => index === messages.length || edges.after(messages[index - 1]!)
  const nearest = (from: number, step: 1 | -1, ok: (index: number) => boolean, allowed: (index: number) => boolean) => {
    for (let index = from; allowed(index); index += step) if (ok(index)) return index
    return undefined
  }
  const first = nearest(start, -1, top, (index) => index >= 0 && within(index, end)) ?? nearest(start, 1, top, (index) => index <= reader)
  const last = first === undefined ? undefined
    : nearest(end, 1, bottom, (index) => index <= messages.length && within(first, index)) ?? nearest(end, -1, bottom, (index) => index > reader)
  if (first !== undefined && last !== undefined && within(first, last)) return { start: first, end: last }
  const pageStart = nearest(reader, -1, top, (index) => index >= 0)
  const pageEnd = nearest(reader + 1, 1, bottom, (index) => index <= messages.length)
  return pageStart === undefined || pageEnd === undefined || !within(pageStart, pageEnd) ? undefined : { start: pageStart, end: pageEnd }
}

function fitReader(history: HistoryWindow, reader: number, first: number, last: number): HistoryWindow {
  if (reader < 0 || fits(history.messages.slice(first, last), READING)) return history
  const start = Math.max(first, Math.min(reader - READER_NEIGHBORS / 2, last - READER_NEIGHBORS - 1))
  const end = Math.min(last, start + READER_NEIGHBORS + 1)
  const near = history.messages.slice(start, end)
  const lighter = shortenTo(near, READING.bytes * 3 / 4, reader - start)
  if (lighter === near) return history
  return { ...history, messages: [...history.messages.slice(0, start), ...lighter, ...history.messages.slice(end)] }
}

/**
 * Keeps the rows around the reader and the newest rows, and leaves out what lies between or above
 * them once they pass their limits. Without a reader only the newest rows stay.
 */
export function boundHistory(input: HistoryWindow, readerID?: string, edges = storedEdges): HistoryWindow {
  const hole = place(input.messages, input.gap)
  const reader = place(input.messages, readerID)
  const above = reader >= 0 && reader <= hole
  const first = above ? 0 : hole + 1
  const last = above ? hole + 1 : input.messages.length
  const history = fitReader(input, reader, first, last)
  const { messages } = history
  const run = messages.slice(first, last)
  const live = above ? messages.slice(hole + 1) : run
  if (live.length === 0) return history
  const newest = around(live, live.length - 1, FOLLOWING, edges) ?? (fits(live, SLACK) ? { start: 0 } : around(live, live.length - 1, FOLLOWING, anyEdge))
  const liveStart = (above ? hole + 1 : first) + (newest?.start ?? live.length - 1)
  const from = (start: number): HistoryWindow => {
    if (start === 0 && history.gap === undefined) return history
    const rest = start === 0 ? messages : messages.slice(start)
    const before = start === 0 ? history.before : firstCursor(rest, edges)
    return { messages: rest, ...(before === undefined ? {} : { before }), ...(start > 0 && before === undefined ? { lost: true as const } : {}) }
  }
  if (reader < 0) return from(liveStart)
  const kept = around(run, reader - first, READING, edges)
  if (kept === undefined) return from(liveStart)
  const start = first + kept.start
  const end = first + kept.end
  if (!above && end >= liveStart) return from(start)
  if (above && start === 0 && end === hole + 1 && liveStart === hole + 1) return history
  const before = start === 0 ? history.before : firstCursor(messages.slice(start), edges)
  const upper = messages.slice(start, end)
  const gap = lastEdge(upper, edges)
  if (gap === undefined) return from(liveStart)
  return { messages: [...upper, ...messages.slice(liveStart)], ...(before === undefined ? {} : { before }), gap }
}

/** Moves both edges off messages that `next` no longer holds. */
export function reanchorHistory(history: HistoryWindow, next: readonly RemoteMessageView[], edges = storedEdges): HistoryWindow {
  const lost = (id?: string) => id !== undefined && place(history.messages, id) >= 0 && place(next, id) < 0
  const before = lost(history.before) ? firstCursor(next, edges) : history.before
  if (!lost(history.gap)) return { messages: next, ...(before === undefined ? {} : { before }), ...(history.gap === undefined ? {} : { gap: history.gap }) }
  const held = new Set(next.map((message) => message.id))
  const gap = lastEdge(history.messages.slice(0, place(history.messages, history.gap)).filter((message) => held.has(message.id)), edges)
  const reachable = gap === undefined ? firstCursor(next, edges) : before
  return { messages: next, ...(reachable === undefined ? {} : { before: reachable }), ...(gap === undefined ? {} : { gap }) }
}

/** Remembers which messages changed at which event, so a page read before the change brings nothing stale back. */
export class HistoryChanges {
  readonly #deleted = new Map<string, number>()
  readonly #edited = new Map<string, number>()
  #forgotten = 0

  clear() {
    this.#deleted.clear()
    this.#edited.clear()
    this.#forgotten = 0
  }

  note(type: unknown, data: unknown, seq: number) {
    if (typeof data !== "object" || data === null) return
    if (type === "session.revert.committed") this.#forgotten = Math.max(this.#forgotten, seq)
    const input = Reflect.get(data, "inputID")
    if (type === "session.input.deleted" && typeof input === "string") return this.#remember(this.#deleted, input, seq)
    const consumed = type === "session.input.consumed" ? Reflect.get(data, "inputIDs") : undefined
    if (Array.isArray(consumed)) consumed.forEach((id) => { if (typeof id === "string") this.#remember(this.#edited, id, seq) })
    const assistant = Reflect.get(data, type === "session.message.rated" ? "messageID" : "assistantMessageID")
    if (typeof assistant === "string") this.#remember(this.#edited, assistant, seq)
  }

  #remember(log: Map<string, number>, id: string, seq: number) {
    log.delete(id)
    log.set(id, seq)
    if (log.size <= REMEMBERED) return
    const oldest = log.entries().next().value
    if (oldest === undefined) return
    log.delete(oldest[0])
    this.#forgotten = Math.max(this.#forgotten, oldest[1])
  }

  /** The page without rows deleted since it was read, or nothing when it has to be read again. */
  settle(page: readonly RemoteMessageView[], watermark: number, resident: ReadonlySet<string>): readonly RemoteMessageView[] | undefined {
    if (watermark < this.#forgotten) return undefined
    const later = (log: ReadonlyMap<string, number>, id: string) => (log.get(id) ?? -1) > watermark
    if (page.some((message) => !resident.has(message.id) && !later(this.#deleted, message.id) && later(this.#edited, message.id))) return undefined
    return page.filter((message) => !later(this.#deleted, message.id))
  }
}
