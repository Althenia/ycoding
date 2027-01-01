import { createEffect, createSignal, onCleanup } from "solid-js"
import type { ProviderAuthInfo, RemoteDeviceInfo } from "@ycoding-ai/remote"
import type { CatalogView, PluginKind, SkillScopeKind, SkillSource } from "../catalog"
import type { McpTemplate } from "../mcp-servers"
import type { InteractionView } from "../interaction-control"
import type { SessionSkillsState } from "../projection"
import type { SessionInfoView, SkillScope } from "../store"
import { providerProfileMethod, providerProfileView } from "../view-model"

export type ProviderRegistryItem = {
  readonly id: string
  readonly name: string
  readonly connected: boolean
  readonly modelCount: number
  readonly profileCount: number
  readonly methods: readonly string[]
  readonly integrationID?: string
  readonly integration?: ProviderAuthInfo
}

export function groupProviders(
  integrations: readonly ProviderAuthInfo[],
  catalog: CatalogView | undefined,
): readonly ProviderRegistryItem[] {
  const modelsByProvider = new Map<string, { name: string; count: number }>()
  if (catalog?.status === "ready") {
    for (const model of catalog.models) {
      const current = modelsByProvider.get(model.providerID)
      modelsByProvider.set(model.providerID, {
        name: current?.name ?? model.providerName ?? model.providerID,
        count: (current?.count ?? 0) + 1,
      })
    }
  }
  const seen = new Set<string>()
  const result: ProviderRegistryItem[] = []
  for (const integration of integrations) {
    const id = integration.providers[0] ?? integration.id
    seen.add(id)
    const modelEntry = modelsByProvider.get(id)
    const hasConnected = integration.profiles.some((profile) => profile.status === "connected")
    result.push({
      id,
      name: integration.name,
      connected: hasConnected,
      modelCount: integration.providers.reduce((sum, key) => sum + (modelsByProvider.get(key)?.count ?? 0), 0) || (modelEntry?.count ?? 0),
      profileCount: integration.profiles.length,
      methods: integration.methods.map((method) => method.label),
      integrationID: integration.id,
      integration,
    })
  }
  for (const [id, entry] of modelsByProvider) {
    if (seen.has(id)) continue
    result.push({
      id,
      name: entry.name,
      connected: false,
      modelCount: entry.count,
      profileCount: 0,
      methods: [],
    })
  }
  return result.sort((a, b) => Number(b.connected) - Number(a.connected) || a.name.localeCompare(b.name))
}

export type ProviderAccountItem = {
  readonly key: string
  readonly integrationID: string
  readonly integrationName: string
  readonly profileName: string
  readonly active: boolean
  readonly kind: string
  readonly state: string
  readonly tone: string
  readonly message?: string
  readonly canRefresh: boolean
  readonly canReconnect: boolean
}

export function flattenProviderAccounts(integrations: readonly ProviderAuthInfo[]): readonly ProviderAccountItem[] {
  const rows: ProviderAccountItem[] = []
  for (const integration of integrations) {
    for (const profile of integration.profiles) {
      const view = providerProfileView(profile)
      rows.push({
        key: `${integration.id}:${profile.name}`,
        integrationID: integration.id,
        integrationName: integration.name,
        profileName: profile.name,
        active: profile.active,
        kind: view.kind,
        state: view.state,
        tone: view.tone,
        ...(profile.message === undefined ? {} : { message: profile.message }),
        canRefresh: view.canRefresh,
        canReconnect: providerProfileMethod(profile, integration.methods) !== undefined,
      })
    }
  }
  return rows
}

export type McpCatalogItem = {
  readonly key: string
  readonly kind: "resource" | "template" | "reference"
  readonly name: string
  readonly uri: string
  readonly server?: string
  readonly description?: string
}

export const mcpKindWord: Readonly<Record<McpCatalogItem["kind"], string>> = {
  resource: "Resource",
  template: "Template",
  reference: "Reference folder",
}

export function filterMcpItems(catalog: CatalogView | undefined, templates: readonly McpTemplate[] | undefined, query: string): readonly McpCatalogItem[] {
  const ready = catalog?.status === "ready" ? catalog : undefined
  const items: McpCatalogItem[] = [
    ...(ready?.resources ?? []).map((item) => ({ key: `resource:${item.uri}`, kind: "resource" as const, ...item })),
    ...(templates ?? []).map(({ uriTemplate, ...item }) => ({ key: `template:${item.server}:${uriTemplate}`, kind: "template" as const, uri: uriTemplate, ...item })),
    ...(ready?.references ?? []).map((item) => ({ key: `reference:${item.uri}`, kind: "reference" as const, ...item })),
  ]
  const term = query.trim().toLowerCase()
  if (!term) return items
  return items.filter((item) => `${item.name} ${item.uri} ${item.server ?? ""} ${item.description ?? ""} ${mcpKindWord[item.kind]}`.toLowerCase().includes(term))
}

export type SkillCatalogItem = {
  readonly id: string
  readonly name: string
  readonly slash: boolean
  readonly description?: string
  readonly source?: SkillSource
  readonly scope?: SkillScopeKind
  readonly autoinvoke?: boolean
  readonly active: boolean
  readonly conflict: boolean
  readonly conflictingWith: readonly string[]
}

export type SkillFilterMode = "all" | "active" | "slash" | "conflicts"

export function sameSkillScope(left: SkillScope | undefined, right: SkillScope | undefined): boolean {
  return left?.sessionID === right?.sessionID && left?.deviceID === right?.deviceID && left?.generation === right?.generation
}

export function skillFilterLabel(
  mode: SkillFilterMode,
  sessionSkills: SessionSkillsState | undefined,
  sessionSkillsError: string | undefined,
): string {
  if (mode === "all") return "All"
  if (mode === "slash") return "Slash"
  const available = sessionSkills !== undefined && sessionSkillsError === undefined
  if (mode === "active") return available ? `Active (${sessionSkills.active.length})` : "Active"
  return available ? `Conflicts (${sessionSkills.conflicts.length})` : "Conflicts"
}

export type SkillsSessionControllerInput = {
  readonly scope: () => SkillScope | undefined
  readonly skillRevision: () => number
  readonly canActivate: () => boolean
  readonly readSessionSkills: (scope: SkillScope, signal: AbortSignal) => Promise<SessionSkillsState>
  readonly activateSkill: (skillID: string) => Promise<boolean>
}

export function createSkillsSessionController(input: SkillsSessionControllerInput) {
  const scope = () => input.scope()
  const [sessionSkills, setSessionSkills] = createSignal<SessionSkillsState>()
  const [sessionSkillsError, setSessionSkillsError] = createSignal<string>()
  const [refreshTick, setRefreshTick] = createSignal(0)
  const [activationStatus, setActivationStatus] = createSignal<string>()
  const [activating, setActivating] = createSignal(false)
  let disposed = false
  let activationEpoch = 0
  let lastScope: SkillScope | undefined
  let lastReadKey: string | undefined
  let activeRead: AbortController | undefined

  const abortRead = () => {
    activeRead?.abort()
    activeRead = undefined
  }

  const dispose = () => {
    if (disposed) return
    disposed = true
    activationEpoch += 1
    abortRead()
  }

  const sync = () => {
    if (disposed) return
    const owner = scope()
    const revision = input.skillRevision()
    const tick = refreshTick()
    if (!sameSkillScope(owner, lastScope)) {
      abortRead()
      lastScope = owner
      lastReadKey = undefined
      activationEpoch += 1
      setActivating(false)
      setActivationStatus(undefined)
      setSessionSkills(undefined)
      setSessionSkillsError(undefined)
    }
    if (!owner) return
    const nextReadKey = `${owner.deviceID}:${owner.sessionID}:${owner.generation}:${revision}:${tick}`
    if (nextReadKey === lastReadKey) return
    abortRead()
    lastReadKey = nextReadKey
    const controller = new AbortController()
    activeRead = controller
    void input.readSessionSkills(owner, controller.signal).then(
      (result) => {
        if (disposed || controller.signal.aborted || !sameSkillScope(scope(), owner)) return
        setSessionSkillsError(undefined)
        setSessionSkills(result)
      },
      (error: unknown) => {
        if (disposed || controller.signal.aborted || !sameSkillScope(scope(), owner)) return
        setSessionSkills(undefined)
        setSessionSkillsError(error instanceof Error ? error.message : "Could not read Session skills.")
      },
    )
  }

  createEffect(() => {
    sync()
  })
  onCleanup(dispose)

  const refresh = () => {
    if (disposed) return
    setRefreshTick((count) => count + 1)
    sync()
  }

  const activate = async (skillID: string) => {
    if (disposed) return
    sync()
    const owner = scope()
    if (disposed || !owner || activating() || !input.canActivate()) return
    const epoch = activationEpoch
    setActivating(true)
    setActivationStatus(`Activating ${skillID}…`)
    const ok = await input.activateSkill(skillID).then((result) => result, () => false)
    if (disposed || epoch !== activationEpoch || !sameSkillScope(scope(), owner)) return
    setActivating(false)
    setActivationStatus(ok ? `Activated ${skillID} in the active Session.` : `Could not activate ${skillID}.`)
    if (ok) refresh()
  }

  return {
    scope,
    sessionSkills,
    sessionSkillsError,
    activationStatus,
    activating,
    sync,
    refresh,
    activate,
    dispose,
  }
}

export function filterSkills(
  catalog: CatalogView | undefined,
  sessionSkills: SessionSkillsState | undefined,
  query: string,
  mode: SkillFilterMode,
): readonly SkillCatalogItem[] {
  if (!catalog || catalog.status !== "ready") return []
  const activeIDs = new Set<string>()
  const conflictMap = new Map<string, Set<string>>()
  const pairs = sessionSkills?.conflicts ?? []
  if (sessionSkills) {
    for (const item of sessionSkills.active) activeIDs.add(item.id)
  }
  const addConflict = (left: string, right: string) => {
    const existing = conflictMap.get(left)
    if (existing) {
      existing.add(right)
      return
    }
    conflictMap.set(left, new Set([right]))
  }
  for (const pair of pairs) {
    addConflict(pair[0].id, pair[1].id)
    addConflict(pair[1].id, pair[0].id)
  }
  const term = query.trim().toLowerCase()
  return catalog.skills
    .map((skill) => {
      const conflictingWith = [...(conflictMap.get(skill.id) ?? [])]
      return {
        ...skill,
        active: activeIDs.has(skill.id),
        conflict: conflictingWith.length > 0,
        conflictingWith,
      }
    })
    .filter((skill) => {
      if (mode === "active" && !skill.active) return false
      if (mode === "slash" && !skill.slash) return false
      if (mode === "conflicts" && !skill.conflict) return false
      if (!term) return true
      return `${skill.id} ${skill.name} ${skill.description ?? ""} ${skill.source ?? ""} ${skill.scope ?? ""} ${skill.autoinvoke ? "autoinvoke auto-invoke" : ""}`.toLowerCase().includes(term)
    })
}

export type PluginCatalogItem = {
  readonly key: string
  readonly id: string
  readonly kind?: PluginKind
  readonly tools?: readonly string[]
}

export function filterPluginCatalog(catalog: CatalogView | undefined, query: string): readonly PluginCatalogItem[] {
  if (!catalog || catalog.status !== "ready" || catalog.plugins === undefined) return []
  const items: PluginCatalogItem[] = catalog.plugins.map((plugin) => ({
    key: plugin.id,
    id: plugin.id,
    ...(plugin.kind === undefined ? {} : { kind: plugin.kind }),
    ...(plugin.tools === undefined ? {} : { tools: plugin.tools }),
  }))
  const term = query.trim().toLowerCase()
  if (!term) return items
  return items.filter((item) => `${item.id} ${item.kind ?? ""} ${(item.tools ?? []).join(" ")}`.toLowerCase().includes(term))
}

export function dotsSessions(sessions: readonly Pick<SessionInfoView, "id" | "title" | "updatedAt" | "origin">[]) {
  return sessions.filter((session) => session.origin === "dots-executor" || session.origin === "dots-unattributed")
}

export type BrowserTargetState = "disconnected" | "unavailable" | "unsupported" | "error" | "checking" | "pending" | "active" | "paused" | "stopped"

export function browserTargetSummary(
  interaction: InteractionView | undefined,
  transportKind: string,
): { readonly state: BrowserTargetState; readonly label: string; readonly detail: string; readonly platform?: string; readonly entry?: "chrome" | "tab" | "isolated" } {
  if (transportKind !== "open") {
    return { state: "disconnected", label: "Machine disconnected", detail: "Reconnect to the machine to inspect active browser or Live Control targets." }
  }
  if (!interaction) {
    return { state: "unavailable", label: "No active target", detail: "Open a Session to inspect paired Chrome tab or Live Control state." }
  }
  const status = interaction.status
  if (typeof status === "string") {
    if (status === "unsupported") return { state: "unsupported", label: "Unsupported on this machine", detail: "Update YCoding on this machine to report Live Control and browser target state." }
    if (status === "error") return { state: "error", label: "Target status unreadable", detail: interaction.notice ?? "Could not read target state. Open Live Control to retry." }
    return { state: "checking", label: "Checking target state", detail: "Waiting for the machine to report its current target." }
  }
  if (status.state === "unavailable") return { state: "unavailable", label: "No active target", detail: "No paired Chrome tab or macOS window is currently attached." }
  const entry = interaction.target === "chrome-owned" ? "tab" : interaction.target === "chrome-isolated" ? "isolated" : "chrome"
  if (status.platform === "macos") return { state: "unavailable", label: "No active target", detail: "No paired Chrome tab is currently attached." }
  if (status.state === "pending") return { state: "pending", label: `Approval pending (${status.platform})`, detail: "Approve the requested target in Live Control before actions proceed.", platform: status.platform, entry }
  if (status.state === "active") return { state: "active", label: status.label, detail: `Active ${status.platform} target.`, platform: status.platform, entry }
  if (status.state === "paused") return { state: "paused", label: status.label, detail: `Paused (${status.reason}) on ${status.platform}. Finish takeover in the target before resuming.`, platform: status.platform, entry }
  const stopped = status.reason === "target_lost" ? "Target lost. To connect again, open Live Control."
    : status.reason === "disconnected" ? "Target lost: the platform disconnected. To connect again, open Live Control."
    : "Target control stopped."
  return { state: "stopped", label: status.platform, detail: interaction.notice ?? stopped, platform: status.platform, entry }
}

export function deviceSummary(devices: readonly RemoteDeviceInfo[]) {
  const active = devices.filter((device) => device.status === "active")
  return {
    total: devices.length,
    active: active.length,
    online: active.filter((device) => device.online).length,
    offline: active.filter((device) => !device.online).length,
    revoked: devices.filter((device) => device.status === "revoked").length,
  }
}

const diagnosticStaleMs = 15_000
export const routesShown = 6

export function readingTime(at: number, now: number, connected: boolean): string {
  return `read ${new Date(at).toLocaleString()}${!connected || now - at > diagnosticStaleMs ? " · stale" : ""}`
}

export type WorkloadReading = {
  readonly at: number
  readonly running: readonly string[]
  readonly waiting: number
  readonly open?: { readonly shells?: number; readonly shellsPartial?: boolean; readonly subagents?: number }
  readonly defaults?: Readonly<Record<string, SessionDefaults | "failed">>
}

export type SessionDefaults = Pick<CatalogView, "agents" | "defaultModel">

export type DiagnosticRow = { readonly label: string; readonly value: string; readonly note?: string }

function routeLabel(model: NonNullable<SessionInfoView["model"]>) {
  return [`${model.providerID}/${model.id}`, model.variant, model.profile].filter(Boolean).join(" · ")
}

function modelInUse(session: Pick<SessionInfoView, "model" | "agent"> | undefined, defaults: SessionDefaults | "failed" | undefined) {
  if (session === undefined) return "loading model"
  if (session.model !== undefined) return routeLabel(session.model)
  if (defaults === undefined) return "loading default model"
  if (defaults === "failed") return "default model failed to load"
  const agent = defaults.agents.find((item) => session.agent === undefined ? item.mode !== "subagent" && !item.hidden : item.id === session.agent)
  const model = agent?.model ?? defaults.defaultModel
  return model === undefined ? "no default model set" : `${routeLabel(model)} · default`
}

export function workloadRows(input: {
  readonly reading: WorkloadReading | undefined
  readonly sessions: readonly Pick<SessionInfoView, "id" | "title" | "model" | "agent">[]
  readonly connected: boolean
  readonly now: number
}): { readonly workload: readonly DiagnosticRow[]; readonly routing: readonly DiagnosticRow[] } {
  const browser = { label: "This browser", value: input.connected ? "connected to the runtime" : "reconnecting" }
  const reading = input.reading
  if (reading === undefined) return { workload: [{ label: "Active workload", value: "not read yet" }], routing: [browser] }
  const note = readingTime(reading.at, input.now, input.connected)
  const counted = (value: number | undefined) => value ?? "not reported"
  const more = reading.running.length - routesShown
  return {
    workload: [
      { label: "Active workload", value: `${reading.running.length} running · ${reading.waiting} waiting`, note },
      ...(reading.open === undefined ? [] : [{ label: "This Session", value: `${counted(reading.open.shells)}${reading.open.shellsPartial ? "+" : ""} shells running · ${counted(reading.open.subagents)} subagents`, note }]),
    ],
    routing: [
      ...reading.running.slice(0, routesShown).map((id) => {
        const session = input.sessions.find((item) => item.id === id)
        return { label: session?.title || id, value: modelInUse(session, reading.defaults?.[id]) }
      }),
      ...(more > 0 ? [{ label: `${more} more running Sessions`, value: "Open Sessions" }] : []),
      browser,
    ],
  }
}

export function summarizeLatencyStale(lastTimestampMs: number | undefined, nowMs: number, thresholdSeconds = 60) {
  if (lastTimestampMs === undefined || !Number.isFinite(lastTimestampMs)) {
    return { stale: false, ageSeconds: undefined }
  }
  const ageSeconds = Math.max(0, Math.round((nowMs - lastTimestampMs) / 1000))
  return { stale: ageSeconds > thresholdSeconds, ageSeconds }
}

export function skillSourceLabel(source: SkillSource | undefined): string | undefined {
  if (source === "builtin") return "Built-in"
  if (source === "project") return "Project"
  if (source === "global") return "Global"
  if (source === "directory") return "Directory"
  if (source === "url") return "URL"
  return undefined
}

export function providerLine(item: ProviderRegistryItem): string {
  const profiles = item.integration?.profiles ?? []
  const usable = profiles.filter((profile) => profile.status === "connected")
  const profile = usable.find((entry) => entry.active) ?? usable[0]
  if (item.connected) return [profile?.name ?? "Connected", item.modelCount > 0 ? `${item.modelCount} models` : "models not reported"].join(" · ")
  const broken = profiles.find((entry) => entry.status !== "connected")
  if (broken) return `${broken.status === "expired" ? "Sign-in expired" : "Sign-in failed"} · ${broken.name}`
  return ["Not connected", ...item.methods].join(" · ")
}

export function skillMode(skill: Pick<SkillCatalogItem, "active" | "autoinvoke" | "slash">): string {
  if (skill.active) return "Active"
  if (skill.autoinvoke === true) return "Auto"
  if (skill.autoinvoke === false) return "Manual"
  return skill.slash ? "Slash command" : "Skill"
}

export function skillLine(skill: Pick<SkillCatalogItem, "active" | "autoinvoke" | "slash" | "source" | "conflict" | "conflictingWith">): string {
  if (skill.conflict) return ["Conflict", ...skill.conflictingWith].join(" · ")
  return `${skillMode(skill)} · ${skillSourceLabel(skill.source) ?? "source not reported"}`
}

export function deviceLine(device: RemoteDeviceInfo, activeDeviceID: string | undefined): string {
  if (device.status === "revoked") return "Revoked"
  const presence = device.online ? "Online" : device.lastSeenAt === undefined ? "Offline · never seen" : `Offline · last seen ${new Date(device.lastSeenAt).toLocaleString()}`
  return device.id === activeDeviceID ? `Selected machine · ${presence}` : presence
}

export function interactionWatched(view: {
  readonly conversationShown: boolean
  readonly takeoverShown?: boolean
  readonly settingsPageID: number | undefined
  readonly sessionSelected: boolean
}) {
  return view.sessionSelected && (view.conversationShown || view.takeoverShown === true || view.settingsPageID === 108)
}
