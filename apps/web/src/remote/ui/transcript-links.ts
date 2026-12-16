export type TranscriptLinkSegment =
  | { readonly kind: "text"; readonly text: string }
  | { readonly kind: "url"; readonly text: string; readonly href: string }
  | { readonly kind: "file"; readonly text: string; readonly reference: FileReference }

export type FileReference = {
  readonly raw: string
  readonly path: string
  readonly line?: number
  readonly column?: number
}

export type ResolvedFileReference = FileReference & {
  readonly resolvedPath: string
  readonly display: string
}

export function safeHref(href: string): string | undefined {
  if (!URL.canParse(href)) return undefined
  const url = new URL(href)
  return url.protocol === "http:" || url.protocol === "https:" || url.protocol === "mailto:" ? url.href : undefined
}

const fileExtensionPattern = /\.[A-Za-z][A-Za-z0-9]{0,11}$/
const windowsAbsPattern = /^[A-Za-z]:[\\/]/
const schemePattern = /^[A-Za-z][A-Za-z0-9+.-]*:/

function decodePath(value: string): string {
  try {
    const decoded = decodeURIComponent(value)
    return /[\u0000-\u001f\u007f]/.test(decoded) ? value : decoded
  } catch {
    return value
  }
}

function splitPathAndPosition(raw: string): { readonly path: string; readonly line?: number; readonly column?: number } {
  const hashMatch = raw.match(/^(.*?)#L(\d+)(?:C(\d+))?$/)
  if (hashMatch) {
    return {
      path: hashMatch[1]!,
      line: Number(hashMatch[2]),
      ...(hashMatch[3] === undefined ? {} : { column: Number(hashMatch[3]) }),
    }
  }
  const colonMatch = raw.match(/^(.*?):(\d+)(?::(\d+))?$/)
  if (colonMatch) {
    return {
      path: colonMatch[1]!,
      line: Number(colonMatch[2]),
      ...(colonMatch[3] === undefined ? {} : { column: Number(colonMatch[3]) }),
    }
  }
  return { path: raw }
}

export function parseFileReference(raw: string, explicit = false): FileReference | undefined {
  const trimmed = raw.trim()
  if (trimmed.length === 0) return undefined
  if (trimmed.startsWith("file://")) {
    const withoutScheme = trimmed.slice("file://".length)
    const strippedHost = withoutScheme.startsWith("localhost/") ? withoutScheme.slice("localhost".length) : withoutScheme
    if (!strippedHost.startsWith("/")) return undefined
    const parsed = splitPathAndPosition(decodePath(strippedHost))
    if (parsed.path.length === 0) return undefined
    return { raw: trimmed, path: parsed.path, ...(parsed.line === undefined ? {} : { line: parsed.line }), ...(parsed.column === undefined ? {} : { column: parsed.column }) }
  }
  if (trimmed.startsWith("//")) return undefined
  if (schemePattern.test(trimmed) && !windowsAbsPattern.test(trimmed)) return undefined
  const normalized = explicit || trimmed.includes("%") ? decodePath(trimmed) : trimmed
  const parsed = splitPathAndPosition(normalized)
  const candidate = parsed.path
  if (candidate.length === 0 || /^\d+$/.test(candidate)) return undefined
  const looksAbsolute = candidate.startsWith("/") || candidate.startsWith("~/") || windowsAbsPattern.test(candidate)
  const trailingDir = candidate.endsWith("/") && candidate.length > 1
  const looksRelativeWithSlash = (candidate.startsWith("./") || candidate.startsWith("../") || candidate.includes("/"))
    && !candidate.startsWith("//")
    && (!trailingDir || candidate.startsWith("./") || candidate.startsWith("../") || explicit)
  const looksFilename = (parsed.line !== undefined || explicit) && fileExtensionPattern.test(candidate)
  const hasValidSegments = looksAbsolute
    ? (candidate.split(/[\\/]/).filter((segment) => segment.length > 0 && segment !== "~").length > 1 || fileExtensionPattern.test(candidate) || parsed.line !== undefined)
    : looksRelativeWithSlash
      ? fileExtensionPattern.test(candidate) || parsed.line !== undefined || candidate.startsWith("./") || candidate.startsWith("../") || (explicit && trailingDir)
      : looksFilename
  if (!hasValidSegments) return undefined
  return {
    raw: trimmed,
    path: candidate,
    ...(parsed.line === undefined ? {} : { line: parsed.line }),
    ...(parsed.column === undefined ? {} : { column: parsed.column }),
  }
}

function normalizePosix(path: string): string {
  const absolute = path.startsWith("/")
  const stack: string[] = []
  for (const segment of path.split("/")) {
    if (segment === "" || segment === ".") continue
    if (segment === "..") {
      if (stack.length > 0 && stack.at(-1) !== "..") stack.pop()
      else if (!absolute) stack.push("..")
      continue
    }
    stack.push(segment)
  }
  return `${absolute ? "/" : ""}${stack.join("/")}` || (absolute ? "/" : ".")
}

export function resolveFileReference(reference: FileReference, baseDirectory?: string): ResolvedFileReference {
  const path = reference.path
  const trailingDir = path.endsWith("/") && path.length > 1
  const isAbsolute = path.startsWith("/") || path.startsWith("~/") || windowsAbsPattern.test(path)
  const baseResolved = isAbsolute || !baseDirectory
    ? path
    : normalizePosix(`${baseDirectory.replace(/\/+$/, "")}/${path}`)
  const resolvedPath = trailingDir && !baseResolved.endsWith("/") ? `${baseResolved}/` : baseResolved
  const suffix = reference.line === undefined ? "" : `:${reference.line}${reference.column === undefined ? "" : `:${reference.column}`}`
  return { ...reference, resolvedPath, display: `${resolvedPath}${suffix}` }
}

export function previewImageMime(bytes: Uint8Array): string | undefined {
  if (bytes.length >= 8 && [137, 80, 78, 71, 13, 10, 26, 10].every((byte, index) => bytes[index] === byte)) return "image/png"
  if (bytes.length >= 3 && bytes[0] === 255 && bytes[1] === 216 && bytes[2] === 255) return "image/jpeg"
  const header = String.fromCharCode(...bytes.subarray(0, 12))
  if (header.startsWith("GIF87a") || header.startsWith("GIF89a")) return "image/gif"
  if (header.startsWith("RIFF") && header.slice(8, 12) === "WEBP") return "image/webp"
  return undefined
}

export function matchesCapturedFile(reference: ResolvedFileReference, capturedPath: string, baseDirectory?: string): boolean {
  const captured = resolveFileReference({ raw: capturedPath, path: capturedPath }, baseDirectory)
  return reference.resolvedPath === captured.resolvedPath
}

const linkTokenPattern = /\bhttps?:\/\/[^\s<>"'`]+|file:\/\/[^\s<>"'`]+|(?:(?:\.\.?\/|~\/|\/)(?:[A-Za-z0-9._@%-]+\/)*[A-Za-z0-9._@%-]+\/?(?:(?::\d+(?::\d+)?)|(?:#L\d+(?:C\d+)?))?)|(?:[A-Za-z0-9._@%-]+(?:\/[A-Za-z0-9._@%-]+)+\.[A-Za-z][A-Za-z0-9]{0,11}(?::\d+(?::\d+)?)?)|(?:[A-Za-z0-9._@%-]+\.[A-Za-z][A-Za-z0-9]{0,11}:\d+(?::\d+)?)/g

function trimTrailingPunctuation(token: string): string {
  let end = token.length
  while (end > 0) {
    const ch = token[end - 1]!
    if (/[.,;:!?]/.test(ch)) {
      end -= 1
      continue
    }
    if (ch === ")" && (token.slice(0, end).match(/\(/g)?.length ?? 0) < (token.slice(0, end).match(/\)/g)?.length ?? 0)) {
      end -= 1
      continue
    }
    if (ch === "]" && (token.slice(0, end).match(/\[/g)?.length ?? 0) < (token.slice(0, end).match(/\]/g)?.length ?? 0)) {
      end -= 1
      continue
    }
    break
  }
  return token.slice(0, end)
}

export function detectTranscriptLinks(text: string): readonly TranscriptLinkSegment[] {
  if (text.length === 0) return []
  const segments: TranscriptLinkSegment[] = []
  let cursor = 0
  for (const match of text.matchAll(linkTokenPattern)) {
    const start = match.index ?? 0
    if (start < cursor) continue
    const raw = match[0]
    const prev = start > 0 ? text[start - 1]! : ""
    if (prev !== "" && /[A-Za-z0-9_@=]/.test(prev) && !raw.startsWith("http") && !raw.startsWith("file://")) continue
    const candidate = trimTrailingPunctuation(raw)
    if (candidate.length === 0) continue
    if (candidate.startsWith("http://") || candidate.startsWith("https://")) {
      const href = safeHref(candidate)
      if (!href) continue
      if (start > cursor) segments.push({ kind: "text", text: text.slice(cursor, start) })
      segments.push({ kind: "url", text: candidate, href })
      cursor = start + candidate.length
      continue
    }
    const file = parseFileReference(candidate)
    if (!file) continue
    if (start > cursor) segments.push({ kind: "text", text: text.slice(cursor, start) })
    segments.push({ kind: "file", text: candidate, reference: file })
    cursor = start + candidate.length
  }
  if (cursor < text.length) segments.push({ kind: "text", text: text.slice(cursor) })
  return segments
}
