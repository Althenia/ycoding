import { WireLimit } from "@ycoding-ai/remote"
import { readWireMessage } from "@ycoding-ai/remote/wire"
import { Session_Message_InfoSchema } from "../../../shared/src/protocol/generated/v5/ycoding/v5/session_pb"
import { decodeCompatible } from "../../../shared/src/protocol/v5/validate"

const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null
const digest = (value: unknown): value is string => typeof value === "string" && /^[0-9a-f]{64}$/.test(value)

type Row = { readonly messageID: string; readonly revision: string; readonly refs: readonly string[]; readonly message: Record<string, unknown>; readonly size: number }
export type TranscriptPage = {
  readonly sessionID: string
  readonly sourceEpoch: string
  readonly rows: ReadonlyMap<string, Row>
  readonly segments: ReadonlyMap<string, Uint8Array>
  readonly size: number
}

export function inventory(page?: TranscriptPage) {
  const rows = Array.from(page?.rows.values() ?? []).slice(0, 100).map((row) => ({ messageID: row.messageID, revision: row.revision, encodedBytes: row.size }))
  const utf8 = new TextEncoder()
  const claimBytes = rows.reduce((sum, row) => sum + utf8.encode(row.messageID).length + utf8.encode(row.revision).length + 24, 0)
  const segmentLimit = Math.min(512, Math.max(0, Math.floor((WireLimit.INLINE_BODY_BYTES - 4096 - claimBytes) / 66)))
  return {
    ...(page ? { sourceEpoch: page.sourceEpoch } : {}),
    rows,
    segments: Array.from(page?.segments.keys() ?? []).slice(0, segmentLimit),
  }
}

export async function materializePage(value: unknown, sessionID: string, previous?: TranscriptPage) {
  if (!record(value) || !record(value.transcript) || !record(value.session) || value.session.id !== sessionID ||
    !record(value.watermark) || value.watermark.aggregateID !== sessionID || typeof value.sourceEpoch !== "string" || !value.sourceEpoch ||
    !Array.isArray(value.messages) || value.messages.length !== 0 || value.headUnchanged === true) return undefined
  const manifest = value.transcript
  if (!Array.isArray(manifest.rows) || manifest.rows.length > 200 || !Array.isArray(manifest.segments) || manifest.segments.length > 4096) return undefined
  const prior = previous?.sessionID === sessionID && previous.sourceEpoch === value.sourceEpoch ? previous : undefined
  const known = inventory(prior)
  const offered = new Set(known.segments)
  const received = new Map<string, Uint8Array>()
  let bytes = 0
  for (const item of manifest.segments) {
    if (!record(item) || !digest(item.revision) || !(item.data instanceof Uint8Array) || !item.data.byteLength || received.has(item.revision)) return undefined
    bytes += item.data.length
    if (bytes > WireLimit.BULK_MESSAGE_BYTES) return undefined
    const data = item.data.slice()
    const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", data))
    if (Array.from(hash, (byte) => byte.toString(16).padStart(2, "0")).join("") !== item.revision) return undefined
    received.set(item.revision, data)
  }
  const rows = new Map<string, Row>()
  const segments = new Map<string, Uint8Array>()
  let size = 0
  for (const item of manifest.rows) {
    if (!record(item) || !record(item.row)) return undefined
    const id = item.row.messageID
    const revision = item.row.revision
    if (typeof id !== "string" || !id || typeof revision !== "string" || !revision || rows.has(id)) return undefined
    if (item.references === undefined) {
      const row = prior?.rows.get(id)
      if (row?.revision !== revision || !known.rows.some((claim) => claim.messageID === id)) return undefined
      if (item.row.encodedBytes !== undefined && item.row.encodedBytes !== row.size) return undefined
      size += row.size
      if (size > WireLimit.BULK_MESSAGE_BYTES) return undefined
      for (const ref of row.refs) segments.set(ref, prior!.segments.get(ref)!)
      rows.set(id, row)
      continue
    }
    if (!Array.isArray(item.references) || !item.references.length || item.references.length > 4096 || !item.references.every(digest)) return undefined
    const parts: Uint8Array[] = []
    let length = 0
    for (const ref of item.references) {
      const data = received.get(ref) ?? (offered.has(ref) ? prior?.segments.get(ref) : undefined)
      if (!data) return undefined
      length += data.length
      if (size + length > WireLimit.BULK_MESSAGE_BYTES) return undefined
      parts.push(data)
      segments.set(ref, data)
    }
    if (item.row.encodedBytes !== undefined && item.row.encodedBytes !== length) return undefined
    const body = parts.length === 1 ? parts[0]! : new Uint8Array(length)
    if (parts.length > 1) parts.reduce((offset, part) => { body.set(part, offset); return offset + part.length }, 0)
    const message = readWireMessage(Session_Message_InfoSchema, decodeCompatible(Session_Message_InfoSchema, body))
    if (!record(message) || message.id !== id) return undefined
    size += length
    rows.set(id, { messageID: id, revision, message, refs: item.references, size: length })
  }
  if (Array.from(received.keys()).some((key) => !segments.has(key))) return undefined
  const page: TranscriptPage = { sessionID, sourceEpoch: value.sourceEpoch, rows, segments, size }
  return { page, sequence: value.watermark.seq, value: { ...value, messages: Array.from(rows.values(), (row) => row.message) } }
}
