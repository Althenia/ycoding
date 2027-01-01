import { messagePart, publicTool, readMessagePart } from "../../history-window"
import { describeOutcome } from "../../outcome"
import { readCompactionHistory, readPendingInputs, readProjectedMessage, readShellOutputPage, readStagedRevert, type MessageAttachment, type RemoteMessageView, type SessionView, type ShellOutputView } from "../../projection"
import type { QueryScope, RemoteLink } from "../../queries"
import { readSessionInfo, type SessionInfoView } from "../../store"
import { collectSessionArtifacts, displayLabelForPath } from "../artifact-dock-model"

export type ExportFormat = "md" | "txt" | "json" | "files"
export type ExportAttachment = { messageID: string; index: number; file: MessageAttachment; pending: boolean; created: number }

type Source = {
  link: RemoteLink
  scope: QueryScope
  session: SessionInfoView
  epoch: string
  watermark: number
  revert?: SessionView["revert"]
  changes?: SessionView["capturedChanges"]
  selected?: RemoteMessageView
  signal: AbortSignal
}

type Version = { id: string; revision: string; shortened: boolean }
type Shell = Extract<RemoteMessageView, { kind: "shell" }>
type Read = (operation: "session.snapshot" | "session.message" | "session.pending.list" | "session.compaction.list" | "shell.output", input?: Record<string, unknown>) => Promise<Record<string, unknown>>
const pageBytes = 4 * 1024 * 1024
const maxBytes = 64 * 1024 * 1024
const shellBytes = 65_536
const changed = "The chat changed. Check the conversation and try again."
const unreadable = "The machine returned an unreadable history page. Try again."
const tooLarge = "This export exceeds the phone’s size limit. Export a single message or use the terminal."
const noContent = "There’s no message text to export. Choose a message or include file names."
const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const position = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const utf8 = new TextEncoder()

export class ExportFailure extends Error {}

function scopedRead(source: Source): Read {
  const signal = source.signal
  const scope = source.scope
  const sessionID = source.session.id
  let remaining = 4096
  return async (operation, input) => {
    signal.throwIfAborted()
    if (!remaining--) throw new ExportFailure(tooLarge)
    if (!source.link.hasMatchingContract?.(scope)) throw new ExportFailure("Update the connected machine to read the full conversation.")
    const result = await source.link.request(scope, operation, { sessionID, input, signal, hydrateLive: false,
      ...(operation === "session.message" ? { httpBulk: { deviceID: scope.deviceID } } : {}) })
    signal.throwIfAborted()
    if (operation === "shell.output" && result.status === "failed" && result.error.code === "not_found") {
      throw new ExportFailure(`The machine no longer has the full output of this command. Choose another message in Focus. ${result.error.message}`)
    }
    if (result.status !== "ok") throw new ExportFailure(describeOutcome(result, operation === "shell.output" ? "Shell output" : "Chat export"))
    if (!record(result.value)) throw new ExportFailure(unreadable)
    return result.value
  }
}

async function original(read: Read, row: Version) {
  const parts: string[] = []
  let length: number | undefined
  let offset = 0
  for (;;) {
    const result = await read("session.message", { messageID: row.id, record: true, offset, limit: messagePart })
    const slice = readMessagePart(result.slice, offset)
    if (!record(result.data) || result.data.id !== row.id || !slice || slice.offset !== offset) throw new ExportFailure(unreadable)
    if (slice.revision !== row.revision || length !== undefined && slice.total !== length) throw new ExportFailure(changed)
    if (slice.total > maxBytes) throw new ExportFailure(tooLarge)
    length = slice.total
    parts.push(slice.text)
    if (slice.next === undefined) break
    offset = slice.next
  }
  const value: unknown = JSON.parse(parts.join(""))
  if (!record(value) || value.id !== row.id) throw new ExportFailure(unreadable)
  return value
}

async function history(source: Source, read: Read, filesOnly: boolean, take: (row: RemoteMessageView) => Promise<void>) {
  const owner = source.session
  const selected = source.selected
  const queued = selected?.kind === "user" && selected.state === "pending"
  const versions = new Map<string, string>()
  let watermark: number | undefined
  const walk = async (verify: boolean) => {
    const seen = new Set<string>()
    const cursors = new Set<string>()
    const ordered = versions.keys()
    let after: string | undefined
    for (;;) {
      const place = selected ? queued ? {} : { around: selected.id } : after ? { after } : { oldest: true }
      const bodies = !verify && !queued
      const page: unknown = (await read("session.snapshot", { ...place, limit: selected ? 1 : 100, outline: true, bodies, maxBytes: pageBytes, maxRowBytes: pageBytes / 2 })).data
      if (!record(page) || !record(page.session) || !record(page.watermark) || !Array.isArray(page.messages) || !Array.isArray(page.outline) ||
        page.outline.length > (selected ? 1 : 100) || page.messages.length !== (bodies ? page.outline.length : 0) || !position(page.watermark.seq) || page.headUnchanged) throw new ExportFailure(unreadable)
      const session = readSessionInfo(page.session)
      if (!session || session.id !== owner.id || session.archived || session.removed || session.projectID !== owner.projectID || session.directory !== owner.directory ||
        session.workspaceID !== owner.workspaceID || session.parentID !== owner.parentID || session.scope !== owner.scope || session.title !== owner.title ||
        page.sourceEpoch !== source.epoch || page.watermark.aggregateID !== owner.id || page.watermark.seq < source.watermark ||
        JSON.stringify(readStagedRevert(page.session.revert)) !== JSON.stringify(source.revert)) throw new ExportFailure(changed)
      watermark ??= page.watermark.seq
      if (watermark !== page.watermark.seq) throw new ExportFailure(changed)
      if (queued) break
      if (!selected && (after === undefined && page.before !== undefined || !page.outline.length && (after !== undefined || page.after !== undefined))) throw new ExportFailure(unreadable)
      if (selected && page.outline.length !== 1) throw new ExportFailure(changed)
      for (const [index, item] of page.outline.entries()) {
        if (!record(item) || typeof item.messageID !== "string" || !item.messageID || item.messageID.length > 128 || seen.has(item.messageID) ||
          typeof item.revision !== "string" || !item.revision || item.revision.length > 64 || typeof item.shortened !== "boolean") throw new ExportFailure(unreadable)
        const row = { id: item.messageID, revision: item.revision, shortened: item.shortened }
        if (seen.size >= 65_536) throw new ExportFailure(tooLarge)
        seen.add(row.id)
        if (selected && selected.id !== row.id) throw new ExportFailure(changed)
        if (verify) {
          if (ordered.next().value !== row.id || versions.get(row.id) !== row.revision) throw new ExportFailure(changed)
          continue
        }
        versions.set(row.id, row.revision)
        const raw: unknown = page.messages[index]
        if (!record(raw) || raw.id !== row.id || typeof raw.type !== "string") throw new ExportFailure(unreadable)
        if (selected && (raw.type !== selected.kind || selected.kind === "shell" && raw.shellID !== selected.shellID)) throw new ExportFailure(changed)
        if (raw.type !== "user" && (filesOnly || raw.type !== "assistant" && raw.type !== "shell")) continue
        const value = row.shortened ? await original(read, row) : raw
        const message = readProjectedMessage(value)
        if (!message || message.kind !== raw.type || message.kind === "assistant" && message.shortened) throw new ExportFailure(unreadable)
        if (message.kind === "shell") {
          if (!message.shellID || value.shellID !== message.shellID || value.command !== message.command || value.status !== message.status ||
            value.exit !== message.exit || value.output !== undefined && !message.output) throw new ExportFailure(unreadable)
          if (raw.shellID !== message.shellID || raw.status !== message.status || raw.exit !== message.exit ||
            selected?.kind === "shell" && (selected.command !== message.command || selected.status !== message.status || selected.exit !== message.exit)) throw new ExportFailure(changed)
        }
        source.signal.throwIfAborted()
        await take(message)
      }
      if (selected || page.after === undefined) break
      if (typeof page.after !== "string" || !page.after || page.after.length > 256 || cursors.has(page.after)) throw new ExportFailure(unreadable)
      after = page.after
      cursors.add(after)
    }
    if (verify && seen.size !== versions.size) throw new ExportFailure(changed)
  }
  await walk(false)
  if (!selected || queued) {
    const pending = readPendingInputs(await read("session.pending.list"), owner.id)
    if (!pending) throw new ExportFailure(unreadable)
    const ids = new Set<string>()
    for (const row of pending) {
      if (row.kind !== "user" || selected && row.id !== selected.id) continue
      if (versions.has(row.id) || ids.has(row.id) || selected?.kind === "user" && (row.text !== selected.text || selected.editRevision !== undefined && row.editRevision !== selected.editRevision)) throw new ExportFailure(changed)
      ids.add(row.id)
      source.signal.throwIfAborted()
      await take(row)
    }
    if (queued && !ids.size) throw new ExportFailure(changed)
  }
  const retained = selected ? undefined : readCompactionHistory((await read("session.compaction.list", { original: true, limit: 1 })).data)?.original
  if (!selected && (!retained || retained.messages > versions.size || retained.earliestMessageID && !versions.has(retained.earliestMessageID))) throw new ExportFailure(changed)
  await walk(true)
  return retained?.complete === false
}

async function capture(read: Read, shell: Shell): Promise<ShellOutputView> {
  const pieces: string[] = []
  let size = shell.output?.size
  let cursor = 0
  let bytes = 0
  let truncated = false
  for (;;) {
    const stored = pieces.length === 0 ? shell.output : undefined
    const page: ReturnType<typeof readShellOutputPage> = stored ?? readShellOutputPage(await read("shell.output", { id: shell.shellID, cursor, limit: shellBytes }))
    if (!page || page.command !== undefined && page.command !== shell.command || page.status !== undefined && page.status !== shell.status ||
      size !== undefined && page.size !== size) throw new ExportFailure(changed)
    const advanced = page.cursor - cursor
    const length = utf8.encode(page.text).length
    if (!position(page.cursor) || !position(page.size) || page.cursor > page.size || !stored && advanced > shellBytes + 3 ||
      advanced < 0 || advanced === 0 && page.size > cursor || length < advanced || length > 3 * advanced || length !== advanced && !page.text.includes("�"))
      throw new ExportFailure("The machine could not read the next part of this shell’s output. Try again.")
    bytes += length
    if (page.size > maxBytes || bytes > maxBytes) throw new ExportFailure(tooLarge)
    size = page.size
    cursor = page.cursor
    truncated ||= page.truncated
    pieces.push(page.text)
    if (cursor === size) return { text: pieces.join(""), cursor, size, truncated }
  }
}

function commandText(text: string, markdown: boolean) {
  if (!markdown) return text
  let width = 3
  for (const match of text.matchAll(/^ {0,3}(`{3,})/gm)) width = Math.max(width, match[1]!.length + 1)
  if (width * 2 + text.length > maxBytes) throw new ExportFailure(tooLarge)
  const fence = "`".repeat(width)
  return `${fence}\n${text}${text.endsWith("\n") ? "" : "\n"}${fence}`
}

export async function transcriptExport(source: Source, format: ExportFormat, include: boolean, visibleText: (row: RemoteMessageView) => string) {
  const read = scopedRead(source)
  const sessionID = source.session.id
  const markdown = format === "md"
  const json = format === "json"
  const heading = markdown ? "## " : ""
  const parts: Blob[] = []
  const files: ExportAttachment[] = []
  const artifacts = new Map<string, string>()
  let bytes = 0
  let listingBytes = 0
  const append = (text: string) => {
    const part = new Blob([text])
    bytes += part.size
    if (bytes > maxBytes) throw new ExportFailure(tooLarge)
    parts.push(part)
  }
  const discover = (messages: readonly RemoteMessageView[], capturedChanges?: SessionView["capturedChanges"]) => {
    const entries = collectSessionArtifacts({ sessionID, sessionDirectory: source.session.directory, messages, capturedChanges })
    for (const item of entries.session) {
      if (artifacts.has(item.key)) continue
      listingBytes += 2 * (item.key.length + item.path.length)
      if (artifacts.size >= 4096 || listingBytes > pageBytes) throw new ExportFailure(tooLarge)
      artifacts.set(item.key, displayLabelForPath(item.path))
    }
  }
  const pruned = await history(source, read, format === "files", async message => {
    if (format === "files") {
      if (message.kind === "user") message.attachments?.forEach((file, index) => {
        listingBytes += 2 * (file.name.length + file.mime.length + file.digest.length)
        if (files.length >= 4096 || listingBytes > pageBytes) throw new ExportFailure(tooLarge)
        files.push({ messageID: message.id, index, file, pending: message.state === "pending", created: message.created })
      })
      return
    }
    const id = message.id
    const prefix = !parts.length ? "" : json ? ",\n" : "\n\n"
    if (message.kind === "shell") {
      const page = await capture(read, message)
      const result = { id, author: "Shell", shellID: message.shellID, command: message.command, status: message.status, exit: message.exit, output: page.text,
        ...(page.truncated ? { truncated: true } : {}) }
      const status = message.exit === undefined ? message.status : `Exit ${message.exit}`
      const notice = page.truncated ? " · The machine truncated this output." : ""
      append(prefix + (json ? JSON.stringify(result, null, 2) : `${heading}Shell · ${status}${notice}\n${commandText(message.command, markdown)}\n\n${commandText(page.text, markdown)}`))
      if (include) discover([{ ...message, output: page }])
      return
    }
    if (message.kind !== "user" && message.kind !== "assistant") return
    const text = visibleText(message)
    if (include) discover([message.kind === "user" ? { ...message, text } : { ...message, parts: message.parts.filter(part => part.kind === "text" || part.kind === "tool" && publicTool(part)) }])
    const names = include && message.kind === "user" ? message.attachments?.map(item => displayLabelForPath(item.name)) : undefined
    if (!text && !names?.length) return
    const author = message.kind === "user" ? "You" : "YCoding"
    append(prefix + (json ? JSON.stringify({ id, author, text, files: names }, null, 2) : [`${heading}${author}`, text, ...(names ?? [])].join("\n")))
  })
  source.signal.throwIfAborted()
  if (format === "files") return { files, pruned }
  if (include && !source.selected) discover([], source.changes)
  if (!parts.length && !artifacts.size) throw new ExportFailure(noContent)
  const earlier = pruned ? "Earlier messages are no longer stored on the machine." : ""
  const labels = Array.from(artifacts.values())
  if (json) {
    parts.unshift(new Blob([`{\n  "title": ${JSON.stringify(source.session.title)},\n  "messages": [\n`]))
    append(`\n  ]${include ? `,\n  "artifacts": ${JSON.stringify(labels)}` : ""}${pruned ? ',\n  "retainedOnly": true' : ""}\n}`)
  } else {
    if (earlier) parts.unshift(new Blob([`${earlier}\n\n`]))
    if (labels.length) append(`${parts.length ? "\n\n" : ""}${heading}Artifacts\n${labels.join("\n")}`)
  }
  const mime = { txt: "text/plain", md: "text/markdown", json: "application/json" }[format]
  const blob = new Blob(parts, { type: `${mime};charset=utf-8` })
  if (blob.size > maxBytes) throw new ExportFailure(tooLarge)
  return { blob, pruned }
}
