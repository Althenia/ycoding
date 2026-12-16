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
