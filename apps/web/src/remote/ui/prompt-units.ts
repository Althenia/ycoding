import { dotSteerDisplay, modelLabel, toolSummary, toolTone, visibleTranscriptMessages, type AssistantPart, type MessageAttachment, type RemoteMessageView, type SessionView } from "../projection"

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
export type UnitShell = { readonly id: string; readonly command: string; readonly status: string; readonly exit?: number }

export type PromptUnit = {
  /** First resident message of the unit; stable across live updates. */
  readonly id: string
  /** The prompt that opened the unit. A unit cut by the resident window or a compaction has none. */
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
  /** Process items folded behind Details: reasoning, exploration tools, interim text, step notes. */
  readonly hidden: number
  readonly final?: { readonly messageID: string; readonly ordinal: number; readonly text: string }
  readonly agent?: string
  readonly model?: string
  readonly error?: string
  readonly children: readonly UnitChild[]
  readonly shells: readonly UnitShell[]
  /** The last few outcome tool calls (never exploration), newest last. */
  readonly recent: readonly UnitTool[]
  readonly activity?: string
  readonly compaction?: "running" | "completed"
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
  if (name === "shell" || name === "bash") return field(part, "command") ? `Running ${field(part, "command")}` : "Running a command"
  if (name === "subagent") return `Delegating to ${field(part, "agent") ?? field(part, "subagent_type") ?? "a subagent"}`
  if (name === "webfetch") return field(part, "url") ? `Fetching ${field(part, "url")}` : "Fetching a page"
  if (name === "websearch" || name === "web_search") return "Searching the web"
  return `Using ${part.name}`
}

function finalAnswer(assistants: readonly Assistant[]) {
  const texts = assistants.flatMap((message) => message.parts.flatMap((part) =>
    part.kind === "text" && part.text.trim() !== "" ? [{ messageID: message.id, ordinal: part.ordinal, text: part.text, phase: part.phase }] : []))
  const chosen = texts.findLast((entry) => entry.phase === "final_answer") ?? texts.at(-1)
  return chosen === undefined ? undefined : { messageID: chosen.messageID, ordinal: chosen.ordinal, text: chosen.text }
}

function liveActivity(assistants: readonly Assistant[]): string | undefined {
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
export function promptUnits(messages: readonly RemoteMessageView[], session: SessionView["status"] = "idle"): readonly PromptUnit[] {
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
    const final = finalAnswer(assistants)
    const last = index === groups.length - 1
    const lastAssistant = assistants.at(-1)
    const running = last && session === "running"
    const activity = running ? liveActivity(assistants) : undefined
    const status: UnitStatus = running ? "running"
      : lastAssistant?.error !== undefined ? "failed"
      : last && session === "failed" ? "failed"
      : last && session === "interrupted" ? "interrupted"
      : assistants.length === 0 ? "interrupted"
      : "done"
    const hiddenParts = assistants.reduce((count, message) => count + message.parts.filter((part) =>
      isProcessPart(part) || part.kind === "text" && part.text.trim() !== "" && !(message.id === final?.messageID && part.ordinal === final.ordinal)).length, 0)
    const notes = group.filter((message) => message.kind === "recall" || message.kind === "lifecycle").length
    const times = group.flatMap((message) => "created" in message && typeof message.created === "number" ? [message.created] : [])
    const ended = running ? undefined : Math.max(...assistants.map((message) => message.completed ?? message.created), ...(times.length ? [times.at(-1)!] : []))
    const compaction = group.findLast((message) => message.kind === "compaction")
    return {
      id: head.id,
      ...(prompt ? { promptID: prompt.id, prompt: prompt.kind === "user" ? prompt.text : dotSteerDisplay(prompt)?.text ?? "" } : {}),
      attachments: prompt?.kind === "user" ? prompt.attachments ?? [] : [],
      messageIDs: group.map((message) => message.id),
      status,
      ...(times.length ? { started: times[0] } : {}),
      ...(ended !== undefined && Number.isFinite(ended) ? { ended } : {}),
      steps: assistants.length,
      tools: tools.length,
      hidden: hiddenParts + notes,
      ...(final ? { final } : {}),
      ...(lastAssistant?.agent ? { agent: lastAssistant.agent } : {}),
      ...(modelLabel(lastAssistant?.model) ? { model: modelLabel(lastAssistant?.model) } : {}),
      ...(lastAssistant?.error ? { error: lastAssistant.error } : {}),
      children: tools.flatMap((part) => {
        const sessionID = childSession(part)
        return sessionID === undefined ? [] : [{ sessionID, ...(field(part, "agent") ?? field(part, "subagent_type") ? { agent: field(part, "agent") ?? field(part, "subagent_type") } : {}), ...(field(part, "description") ? { description: field(part, "description") } : {}) }]
      }).filter((child, position, all) => all.findIndex((other) => other.sessionID === child.sessionID) === position),
      shells: group.flatMap((message) => message.kind === "shell" ? [{ id: message.id, command: message.command, status: message.status, ...(message.exit !== undefined ? { exit: message.exit } : {}) }] : []),
      recent: tools.filter((part) => !isProcessPart(part) && childSession(part) === undefined).slice(-3).map((part) => ({
        callID: part.callID, summary: toolSummary(part), tone: toolTone(part),
        ...(part.started !== undefined && part.completed !== undefined && part.completed >= part.started ? { duration: part.completed - part.started } : {}),
      })),
      ...(activity !== undefined ? { activity } : {}),
      ...(compaction?.kind === "compaction" && (compaction.status === "running" || compaction.status === "completed") ? { compaction: compaction.status } : {}),
      ...(lastAssistant ? { lastAssistantID: lastAssistant.id } : {}),
    }
  })
}

function childSession(part: ToolPart): string | undefined {
  return part.name.toLowerCase() === "subagent" && typeof part.structured?.sessionID === "string" ? part.structured.sessionID : undefined
}

export type UnitDetails = {
  readonly unit: PromptUnit
  readonly expanded: boolean
}

/**
 * Output-first transcript: hides each folded unit's process (reasoning, exploration tool
 * rows, interim text, step notes, retries, and the running unit's in-flight calls) and
 * keeps its outcomes and everything that needs the user. Expanded units pass through
 * unchanged so the existing renderers show the full progression.
 */
export function outputFirstMessages(
  messages: readonly RemoteMessageView[],
  units: readonly PromptUnit[],
  expanded: (unitID: string) => boolean,
): { readonly messages: readonly RemoteMessageView[]; readonly details: ReadonlyMap<string, UnitDetails> } {
  const unitOf = new Map(units.flatMap((unit) => unit.messageIDs.map((id) => [id, unit] as const)))
  const details = new Map<string, UnitDetails>()
  for (const unit of units) {
    if (unit.hidden > 0 || unit.status === "running") details.set(unit.id, { unit, expanded: expanded(unit.id) })
  }
  const visible = visibleTranscriptMessages(messages)
  const kept = visible.flatMap((message): readonly RemoteMessageView[] => {
    const unit = unitOf.get(message.id)
    if (unit === undefined || expanded(unit.id)) return [message]
    if (message.kind === "recall" || message.kind === "lifecycle") return []
    if (message.kind !== "assistant") return [message]
    const running = unit.status === "running"
    const parts = message.parts.filter((part) => {
      if (part.kind === "text") return message.id === unit.final?.messageID && part.ordinal === unit.final.ordinal
      if (isProcessPart(part)) return false
      return !(running && part.kind === "tool" && (part.status === "running" || part.status === "streaming"))
    })
    if (parts.length === 0 && message.error === undefined && message.id !== unit.lastAssistantID) return []
    return [{ ...message, parts, retry: undefined }]
  })
  return { messages: kept, details }
}
