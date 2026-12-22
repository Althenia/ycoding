import type { SessionInfoView } from "../store"

export type FocusSuggestion = {
  readonly title: string
  readonly hint: string
  readonly kind: "Orient" | "Fix" | "Review" | "Test"
  readonly tone: "accent" | "danger" | "success" | "neutral"
}

export const LANDING_SUGGESTIONS: readonly FocusSuggestion[] = [
  { title: "Explain this repository", hint: "Map its parts and entry points", kind: "Orient", tone: "accent" },
  { title: "Fix the failing test", hint: "Find the cause and make it pass", kind: "Fix", tone: "danger" },
  { title: "Review my diff", hint: "Catch defects before you push", kind: "Review", tone: "success" },
  { title: "Write missing tests", hint: "Cover the code that has none", kind: "Test", tone: "neutral" },
]

const TRUE_EMPTY_SUGGESTIONS: readonly FocusSuggestion[] = [
  { title: "Plan a new task", hint: "Break down goals and next steps", kind: "Orient", tone: "accent" },
  { title: "Debug an error", hint: "Paste output or trace a failure", kind: "Fix", tone: "danger" },
  { title: "Review a change", hint: "Check code or a design before shipping", kind: "Review", tone: "success" },
  { title: "Draft test cases", hint: "List edge cases and acceptance checks", kind: "Test", tone: "neutral" },
]

const SELECTED_STANDALONE_SUGGESTIONS: readonly FocusSuggestion[] = [
  { title: "Outline the approach", hint: "Turn this session into a concrete plan", kind: "Orient", tone: "accent" },
  { title: "Debug an issue", hint: "Share logs or a reproduction to investigate", kind: "Fix", tone: "danger" },
  { title: "Review a draft", hint: "Check a snippet, spec or architecture choice", kind: "Review", tone: "success" },
  { title: "Design test cases", hint: "Define checks and edge cases before coding", kind: "Test", tone: "neutral" },
]

const RUNNING_SUGGESTION: FocusSuggestion = {
  title: "Summarize active tasks",
  hint: "Check what is running across your workspace",
  kind: "Orient",
  tone: "accent",
}

export function contextualFocusSuggestions(input: {
  readonly selected: boolean
  readonly activeCount: number
  readonly hasWorkspace: boolean
}): readonly FocusSuggestion[] {
  if (input.activeCount > 0) return [RUNNING_SUGGESTION, LANDING_SUGGESTIONS[1]!, LANDING_SUGGESTIONS[2]!, LANDING_SUGGESTIONS[3]!]
  if (input.hasWorkspace) return LANDING_SUGGESTIONS
  if (input.selected) return SELECTED_STANDALONE_SUGGESTIONS
  return TRUE_EMPTY_SUGGESTIONS
}

export function fillEmptyFocusDraft(current: string | undefined, suggestion: string): {
  readonly filled: boolean
  readonly text: string
} {
  const existing = current ?? ""
  if (existing.length > 0 || suggestion.length === 0) return { filled: false, text: existing }
  return { filled: true, text: suggestion }
}

export function applyNewSessionFocusSuggestion(input: {
  readonly creating: boolean
  readonly suggestion: string
  readonly updateDraft: (updater: (current: string) => string) => void
}): boolean {
  if (input.creating || input.suggestion.length === 0) return false
  let applied = false
  input.updateDraft((current) => {
    const next = fillEmptyFocusDraft(current, input.suggestion)
    applied = next.filled
    return next.text
  })
  return applied
}

export function applySelectedFocusSuggestion(input: {
  readonly targetSessionID: string | undefined
  readonly activeSessionID: string | undefined
  readonly composerSessionID: string | undefined
  readonly viewSessionID?: string | undefined
  readonly managedChild: boolean
  readonly readDraft: (sessionID: string) => string | undefined
  readonly suggestion: string
  readonly setDraft: (sessionID: string, text: string) => void
}): boolean {
  if (
    input.managedChild
    || input.targetSessionID === undefined
    || input.targetSessionID.length === 0
    || input.activeSessionID !== input.targetSessionID
    || input.composerSessionID !== input.targetSessionID
    || (input.viewSessionID !== undefined && input.viewSessionID !== input.targetSessionID)
  ) return false
  const next = fillEmptyFocusDraft(input.readDraft(input.targetSessionID), input.suggestion)
  if (!next.filled) return false
  input.setDraft(input.targetSessionID, next.text)
  return true
}

/** The landing greeting for the local hour. */
export function landingGreeting(hour: number): string {
  if (hour >= 5 && hour < 12) return "Good morning."
  if (hour >= 12 && hour < 18) return "Good afternoon."
  return "Good evening."
}

/** The landing's living canvas plays only on the visible, active landing with animations on; otherwise it holds its composed still. */
export function livingCanvasLive(input: { readonly visible: boolean; readonly active: boolean; readonly animations: boolean; readonly reducedMotion: boolean }): boolean {
  return input.visible && input.active && input.animations && !input.reducedMotion
}

export type RecentSessionCard = {
  readonly id: string
  readonly title: string
  readonly workspace: string
  readonly status: "running" | "waiting" | "failed" | "idle" | "unreported"
  readonly statusLabel: string
  readonly time: string
}

const statusLabels = { running: "Running", waiting: "Waiting", failed: "Failed", idle: "Idle", unreported: "Status not received" } as const

export function relativeTime(at: number, now: number): string {
  const elapsed = Math.max(0, now - at)
  if (elapsed < 60_000) return "just now"
  if (elapsed < 3_600_000) return `${Math.floor(elapsed / 60_000)}m ago`
  if (elapsed < 86_400_000) return `${Math.floor(elapsed / 3_600_000)}h ago`
  if (elapsed < 7 * 86_400_000) return `${Math.floor(elapsed / 86_400_000)}d ago`
  return new Date(at).toLocaleDateString("en-US", { month: "short", day: "numeric", timeZone: "UTC" })
}

type CardSession = Pick<SessionInfoView, "id" | "title" | "updatedAt" | "archived"> & Partial<Pick<SessionInfoView, "parentID" | "activeAt" | "directory" | "agent" | "removed" | "running" | "attention" | "failed" | "lost">>

export function recentSessionCards(sessions: readonly CardSession[], workspace: (session: CardSession) => string, now: number, limit = 4): readonly RecentSessionCard[] {
  const at = (session: CardSession) => session.activeAt ?? session.updatedAt
  return sessions
    .filter((session) => session.parentID === undefined && !session.archived)
    .toSorted((left, right) => at(right) - at(left))
    .slice(0, limit)
    .map((session) => {
      const status = session.failed === true || session.lost === true ? "failed" : session.running === true ? "running" : session.attention === true ? "waiting" : session.running === false ? "idle" : "unreported"
      return { id: session.id, title: session.title, workspace: workspace(session), status, statusLabel: statusLabels[status], time: relativeTime(at(session), now) }
    })
}

export type LandingEmptyState = {
  readonly heading: string
  readonly detail: string
  readonly lanes: readonly string[]
}

const emptyViewStates: Record<"board" | "timeline", LandingEmptyState> = {
  board: {
    heading: "Board",
    detail: "Start a chat or open a Session to lay out conversation, working result and saved items side by side.",
    lanes: ["Conversation", "Working result", "Saved"],
  },
  timeline: {
    heading: "Timeline",
    detail: "Start a chat or open a Session to inspect timestamped events, results and revisions.",
    lanes: [],
  },
}

export function landingEmptyState(view: "focus" | "board" | "timeline" | undefined): LandingEmptyState | undefined {
  if (view === "board" || view === "timeline") return emptyViewStates[view]
  return undefined
}

export function formatElapsed(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1_000))
  const hours = Math.floor(totalSeconds / 3_600)
  const minutes = Math.floor((totalSeconds % 3_600) / 60)
  const seconds = totalSeconds % 60
  if (hours > 0) return `${hours}h ${String(minutes).padStart(2, "0")}m`
  if (minutes > 0) return `${minutes}m ${String(seconds).padStart(2, "0")}s`
  return `${seconds}s`
}

export type LandingFocusSummary = {
  readonly eyebrow: string
  readonly headline: string
  readonly detail: string
  readonly tone: "idle" | "running" | "waiting"
}

export function landingFocusSummary(input: {
  readonly connected: boolean
  readonly connectionDetail?: string
  readonly repositoryCount?: number
  readonly sessionCount?: number
  readonly activeCount: number
  readonly machineName?: string
}): LandingFocusSummary {
  if (!input.connected) {
    return {
      eyebrow: "DISCONNECTED",
      headline: "Connect to start",
      detail: input.connectionDetail ?? "Connect to a machine to view your workspace.",
      tone: "waiting",
    }
  }
  const parts: string[] = []
  if (input.repositoryCount !== undefined) {
    parts.push(`${input.repositoryCount} ${input.repositoryCount === 1 ? "repository" : "repositories"}`)
  }
  if (input.sessionCount === 0) parts.push("No sessions yet")
  else if (input.sessionCount === 1) parts.push("1 session")
  else if (input.sessionCount !== undefined) parts.push(`${input.sessionCount} sessions`)
  if (input.machineName) parts.push(input.machineName)
  const detail = parts.length > 0 ? parts.join(" · ") : "Connected workspace"
  if (input.activeCount > 0) {
    return {
      eyebrow: "RUNNING NOW",
      headline: `${input.activeCount} active ${input.activeCount === 1 ? "task" : "tasks"}`,
      detail,
      tone: "running",
    }
  }
  if (input.sessionCount !== undefined && input.sessionCount > 0) {
    return {
      eyebrow: "WORKSPACE READY",
      headline: "Ready for a new session",
      detail,
      tone: "idle",
    }
  }
  return {
    eyebrow: "WORKSPACE IDLE",
    headline: "No active tasks",
    detail,
    tone: "idle",
  }
}

export type LandingActiveRow = {
  readonly group: "Subagent" | "Shell" | "Session"
  readonly id: string
  readonly openSessionID: string
  readonly title: string
  readonly owner?: string
  readonly description: string
  readonly meta: string
  readonly startedAt?: number
  readonly running: boolean
  readonly statusLabel: string
}

export function formatLiveElapsed(
  row: Pick<LandingActiveRow, "running" | "startedAt" | "statusLabel">,
  now: number,
): string {
  if (!row.running || row.startedAt === undefined || !Number.isFinite(row.startedAt) || row.startedAt <= 0) return row.statusLabel
  return formatElapsed(now - row.startedAt)
}

type ActiveTaskInput = {
  readonly sessionID: string
  readonly parentID?: string
  readonly description: string
  readonly agent?: string
  readonly state: "starting" | "running" | "waiting" | "supervising" | "cancelling" | "cancelled" | "completed" | "failed" | "lost"
  readonly startedAt?: number
  readonly updatedAt: number
  readonly machineName?: string
  readonly branch?: string
}

type ActiveShellInput = {
  readonly id: string
  readonly ownerID: string
  readonly ownerAgent?: string
  readonly ownerTitle?: string
  readonly cwd?: string
  readonly machineName?: string
  readonly command: string
  readonly status: "running" | "exited" | "timeout" | "memory-limit" | "killed"
  readonly startedAt: number
}

const activeTaskStates = new Set<ActiveTaskInput["state"]>(["starting", "running", "waiting", "supervising", "cancelling"])

const taskStatusLabels: Record<ActiveTaskInput["state"], string> = {
  starting: "Starting",
  running: "Running",
  waiting: "Waiting",
  supervising: "Supervising",
  cancelling: "Cancelling",
  cancelled: "Cancelled",
  completed: "Completed",
  failed: "Failed",
  lost: "Lost",
}

const validStartedAt = (value: number | undefined): number | undefined =>
  typeof value === "number" && Number.isFinite(value) && value > 0 ? value : undefined

export function landingActiveRows(input: {
  readonly tasks?: readonly ActiveTaskInput[]
  readonly shells?: readonly ActiveShellInput[]
  readonly sessions: readonly CardSession[]
  readonly activeRunningSessionID?: string
  readonly activeRunningStartedAt?: number
  readonly workspaceLabel: (session: CardSession) => string
}): readonly LandingActiveRow[] {
  const taskByID = new Map((input.tasks ?? []).map((task) => [task.sessionID, task]))
  const sessionByID = new Map(input.sessions.map((session) => [session.id, session]))
  const rows: LandingActiveRow[] = []
  for (const task of input.tasks ?? []) {
    if (!activeTaskStates.has(task.state)) continue
    const title = task.agent ?? "Subagent"
    const parentTask = task.parentID ? taskByID.get(task.parentID) : undefined
    const parentSession = task.parentID ? sessionByID.get(task.parentID) : undefined
    const owner = parentTask?.agent ?? parentSession?.agent ?? parentSession?.title
    rows.push({
      group: "Subagent",
      id: task.sessionID,
      openSessionID: task.sessionID,
      title,
      ...(owner === undefined ? {} : { owner }),
      description: task.description,
      meta: [task.machineName, task.branch, owner && owner !== title ? owner : undefined].filter(Boolean).join(" / "),
      startedAt: validStartedAt(task.startedAt) ?? validStartedAt(task.updatedAt),
      running: task.state === "running" || task.state === "starting" || task.state === "supervising",
      statusLabel: taskStatusLabels[task.state],
    })
  }
  for (const shell of input.shells ?? []) {
    if (shell.status !== "running") continue
    const taskOwner = taskByID.get(shell.ownerID)?.agent
    const sessionOwner = sessionByID.get(shell.ownerID)
    const owner = shell.ownerTitle ?? shell.ownerAgent ?? taskOwner ?? sessionOwner?.agent ?? sessionOwner?.title
    rows.push({
      group: "Shell",
      id: shell.id,
      openSessionID: shell.ownerID,
      title: owner ?? "Shell",
      ...(owner === undefined ? {} : { owner }),
      description: shell.command,
      meta: [shell.cwd, shell.machineName, shell.ownerTitle && shell.ownerAgent && shell.ownerTitle !== shell.ownerAgent ? shell.ownerAgent : undefined].filter(Boolean).join(" / "),
      startedAt: validStartedAt(shell.startedAt),
      running: true,
      statusLabel: "Running",
    })
  }
  for (const session of input.sessions) {
    if (session.parentID !== undefined || session.archived || session.removed === true) continue
    if (session.running !== true && session.id !== input.activeRunningSessionID) continue
    const place = input.workspaceLabel(session)
    const owner = session.agent
    const activeStarted = session.id === input.activeRunningSessionID ? validStartedAt(input.activeRunningStartedAt) : undefined
    rows.push({
      group: "Session",
      id: session.id,
      openSessionID: session.id,
      title: session.title,
      ...(owner === undefined ? {} : { owner }),
      description: "",
      meta: [place === "No workspace" ? undefined : place, owner].filter(Boolean).join(" / "),
      startedAt: activeStarted ?? validStartedAt(session.activeAt) ?? validStartedAt(session.updatedAt),
      running: true,
      statusLabel: "Running",
    })
  }
  return rows
}
