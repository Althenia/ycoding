import type { ResolvedFileReference } from "./ui/transcript-links"

const types = new Map(Object.entries({
  html: "text/html", htm: "text/html", md: "text/markdown", markdown: "text/markdown", csv: "text/csv", tsv: "text/tab-separated-values",
  svg: "image/svg+xml", jpg: "image/jpeg", jpeg: "image/jpeg", png: "image/png", gif: "image/gif", avif: "image/avif", webp: "image/webp",
  bmp: "image/bmp", ico: "image/x-icon", pdf: "application/pdf", mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime",
  aac: "audio/aac", oga: "audio/ogg", m4v: "video/mp4", ogv: "video/ogg", mp3: "audio/mpeg", wav: "audio/wav", m4a: "audio/mp4", ogg: "audio/ogg", flac: "audio/flac", opus: "audio/ogg",
  js: "text/javascript", mjs: "text/javascript", json: "application/json", jsonl: "application/json", ndjson: "application/json",
  css: "text/css", txt: "text/plain", log: "text/x-log", xml: "application/xml",
  woff: "font/woff", woff2: "font/woff2", ttf: "font/ttf", otf: "font/otf", vtt: "text/vtt", zip: "application/zip",
}))

export const artifactType = (path: string) => types.get(path.split(".").at(-1)?.toLowerCase() ?? "") ?? "application/octet-stream"
export const previewable = (path: string, line?: number) => line === undefined && /^(image\/|audio\/|video\/|application\/pdf$|text\/(html|markdown|csv|tab-separated-values)$)/.test(artifactType(path))
export const chunkSize = 1024 * 1024

export type ArtifactReadChunk = {
  readonly size: number
  readonly data: Uint8Array
  readonly revision?: string
  readonly mime?: string
}

export type ArtifactReader = (offset: number, length: number, signal: AbortSignal, expectedRevision?: string) => Promise<ArtifactReadChunk>

export type ArtifactResolution = {
  readonly artifactID: string
  readonly ownerSessionID: string
  readonly runID?: string
  readonly displayName: string
  readonly resolvedPath: string
  readonly kind: string
  readonly mime: string
  readonly size: number
  readonly modifiedMs: number
  readonly revision: string
  readonly status: string
  readonly reportEntry?: string
  readonly entryCount?: number
  readonly actions: readonly string[]
}

export type ArtifactListEntry = {
  readonly path: string
  readonly name: string
  readonly kind: string
  readonly mime: string
  readonly size: number
  readonly modifiedMs: number
  readonly revision: string
  readonly thumbnail?: boolean
}

export type ArtifactListPage = {
  readonly artifactID: string
  readonly revision: string
  readonly subpath: string
  readonly totalCount: number
  readonly items: readonly ArtifactListEntry[]
  readonly nextCursor?: string
  readonly reportEntry?: string
}

export function appendArtifactPage(current: ArtifactListPage, next: ArtifactListPage): ArtifactListPage {
  const items = [...current.items, ...next.items]
  if (current.artifactID !== next.artifactID || current.revision !== next.revision || current.subpath !== next.subpath ||
    current.totalCount !== next.totalCount || new Set(items.map(item => item.path)).size !== items.length) {
    throw new Error("File changed. Refresh the preview.")
  }
  return { ...current, items, nextCursor: next.nextCursor }
}

export function positionBook(limit = 64) {
  const entries = new Map<string, { readonly revision: string; readonly at: number }>()
  return {
    remember(artifactID: string, revision: string, at: number) {
      entries.delete(artifactID)
      entries.set(artifactID, { revision, at: Math.max(0, at) })
      const oldest = entries.size > limit ? entries.keys().next().value : undefined
      if (oldest !== undefined) entries.delete(oldest)
    },
    recall(artifactID: string, revision: string) {
      const entry = entries.get(artifactID)
      if (entry?.revision !== revision) entries.delete(artifactID)
      return entry?.revision === revision ? entry.at : undefined
    },
  }
}

export const artifactPositions = positionBook()

export const artifactPositionKey = (scope: { readonly deviceID: string; readonly sessionID: string; readonly ownerSessionID: string; readonly artifactID: string }, path = "") =>
  JSON.stringify([scope.deviceID, scope.sessionID, scope.ownerSessionID, scope.artifactID, path])

export type ArtifactErrorKind = "missing" | "expired" | "generating" | "offline" | "unsupported" | "denied" | "changed" | "error"

const taskArtifactPattern = /^(?:~\/\.ycoding\/data\/tasks\/|\/.*\/\.ycoding\/data\/tasks\/)[^/]+(?:\/.*)?$/

export function isTaskArtifactPath(path: string): boolean {
  const normalized = path.replaceAll("\\", "/").replace(/\/+$/, "")
  return taskArtifactPattern.test(normalized)
}

export function isManagedArtifactLink(reference: ResolvedFileReference, sessionDirectory?: string): boolean {
  if (reference.line !== undefined) return false
  if (isTaskArtifactPath(reference.resolvedPath) || isTaskArtifactPath(reference.path)) return true
  const directory = sessionDirectory?.replace(/\/+$/, "")
  if (directory === undefined) return false
  const normalized = reference.resolvedPath.replace(/\/+$/, "")
  if (!normalized.startsWith(`${directory}/`)) return false
  if (reference.path.endsWith("/")) return true
  return previewable(reference.path, reference.line)
}

export function previewBlocked(state: { readonly transport: { readonly kind: string }; readonly connection: { readonly kind: string } }): boolean {
  return state.transport.kind !== "open" || state.connection.kind === "offline"
}

export function classifyArtifactError(reason: unknown): { readonly kind: ArtifactErrorKind; readonly message: string } {
  const message = reason instanceof Error ? reason.message : "Artifact unavailable"
  const lower = message.toLowerCase()
  if (lower.includes("revision changed") || lower.includes("file changed")) return { kind: "changed", message: "Artifact changed. Refresh the preview." }
  if (lower.includes("expired")) return { kind: "expired", message }
  if (lower.includes("generating")) return { kind: "generating", message }
  if (lower.includes("not found") || lower.includes("deleted")) return { kind: "missing", message }
  if (lower.includes("not allowed") || lower.includes("denied") || lower.includes("forbidden") || lower.includes("unauthorized")) return { kind: "denied", message }
  if (lower.includes("offline") || lower.includes("no local agent") || lower.includes("session unavailable") || lower.includes("disconnected")) return { kind: "offline", message }
  if (lower.includes("unsupported") || lower.includes("cannot play") || lower.includes("exceeds the preview limit")) return { kind: "unsupported", message }
  return { kind: "error", message }
}

export function formatArtifactSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`
}

async function verifiedChunk(read: ArtifactReader, offset: number, length: number, signal: AbortSignal, size: number, revision?: string) {
  signal.throwIfAborted()
  const piece = await read(offset, length, signal, revision)
  signal.throwIfAborted()
  if (piece.size !== size || piece.data.length !== length || (revision !== undefined && piece.revision !== revision)) {
    throw new Error("File changed. Refresh the preview.")
  }
  return piece
}

export async function artifactBlob(
  read: ArtifactReader,
  type: string,
  signal: AbortSignal,
  size: number,
  expectedRevision?: string,
  maxRead = chunkSize,
) {
  if (!Number.isSafeInteger(maxRead) || maxRead < 1 || maxRead > chunkSize) throw new Error("Invalid artifact range limit")
  const parts: Uint8Array<ArrayBuffer>[] = []
  let activeRevision = expectedRevision
  for (let offset = 0; offset < size; offset += maxRead) {
    const length = Math.min(maxRead, size - offset)
    const part = await verifiedChunk(read, offset, length, signal, size, activeRevision)
    activeRevision = part.revision
    parts.push(Uint8Array.from(part.data))
  }
  return new Blob(parts, { type })
}

export async function artifactThumbnail(entry: ArtifactListEntry, read: ArtifactReader, signal: AbortSignal) {
  if (!entry.thumbnail || !entry.revision || entry.size > chunkSize || !["image/png", "image/jpeg", "image/webp", "image/gif"].includes(entry.mime)) return undefined
  return artifactBlob(read, entry.mime, signal, entry.size, entry.revision)
}

export function artifactRange(value: string | null, size: number) {
  if (value === null) return { start: 0, end: size }
  const match = /^bytes=(\d*)-(\d*)$/.exec(value)
  if (!match || (!match[1] && !match[2])) return undefined
  const start = match[1] ? Number(match[1]) : Math.max(0, size - Number(match[2]))
  const end = match[1] && match[2] ? Math.min(size, Number(match[2]) + 1) : size
  return start < end ? { start, end } : undefined
}

export function artifactResponse(
  read: ArtifactReader,
  size: number,
  mime: string,
  range: string | null,
  signal: AbortSignal,
  expectedRevision?: string,
  maxRead = chunkSize,
) {
  if (!Number.isSafeInteger(maxRead) || maxRead < 1 || maxRead > chunkSize) throw new Error("Invalid artifact range limit")
  const bytes = artifactRange(range, size)
  if (!bytes) return new Response(null, { status: 416, headers: { "Content-Range": `bytes */${size}` } })
  const controller = new AbortController()
  const cancel = AbortSignal.any([signal, controller.signal])
  let offset = bytes.start
  let activeRevision = expectedRevision
  return new Response(new ReadableStream({
    async pull(stream) {
      cancel.throwIfAborted()
      if (offset === bytes.end) return stream.close()
      const length = Math.min(maxRead, bytes.end - offset)
      const piece = await verifiedChunk(read, offset, length, cancel, size, activeRevision)
      activeRevision = piece.revision
      stream.enqueue(piece.data)
      offset += length
    },
    cancel() { controller.abort() },
  }), { status: range ? 206 : 200, headers: {
    "Content-Type": mime, "Accept-Ranges": "bytes", "Content-Length": String(bytes.end - bytes.start), "Cache-Control": "no-store",
    "X-Content-Type-Options": "nosniff", "Content-Security-Policy": "default-src 'none'; sandbox",
    ...(range ? { "Content-Range": `bytes ${bytes.start}-${bytes.end - 1}/${size}` } : {}),
  } })
}

export function tableRows(text: string, separator: "," | "\t") {
  const rows: string[][] = []
  const field = new RegExp(`(?:"((?:[^"]|"")*)"|([^"${separator}\\r\\n]*))(${separator}|\\r?\\n|$)`, "y")
  let count = 0
  while (field.lastIndex < text.length) {
    const row: string[] = []
    rows.push(row)
    for (;;) {
      const match = field.exec(text)
      if (!match || ++count > 10000) return undefined
      row.push(match[1]?.replaceAll('""', '"') ?? match[2] ?? "")
      if (match[3] !== separator) break
    }
  }
  return rows
}
