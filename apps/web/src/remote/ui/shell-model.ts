import { readStored, writeStored, type StorageLike } from "../../lib/storage"
import { answerProse } from "./intelligent/answer"
import { readSessionSearch, sessionSearch } from "../alert"
import { contextWindowDisplay, dotSteerDisplay, modelLabel, type ModelRefView, type RemoteMessageView, type SessionView } from "../projection"
import { approvalModeWord, executionModeWord } from "../autonomy"
import type { CatalogTarget } from "../catalog"
import type { RemoteStoreState, SessionInfoView } from "../store"
import type { RemoteTransportStatus } from "../transport"
import type { IconName } from "../../ui/icon"
import { formatScreenHash, isValidScreenNumber } from "./screen-index-model"
import { WORKSPACE_DESTINATIONS } from "./shared-workspace"
import type { WorkspacePresentation } from "../office/storage"
import type { TranscriptPosition } from "./transcript-nav"
import {
  connectionDetail,
  lostResultLabel,
  recordedPrompt,
  relayCloseText,
  sessionActivityGroup,
  sessionStateChips,
  summarizeConnection,
  type ConnectionTone,
  type RemoteConnectionState,
  type RemoteSessionStatus,
  type RemoteSessionSummary,
  type SessionChip,
} from "../view-model"

export const views = ["/remote", "/remote/sessions", "/remote/session", "/remote/projects", "/remote/workspaces", "/remote/usage", "/remote/settings"] as const

export type RemoteView = (typeof views)[number]

export type SettingsOrigin = {
  readonly to: RemoteView
  readonly search: Readonly<Record<string, unknown>>
  readonly owner?: string
  readonly device?: string
  readonly reviewScreen?: number
}

export function settingsSessionReturn(value: unknown, owner?: string, device?: string) {
  if (!owner || !device || !value || typeof value !== "object" || !("owner" in value) || value.owner !== owner) return
  const origin = readSessionSearch(value)
  if (origin?.deviceID === device) return sessionSearch(origin.sessionID, device)
}

export function settingsCloseTarget(
  origin: SettingsOrigin | undefined,
  current: { readonly owner?: string; readonly device?: string; readonly reviewAt?: number },
) {
  if (!origin || origin.owner !== current.owner || origin.device !== current.device) return undefined
  const reviewScreen = current.reviewAt !== undefined ? origin.reviewScreen : undefined
  const hash = reviewScreen === undefined ? undefined : screenRouteHash(reviewScreen, true)
  return {
    to: origin.to,
    search: origin.search,
    ...(hash ? { hash } : {}),
    ...(reviewScreen === undefined ? {} : { reviewScreen }),
  }
}

export type RemoteActivityDestination = {
  readonly id: "chat" | "sessions" | "projects" | "workspaces" | "usage" | "settings"
  readonly label: string
  readonly icon: IconName
  readonly route: RemoteView
  readonly current: boolean
  readonly ariaLabel: string
  readonly placement?: "end"
  readonly badge?: { readonly count: number; readonly tone: "warning"; readonly label: string }
}

export function remoteActivityDestinations(input: { readonly view: RemoteView; readonly sessionID?: string; readonly requests: number; readonly waiting: number }): readonly RemoteActivityDestination[] {
  const waiting = Math.max(input.waiting, input.requests > 0 ? 1 : 0)
  const chat: RemoteActivityDestination = {
    id: "chat",
    label: "Chat",
    icon: "chat",
    route: input.sessionID === undefined ? "/remote" : "/remote/session",
    current: input.view === "/remote" || input.view === "/remote/session",
    ariaLabel: input.requests > 0 ? "Chat, waiting for your decision" : "Chat",
    ...(input.requests > 0 ? { badge: { count: input.requests, tone: "warning" as const, label: input.requests === 1 ? "1 request waiting" : `${input.requests} requests waiting` } } : {}),
  }
  const destinations = [...WORKSPACE_DESTINATIONS.filter((item) => item.id === "sessions"), ...WORKSPACE_DESTINATIONS.filter((item) => item.id !== "sessions")].map((item): RemoteActivityDestination => {
    const flagged = item.id === "sessions" && waiting > 0
    return {
      id: item.id,
      label: item.label,
      icon: item.icon,
      route: item.route,
      current: input.view === item.route,
      ariaLabel: flagged ? `${item.label}, waiting for your decision` : item.label,
      ...(item.id === "settings" ? { placement: "end" as const } : {}),
      ...(flagged ? { badge: { count: waiting, tone: "warning" as const, label: waiting === 1 ? "1 Session waiting" : `${waiting} Sessions waiting` } } : {}),
    }
  })
  return [chat, ...destinations]
}

export function remoteSurfaceComposition(path: RemoteView, hasSession: boolean) {
  const selectedConversation = path === "/remote/session" && hasSession
  return { showComposer: selectedConversation }
}

export function connectionUpdate(state: RemoteStoreState) {
  return state.noticeKind === "recovery" && state.carouselStatus !== "error" ? state.notice : undefined
}

type ConnectionStatusView = {
  readonly tone: ConnectionTone
  readonly body: string
  readonly showReconnect: boolean
}

export function connectionStatusView(input: {
  readonly connection: RemoteConnectionState
  readonly transportKind: RemoteTransportStatus["kind"]
  readonly activeDeviceID?: string
  readonly advertised: number
  readonly lastRelayDrop?: { readonly code: number; readonly reason: string }
}): ConnectionStatusView | undefined {
  if (input.connection.kind === "connected" && input.transportKind === "open") return undefined
  const summary = summarizeConnection(input.connection)
  const detail = connectionDetail(input.connection)
  const body = detail === undefined ? `${summary.label} — ${summary.detail}` : `${detail.title} — ${detail.body}`
  const dropText = input.lastRelayDrop === undefined ? undefined : relayCloseText(input.lastRelayDrop.reason)
  const drop = input.activeDeviceID !== undefined && input.lastRelayDrop !== undefined &&
    (input.connection.kind === "connected" || input.connection.kind === "connecting" || input.connection.kind === "error")
    ? `Last browser relay drop (${input.lastRelayDrop.code})${input.connection.kind === "error" && summary.detail === dropText ? "" : `: ${dropText}`}` : undefined
  return {
    tone: summary.tone,
    body: drop === undefined ? body : `${body} · ${drop}`,
    showReconnect:
      input.activeDeviceID !== undefined &&
      input.transportKind !== "open" &&
      ((detail?.showReconnect ?? false) || input.advertised > 0),
  }
}

/** One advertised session as the header chips and the session rows describe it. */
export function summarizeSession(session: SessionInfoView, view: SessionView | undefined, project?: { readonly role: "master" | "member"; readonly name: string }): RemoteSessionSummary {
  const active = view !== undefined && view.id === session.id ? view : undefined
  const autonomy = active?.autonomy
  const model = modelLabel(active?.model) ?? session.modelLabel
  return {
    id: session.id,
    title: session.title,
    status: sessionStatus(session, active),
    ...(session.pinnedAt === undefined ? {} : { pinned: true }),
    ...(project === undefined ? {} : { projectRole: project.role, projectName: project.name }),
    agent: active?.agent ?? session.agent,
    model,
    autonomy: autonomy?.mode,
    permissions: autonomy === undefined ? undefined : (autonomy.effective ?? autonomy).permissions,
    guardrails: autonomy === undefined ? undefined : (autonomy.effective ?? autonomy).guardrails,
    answers: autonomy === undefined ? undefined : (autonomy.effective ?? autonomy).answers,
    execution: autonomy === undefined ? undefined : (autonomy.effective?.execution ?? autonomy.execution ?? "sandboxed"),
    goalActive: autonomy?.goal?.status === "active",
    deferred: autonomy?.effective?.deferred ?? (autonomy === undefined ? undefined : autonomy.defer !== undefined),
    updatedAt: session.updatedAt > 0 ? new Date(session.updatedAt).toISOString() : undefined,
  }
}

/**
 * Whether the loaded session view reports an unanswered approval. Only the selected
 * session has a loaded view, so a session this client has not loaded keeps the status the
 * device reported for it instead of being described as waiting.
 */
export function awaitsApproval(view: SessionView | undefined, sessionID: string): boolean {
  if (view === undefined || view.id !== sessionID) return false
  return view.requests.some((request) => request.kind === "permission" || request.kind === "guardrail")
}

export function sessionNeedsAttention(session: SessionInfoView, view: SessionView | undefined): boolean {
  if (session.attention === true && session.lost !== true) return true
  return view !== undefined && view.id === session.id && view.requests.length > 0
}

export function prioritizePanelSessions(sessions: readonly SessionInfoView[], view: SessionView | undefined): readonly SessionInfoView[] {
  const priority = (session: SessionInfoView) => sessionNeedsAttention(session, view) ? 0 : session.running === true ? 1 : session.pinnedAt !== undefined ? 2 : 3
  return [...sessions].sort((left, right) => priority(left) - priority(right))
}

export function sessionCompanionSummary(view: SessionView | undefined, sessionModel?: ModelRefView) {
  if (!view) return undefined
  const context = contextWindowDisplay(view, view.model ?? sessionModel)
  const autonomy = view.autonomy
  const goal = autonomy?.goal?.status === "active" ? autonomy.goal : undefined
  return {
    ...(context ? { contextLabel: `${context.usedPercent}% used`, contextTokens: context.tokens, contextUsed: context.usedTokens, contextCapacity: context.capacityTokens, contextFraction: context.fraction, contextProvenance: context.provenance } : {}),
    ...(autonomy ? {
      autonomyLabel: `Approval: ${approvalModeWord(autonomy.effective ?? autonomy)}`,
      execution: autonomy.effective?.execution ?? autonomy.execution ?? "sandboxed",
      executionLabel: executionModeWord(autonomy.effective?.execution ?? autonomy.execution),
    } : {}),
    ...(goal ? { goalText: goal.text, goalIteration: goal.iteration } : {}),
  }
}

export type SessionRowSignal = { readonly kind: "running" | "waiting" | "failed" | "idle"; readonly label?: string }

export function sessionRowSignal(session: SessionInfoView, view: SessionView | undefined): SessionRowSignal {
  if (awaitsApproval(view, session.id)) return { kind: "waiting", label: "Waiting for approval" }
  if (sessionNeedsAttention(session, view)) return { kind: "waiting", label: "Waiting for you" }
  if (session.running === true || (view?.id === session.id && view.status === "running")) return { kind: "running", label: "Running" }
  if (session.failed === true) return { kind: "failed", label: "Failed" }
  return { kind: "idle" }
}

export type SessionFilter = "all" | "waiting" | "running" | "idle"

export const sessionFilters: readonly SessionFilter[] = ["all", "waiting", "running", "idle"]

export function sessionFilterCounts(sessions: readonly SessionInfoView[], view: SessionView | undefined, active: SessionFilter): Partial<Record<SessionFilter, number>> {
  if (active !== "all") return { [active]: sessions.length }
  const waiting = sessions.filter((session) => sessionNeedsAttention(session, view)).length
  const running = sessions.filter((session) => !sessionNeedsAttention(session, view) && session.running === true).length
  return { all: sessions.length, waiting, running, idle: sessions.length - waiting - running }
}

export type RailSessionGroup = { readonly key: string; readonly label: string; readonly detail: string; readonly path?: string; readonly sessions: readonly SessionInfoView[] }

const folderName = (directory: string | undefined) => directory?.split("/").filter(Boolean).at(-1)

export function groupRailSessions(sessions: readonly SessionInfoView[], view?: SessionView, projectOf?: (id: string) => { readonly id: string; readonly name: string } | undefined, deviceID?: string): readonly RailSessionGroup[] {
  const groups = new Map<string, { label: string; detail: string; path?: string; sessions: SessionInfoView[] }>()
  for (const session of sessions) {
    const project = projectOf?.(session.id)
    const signal = sessionRowSignal(session, view).kind
    const status = session.removed ? "Removed" : session.archived ? "Archived" : signal === "idle" && session.running === undefined && view?.id !== session.id ? "Status not received" : signal[0]!.toUpperCase() + signal.slice(1)
    const environment = session.scope === "standalone" ? "Standalone" : session.scope === "bound" ? "Bound" : "Environment not received"
    const key = JSON.stringify([deviceID ?? null, project?.id ?? null, status, session.scope ?? null, session.workspaceID ?? null, session.directory ?? null])
    const group = groups.get(key)
    if (group) group.sessions.push(session)
    else groups.set(key, { label: project?.name ?? folderName(session.directory) ?? "No project", detail: `${status} · ${environment}`, ...(session.directory ? { path: session.directory } : {}), sessions: [session] })
  }
  return [...groups].map(([key, group]) => ({ key, ...group }))
}

export function transcriptContextMessages(messages: readonly RemoteMessageView[]): readonly { readonly id: string; readonly role: string; readonly summary: string }[] {
  const excerpt = (text: string) => {
    const line = text.replace(/\s+/g, " ").trim()
    return line.length === 0 ? "No text" : line.length > 96 ? `${line.slice(0, 95)}…` : line
  }
  return messages.flatMap((message) => {
    if (message.kind === "user") return [{ id: message.id, role: "User", summary: excerpt(recordedPrompt(message.text).text) }]
    const steer = dotSteerDisplay(message)
    if (steer !== undefined) return [{ id: message.id, role: "Dot steer", summary: excerpt(steer.text) }]
    if (message.kind === "assistant") return [{ id: message.id, role: message.agent ?? "Assistant", summary: excerpt(message.parts.flatMap((part) => part.kind === "text" ? [answerProse(part.text)] : []).join(" ")) }]
    return []
  })
}

export type PresenceEntry<T> = { readonly key: string; readonly item: T; readonly open: boolean }

export function reconcilePresence<T>(entries: readonly PresenceEntry<T>[], items: readonly T[], keyOf: (item: T) => string): readonly PresenceEntry<T>[] {
  const current = new Map(items.map((item) => [keyOf(item), item]))
  const kept = entries.map((entry) => {
    const item = current.get(entry.key)
    return item === undefined ? { ...entry, open: false } : { key: entry.key, item, open: true }
  })
  const known = new Set(entries.map((entry) => entry.key))
  return [...kept, ...items.filter((item) => !known.has(keyOf(item))).map((item) => ({ key: keyOf(item), item, open: true }))]
}

export function settlePresence<T>(entries: readonly PresenceEntry<T>[], key: string): readonly PresenceEntry<T>[] {
  return entries.filter((entry) => entry.open || entry.key !== key)
}

export function sessionOriginChip(session: Pick<SessionInfoView, "origin">): SessionChip | undefined {
  return session.origin === "dots-executor" ? { label: "Dots", tone: "neutral", origin: "dots-executor" } : undefined
}

/**
 * The chips one session row and the selected session's header row show: the status the
 * device reported, plus the fact that the loaded view is holding an unanswered approval.
 */
export function sessionChips(session: SessionInfoView, view: SessionView | undefined, project?: { readonly role: "master" | "member"; readonly name: string }): readonly SessionChip[] {
  const review = view?.review?.items.filter((item) => item.rootSessionID === session.id || item.sessionID === session.id).length ?? 0
  const origin = sessionOriginChip(session)
  const chips = [
    ...(review > 0 ? [{ label: `review ${review}`, tone: "attention" as const }] : []),
    ...(session.lost === true ? [{ label: lostResultLabel, tone: "attention" as const }] : []),
    ...sessionStateChips(summarizeSession(session, view, project)),
    ...(origin === undefined ? [] : [origin]),
  ]
  if (awaitsApproval(view, session.id)) return [{ label: "Waiting for approval", tone: "attention" }, ...chips]
  if (sessionNeedsAttention(session, view)) return [{ label: "Waiting for you", tone: "attention" }, ...chips]
  return chips
}

export type SessionLibraryLifecycle = "all" | "recent" | "archived" | "removed"

export function filterSessionLibraryRows(
  sessions: readonly SessionInfoView[],
  lifecycle: SessionLibraryLifecycle,
): readonly SessionInfoView[] {
  if (lifecycle === "removed") return sessions.filter((session) => session.removed === true)
  if (lifecycle === "archived") return sessions.filter((session) => session.archived && session.removed !== true)
  if (lifecycle === "recent") return sessions.filter((session) => !session.archived && session.removed !== true)
  return sessions
}

export function crossWorkspaceSessionStatus(session: SessionInfoView, view: SessionView | undefined): string {
  if (sessionNeedsAttention(session, view)) return "Waiting for you"
  if (session.lost === true) return lostResultLabel
  return session.running === true ? "Running" : "Recent"
}

export function filterSessions(
  sessions: readonly SessionInfoView[],
  query: string,
  filter: SessionFilter = "all",
): readonly SessionInfoView[] {
  const needle = query.trim().toLowerCase()
  return sessions.filter((session) => {
    if (filter !== "all" && sessionActivityGroup(session) !== filter) return false
    if (filter === "idle" && (session.archived || session.removed)) return false
    if (needle.length === 0) return true
    return [session.title, session.agent ?? "", session.modelLabel ?? ""].some((value) => value.toLowerCase().includes(needle))
  })
}

function sessionStatus(
  session: SessionInfoView,
  active: SessionView | undefined,
): RemoteSessionStatus {
  if (session.archived) return "archived"
  if (session.running === true) return "running"
  if (active !== undefined && active.status === "running") return "running"
  if (session.failed === true) return "failed"
  return "idle"
}

export const routePanelExitMs = (root: { readonly motion?: string; readonly animations?: string }) => root.motion === "on" && root.animations !== "off" ? 140 : 0

export type CompanionTab = "activity" | "running" | "changes" | "context"

export function activeWorkspaceTool(input: {
  readonly view: RemoteView
  readonly teamOpen: boolean
  readonly companionTab: CompanionTab
  readonly readerSessionsOpen: boolean
  readonly readerChangesOpen: boolean
  readonly readerTimeline: boolean
}): number | undefined {
  if (input.view === "/remote/settings") return 6
  if (input.view === "/remote/usage") return 16
  if (input.view === "/remote/projects") return 7
  if (input.view === "/remote/sessions") return 4
  if (input.view === "/remote/session") {
    if (input.teamOpen) {
      if (input.companionTab === "running") return 13
      if (input.companionTab === "changes") return 21
      if (input.companionTab === "context") return 14
      return 5
    }
    if (input.readerChangesOpen && !input.readerTimeline) return 21
    if (input.readerSessionsOpen) return 4
  }
  return undefined
}

const OPEN_MEETING_PHASES = new Set(["ready", "joining", "waiting", "listening", "reconnecting", "leaving"])

export function isMeetingOpenOnDevice(input: {
  readonly activeDeviceID?: string
  readonly roomDeviceID?: string
  readonly phase?: string
}): boolean {
  if (!input.activeDeviceID || !input.roomDeviceID || input.activeDeviceID !== input.roomDeviceID) return false
  return input.phase !== undefined && OPEN_MEETING_PHASES.has(input.phase)
}

const COMPANION_CLOSED_KEY = "ycoding.companion.closed.v1"
const MAX_CLOSED_COMPANION_SCOPES = 32

export type CompanionCloseScope = {
  readonly ownerID?: string
  readonly deviceID?: string
  readonly sessionID?: string
}

function companionCloseKey(scope: CompanionCloseScope): string | undefined {
  if (!scope.deviceID || !scope.sessionID) return undefined
  return JSON.stringify([scope.ownerID ?? "", scope.deviceID, scope.sessionID])
}

function decodeClosedCompanionScopes(raw: string): readonly string[] | undefined {
  const value: unknown = JSON.parse(raw)
  if (!Array.isArray(value)) return undefined
  return value.filter((item): item is string => typeof item === "string" && item.length > 0).slice(-MAX_CLOSED_COMPANION_SCOPES)
}

export function isCompanionExplicitlyClosed(
  storage: StorageLike | null | undefined,
  scope: CompanionCloseScope,
): boolean {
  const key = companionCloseKey(scope)
  if (key === undefined) return false
  return readStored(storage, COMPANION_CLOSED_KEY, decodeClosedCompanionScopes)?.includes(key) ?? false
}

export function recordCompanionExplicitClose(
  storage: StorageLike | null | undefined,
  scope: CompanionCloseScope,
  closed: boolean,
): boolean {
  const key = companionCloseKey(scope)
  if (key === undefined) return false
  const existing = readStored(storage, COMPANION_CLOSED_KEY, decodeClosedCompanionScopes) ?? []
  const without = existing.filter((entry) => entry !== key)
  const next = closed ? [...without, key].slice(-MAX_CLOSED_COMPANION_SCOPES) : without
  if (next.length === existing.length && next.every((entry, index) => entry === existing[index])) return true
  return writeStored(storage, COMPANION_CLOSED_KEY, JSON.stringify(next))
}

export function applyCompanionClose(
  storage: StorageLike | null | undefined,
  scope: CompanionCloseScope,
  input: { readonly explicit: boolean; readonly dockActive: boolean },
): boolean {
  if (!input.explicit || input.dockActive) return false
  return recordCompanionExplicitClose(storage, scope, true)
}

export function shouldShowPresentationSwitch(input: {
  readonly sessionStatusShown: boolean
  readonly phoneLayout: boolean
  readonly presentation: WorkspacePresentation
  readonly suitePageActive: boolean
}): boolean {
  return input.sessionStatusShown && !input.phoneLayout && input.presentation === "office" && !input.suitePageActive
}

export type FocusAnchorCapture =
  | { readonly kind: "unavailable" }
  | { readonly kind: "tail" }
  | { readonly kind: "anchor"; readonly position: TranscriptPosition }

export type CachedFocusPosition = {
  readonly sessionID: string
  readonly position: TranscriptPosition | undefined
}

type FocusAnchorRow = {
  getAttribute(name: string): string | null
  getBoundingClientRect(): { readonly top: number }
}

type HiddenState = boolean | "until-found"

type FocusAnchorTranscript = {
  readonly isConnected: boolean
  readonly hidden?: HiddenState
  closest(selector: string): unknown
  querySelectorAll(selector: string): Iterable<FocusAnchorRow>
}

export type FocusAnchorHost = {
  readonly isConnected: boolean
  readonly hidden: HiddenState
  readonly scrollTop: number
  readonly scrollHeight: number
  readonly clientHeight: number
  closest(selector: string): unknown
  getBoundingClientRect(): { readonly top: number; readonly bottom: number; readonly width: number; readonly height: number }
  querySelector(selector: string): FocusAnchorTranscript | null
}

export function captureFocusAnchor(host: FocusAnchorHost | undefined): FocusAnchorCapture {
  if (!host || !host.isConnected || host.hidden !== false || host.closest("[hidden], [inert]") !== null) return { kind: "unavailable" }
  if (host.clientHeight <= 0) return { kind: "unavailable" }
  const bounds = host.getBoundingClientRect()
  if (bounds.height <= 0 || bounds.width <= 0) return { kind: "unavailable" }
  const transcript = host.querySelector(".transcript")
  if (!transcript || !transcript.isConnected || (transcript.hidden !== undefined && transcript.hidden !== false) || transcript.closest("[hidden], [inert], .route-panel--exiting") !== null) {
    return { kind: "unavailable" }
  }
  const top = host.scrollTop
  if (host.scrollHeight - host.clientHeight - top <= 1) return { kind: "tail" }
  for (const candidate of transcript.querySelectorAll("[data-message-id]")) {
    const y = candidate.getBoundingClientRect().top
    if (y >= bounds.top && y < bounds.bottom) {
      const key = candidate.getAttribute("data-message-id") ?? undefined
      return { kind: "anchor", position: { top, key, offset: y - bounds.top } }
    }
  }
  return { kind: "anchor", position: { top } }
}

export function captureVisibleFocusAnchor(host: FocusAnchorHost | undefined, visible: boolean): FocusAnchorCapture {
  if (!visible) return { kind: "unavailable" }
  return captureFocusAnchor(host)
}

export function resolveFocusAnchor(input: {
  readonly sessionID: string
  readonly liveSessionID: string | undefined
  readonly live: FocusAnchorCapture
  readonly cached: CachedFocusPosition | undefined
}): { readonly anchor: TranscriptPosition | undefined; readonly cached: CachedFocusPosition | undefined } {
  if (input.liveSessionID === input.sessionID) {
    if (input.live.kind === "anchor") {
      return { anchor: input.live.position, cached: { sessionID: input.sessionID, position: input.live.position } }
    }
    if (input.live.kind === "tail") {
      return { anchor: undefined, cached: { sessionID: input.sessionID, position: undefined } }
    }
  }
  if (input.cached?.sessionID === input.sessionID) {
    return { anchor: input.cached.position, cached: input.cached }
  }
  return { anchor: undefined, cached: input.cached }
}

export function shouldAutoOpenCompanion(input: {
  readonly alreadyApplied: boolean
  readonly startup: boolean
  readonly sessionShown: boolean
  readonly hasTeam: boolean
  readonly officeShown: boolean
  readonly phoneLayout: boolean
  readonly viewportWidth: number
  readonly explicitlyClosed?: boolean
}): boolean {
  return !input.alreadyApplied && input.startup && !input.explicitlyClosed && input.sessionShown && input.hasTeam && !input.officeShown && !input.phoneLayout && input.viewportWidth >= 780
}

export function companionLayoutChange(input: {
  readonly phoneLayout: boolean
  readonly open: boolean
  readonly autoOpened: boolean
  readonly hiddenForPhone: boolean
}): "hide" | "restore" | undefined {
  if (input.phoneLayout) return input.open && input.autoOpened ? "hide" : undefined
  return input.hiddenForPhone && !input.open ? "restore" : undefined
}

export function companionEdgeForDisplay(input: {
  readonly side: "left" | "right"
  readonly sideChanged: boolean
  readonly mode: "docked" | "floating"
  readonly edge: "left" | "right" | "bottom"
}): "left" | "right" | undefined {
  if (!input.sideChanged && (input.mode !== "docked" || input.edge === "bottom")) return undefined
  if (input.mode === "docked" && input.edge === input.side) return undefined
  return input.side
}

export function readCapabilityMap(value: unknown): {
  readonly machine: string | undefined
  readonly capabilities: Readonly<Record<string, string>>
} {
  if (typeof value !== "object" || value === null) return { machine: undefined, capabilities: {} }
  const data = Reflect.get(value, "data")
  if (typeof data !== "object" || data === null) return { machine: undefined, capabilities: {} }
  const rawMachine = Reflect.get(data, "machine")
  const machine = typeof rawMachine === "string" && rawMachine.length > 0 ? rawMachine : undefined
  const rawCaps = Reflect.get(data, "capabilities")
  if (typeof rawCaps !== "object" || rawCaps === null) return { machine, capabilities: {} }
  const capabilities: Record<string, string> = {}
  for (const [key, entry] of Object.entries(rawCaps)) {
    if (typeof entry === "string") capabilities[key] = entry
  }
  return { machine, capabilities }
}

export function missingCapabilityKeys(capabilities: Readonly<Record<string, unknown>>): readonly string[] {
  return Object.entries(capabilities)
    .filter((entry): entry is [string, string] => entry[1] === "missing")
    .map(([key]) => key)
}

export function visibleCarouselSessions<T extends { readonly id: string; readonly archived: boolean }>(
  carousel: readonly T[] | undefined,
  sessions: readonly { readonly id: string; readonly archived: boolean }[],
): readonly T[] {
  if (!carousel || carousel.length === 0) return []
  const archivedIDs = new Set(sessions.filter((row) => row.archived).map((row) => row.id))
  return carousel.filter((row) => !row.archived && !archivedIDs.has(row.id))
}

export function screenRouteHash(screen: number, preserveHash: boolean): string | undefined {
  if (!preserveHash || !isValidScreenNumber(screen)) return undefined
  return formatScreenHash(screen).slice(1)
}

export function shouldClearOverlayOnDeviceChange(
  previousDeviceID: string | undefined,
  nextDeviceID: string | undefined,
): boolean {
  return previousDeviceID !== undefined && previousDeviceID !== nextDeviceID
}

export function resolveSettingsCatalogTarget(input: {
  readonly activeDeviceID?: string
  readonly ownerID?: string
  readonly activeSessionID?: string
  readonly settingsSession?: unknown
  readonly newSessionWorkspace?: { readonly deviceID?: string; readonly workspaceID: string }
  readonly selectedWorkspaceID?: string
  readonly sessionGroups: readonly { readonly id: string }[]
}): CatalogTarget | undefined {
  if (!input.activeDeviceID) return undefined
  if (input.activeSessionID) return { sessionID: input.activeSessionID }
  const restored = settingsSessionReturn(input.settingsSession, input.ownerID, input.activeDeviceID)
  if (restored) return { sessionID: restored.session_id }
  const composerWorkspaceID =
    input.newSessionWorkspace && input.newSessionWorkspace.deviceID === input.activeDeviceID
      ? input.newSessionWorkspace.workspaceID
      : undefined
  if (composerWorkspaceID) return { workspaceID: composerWorkspaceID }
  if (input.selectedWorkspaceID && input.sessionGroups.some((group) => group.id === input.selectedWorkspaceID)) {
    return { workspaceID: input.selectedWorkspaceID }
  }
  return undefined
}
