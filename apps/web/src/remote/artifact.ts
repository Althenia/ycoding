const types = new Map(Object.entries({
  html: "text/html", htm: "text/html", md: "text/markdown", markdown: "text/markdown", csv: "text/csv", tsv: "text/tab-separated-values",
  svg: "image/svg+xml", jpg: "image/jpeg", jpeg: "image/jpeg", png: "image/png", gif: "image/gif", avif: "image/avif", webp: "image/webp",
  bmp: "image/bmp", ico: "image/x-icon", pdf: "application/pdf", mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime",
  aac: "audio/aac", oga: "audio/ogg", m4v: "video/mp4", ogv: "video/ogg", mp3: "audio/mpeg", wav: "audio/wav", m4a: "audio/mp4", ogg: "audio/ogg", flac: "audio/flac", opus: "audio/ogg",
  js: "text/javascript", mjs: "text/javascript", json: "application/json", css: "text/css", txt: "text/plain",
  woff: "font/woff", woff2: "font/woff2", ttf: "font/ttf", otf: "font/otf", vtt: "text/vtt", zip: "application/zip",
}))

export const artifactType = (path: string) => types.get(path.split(".").at(-1)?.toLowerCase() ?? "") ?? "application/octet-stream"
export const previewable = (path: string, line?: number) => line === undefined && /^(image\/|audio\/|video\/|application\/pdf$|text\/(html|markdown|csv|tab-separated-values)$)/.test(artifactType(path))
export const chunkSize = 1024 * 1024
export type ArtifactReader = (offset: number, length: number, signal: AbortSignal) => Promise<{ size: number; data: Uint8Array }>

export async function artifactBlob(read: ArtifactReader, type: string, signal: AbortSignal, size: number) {
  const parts: Uint8Array<ArrayBuffer>[] = []
  for (let offset = 0; offset < size; offset += chunkSize) {
    signal.throwIfAborted()
    const length = Math.min(chunkSize, size - offset)
    const part = await read(offset, length, signal)
    if (size !== part.size || part.data.length !== length) throw new Error("File changed. Refresh the preview.")
    parts.push(Uint8Array.from(part.data))
  }
  return new Blob(parts, { type })
}

export function artifactRange(value: string | null, size: number) {
  if (value === null) return { start: 0, end: size }
  const match = /^bytes=(\d*)-(\d*)$/.exec(value)
  if (!match || (!match[1] && !match[2])) return undefined
  const start = match[1] ? Number(match[1]) : Math.max(0, size - Number(match[2]))
  const end = match[1] && match[2] ? Math.min(size, Number(match[2]) + 1) : size
  return start < end ? { start, end } : undefined
}

export function artifactResponse(read: ArtifactReader, size: number, mime: string, range: string | null, signal: AbortSignal) {
  const bytes = artifactRange(range, size)
  if (!bytes) return new Response(null, { status: 416, headers: { "Content-Range": `bytes */${size}` } })
  const controller = new AbortController()
  const cancel = AbortSignal.any([signal, controller.signal])
  let offset = bytes.start
  return new Response(new ReadableStream({
    async pull(stream) {
      cancel.throwIfAborted()
      if (offset === bytes.end) return stream.close()
      const length = Math.min(chunkSize, bytes.end - offset)
      const piece = await read(offset, length, cancel)
      if (piece.size !== size || piece.data.length !== length) throw new Error("File changed. Refresh the preview.")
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
