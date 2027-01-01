import { approvalModeWord, executionModeWord } from "../autonomy"
import { contextWindowDisplay, type ModelRefView, type SessionView } from "../projection"
import type { SessionUsageTotal } from "../usage-read"
import { activityCounts, type TeamPanelData } from "./team-model"
import { pricedCostText } from "./usage-accounting"

/** A plain-text status item: a role tone, never a filled chip (root DESIGN.md R16, R23). */
export type FooterItem = { readonly key: string; readonly text: string; readonly tone: "lead" | "label" | "accent" | "success" | "warning" | "danger" }
type FooterStatus = { readonly tail: readonly FooterItem[]; readonly meters: readonly FooterItem[] }

function footerItems(items: readonly FooterItem[], previous?: readonly FooterItem[]) {
  if (!previous) return items
  const next = items.map((item) => {
    const prior = previous.find((entry) => entry.key === item.key)
    return prior?.text === item.text && prior.tone === item.tone ? prior : item
  })
  return next.length === previous.length && next.every((item, index) => item === previous[index]) ? previous : next
}

export type SessionActivity = { readonly word: "waiting" | "processing" | "idle" | "interrupted" | "failed"; readonly tone: FooterItem["tone"] }

/** The activity word and its tone for the top row: what needs you first, then what runs. */
export function sessionActivity(view: Pick<SessionView, "status" | "requests"> | undefined): SessionActivity | undefined {
  if (view === undefined) return undefined
  if (view.requests.length > 0) return { word: "waiting", tone: "danger" }
  if (view.status === "running") return { word: "processing", tone: "accent" }
  if (view.status === "failed") return { word: "failed", tone: "danger" }
  if (view.status === "interrupted") return { word: "interrupted", tone: "warning" }
  return { word: "idle", tone: "success" }
}

/** The processing glow runs only while the Session works; a pending gate parks it (root DESIGN.md R24). */
export function processingGlowActive(view: Pick<SessionView, "status" | "requests"> | undefined): boolean {
  return view?.status === "running" && view.requests.length === 0
}

function executionItem(view: SessionView): FooterItem | undefined {
  const autonomy = view.autonomy
  if (autonomy === undefined) return undefined
  const mode = autonomy.effective?.execution ?? autonomy.execution
  return { key: "execution", text: executionModeWord(mode), tone: mode === "full_access" ? "warning" : "success" }
}

/** The left-hand Session items: agent, model, approval, execution mode and Goal. Unreported items are omitted. */
export function footerIdentity(view: SessionView | undefined, labels: { readonly agent?: string; readonly model?: string }, previous?: readonly FooterItem[]): readonly FooterItem[] {
  const autonomy = view?.autonomy
  const goal = autonomy?.goal
  const execution = view === undefined ? undefined : executionItem(view)
  return footerItems([
    ...(labels.agent ? [{ key: "agent", text: labels.agent, tone: "lead" as const }] : []),
    ...(labels.model ? [{ key: "model", text: labels.model, tone: "label" as const }] : []),
    ...(autonomy ? [{ key: "approval", text: `Approval: ${approvalModeWord(autonomy.effective ?? autonomy)}`, tone: "label" as const }] : []),
    ...(execution ? [execution] : []),
    ...(autonomy ? [{ key: "goal", text: goal?.status === "active" ? `Goal ${goal.iteration}` : "Goal off", tone: goal?.status === "active" ? "accent" as const : "label" as const }] : []),
  ], previous)
}

export function activityDescription(team: TeamPanelData | undefined): string {
  const counts = team && activityCounts(team)
  const say = (n?: number, partial?: boolean) => n === undefined || partial && !n ? "not received" : `${partial ? "at least " : ""}${n}`
  return `Activity · Active direct subagents: ${say(counts?.subagents, counts?.partialTasks)} · Running shells: ${say(counts?.shells, counts?.partialShells)}`
}

/** The rest of the left side (defer and running work) and the right-hand meters. */
export function footerStatus(view: SessionView | undefined, team: TeamPanelData | undefined, sessionModel?: ModelRefView, previous?: FooterStatus): FooterStatus {
  const autonomy = view?.autonomy
  const deferred = autonomy === undefined ? undefined : autonomy.effective?.deferred ?? autonomy.defer !== undefined
  const counts = team && activityCounts(team)
  const work = (key: string, count?: number, partial?: boolean): FooterItem[] => count === undefined || partial && count === 0 ? [] :
    [{ key, text: `${key} ${count}${partial ? "+" : ""}`, tone: "label" }]
  const context = contextWindowDisplay(view, view?.model ?? sessionModel)
  const hit = view?.contextWindow?.stepDiagnostics?.hitRatio
  const tail = footerItems([
    ...(deferred === undefined ? [] : [{ key: "defer", text: deferred ? "defer on" : "defer off", tone: deferred ? "accent" as const : "label" as const }]),
    ...work("subagents", counts?.subagents, counts?.partialTasks),
    ...work("shells", counts?.shells, counts?.partialShells),
  ], previous?.tail)
  const meters = footerItems(view === undefined ? [] : [
    ...(context ? [{ key: "context", text: `ctx ${context.usedPercent}%`, tone: "success" as const }] : []),
    ...(hit !== undefined ? [{ key: "cache", text: `cache ${Math.round(hit * 100)}%`, tone: "accent" as const }]
      : view.contextWindow?.stepDiagnostics ? [{ key: "cache", text: "cache not reported", tone: "label" as const }] : []),
  ], previous?.meters)
  return previous?.tail === tail && previous.meters === meters ? previous : { tail, meters }
}

/**
 * The Session's own cost for the top row (root DESIGN.md R6). A partly priced total reads `recorded`, an unpriced one names its
 * request count, and a total kept after a failed lookup stays unmarked (W37); missing coverage hides the item.
 */
export function sessionCostText(total: SessionUsageTotal | undefined) {
  const coverage = total?.costCoverage
  if (coverage === undefined || coverage.pricedRequests + coverage.unpricedRequests === 0) return undefined
  if ((total?.cost === undefined) !== (coverage.pricedRequests === 0)) return undefined
  return pricedCostText({ ...coverage, known: total?.cost, ...(coverage.unpricedRequests === 0 ? { total: total?.cost } : {}) })
}

const READINESS_WORD = { waiting: "Waiting", processing: "Responding", idle: "Ready", interrupted: "Interrupted", failed: "Failed" } as const

export function footerReadiness(view: SessionView | undefined): FooterItem | undefined {
  const activity = sessionActivity(view)
  return activity && { key: "readiness", text: READINESS_WORD[activity.word], tone: activity.tone }
}
