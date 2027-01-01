import { commandPreview } from "@ycoding-ai/remote/atelier"
import { recordedPrompt } from "../view-model"
import { mediaLabels } from "../presentation/media-results"
import { dotSteerDisplay, modelLabel, toolShellID, toolSummary, toolTone, visibleTranscriptMessages, type AssistantPart, type MessageAttachment, type RemoteMessageView, type SessionView } from "../projection"

type UnitAnswer = { readonly messageID: string; readonly ordinal: number; readonly text: string }
type Assistant = Extract<RemoteMessageView, { kind: "assistant" }>
type ToolPart = Extract<AssistantPart, { kind: "tool" }>

/** Tools whose settled calls only gather context; their rows are process, not outcome. */
const EXPLORATION_TOOLS = new Set([
  "read", "glob", "grep", "list", "ls", "search", "codesearch", "websearch", "web_search", "webfetch", "lsp",
  "inspect", "inspect_read", "inspect_list", "inspect_search", "todowrite", "todoread", "skill", "decision", "memory",
])

export type UnitStatus = "running" | "done" | "failed" | "interrupted"

export type UnitChild = { readonly sessionID: string; readonly agent?: string; readonly description?: string }
export type UnitTool = { readonly callID: string; readonly summary: string; readonly tone: ReturnType<typeof toolTone>; readonly duration?: number }
export type UnitShell = {
  readonly id: string
  readonly eventID: string
  readonly messageID: string
  readonly command?: string
  readonly status: string
  readonly exit?: number
  readonly timeout?: true
  readonly memoryLimit?: true
}

export type PromptUnit = {
  /** First resident message of the unit; stable across live updates. */
  readonly id: string
  /** The prompt that opened the unit. A unit cut by the resident window has none. */
  readonly promptID?: string
  readonly prompt?: string
  /** The reported attachments of the prompt; images render through the transcript's image boundary. */
  readonly attachments: readonly MessageAttachment[]
  readonly messageIDs: readonly string[]
  readonly status: UnitStatus
  readonly started?: number
  readonly ended?: number
  /** Model Steps (assistant messages) in the unit. */
  readonly steps: number
  readonly tools: number
  readonly mediaResult?: true
  readonly final?: UnitAnswer
  readonly partial?: UnitAnswer
  readonly shortened?: true
  readonly agent?: string
  readonly model?: string
  readonly error?: string
  readonly children: readonly UnitChild[]
  readonly shells: readonly UnitShell[]
  /** The last few outcome tool calls (never exploration), newest last. */
  readonly recent: readonly UnitTool[]
  readonly activity?: string
  readonly lastAssistantID?: string
}

const isPrompt = (message: RemoteMessageView) => message.kind === "user" || dotSteerDisplay(message) !== undefined
const pending = (message: RemoteMessageView) => message.kind === "user" && message.state === "pending" || message.kind === "synthetic" && message.pending === true

export function isProcessPart(part: AssistantPart): boolean {
  if (part.kind === "reasoning") return true
  if (part.kind === "text") return false
  if (part.status === "failed" || part.status === "unknown") return false
  return EXPLORATION_TOOLS.has(part.name.toLowerCase())
}

function field(part: ToolPart, key: string): string | undefined {
  const value = part.input?.[key]
  return typeof value === "string" && value.trim() !== "" ? value.trim() : undefined
}

/** One plain-words line for the call a running unit is waiting on. */
export function activityLabel(part: ToolPart): string {
  const name = part.name.toLowerCase()
  const path = field(part, "path") ?? field(part, "file") ?? field(part, "filePath")
  if (name === "read") return path ? `Reading ${path}` : "Reading a file"
  if (name === "edit" || name === "write" || name === "patch" || name === "apply_patch") return path ? `Editing ${path}` : "Editing files"
  if (name === "grep" || name === "glob" || name === "search" || name === "codesearch") return field(part, "pattern") ? `Searching for ${field(part, "pattern")}` : "Searching the workspace"
  if (name === "shell" || name === "bash") return `Running ${commandPreview(field(part, "command") ?? field(part, "commandPreview")) ?? "a command"}`
  if (name === "subagent") return `Delegating to ${field(part, "agent") ?? field(part, "subagent_type") ?? "a subagent"}`
  if (name === "webfetch") return field(part, "url") ? `Fetching ${field(part, "url")}` : "Fetching a page"
  if (name === "websearch" || name === "web_search") return "Searching the web"
  return `Using ${part.name}`
}

function answerAfterTools(message: Assistant | undefined): UnitAnswer | undefined {
  if (!message) return undefined
  const afterTool = message.parts.findLastIndex(part => part.kind === "tool") + 1
  const texts = message.parts.slice(afterTool).filter((part): part is Extract<AssistantPart, { kind: "text" }> =>
    part.kind === "text" && part.phase !== "commentary" && /[^\s\p{Default_Ignorable_Code_Point}\p{Cc}]/u.test(part.text))
  const answer = texts.findLast(part => part.phase === "final_answer") ?? texts.at(-1)
  return answer && { messageID: message.id, ordinal: answer.ordinal, text: answer.text }
}

function quietNotice(message: RemoteMessageView | undefined) {
  if (message?.kind !== "synthetic" || message.metadata?.source !== "subagent_notification") return false
  const type = message.metadata.type
  return type === "handback" || type === "progress" || type === "completed"
}

function settledReply(group: readonly RemoteMessageView[]) {
  let index = group.findLastIndex(message => message.kind === "assistant")
  while (index >= 0) {
    const step = group[index]
    if (step?.kind !== "assistant" || step.error !== undefined || step.completed === undefined) return undefined
    if (step.shortened || step.parts.length > 0) return step
    if (!quietNotice(group[index - 1])) return undefined
    index -= 2
    while (quietNotice(group[index])) index -= 1
  }
  return undefined
}

export function responseReason(unit: PromptUnit) {
  if (unit.status === "running") return undefined
  if (unit.error?.trim()) return unit.error
  if (unit.status === "interrupted") return "Response interrupted"
  if (unit.status === "failed") return "Response failed"
  if (unit.shortened) return "Shortened reply. Read the whole message in Focus."
  return unit.final || unit.mediaResult ? undefined : "No answer reported"
}

export function currentPromptActivity(messages: readonly RemoteMessageView[]) {
  const start = messages.findLastIndex(message => isPrompt(message) && !pending(message))
  const unit = visibleTranscriptMessages(start < 0 ? messages : messages.slice(start)).filter(message => !pending(message))
  const head = unit[0]
  if (!head) return undefined
  const assistants = unit.filter((message): message is Assistant => message.kind === "assistant")
  return { started: "created" in head ? head.created : undefined, steps: assistants.length, activity: liveActivity(assistants) }
}

function liveActivity(assistants: readonly Assistant[]): string | undefined {
  const step = assistants.at(-1)
  const resumed = step?.parts.some((part) => part.kind === "text" && part.text.length > 0 || part.kind === "reasoning" || part.kind === "tool" && (part.status === "running" || part.status === "streaming"))
  if (step?.completed === undefined && step?.retry?.message && !resumed) return `${step.retry.message} · retry ${step.retry.attempt}`
  const parts = assistants.flatMap((message) => message.parts)
  const tool = parts.findLast((part): part is ToolPart => part.kind === "tool" && (part.status === "running" || part.status === "streaming"))
  if (tool) return activityLabel(tool)
  const last = parts.at(-1)
  if (last?.kind === "reasoning" && last.completed === undefined) return "Thinking"
  if (last?.kind === "text") return "Writing the answer"
  return undefined
}

/**
 * Splits resident transcript messages into prompt units: a prompt through the Step before
 * the next prompt. Pending inputs are not units yet. Derived only from durable message and
 * part kinds; nothing here reads text to classify it.
 */
export function promptUnits(messages: readonly RemoteMessageView[], session: SessionView["status"] = "idle", failure?: string): readonly PromptUnit[] {
  const groups: RemoteMessageView[][] = []
  for (const message of visibleTranscriptMessages(messages).filter((entry) => !pending(entry))) {
    if (isPrompt(message) || groups.length === 0) groups.push([message])
    else groups.at(-1)!.push(message)
  }
  return groups.map((group, index): PromptUnit => {
    const head = group[0]!
    const prompt = isPrompt(head) ? head : undefined
    const assistants = group.filter((message): message is Assistant => message.kind === "assistant")
    const tools = assistants.flatMap((message) => message.parts.filter((part): part is ToolPart => part.kind === "tool"))
    const shells = unitShells(group)
    const last = index === groups.length - 1
    const lastAssistant = assistants.at(-1)
    const running = last && session === "running"
    const activity = running ? liveActivity(assistants) : undefined
    const status: UnitStatus = running ? "running"
      : last && session === "interrupted" ? "interrupted"
      : lastAssistant?.error !== undefined || last && session === "failed" ? "failed"
      : assistants.length === 0 ? "interrupted"
      : "done"
    const source = status === "done" && lastAssistant?.parts.length === 0 && !lastAssistant.shortened ? settledReply(group) : lastAssistant
    const answer = answerAfterTools(source)
    const error = lastAssistant?.error?.trim() || (last && session === "failed" ? failure?.trim() : undefined)
    const incomplete = status === "failed" || status === "interrupted" || lastAssistant?.error !== undefined || !!source?.shortened
    const times = group.flatMap((message) => "created" in message && typeof message.created === "number" ? [message.created] : [])
    const ended = running ? undefined : Math.max(...assistants.map((message) => message.completed ?? message.created), ...(times.length ? [times.at(-1)!] : []))
    return {
      id: head.id,
      ...(prompt ? { promptID: prompt.id, prompt: prompt.kind === "user" ? recordedPrompt(prompt.text).text : dotSteerDisplay(prompt)?.text ?? "" } : {}),
      attachments: prompt?.kind === "user" ? prompt.attachments ?? [] : [],
      messageIDs: group.map((message) => message.id),
      status,
      ...(times.length ? { started: times[0] } : {}),
      ...(ended !== undefined && Number.isFinite(ended) ? { ended } : {}),
      steps: assistants.length,
      tools: tools.length,
      ...(tools.some(tool => mediaLabels(tool).length) ? { mediaResult: true } : {}),
      ...(answer && !incomplete ? { final: answer } : {}),
      ...(answer && incomplete ? { partial: answer } : {}),
      ...(source?.shortened ? { shortened: true } : {}),
      ...(lastAssistant?.agent ? { agent: lastAssistant.agent } : {}),
      ...(modelLabel(lastAssistant?.model) ? { model: modelLabel(lastAssistant?.model) } : {}),
      ...(error ? { error } : {}),
      children: tools.flatMap((part) => {
        const sessionID = childSession(part)
        return sessionID === undefined ? [] : [{ sessionID, ...(field(part, "agent") ?? field(part, "subagent_type") ? { agent: field(part, "agent") ?? field(part, "subagent_type") } : {}), ...(field(part, "description") ? { description: field(part, "description") } : {}) }]
      }).filter((child, position, all) => all.findIndex((other) => other.sessionID === child.sessionID) === position),
      shells,
      recent: tools.filter((part) => !isProcessPart(part) && !isShellTool(part) && childSession(part) === undefined).slice(-3).map((part) => ({
        callID: part.callID, summary: toolSummary(part), tone: toolTone(part),
        ...(part.started !== undefined && part.completed !== undefined && part.completed >= part.started ? { duration: part.completed - part.started } : {}),
      })),
      ...(activity !== undefined ? { activity } : {}),
    }
  })
}

function childSession(part: ToolPart): string | undefined {
  return part.name.toLowerCase() === "subagent" && typeof part.structured?.sessionID === "string" ? part.structured.sessionID : undefined
}

const isShellTool = (part: ToolPart) => ["shell", "bash"].includes(part.name.toLowerCase())

function unitShells(group: readonly RemoteMessageView[]): readonly UnitShell[] {
  const standalone = new Set(group.flatMap((message) => message.kind === "shell" && message.shellID ? [message.shellID] : []))
  return group.flatMap((message): readonly UnitShell[] => {
    if (message.kind === "shell") return [{ id: message.id, eventID: `shell:${message.id}`, messageID: message.id, command: message.command, status: message.status, exit: Number.isSafeInteger(message.exit) ? message.exit : undefined }]
    if (message.kind !== "assistant") return []
    return message.parts.flatMap((part): readonly UnitShell[] => {
      if (part.kind !== "tool" || !isShellTool(part)) return []
      const shellID = toolShellID(part)
      if (shellID && standalone.has(shellID)) return []
      const command = field(part, "command") ?? commandPreview(field(part, "commandPreview"))
      const exit = part.structured?.exit
      return [{
        id: part.callID, eventID: `tool:${part.callID}`, messageID: message.id,
        status: part.status === "completed" && part.structured?.status === "running" ? "running" : part.status,
        ...(command ? { command } : {}),
        ...(typeof exit === "number" && Number.isSafeInteger(exit) ? { exit } : {}),
        ...(part.structured?.timeout === true ? { timeout: true } : {}),
        ...(part.structured?.memoryLimit === true ? { memoryLimit: true } : {}),
      }]
    })
  })
}
