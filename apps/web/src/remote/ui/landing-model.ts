import type { SessionInfoView } from "../store"

export const LANDING_SUGGESTIONS = [
  { title: "Explain this repository", hint: "Map its parts and entry points", kind: "Orient", tone: "accent" },
  { title: "Fix the failing test", hint: "Find the cause and make it pass", kind: "Fix", tone: "danger" },
  { title: "Review my diff", hint: "Catch defects before you push", kind: "Review", tone: "success" },
  { title: "Write missing tests", hint: "Cover the code that has none", kind: "Test", tone: "neutral" },
] as const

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

type CardSession = Pick<SessionInfoView, "id" | "title" | "updatedAt" | "archived"> & Partial<Pick<SessionInfoView, "parentID" | "activeAt" | "directory" | "running" | "attention" | "failed" | "lost">>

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
  readonly description: string
  readonly meta: string
  readonly startedAt: number
  readonly running: boolean
  readonly statusLabel: string
}

type ActiveTaskInput = {
  readonly sessionID: string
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

export function landingActiveRows(input: {
  readonly tasks?: readonly ActiveTaskInput[]
  readonly shells?: readonly ActiveShellInput[]
  readonly sessions: readonly CardSession[]
  readonly workspaceLabel: (session: CardSession) => string
}): readonly LandingActiveRow[] {
  const rows: LandingActiveRow[] = []
  for (const task of input.tasks ?? []) {
    if (!activeTaskStates.has(task.state)) continue
    rows.push({
      group: "Subagent",
      id: task.sessionID,
      openSessionID: task.sessionID,
      title: task.agent ?? "Subagent",
      description: task.description,
      meta: [task.machineName, task.branch].filter(Boolean).join(" / "),
      startedAt: task.startedAt ?? task.updatedAt,
      running: task.state === "running" || task.state === "starting" || task.state === "supervising",
      statusLabel: taskStatusLabels[task.state],
    })
  }
  for (const shell of input.shells ?? []) {
    if (shell.status !== "running") continue
    rows.push({
      group: "Shell",
      id: shell.id,
      openSessionID: shell.ownerID,
      title: shell.ownerTitle ?? shell.ownerAgent ?? "Shell",
      description: shell.command,
      meta: [shell.cwd, shell.machineName].filter(Boolean).join(" / "),
      startedAt: shell.startedAt,
      running: true,
      statusLabel: "Running",
    })
  }
  for (const session of input.sessions) {
    if (session.parentID !== undefined || session.archived || session.running !== true) continue
    const place = input.workspaceLabel(session)
    rows.push({
      group: "Session",
      id: session.id,
      openSessionID: session.id,
      title: session.title,
      description: "",
      meta: place === "No workspace" ? "" : place,
      startedAt: session.activeAt ?? session.updatedAt,
      running: true,
      statusLabel: "Running",
    })
  }
  return rows
}
