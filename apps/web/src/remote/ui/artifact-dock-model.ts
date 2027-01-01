import { artifactType, isManagedArtifactLink } from "../artifact"
import { mediaLabels } from "../presentation/media-results"
import type { RemoteMessageView, SessionView } from "../projection"
import type { TeamTaskView } from "../team-read"
import {
  detectTranscriptLinks,
  matchesCapturedFile,
  parseFileReference,
  resolveFileReference,
  type ResolvedFileReference,
} from "./transcript-links"

export const LOCAL_TEXT_PREVIEW_LIMIT = 512 * 1024

export type ArtifactDisplayKind =
  | "folder"
  | "image"
  | "gif"
  | "audio"
  | "video"
  | "html"
  | "markdown"
  | "table"
  | "pdf"
  | "code"
  | "text"
  | "archive"
  | "file"

export type DockArtifactEntry = {
  readonly key: string
  readonly reference: ResolvedFileReference
  readonly label: string
  readonly path: string
  readonly kind: ArtifactDisplayKind
  readonly group: "session" | "child"
  readonly ownerSessionID?: string
  readonly ownerLabel?: string
  readonly changed: boolean
  readonly source: "message" | "tool" | "change"
}

export type LocalPreviewKind =
  | "image"
  | "audio"
  | "video"
  | "html"
  | "markdown"
  | "csv"
  | "tsv"
  | "pdf"
  | "text"
  | "unsupported"

export type LocalFileItem = {
  readonly id: string
  readonly file: File
  readonly kind: LocalPreviewKind
  readonly displayKind: ArtifactDisplayKind
  readonly mime: string
}

export type LocalUrlRegistry = {
  readonly create: (blob: Blob) => string
  readonly revoke: (url: string) => void
  readonly revokeAll: () => void
}

export type LocalFileRetention = {
  readonly get: (scopeKey: string) => readonly LocalFileItem[]
  readonly add: (scopeKey: string, files: readonly File[]) => readonly LocalFileItem[]
  readonly remove: (scopeKey: string, id: string) => void
}

export function localFileScopeKey(deviceID?: string, sessionID?: string): string | undefined {
  if (!deviceID || !sessionID) return undefined
  return JSON.stringify([deviceID, sessionID])
}

export function localFileLifetimeNote(hasSessionScope: boolean): string {
  return hasSessionScope
    ? "Files stay in this tab. Closing or reloading clears them."
    : "Files stay here while this panel is open. Closing this panel or reloading clears them."
}

export function createLocalFileItem(file: File, id: string): LocalFileItem {
  const classified = classifyLocalPreview(file.name, file.type)
  return {
    id,
    file,
    kind: classified.kind,
    displayKind: classifyDisplayKind(file.name, classified.effectiveMime),
    mime: classified.effectiveMime,
  }
}

export function createLocalFileRetention(): LocalFileRetention {
  const byScope = new Map<string, readonly LocalFileItem[]>()
  let nextId = 0
  return {
    get(scopeKey) {
      return byScope.get(scopeKey) ?? []
    },
    add(scopeKey, files) {
      const added = files.map((file) => createLocalFileItem(file, `local-${++nextId}`))
      if (added.length > 0) {
        byScope.set(scopeKey, [...(byScope.get(scopeKey) ?? []), ...added])
      }
      return added
    },
    remove(scopeKey, id) {
      const current = byScope.get(scopeKey)
      if (!current) return
      const next = current.filter((item) => item.id !== id)
      if (next.length === 0) byScope.delete(scopeKey)
      else byScope.set(scopeKey, next)
    },
  }
}

const ownerRetentions = new WeakMap<object, LocalFileRetention>()

export function retentionForOwner(owner: object): LocalFileRetention {
  const existing = ownerRetentions.get(owner)
  if (existing) return existing
  const created = createLocalFileRetention()
  ownerRetentions.set(owner, created)
  return created
}

export function localFilesForOwner(owner: object, scopeKey: string): readonly LocalFileItem[] {
  return ownerRetentions.get(owner)?.get(scopeKey) ?? []
}

const codeExtensions = new Set([
  "rs", "ts", "tsx", "jsx", "js", "mjs", "cjs", "py", "go", "java", "kt", "c", "h",
  "cpp", "cc", "hpp", "cs", "rb", "php", "swift", "sh", "bash", "zsh", "fish",
  "toml", "yaml", "yml", "json", "jsonl", "ndjson", "xml", "sql", "css", "scss",
  "diff", "patch", "ini", "conf",
])

const textExtensions = new Set(["txt", "log", "vtt"])

const archiveExtensions = new Set(["zip", "tar", "gz", "tgz"])

const toolPathKeys = ["path", "Path", "filePath", "outputPath", "OutputPath", "artifactPath", "reportPath", "target"] as const

const markdownLinkPattern = /\[([^\]\n]+)\]\(\s*(?:<([^>\n]+)>|([^\s)\n]+))(?:\s+"[^"]*")?\s*\)/g

const taskOwnerPattern = /(?:^|\/)\.ycoding\/data\/tasks\/([^/]+)\//

function extensionOf(path: string): string {
  const clean = path.replace(/[?#].*$/, "").replace(/\/+$/, "")
  const base = clean.split(/[\\/]/).at(-1) ?? clean
  const dot = base.lastIndexOf(".")
  if (dot <= 0) return ""
  return base.slice(dot + 1).toLowerCase()
}

export function extractTaskOwnerID(path: string): string | undefined {
  const normalized = path.replaceAll("\\", "/")
  const match = taskOwnerPattern.exec(normalized)
  return match?.[1]
}

export function displayLabelForPath(path: string): string {
  const trimmed = path.replace(/\/+$/, "")
  const base = trimmed.split(/[\\/]/).at(-1) ?? trimmed
  if (path.endsWith("/")) return `${base}/`
  return base
}

export function classifyDisplayKind(path: string, mime?: string): ArtifactDisplayKind {
  if (path.endsWith("/")) return "folder"
  const ext = extensionOf(path)
  const effective = mime && mime !== "application/octet-stream" ? mime.toLowerCase() : artifactType(path).toLowerCase()
  if (effective === "image/gif" || ext === "gif") return "gif"
  if (effective.startsWith("image/")) return "image"
  if (effective.startsWith("audio/")) return "audio"
  if (effective.startsWith("video/")) return "video"
  if (effective === "text/html" || ext === "html" || ext === "htm") return "html"
  if (effective === "text/markdown" || ext === "md" || ext === "markdown") return "markdown"
  if (effective === "text/csv" || effective === "text/tab-separated-values" || ext === "csv" || ext === "tsv") return "table"
  if (effective === "application/pdf" || ext === "pdf") return "pdf"
  if (archiveExtensions.has(ext) || effective === "application/zip") return "archive"
  if (codeExtensions.has(ext) || effective === "application/json" || effective === "application/xml" || effective === "application/javascript" || effective === "text/javascript" || effective === "text/css" || effective === "application/sql" || effective === "application/toml" || effective === "application/yaml") return "code"
  if (textExtensions.has(ext) || effective.startsWith("text/")) return "text"
  return "file"
}

export function displayKindLabel(kind: ArtifactDisplayKind): string {
  if (kind === "folder") return "Folder"
  if (kind === "gif") return "GIF"
  if (kind === "image") return "Image"
  if (kind === "audio") return "Audio"
  if (kind === "video") return "Video"
  if (kind === "html") return "Web"
  if (kind === "markdown") return "Markdown"
  if (kind === "table") return "Table"
  if (kind === "pdf") return "PDF"
  if (kind === "code") return "Code"
  if (kind === "text") return "Text"
  if (kind === "archive") return "Archive"
  return "File"
}

export function classifyLocalPreview(name: string, mime: string): { readonly kind: LocalPreviewKind; readonly effectiveMime: string } {
  const normalizedMime = mime.trim().toLowerCase()
  const guessed = artifactType(name).toLowerCase()
  const ext = extensionOf(name)
  const effectiveMime = normalizedMime && normalizedMime !== "application/octet-stream" ? normalizedMime : guessed

  if (effectiveMime.startsWith("image/")) return { kind: "image", effectiveMime }
  if (effectiveMime.startsWith("audio/")) return { kind: "audio", effectiveMime }
  if (effectiveMime.startsWith("video/")) return { kind: "video", effectiveMime }
  if (effectiveMime === "text/html" || ext === "html" || ext === "htm") return { kind: "html", effectiveMime: "text/html" }
  if (effectiveMime === "text/markdown" || ext === "md" || ext === "markdown") return { kind: "markdown", effectiveMime: "text/markdown" }
  if (effectiveMime === "text/csv" || ext === "csv") return { kind: "csv", effectiveMime: "text/csv" }
  if (effectiveMime === "text/tab-separated-values" || ext === "tsv") return { kind: "tsv", effectiveMime: "text/tab-separated-values" }
  if (effectiveMime === "application/pdf" || ext === "pdf") return { kind: "pdf", effectiveMime: "application/pdf" }
  if (
    effectiveMime.startsWith("text/") ||
    effectiveMime === "application/json" ||
    effectiveMime === "application/xml" ||
    effectiveMime === "application/javascript" ||
    effectiveMime === "application/x-javascript" ||
    effectiveMime === "application/sql" ||
    effectiveMime === "application/toml" ||
    effectiveMime === "application/yaml" ||
    codeExtensions.has(ext) ||
    textExtensions.has(ext)
  ) {
    return { kind: "text", effectiveMime: effectiveMime === "application/octet-stream" ? "text/plain" : effectiveMime }
  }
  return { kind: "unsupported", effectiveMime: effectiveMime || "application/octet-stream" }
}

export function isolatedLocalHtmlDocument(html: string): string {
  const stripped = html
    .replace(/<meta[^>]*>/gi, "")
    .replace(/<base[^>]*>/gi, "")
  return `<!doctype html><meta charset="utf-8"><meta name="referrer" content="no-referrer"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"><style>body{font:16px system-ui,sans-serif}a{pointer-events:none}</style>${stripped}`
}

export function createLocalUrlRegistry(
  api: Pick<typeof URL, "createObjectURL" | "revokeObjectURL"> = URL,
): LocalUrlRegistry {
  const active = new Set<string>()
  return {
    create(blob) {
      const url = api.createObjectURL(blob)
      active.add(url)
      return url
    },
    revoke(url) {
      if (!active.delete(url)) return
      api.revokeObjectURL(url)
    },
    revokeAll() {
      for (const url of active) {
        api.revokeObjectURL(url)
      }
      active.clear()
    },
  }
}

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function collectToolStrings(record: Readonly<Record<string, unknown>> | undefined): readonly string[] {
  if (!record) return []
  const values: string[] = []
  for (const key of toolPathKeys) {
    const raw = record[key]
    if (typeof raw === "string" && raw.trim().length > 0) values.push(raw.trim())
  }
  const artifacts = record.artifacts
  if (Array.isArray(artifacts)) {
    for (const item of artifacts) {
      if (typeof item === "string" && item.trim().length > 0) values.push(item.trim())
      if (isRecord(item) && typeof item.path === "string" && item.path.trim().length > 0) values.push(item.path.trim())
    }
  }
  return values
}

export function collectSessionArtifacts(input: {
  readonly sessionID?: string
  readonly sessionDirectory?: string
  readonly messages: readonly RemoteMessageView[]
  readonly capturedChanges?: SessionView["capturedChanges"]
  readonly tasks?: readonly TeamTaskView[]
}): { readonly session: readonly DockArtifactEntry[]; readonly childTasks: readonly DockArtifactEntry[] } {
  if (!input.sessionID) return { session: [], childTasks: [] }
  const directory = input.sessionDirectory?.replace(/\/+$/, "")
  const taskMap = new Map<string, TeamTaskView>()
  for (const task of input.tasks ?? []) {
    taskMap.set(task.sessionID, task)
  }

  const changedPaths = (input.capturedChanges ?? []).map((change) => change.path)
  const isChanged = (reference: ResolvedFileReference) =>
    changedPaths.some((filePath) => matchesCapturedFile(reference, filePath, directory))

  const seen = new Map<string, DockArtifactEntry>()
  const addCandidate = (
    raw: string,
    explicit: boolean,
    labelHint: string | undefined,
    source: DockArtifactEntry["source"],
    forcedChanged = false,
  ) => {
    const parsed = parseFileReference(raw, explicit)
    if (!parsed) return
    const reference = resolveFileReference(parsed, directory)
    if (!isManagedArtifactLink(reference, directory)) return
    const key = reference.resolvedPath
    const existing = seen.get(key)
    const changed = forcedChanged || isChanged(reference)
    if (existing) {
      if (changed && !existing.changed) {
        seen.set(key, { ...existing, changed: true })
      }
      return
    }
    const taskOwner = extractTaskOwnerID(reference.resolvedPath) ?? extractTaskOwnerID(reference.path)
    const isChildOwner = taskOwner !== undefined && taskOwner !== input.sessionID
    const ownerTask = taskOwner ? taskMap.get(taskOwner) : undefined
    const label = labelHint?.trim() || displayLabelForPath(reference.resolvedPath)
    seen.set(key, {
      key,
      reference,
      label,
      path: reference.resolvedPath,
      kind: classifyDisplayKind(reference.resolvedPath),
      group: isChildOwner ? "child" : "session",
      ...(taskOwner ? { ownerSessionID: taskOwner } : {}),
      ...(ownerTask ? { ownerLabel: ownerTask.description || ownerTask.agent || taskOwner } : {}),
      changed,
      source,
    })
  }

  const scanText = (text: string, source: DockArtifactEntry["source"]) => {
    if (text.length === 0) return
    const markdownRanges: Array<readonly [number, number]> = []
    for (const match of text.matchAll(markdownLinkPattern)) {
      const start = match.index ?? 0
      const label = match[1]
      const target = (match[2] ?? match[3] ?? "").trim()
      if (!target || /^(?:https?:|mailto:|#)/i.test(target)) continue
      markdownRanges.push([start, start + match[0].length])
      addCandidate(target, true, label, source)
    }
    const withoutMarkdown = markdownRanges.reduceRight(
      (acc, [start, end]) => `${acc.slice(0, start)} ${acc.slice(end)}`,
      text,
    )
    for (const segment of detectTranscriptLinks(withoutMarkdown)) {
      if (segment.kind !== "file") continue
      addCandidate(segment.reference.raw, false, undefined, source)
    }
  }

  for (const message of input.messages) {
    if (message.kind === "assistant") {
      if (message.shortened) continue
      for (const part of message.parts) {
        if (part.kind === "text") {
          scanText(part.text, "message")
          continue
        }
        if (part.kind !== "tool" || mediaLabels(part).length) continue
        for (const candidate of collectToolStrings(part.input)) {
          addCandidate(candidate, true, undefined, "tool")
        }
        for (const candidate of collectToolStrings(part.structured)) {
          addCandidate(candidate, true, undefined, "tool")
        }
        for (const block of part.content) {
          if (block.kind === "text") {
            scanText(block.text, "tool")
            continue
          }
          if (block.kind === "image" && !/^(?:data:|blob:|https?:)/i.test(block.uri)) {
            addCandidate(block.uri, true, block.name, "tool")
          }
        }
      }
      continue
    }
    if (message.kind === "user" || message.kind === "system" || message.kind === "synthetic") {
      scanText(message.text, "message")
      continue
    }
    if (message.kind === "shell" && message.output?.text) {
      scanText(message.output.text, "tool")
    }
  }

  for (const change of input.capturedChanges ?? []) {
    addCandidate(change.path, true, undefined, "change", true)
    for (const file of change.files) {
      addCandidate(file.path, true, undefined, "change", true)
    }
  }

  const session: DockArtifactEntry[] = []
  const childTasks: DockArtifactEntry[] = []
  for (const entry of seen.values()) {
    if (entry.group === "child") {
      childTasks.push(entry)
      continue
    }
    session.push(entry)
  }

  return { session, childTasks }
}
