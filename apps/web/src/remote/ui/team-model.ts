import { createSignal } from "solid-js"
import { isRestartRecoveryPromptText, type ReviewItemView } from "../projection"
import type { SessionInfoView } from "../store"
import type { TeamTaskView } from "../team-read"
import { inclusiveCostText } from "./usage-accounting"
import { tokenCount } from "./usage-model"

export type TeamSubagent = TeamTaskView & {
  readonly startedAt?: number
  readonly question?: { readonly id: string; readonly text: string; readonly deferred?: true }
  readonly cacheHitRatio?: number
}

export type TeamShell = {
  readonly id: string
  readonly ownerID: string
  readonly ownerAgent?: string
  readonly ownerTitle?: string
  readonly command: string
  readonly status: "running" | "exited" | "timeout" | "memory-limit" | "killed"
  readonly startedAt: number
  readonly completedAt?: number
  readonly cwd?: string
  readonly shell?: string
  readonly pid?: number
  readonly exit?: number
  readonly machineID?: string
  readonly machineName?: string
  readonly projectID?: string
}

export const TEAM_SHELL_OUTPUT_TAIL_LIMIT = 256 * 1024

export function appendTeamShellOutput(current: string, page: string, limit: number = TEAM_SHELL_OUTPUT_TAIL_LIMIT): string {
  const text = current + page
  if (text.length <= limit) return text
  const tail = text.slice(-limit)
  const newline = tail.indexOf("\n")
  return newline > 0 && newline < limit / 2 ? tail.slice(newline + 1) : tail
}

const unnamedSessionTitle = /^(?:(New)|Child) session - \d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/

export function readableSessionTitle(title: string | undefined): string {
  const unnamed = title?.match(unnamedSessionTitle)
  if (unnamed) return unnamed[1] ? "New session" : "Child session"
  return title || "New session"
}

export function shellSessionName(
  shell: TeamShell,
  family: { readonly tasks: readonly TeamSubagent[]; readonly sideChats: readonly TeamSideChat[] },
): string {
  return readableSessionTitle(
    family.tasks.find((task) => task.sessionID === shell.ownerID)?.description ??
      family.sideChats.find((item) => item.id === shell.ownerID)?.title ??
      shell.ownerTitle,
  )
}

export function shellOwnerLabel(
  shell: TeamShell,
  family: {
    readonly rootID: string
    readonly tasks: readonly TeamSubagent[]
    readonly sideChats: readonly TeamSideChat[]
  },
): string {
  if (shell.ownerID === family.rootID) return "Main session"
  const owner = family.tasks.find((task) => task.sessionID === shell.ownerID)
  if (owner) return `${owner.agent ?? "Subagent"} · ${owner.description}`
  const chat = family.sideChats.find((item) => item.id === shell.ownerID)
  if (chat) return `Side chat · ${readableSessionTitle(chat.title)}`
  return shell.ownerTitle ? `${shell.ownerAgent ?? "Subagent"} · ${readableSessionTitle(shell.ownerTitle)}` : shell.ownerAgent ?? "Subagent"
}

type TeamSideChat = {
  readonly id: string
  readonly title: string
  readonly updatedAt: number
}

export type TeamPanelData = {
  readonly rootID: string
  readonly status: "loading" | "ready" | "unsupported" | "error"
  readonly tasks: readonly TeamSubagent[]
  readonly total?: number
  readonly activeTotal?: number
  readonly next?: string
  readonly pageLoading: boolean
  readonly refreshing?: boolean
  readonly economicsLoading?: boolean
  readonly economicsUnsupported?: boolean
  readonly accountingUnsupported?: boolean
  readonly shells: readonly TeamShell[]
  readonly shellTruncated?: boolean
  readonly shellRunningTruncated?: boolean
  readonly shellStatus: "loading" | "ready" | "unsupported" | "error"
  readonly sideChats: readonly TeamSideChat[]
  readonly sideChatStatus: "loading" | "ready" | "unsupported" | "error"
  readonly sideChatNext?: string
  readonly sideChatLoading: boolean
}

export type TeamActionOutcome =
  | { readonly status: "ok"; readonly shellID?: string }
  | { readonly status: "failed" | "unknown"; readonly message: string }

export type TeamShellOutput = { readonly command?: string; readonly status?: string; readonly text: string; readonly cursor: number; readonly size: number; readonly truncated: boolean }

export const shellExecution = (shell: TeamShell) => JSON.stringify([shell.machineID, shell.ownerID, shell.id, shell.startedAt, shell.pid])
export const taskExecution = (task: TeamSubagent) => JSON.stringify([task.machineID, task.parentID, task.sessionID, task.startedAt])

type ShellRead = {
  readonly shell: TeamShell
  readonly page?: TeamShellOutput
  readonly loading: boolean
  readonly live: boolean
  readonly evictedLines: number
  readonly error?: string
}

export function createTeamShellReader(read: (owner: string, id: string, cursor: number) => Promise<TeamShellOutput>) {
  const [state, setState] = createSignal<ShellRead>()
  const close = () => setState(undefined)
  const request = async (current: ShellRead, shell?: TeamShell) => {
    if (shell && shellExecution(shell) !== shellExecution(current.shell)) {
      setState({ ...current, loading: false, live: false, error: "Shell execution changed. Select the new process to inspect it." })
      return
    }
    const pending = { shell: shell ?? current.shell, page: current.page, loading: true, evictedLines: current.evictedLines, live: shell?.status === "running" }
    setState(pending)
    const previous = current.page
    const cursor = previous?.cursor ?? 0
    await read(pending.shell.ownerID, pending.shell.id, cursor).then(page => {
      if (state() !== pending) return
      if (!Number.isSafeInteger(page.cursor) || !Number.isSafeInteger(page.size) || page.cursor < cursor || page.cursor > page.size || (page.cursor === cursor && page.size > cursor)) {
        setState({ ...pending, loading: false, error: "Shell output cursor did not advance. Retry output." })
        return
      }
      if (previous && page.size < previous.size) {
        setState({ ...pending, loading: false, error: "Shell output size decreased. Retry output from the last confirmed byte." })
        return
      }
      const prefix = previous?.text ?? ""
      const addition = page.cursor > cursor ? page.text : ""
      const text = appendTeamShellOutput(prefix, addition)
      const dropped = prefix.length + addition.length - text.length
      const evictedLines = pending.evictedLines + (dropped ? prefix.slice(0, dropped).split("\n").length - 1 : 0)
      const status = previous?.status && previous.status !== "running" ? previous.status : page.status ?? previous?.status
      setState({ shell: pending.shell, evictedLines, loading: false, live: pending.live && (!status || status === "running"),
        page: { ...page, command: page.command ?? previous?.command, status, text, truncated: page.truncated || !!previous?.truncated || dropped > 0 } })
    }, (cause: unknown) => {
      if (state() === pending) setState({ ...pending, loading: false, error: cause instanceof Error ? cause.message : "Shell output is unavailable." })
    })
  }
  const open = (shell: TeamShell) => request({ shell, loading: false, live: false, evictedLines: 0 }, shell)
  const pending = () => {
    const current = state()
    return !!current && !current.loading && !current.error && (current.live || !!current.page && current.page.cursor < current.page.size)
  }
  const retry = (shell?: TeamShell) => {
    const current = state()
    return current && !current.loading ? request(current, shell) : undefined
  }
  const refresh = (shell?: TeamShell) => pending() ? retry(shell) : undefined
  return { state, open, close, pending, refresh, retry }
}

export function teamShellCommand(shell: Pick<TeamShell, "command">, output?: Pick<TeamShellOutput, "command">): string {
  return output?.command ?? shell.command
}

const rank: Readonly<Record<TeamSubagent["state"], number>> = {
  waiting: 0, paused: 0, starting: 1, running: 1, cancelling: 2, supervising: 2, completed: 3, cancelled: 4, failed: 5, lost: 6,
}

export function isManagedSubagent(session: Pick<SessionInfoView, "parentID" | "agent"> | undefined): boolean {
  return session?.parentID !== undefined && session.agent !== "btw"
}

export const taskStateLabel = (task: Pick<TeamSubagent, "state" | "stoppedRecovery">) => task.stoppedRecovery === undefined ? task.state : "stopped"

export const canContinueRecovery = (task: Pick<TeamSubagent, "stoppedRecovery">) => task.stoppedRecovery !== undefined

export const isDeferredQuestion = (
  task: Pick<TeamSubagent, "question" | "stoppedRecovery"> & { readonly sessionID?: string },
  reviewItems?: readonly ReviewItemView[],
) => task.question !== undefined && (
  task.question.deferred === true ||
  task.stoppedRecovery !== undefined ||
  isRestartRecoveryPromptText(task.question.text) ||
  (task.sessionID !== undefined && reviewItems?.some((item) => item.kind === "recovery" && item.sessionID === task.sessionID) === true)
)

export const canAnswerSubagent = (
  task: Pick<TeamSubagent, "state" | "question" | "stoppedRecovery"> & { readonly sessionID?: string },
  reviewItems?: readonly ReviewItemView[],
) => task.question !== undefined && task.state === "waiting" && !isDeferredQuestion(task, reviewItems)

export function canCancelSubagent(state: TeamSubagent["state"]): boolean {
  return state === "starting" || state === "running" || state === "waiting" || state === "supervising"
}

export function pinAction(task: TeamSubagent) {
  const pinned = task.pinnedAt !== undefined
  return { pinned, action: pinned ? "unpin" : "pin", label: `${pinned ? "Unpin" : "Pin"} ${task.description}`, title: pinned ? "Unpin" : "Pin" }
}

type ActivityData = Pick<TeamPanelData, "status" | "total" | "activeTotal" | "tasks" | "shells" | "shellStatus" | "next" | "shellTruncated" | "shellRunningTruncated">

export function teamInventoryCount(data: ActivityData | undefined, kind: "subagents" | "shell") {
  if (!data || (kind === "shell" ? data.shellStatus : data.status) !== "ready") return undefined
  const count = kind === "shell" ? data.shells.length : data.total ?? data.tasks.length
  const partial = kind === "shell" ? data.shellTruncated : data.total === undefined && !!data.next
  if (!partial) return count
  return count ? `${count}+` : undefined
}

export function activityCounts(data: ActivityData) {
  const more = data.next !== undefined || data.total !== undefined && data.tasks.length < data.total
  const partialTasks = data.activeTotal === undefined && more
  const partialShells = data.shellRunningTruncated ?? data.shellTruncated ?? more
  const subagents = data.status === "ready" ? data.activeTotal ?? data.tasks.filter(task => isActiveSubagent(task.state)).length : undefined
  const shells = data.shellStatus === "ready" ? data.shells.filter(shell => shell.status === "running").length : undefined
  const partial = partialTasks || partialShells
  const total = subagents === undefined || shells === undefined ? undefined : subagents + shells
  return { subagents, shells, partialTasks, partialShells, partial, total: partial && total === 0 ? undefined : total }
}

export function teamActiveCount(data: ActivityData): number | undefined {
  return activityCounts(data).total
}

export function teamActivityLabel(data: ActivityData): string {
  const counts = activityCounts(data)
  if (counts.total === undefined) return "Activity counts not received"
  return `${counts.partial ? "At least " : ""}${counts.total} active`
}

export function runningExecution(data: Pick<TeamPanelData, "status" | "tasks" | "shellStatus" | "shells" | "next" | "shellTruncated" | "shellRunningTruncated">) {
  return {
    tasks: data.tasks.filter((task) => task.state === "running"),
    shells: data.shells.filter((shell) => shell.status === "running"),
    taskNotice: data.status === "loading" ? "Subagents are loading." : data.status !== "ready" ? "Running subagents are unavailable." : data.next ? "More subagents may be available." : undefined,
    shellNotice: data.shellStatus === "loading" ? "Shells are loading." : data.shellStatus !== "ready" ? "Running shells are unavailable." : data.shellRunningTruncated ?? data.shellTruncated ? "More shells may be available." : undefined,
  }
}

export function isActiveSubagent(state: TeamSubagent["state"]): boolean {
  return canCancelSubagent(state) || state === "cancelling" || state === "paused"
}

function recency(task: TeamSubagent): number {
  return isActiveSubagent(task.state) ? task.startedAt ?? 0 : task.updatedAt
}

export function taskRows(tasks: readonly TeamSubagent[]): readonly string[] {
  const ordered = [...tasks].sort((left, right) => {
    if (left.pinnedAt !== undefined || right.pinnedAt !== undefined) {
      if (left.pinnedAt === undefined) return 1
      if (right.pinnedAt === undefined) return -1
      return left.pinnedAt - right.pinnedAt || left.sessionID.localeCompare(right.sessionID)
    }
    return rank[left.state] - rank[right.state] || recency(right) - recency(left) || left.sessionID.localeCompare(right.sessionID)
  })
  const pinned = ordered.filter((item) => item.pinnedAt !== undefined)
  const unpinned = ordered.filter((item) => item.pinnedAt === undefined)
  const active = unpinned.filter((item) => isActiveSubagent(item.state))
  const inactive = unpinned.filter((item) => !isActiveSubagent(item.state))
  return [
    ...(pinned.length ? ["section:pinned", ...pinned.map((item) => item.sessionID)] : []),
    ...(active.length ? ["section:active", ...active.map((item) => item.sessionID)] : []),
    ...(inactive.length ? ["section:inactive", ...inactive.map((item) => item.sessionID)] : []),
  ]
}

export function siblingTargets(tasks: readonly TeamSubagent[], currentID: string) {
  const rows = taskRows(tasks).filter((id) => !id.startsWith("section:"))
  const index = rows.indexOf(currentID)
  return { previous: index > 0 ? rows[index - 1] : undefined, next: index >= 0 ? rows[index + 1] : undefined }
}

export function shellRows(shells: readonly TeamShell[]): readonly string[] {
  return [...new Set(shells.map((shell) => shell.ownerID))].flatMap((ownerID) => [
    `owner:${ownerID}`, ...shells.filter((shell) => shell.ownerID === ownerID).map((shell) => shell.id),
  ])
}

export function formatCacheHit(ratio: number | undefined): string {
  return ratio === undefined || !Number.isFinite(ratio) || ratio < 0 || ratio > 1 ? "—" : `${Math.round(ratio * 100)}% hit`
}

export function formatElapsed(startedAt: number | undefined, endedAt: number): string {
  if (startedAt === undefined) return "—"
  const seconds = Math.max(0, Math.floor((endedAt - startedAt) / 1_000))
  if (seconds >= 3_600) return `${Math.floor(seconds / 3_600)}h ${Math.floor(seconds % 3_600 / 60)}m`
  if (seconds >= 60) return `${Math.floor(seconds / 60)}m ${seconds % 60}s`
  return `${seconds}s`
}

export type UsageSlot = {
  readonly key: "tokens" | "cost" | "context" | "cache"
  readonly label: string
  readonly state: "value" | "loading" | "unreported" | "unsupported"
  readonly value: string
  readonly meter?: number
}

export const accountingUnsupportedText = "Update YCoding"
const unreceived: Readonly<Record<UsageSlot["key"], string>> = { tokens: "Tokens", cost: "Cost", context: "Context", cache: "Cache" }

export function usageSlots(task: TeamSubagent, economics: { readonly loading?: boolean; readonly accountingUnsupported?: boolean }): readonly UsageSlot[] {
  const slot = (key: UsageSlot["key"], label: string, value: string | undefined, meter?: number, accounted = false): UsageSlot =>
    value !== undefined ? { key, label, state: "value", value, ...(meter === undefined ? {} : { meter }) }
      : accounted && economics.accountingUnsupported === true ? { key, label, state: "unsupported", value: accountingUnsupportedText }
        : { key, label, state: economics.loading === true ? "loading" : "unreported", value: `${unreceived[key]} not received` }
  const context = task.contextTotal === undefined ? undefined
    : `${task.contextTotal.toLocaleString("en-US")} / ${task.contextLimit === undefined ? "no limit received" : task.contextLimit.toLocaleString("en-US")}`
  const meter = task.contextTotal === undefined || task.contextLimit === undefined || task.contextLimit <= 0 ? undefined : Math.min(1, task.contextTotal / task.contextLimit)
  const cache = formatCacheHit(task.cacheHitRatio)
  return [
    slot("tokens", "Tokens (inclusive)", task.accounting === undefined ? undefined : tokenCount(task.accounting.total.tokens).toLocaleString("en-US"), undefined, true),
    slot("cost", "Cost (inclusive)", task.accounting === undefined ? undefined : inclusiveCostText(task.accounting, task.accountingUnavailable), undefined, true),
    slot("context", "Context", context, meter),
    slot("cache", "Step cache", task.cacheHitRatio === undefined || cache === "—" ? undefined : cache),
  ]
}

export type SwarmRole = "master" | "supervisor" | "member" | "subagent"
export type SwarmState = "idle" | TeamTaskView["state"] | "blocked"

export type SwarmMember = {
  readonly id: string
  readonly parentID?: string
  readonly role: SwarmRole
  readonly title: string
  readonly state?: SwarmState
  readonly agent?: string
  readonly model?: string
  readonly reason?: string
  readonly message?: string
}

export type BlockedSubagent = {
  readonly id: string
  readonly parentID: string
  readonly title: string
  readonly agent?: string
  readonly reason: string
  readonly message?: string
}

const blockedReasonLabels: Readonly<Record<string, string>> = {
  "concurrency-ceiling": "Concurrency ceiling reached",
  "agent-missing": "Agent not found",
  "permission-denied": "Permission denied",
  "project-paused": "Project paused",
  "route-unavailable": "Model route unavailable",
}

export const blockedReasonText = (member: Pick<SwarmMember, "reason" | "message">): string | undefined =>
  member.reason === undefined ? undefined : [blockedReasonLabels[member.reason] ?? member.reason, member.message].filter((part) => part !== undefined).join(" · ")

export type SwarmLiveStatus = {
  readonly running: ReadonlySet<string>
  readonly attention: ReadonlySet<string>
  readonly failed: ReadonlySet<string>
  readonly lost: ReadonlySet<string>
}

export type SwarmIndex = {
  readonly byID: ReadonlyMap<string, SwarmMember>
  readonly roots: readonly string[]
  readonly children: ReadonlyMap<string, readonly string[]>
}

export type SwarmCounts = { readonly running: number; readonly paused?: number; readonly waiting: number; readonly idle: number; readonly failed: number; readonly blocked: number; readonly finished: number }

export function blockedSubagentMembers(blocked: readonly BlockedSubagent[]): readonly SwarmMember[] {
  return blocked.map((entry) => ({ id: entry.id, parentID: entry.parentID, role: "subagent", title: entry.title, state: "blocked", reason: entry.reason, ...(entry.message === undefined ? {} : { message: entry.message }), ...(entry.agent === undefined ? {} : { agent: entry.agent }) }))
}

export function teamSwarmMembers(data: Pick<TeamPanelData, "rootID" | "tasks">, masterTitle = "Main session"): readonly SwarmMember[] {
  return [
    { id: data.rootID, role: "master", title: masterTitle },
    ...data.tasks.map((task): SwarmMember => ({
      id: task.sessionID, parentID: task.parentID, role: task.state === "supervising" ? "supervisor" : "subagent", title: task.description, state: task.state,
      ...(task.agent === undefined ? {} : { agent: task.agent }), ...(task.modelLabel === undefined ? {} : { model: task.modelLabel }),
    })),
  ]
}

const sessionReported: ReadonlySet<SwarmRole> = new Set(["master", "member"])

export function liveSwarmState(member: SwarmMember, status: SwarmLiveStatus | undefined): SwarmMember {
  if (status === undefined || !sessionReported.has(member.role)) return member
  const state: SwarmState = status.running.has(member.id) ? "running" : status.failed.has(member.id) ? "failed" : status.lost.has(member.id) ? "lost"
    : status.attention.has(member.id) ? "waiting" : "idle"
  return { ...member, state }
}

export function swarmIndex(members: readonly SwarmMember[], blocked: readonly BlockedSubagent[] = []): SwarmIndex {
  const merged = new Map([...members, ...blockedSubagentMembers(blocked)].map((member) => [member.id, member]))
  const master = [...merged.values()].find((member) => member.role === "master")
  const parentOf = (member: SwarmMember): string | undefined => {
    const parent = member.parentID ?? (member.role === "member" ? master?.id : undefined)
    return parent !== undefined && parent !== member.id && merged.has(parent) ? parent : undefined
  }
  const children = new Map<string, string[]>()
  const roots: string[] = []
  for (const member of merged.values()) {
    const parent = parentOf(member)
    if (parent === undefined) roots.push(member.id)
    else children.set(parent, [...children.get(parent) ?? [], member.id])
  }
  const reached = new Set<string>()
  const visit = (id: string) => {
    if (reached.has(id)) return
    reached.add(id)
    children.get(id)?.forEach(visit)
  }
  roots.forEach(visit)
  for (const id of merged.keys()) {
    if (reached.has(id)) continue
    roots.push(id)
    visit(id)
  }
  return { byID: merged, roots, children }
}

export type SwarmColumn = "active" | "waiting" | "blocked" | "failed" | "idle" | "finished" | "unreported"

export function swarmColumn(state: SwarmState | undefined): SwarmColumn {
  if (state === "running" || state === "starting" || state === "paused" || state === "supervising" || state === "cancelling") return "active"
  if (state === "waiting") return "waiting"
  if (state === "blocked") return "blocked"
  if (state === "failed" || state === "lost") return "failed"
  if (state === "idle") return "idle"
  if (state === "completed" || state === "cancelled") return "finished"
  return "unreported"
}

export function swarmCounts(members: Iterable<SwarmMember>): SwarmCounts {
  const counts = { running: 0, waiting: 0, idle: 0, failed: 0, blocked: 0, finished: 0 }
  let paused = 0
  for (const { state } of members) {
    if (state === "paused") {
      paused++
      continue
    }
    const column = swarmColumn(state)
    if (column === "active") counts.running++
    else if (column !== "unreported") counts[column]++
  }
  return paused ? { ...counts, paused } : counts
}

export function swarmSummary(counts: SwarmCounts): string {
  return [`${counts.running} running`, ...(counts.waiting > 0 ? [`${counts.waiting} waiting`] : []), ...(counts.idle > 0 ? [`${counts.idle} idle`] : []),
    ...(counts.failed > 0 ? [`${counts.failed} failed`] : []), ...(counts.blocked > 0 ? [`${counts.blocked} blocked`] : []), ...(counts.finished > 0 ? [`${counts.finished} finished`] : [])].join(" · ")
}

export const swarmStateLabel = (member: Pick<SwarmMember, "state">) => member.state ?? "no status received"

export type SwarmFeedEntry = {
  readonly eventID: string
  readonly type: string
  readonly label: string
  readonly sessionID: string
  readonly focusID: string
  readonly summary: string
  readonly created: number
  readonly detail: Readonly<Record<string, unknown>>
}

export type SwarmExecutionView = {
  readonly members: readonly SwarmMember[]
  readonly blocked: readonly BlockedSubagent[]
  readonly feed: readonly SwarmFeedEntry[]
}

export const emptySwarmExecution: SwarmExecutionView = { members: [], blocked: [], feed: [] }

export function swarmStatusRow(counts: SwarmCounts) {
  const active = counts.running + (counts.paused ?? 0)
  return { active, waiting: counts.waiting, blocked: counts.blocked, text: `${active} active · ${counts.waiting} waiting · ${counts.blocked} blocked` }
}

export const swarmColumnLabels: Readonly<Record<SwarmColumn, string>> = {
  active: "Active", waiting: "Waiting", blocked: "Blocked", failed: "Failed", idle: "Idle", finished: "Finished", unreported: "No status received",
}

export function swarmBoardColumns(index: SwarmIndex): readonly { readonly key: SwarmColumn; readonly label: string; readonly members: readonly SwarmMember[] }[] {
  const keys: readonly SwarmColumn[] = ["active", "waiting", "blocked", "failed", "idle", "finished", "unreported"]
  const all = swarmRoster(index).map((row) => row.member)
  return keys.flatMap((key) => {
    const members = all.filter((member) => swarmColumn(member.state) === key)
    return members.length === 0 && key === "unreported" ? [] : [{ key, label: swarmColumnLabels[key], members }]
  })
}

export function swarmRoster(index: SwarmIndex): readonly { readonly member: SwarmMember; readonly depth: number }[] {
  const rows: { member: SwarmMember; depth: number }[] = []
  const visit = (id: string, depth: number) => {
    rows.push({ member: index.byID.get(id)!, depth })
    index.children.get(id)?.forEach((child) => visit(child, depth + 1))
  }
  index.roots.forEach((id) => visit(id, 0))
  return rows
}

export function swarmLatest(feed: readonly SwarmFeedEntry[]): ReadonlyMap<string, SwarmFeedEntry> {
  const latest = new Map<string, SwarmFeedEntry>()
  for (const entry of feed) {
    latest.set(entry.sessionID, entry)
    latest.set(entry.focusID, entry)
  }
  return latest
}

export const swarmGraphNode = { width: 176, height: 48, gapX: 56, gapY: 14 } as const

export type SwarmGraph = {
  readonly width: number
  readonly height: number
  readonly nodes: readonly { readonly member: SwarmMember; readonly x: number; readonly y: number }[]
  readonly edges: readonly { readonly from: string; readonly to: string; readonly path: string }[]
}

export function swarmGraph(index: SwarmIndex): SwarmGraph {
  const { width, height, gapX, gapY } = swarmGraphNode
  const positions = new Map<string, { x: number; y: number }>()
  let row = 0
  const place = (id: string, depth: number): number => {
    const children = index.children.get(id) ?? []
    const rows = children.map((child) => place(child, depth + 1))
    const y = rows.length === 0 ? row++ * (height + gapY) : (Math.min(...rows) + Math.max(...rows)) / 2
    positions.set(id, { x: depth * (width + gapX), y })
    return y
  }
  index.roots.forEach((id) => place(id, 0))
  const roster = swarmRoster(index)
  const nodes = roster.map(({ member }) => ({ member, ...positions.get(member.id)! }))
  const parents = new Map([...index.children].flatMap(([parent, children]) => children.map((child) => [child, parent] as const)))
  const edges = roster.flatMap(({ member }) => {
    const parent = parents.get(member.id)
    if (parent === undefined) return []
    const from = positions.get(parent)!
    const to = positions.get(member.id)!
    const startX = from.x + width
    const middle = startX + gapX / 2
    return [{ from: parent, to: member.id, path: `M${startX} ${from.y + height / 2} C${middle} ${from.y + height / 2} ${middle} ${to.y + height / 2} ${to.x} ${to.y + height / 2}` }]
  })
  return { width: Math.max(0, ...nodes.map((node) => node.x + width)), height: Math.max(0, ...nodes.map((node) => node.y + height)), nodes, edges }
}

export type SwarmFollow = { readonly following: boolean; readonly focusID?: string; readonly seenEventID?: string }
export const swarmFollowStart: SwarmFollow = { following: true }

export function followAdvance(state: SwarmFollow, feed: readonly SwarmFeedEntry[]): SwarmFollow {
  const last = feed.at(-1)
  if (last === undefined || last.eventID === state.seenEventID) return state
  return { following: state.following, seenEventID: last.eventID, ...(state.following ? { focusID: last.focusID } : state.focusID === undefined ? {} : { focusID: state.focusID }) }
}

export const followPause = (state: SwarmFollow): SwarmFollow => state.following ? { ...state, following: false } : state

export function followResume(state: SwarmFollow, feed: readonly SwarmFeedEntry[]): SwarmFollow {
  const last = feed.at(-1)
  return { following: true, ...(last === undefined ? {} : { seenEventID: last.eventID }), ...(last === undefined ? state.focusID === undefined ? {} : { focusID: state.focusID } : { focusID: last.focusID }) }
}

export const swarmDrillTarget = (member: Pick<SwarmMember, "id" | "state">): { readonly kind: "session" | "event"; readonly id: string } =>
  member.state === "blocked" ? { kind: "event", id: member.id } : { kind: "session", id: member.id }
