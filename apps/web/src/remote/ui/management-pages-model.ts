import type { ProviderAuthInfo, RemoteDeviceInfo } from "@ycoding-ai/remote"
import type { CatalogView } from "../catalog"
import type { InteractionView } from "../interaction-control"
import type { SkillPair } from "../projection"
import type { SessionInfoView } from "../store"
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
  readonly kind: "resource" | "template"
  readonly name: string
  readonly uri: string
  readonly description?: string
}

export function filterMcpItems(catalog: CatalogView | undefined, query: string): readonly McpCatalogItem[] {
  if (!catalog || catalog.status !== "ready") return []
  const items: McpCatalogItem[] = [
    ...catalog.resources.map((item) => ({ key: `resource:${item.uri}`, kind: "resource" as const, ...item })),
    ...catalog.references.map((item) => ({ key: `template:${item.uri}`, kind: "template" as const, ...item })),
  ]
  const term = query.trim().toLowerCase()
  if (!term) return items
  return items.filter((item) => `${item.name} ${item.uri} ${item.description ?? ""} ${item.kind}`.toLowerCase().includes(term))
}

export type SkillCatalogItem = {
  readonly id: string
  readonly name: string
  readonly slash: boolean
  readonly description?: string
  readonly conflict: boolean
}

export function filterSkills(
  catalog: CatalogView | undefined,
  conflicts: readonly SkillPair[] | undefined,
  query: string,
  mode: "all" | "slash" | "conflicts",
): readonly SkillCatalogItem[] {
  if (!catalog || catalog.status !== "ready") return []
  const conflictIDs = new Set<string>()
  for (const pair of conflicts ?? []) {
    conflictIDs.add(pair[0].id)
    conflictIDs.add(pair[1].id)
  }
  const term = query.trim().toLowerCase()
  return catalog.skills
    .map((skill) => ({ ...skill, conflict: conflictIDs.has(skill.id) }))
    .filter((skill) => {
      if (mode === "slash" && !skill.slash) return false
      if (mode === "conflicts" && !skill.conflict) return false
      if (!term) return true
      return `${skill.id} ${skill.name} ${skill.description ?? ""}`.toLowerCase().includes(term)
    })
}

export type PluginCatalogItem = {
  readonly key: string
  readonly kind: "command" | "agent" | "resource"
  readonly name: string
  readonly detail: string
}

export function filterPluginCatalog(catalog: CatalogView | undefined, query: string): readonly PluginCatalogItem[] {
  if (!catalog || catalog.status !== "ready") return []
  const items: PluginCatalogItem[] = [
    ...catalog.commands.map((command) => ({ key: `command:${command.name}`, kind: "command" as const, name: command.name, detail: command.description ?? "Workspace command" })),
    ...catalog.agents.filter((agent) => !agent.hidden).map((agent) => ({ key: `agent:${agent.id}`, kind: "agent" as const, name: agent.name, detail: agent.description ?? agent.mode })),
    ...catalog.resources.map((resource) => ({ key: `resource:${resource.uri}`, kind: "resource" as const, name: resource.name, detail: resource.description ?? resource.uri })),
  ]
  const term = query.trim().toLowerCase()
  if (!term) return items
  return items.filter((item) => `${item.name} ${item.detail} ${item.kind}`.toLowerCase().includes(term))
}

export function dotsSessions(sessions: readonly Pick<SessionInfoView, "id" | "title" | "updatedAt" | "origin">[]) {
  return sessions.filter((session) => session.origin === "dots-executor" || session.origin === "dots-unattributed")
}

export type BrowserTargetState = "disconnected" | "unavailable" | "unsupported" | "error" | "checking" | "pending" | "active" | "paused" | "stopped"

export function browserTargetSummary(
  interaction: InteractionView | undefined,
  transportKind: string,
): { readonly state: BrowserTargetState; readonly label: string; readonly detail: string; readonly platform?: string } {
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
  if (status.state === "pending") return { state: "pending", label: `Approval pending (${status.platform})`, detail: "Approve the requested target in Live Control before actions proceed.", platform: status.platform }
  if (status.state === "active") return { state: "active", label: status.label, detail: `Active ${status.platform} target.`, platform: status.platform }
  if (status.state === "paused") return { state: "paused", label: status.label, detail: `Paused (${status.reason}) on ${status.platform}. Finish takeover in the target before resuming.`, platform: status.platform }
  return { state: "stopped", label: status.platform, detail: interaction.notice ?? "Target control stopped.", platform: status.platform }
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

export function summarizeLatencyStale(lastTimestampMs: number | undefined, nowMs: number, thresholdSeconds = 60) {
  if (lastTimestampMs === undefined || !Number.isFinite(lastTimestampMs)) {
    return { stale: false, ageSeconds: undefined }
  }
  const ageSeconds = Math.max(0, Math.round((nowMs - lastTimestampMs) / 1000))
  return { stale: ageSeconds > thresholdSeconds, ageSeconds }
}
