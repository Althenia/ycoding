import { commandPreview, composition, toolComponent, type Evidence } from "@ycoding-ai/remote/atelier"
import { answerProse } from "./intelligent/answer"
import { mediaLabels } from "../presentation/media-results"
import { parseUnifiedPatch } from "../file-change-diff"
import type { Line } from "./evidence-source"
import { shellOutputNotice, toolShellID, type SessionView } from "../projection"
import type { BoardChanges } from "./board-model"
import type { TimelineNode } from "./timeline-model"
import { transcriptRows } from "./transcript-rows"

export function evidenceHistory(view: SessionView, nodes: readonly TimelineNode[]) {
  const messages = new Map(view.messages.map(message => [message.id, message]))
  const changes = view.capturedChanges ?? []
  return nodes.map(node => {
    const message = node.messageID ? messages.get(node.messageID) : undefined
    const promptSource = node.kind === "prompt" && message?.kind === "user" && message.text.trim() !== node.label ? message.text : undefined
    const parts = message?.kind === "assistant" ? message.parts : []
    const matches = parts.filter(part => part.kind === "tool" && node.id === `tool:${part.callID}`)
    const tool = matches.length === 1 && matches[0]?.kind === "tool" ? matches[0] : undefined
    const shell = message?.kind === "shell" && node.id === `shell:${message.id}` ? message : undefined
    const terminal = !!shell || !!tool && /^(shell|bash)$/i.test(tool.name)
    const capture = shell?.output ?? tool?.shellOutput
    const command = shell?.command ?? (terminal && typeof tool?.input?.command === "string" ? tool.input.command : undefined)
    const workdir = terminal ? tool?.input?.workdir : undefined
    const preview = terminal ? commandPreview(command ?? (typeof tool?.input?.commandPreview === "string" ? tool.input.commandPreview : undefined)) : undefined
    const code = shell?.exit ?? (terminal ? tool?.structured?.exit : undefined)
    const exit = typeof code === "number" && Number.isSafeInteger(code) ? code : undefined
    const media = tool && mediaLabels(tool)
    const content = media?.length ? media : tool?.content.flatMap(block => block.kind === "text" ? [block.text] : [])
    const reply = parts.find(part => part.kind === "text" && node.id === `reply:${message?.id}:${part.ordinal}`)
    const error = node.kind === "reply" && message?.kind === "assistant" ? message.error : media?.length ? undefined : tool?.error
    const shortened = message?.kind === "assistant" && !!message.shortened && (node.kind === "reply" || node.kind === "tool")
    const answer = reply?.kind === "text" && message && !shortened ? { text: reply.text, messageID: message.id, ordinal: reply.ordinal } : undefined
    const output = capture?.text ?? content?.join("\n") ?? (reply?.kind === "text" && shortened ? answerProse(reply.text) : answer?.text)
    const linked = changes.filter(item => item.placementMessageID === node.messageID)
    const files = linked.filter((_, index) => node.kind !== "artifact" || node.id === `artifact:${node.messageID}:${index}`).flatMap((change): BoardChanges["files"] => change.files.length ? change.files : [change])
    const truncated = tool?.structured?.truncated === true || tool?.content.some(block => block.kind === "text" && block.sourceTruncated)
    return {
      node, session: view.id, epoch: view.sourceEpoch, promptSource, tool: media?.length ? undefined : tool, shell, terminal, command, workdir, preview, exit, output, answer, error, files,
      ...(shortened ? { shortened: true as const } : {}),
      started: shell?.created ?? tool?.started ?? (message && "created" in message ? message.created : undefined),
      completed: shell?.completed ?? tool?.completed, shellID: shell?.shellID ?? (tool && !shortened ? toolShellID(tool) : undefined),
      notice: shortened ? "This message is shortened. Read it in Focus." : capture ? shellOutputNotice(capture) : truncated ? "The recorded output is truncated." : undefined,
      status: tool?.status ?? shell?.status ?? node.state,
    }
  })
}

export type EvidencePick = {
  readonly componentID?: string
  readonly rows?: readonly number[]
  readonly file?: string
  readonly line?: Line
}

export type EvidenceItem = ReturnType<typeof evidenceHistory>[number] & { readonly pick?: EvidencePick }

export function resultComponent(item: EvidenceItem) {
  if (item.shortened) return undefined
  if (item.pick?.componentID && item.node.kind === "reply") return composition(item.output ?? "").components.find(component => component.id === item.pick?.componentID)
  if (item.tool) return toolComponent(item.tool.name, item.tool.input, item.tool.structured, item.output ?? "")
  if (item.shell) return toolComponent("shell", item.shell, item.shell, item.output ?? "")
  return undefined
}

function selectedText(item: EvidenceItem, result: ReturnType<typeof resultComponent>) {
  const pick = item.pick
  if (pick?.componentID && (!result || item.node.kind !== "reply" || pick.file !== undefined)) return undefined
  if (pick?.line) {
    const line = pick.line
    const files = item.files.filter(file => file.path === pick.file && !file.unavailable)
    const text = pick.file === undefined ? result?.text : files.length === 1 ? files[0]?.diff : undefined
    if (!text || pick.rows?.length) return undefined
    if (line.side) {
      const matches = parseUnifiedPatch(text)?.unified.filter(row => row.kind !== "hunk" && (line.side === "Before" ? row.oldNumber : row.newNumber) === line.number)
      if (matches?.length !== 1 || matches[0]?.text !== line.text) return undefined
    } else if (text.replace(/\r?\n$/, "").split(/\r?\n/)[line.number - 1] !== line.text) return undefined
    const location = [pick.file, line.side, `line ${line.number}`].filter(Boolean).join(" ")
    return { location, text: `${location}: ${line.text}` }
  }
  if (pick?.file !== undefined) return undefined
  const rows = pick?.rows
  if (rows?.length) {
    if (!result || rows.length > 2 || new Set(rows).size !== rows.length || rows.some(index => !Number.isInteger(index) || !result.rows[index])) return undefined
    const location = `${rows.length === 1 ? "row" : "rows"} ${rows.map(index => index + 1).join(", ")}`
    return { location, text: [location, result.columns.join(" · "), ...rows.map(index => result.rows[index]!.join(" · "))].join("\n") }
  }
  if (result?.rows.length) return { text: [result.text, result.columns.join(" · "), ...result.rows.map(row => row.join(" · "))].join("\n") }
  if (item.node.kind === "artifact") return { text: [item.node.summary, ...item.files.map(file => `${file.path}\n${file.unavailable ? "Diff unavailable" : file.diff ?? "Diff unavailable"}`)].join("\n") }
  return { text: result?.text ?? (item.answer ? answerProse(item.answer.text) : item.output) ?? item.node.summary ?? item.node.label }
}

export function evidenceReference(item: EvidenceItem): Evidence | undefined {
  if (item.shortened) return undefined
  const messageID = item.node.messageID
  if (!messageID || item.node.state === "running" || item.node.kind === "gate" || item.node.kind === "tool" && !item.tool && !item.shell || item.status === "running" || item.status === "streaming") return undefined
  const result = resultComponent(item)
  const selected = selectedText(item, result)
  if (!selected) return undefined
  const title = result?.title ?? (item.node.kind === "reply" ? "Reply" : item.node.kind === "prompt" ? "Prompt" : item.node.label)
  const subject = item.pick?.componentID ? `Model ${result?.kind} · ${title}` : title
  const detail = selected.location ? `${subject} · ${selected.location}` : subject
  const label = new TextEncoder().encode(detail).length <= 256 ? detail : subject
  const excerpt = [item.node.state, item.error, selected.text, item.notice].filter(Boolean).join("\n")
  const source = JSON.stringify([item.epoch, item.started, item.completed, item.status, { command: item.command, workdir: item.workdir, preview: item.preview, promptSource: item.promptSource }, item.shellID, item.exit, item.output, item.files, result, excerpt, item.pick, item.node.sessionID, item.tool?.name, item.tool?.input])
  if (source.length > 1048576 || new TextEncoder().encode(source).length > 1048576) return undefined
  return { sessionID: item.session, eventID: item.node.id, messageID, source, label, excerpt }
}

export function evidenceAt(events: readonly EvidenceItem[], id: string, messageID?: string) {
  const matches = events.filter(item => item.node.id === id && item.node.messageID === messageID)
  return matches.length === 1 ? matches[0] : undefined
}

export function evidenceIsCurrent(item: EvidenceItem, events: readonly EvidenceItem[]) {
  const current = evidenceAt(events, item.node.id, item.node.messageID)
  return !!current && current.session === item.session && current.epoch === item.epoch && current.started === item.started && current.node.sessionID === item.node.sessionID &&
    current.command === item.command && current.workdir === item.workdir && current.preview === item.preview && current.shellID === item.shellID && current.completed === item.completed &&
    current.exit === item.exit && current.status === item.status && current.output === item.output && current.node.state === item.node.state &&
    current.node.label === item.node.label && current.promptSource === item.promptSource && current.error === item.error && current.notice === item.notice &&
    (item.output !== undefined || current.node.summary === item.node.summary) &&
    (current.tool === item.tool || current.tool?.name === item.tool?.name && JSON.stringify(current.tool?.input) === JSON.stringify(item.tool?.input) && JSON.stringify(resultComponent(current)) === JSON.stringify(resultComponent(item))) &&
    item.files.length === current.files.length && item.files.every((file, index) => file === current.files[index] || JSON.stringify(file) === JSON.stringify(current.files[index]))
}

export function priorSuccess(events: readonly EvidenceItem[], current: EvidenceItem) {
  if (current.shortened || !current.command?.trim()) return undefined
  const position = events.findIndex(item => item.node.id === current.node.id && item.node.messageID === current.node.messageID)
  if (position < 1) return undefined
  return events.slice(0, position).findLast(item => !item.shortened && item.command === current.command && item.workdir === current.workdir &&
    item.session === current.session && item.epoch === current.epoch && item.exit === 0 && item.node.state === "done" &&
    (item.status === "exited" || item.status === "completed") && (!current.shellID || item.shellID !== current.shellID) &&
    (!current.started || !item.completed || item.completed <= current.started) && evidenceAt(events, item.node.id, item.node.messageID) === item)
}

export function evidenceAnchor(view: SessionView, item: EvidenceItem) {
  const row = transcriptRows(view.messages, view.guardrailDecisions ?? []).find(row => row.kind === "message" && row.message.id === item.node.messageID &&
    (item.node.kind !== "reply" || row.message.kind === "assistant" && (item.error !== undefined || item.shortened ? !row.continued : row.message.parts.some(part => part.kind === "text" && item.node.id === `reply:${row.message.id}:${part.ordinal}`))) &&
    (!item.tool || row.message.kind === "assistant" && row.message.parts.some(part => part.kind === "tool" && part.callID === item.tool?.callID)))
  return row ? { top: 0, key: row.id, callID: item.tool?.callID } : undefined
}
