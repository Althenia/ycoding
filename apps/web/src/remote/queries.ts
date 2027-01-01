import { QueryClient, queryOptions, skipToken, type QueryKey } from "@tanstack/solid-query"
import { readFeatureReport } from "@ycoding-ai/remote"
import type { CoordinationBoard, CoordinationContinuity } from "./presentation/contracts"
import type {
  RemoteIncidentGuidance,
  RemoteIncidentGuidanceInput,
  RemoteIncidentRecent,
  RemoteIncidentRecentInput,
  RemoteIncidentReport,
  RemoteIncidentReportInput,
  RemoteWorkspaceInfo,
  RemoteUsageDashboard,
  RemoteUsageDashboardInput,
  RemoteUsageForecast,
  RemoteUsageMetrics,
  RemoteUsageTokens,
} from "@ycoding-ai/remote"
import type { OperationName as RemoteOperation } from "./wire-views"
import { readCentralPolicy, readProject, readProjects, readSessionCandidates, type CentralPolicy, type ProjectBundle, type ProjectDetail, type SessionCandidate } from "./coordination"
import { restartMessage } from "./team-read"
import { readUsageForecast, usageNumber, validReportPrice } from "./usage-read"
import { keepAwakeAnswer, readKeepAwakeStatus, type KeepAwakeState } from "./keep-awake"
import { machineUpdateAnswer, type MachineUpdateState } from "./update-state"
import { readSessionDefaults, type SessionDefaultsChange, type SessionDefaultsState } from "./session-defaults"
import { describeOutcome } from "./outcome"
import { readMonitoring, type Monitoring } from "./monitoring"
import { readSnapshot } from "./projection"
import { readTeamChildren, readTeamTask, readTeamShell, type TeamTaskView, type TeamShellView } from "./team-read"
import { ProjectReadError, readProjectContinuity, type ContinuityTarget } from "./project-continuity"
import type { RemoteRequestOutcome, RemoteTransportRequest } from "./transport"
import { reportKey, reportNeedsNewerConnector, settleUsageSection, unsupportedReportMessage, usageReportSlots, usageStageReportKey, type UsageOverview, type UsageProvider, type UsageQuota, type UsageReport, type UsageReportInput, type UsageSection, type UsageSectionName, type UsageStage, type UsageSummary } from "./ui/usage-model"

/** One device connection: a device switch, disconnect, or rejected credential starts a new generation. */
export type QueryScope = { readonly deviceID: string; readonly generation: number }

export type RemoteLink = {
  readonly request: (scope: QueryScope, operation: RemoteOperation, request?: RemoteTransportRequest) => Promise<RemoteRequestOutcome>
  readonly recoveries: () => number
  readonly inventoryRevision?: () => number
  readonly hasMatchingContract?: (scope: QueryScope) => boolean
  /** Settles true at the next recovery signal after `since`, or false when the scope ends first. */
  readonly recovered: (scope: QueryScope, since: number, signal?: AbortSignal, dashboard?: boolean) => Promise<boolean>
}

/** Reads ride the relay transport, not the browser network, so offline detection must not pause them. */
export const createRemoteQueryClient = () => new QueryClient({
  defaultOptions: { queries: { networkMode: "always", refetchOnWindowFocus: false, refetchOnReconnect: false }, mutations: { networkMode: "always" } },
})

const idleScope: QueryScope = { deviceID: "", generation: 0 }

function projectReadError(outcome: Exclude<RemoteRequestOutcome, { status: "ok" }>, label: string) {
  const code = outcome.status === "failed" ? outcome.error.code : undefined
  const clear = code !== undefined && !["timeout", "rate_limited", "service_unavailable", "internal_error", "agent_unavailable"].includes(code)
  const retry = code === "unknown_operation" || outcome.status === "unavailable" && outcome.reason === "connection-changed"
  return new ProjectReadError(describeOutcome(outcome, label), clear, retry)
}

export const remoteKeys = {
  root: ["remote"] as const,
  scope: (scope: QueryScope) => ["remote", scope.deviceID, scope.generation] as const,
  usage: (scope: QueryScope) => [...remoteKeys.scope(scope), "usage"] as const,
  usageProviders: (scope: QueryScope) => [...remoteKeys.usage(scope), "providers"] as const,
  usageSummary: (scope: QueryScope) => [...remoteKeys.usage(scope), "summary"] as const,
  usageForecast: (scope: QueryScope) => [...remoteKeys.usage(scope), "forecast", "backend"] as const,
  usageStage: (scope: QueryScope) => [...remoteKeys.usage(scope), "dashboard"] as const,
  usageReport: (scope: QueryScope, input: UsageReportInput) => [...remoteKeys.usage(scope), "report", reportKey(input)] as const,
  incident: (scope: QueryScope) => [...remoteKeys.scope(scope), "incident"] as const,
  incidentReport: (scope: QueryScope, input: RemoteIncidentReportInput) =>
    [...remoteKeys.incident(scope), "report", JSON.stringify({ group: input.group, from: input.from, to: input.to, offset: input.offset, limit: input.limit })] as const,
  incidentRecent: (scope: QueryScope, input: RemoteIncidentRecentInput) =>
    [...remoteKeys.incident(scope), "recent", JSON.stringify({ provider: input.provider, model: input.model, agent: input.agent, limit: input.limit })] as const,
  incidentGuidanceModel: (scope: QueryScope, input: RemoteIncidentGuidanceInput) =>
    [...remoteKeys.incident(scope), "guidance", input.provider, input.model] as const,
  incidentGuidance: (scope: QueryScope, input: IncidentGuidanceQueryInput) =>
    [...remoteKeys.incidentGuidanceModel(scope, input), input.sessionID ?? ""] as const,
  monitoring: (scope: QueryScope) => [...remoteKeys.scope(scope), "monitoring"] as const,
  keepAwake: (scope: QueryScope) => [...remoteKeys.scope(scope), "keepAwake"] as const,
  machineUpdate: (scope: QueryScope) => [...remoteKeys.scope(scope), "machineUpdate"] as const,
  sessionDefaults: (scope: QueryScope) => [...remoteKeys.scope(scope), "sessionDefaults"] as const,
  dots: (scope: QueryScope) => [...remoteKeys.scope(scope), "dots"] as const,
  workspaces: (scope: QueryScope) => [...remoteKeys.scope(scope), "workspaces"] as const,
  fsBrowse: (scope: QueryScope, directory: string, showHidden: boolean, includeFiles: boolean) =>
    [...remoteKeys.scope(scope), "fs-browse", directory, showHidden ? "hidden" : "visible", includeFiles ? "all" : "dirs"] as const,
  coordination: (scope: QueryScope) => [...remoteKeys.scope(scope), "coordination"] as const,
  projectWork: (scope: QueryScope, id: string) => [...remoteKeys.scope(scope), "project-work", id] as const,
  projectContinuities: (scope: QueryScope) => [...remoteKeys.scope(scope), "project-continuity"] as const,
  projectContinuity: (scope: QueryScope, target: ContinuityTarget) => [...remoteKeys.projectContinuities(scope), target.id, target.master.sessionID, target.revision, target.active] as const,
  swarmBoard: (scope: QueryScope, masterSessionID: string, groupID: string) => [...remoteKeys.scope(scope), "swarm-board", masterSessionID, groupID] as const,
  projectCandidates: (scope: QueryScope, search: string) => [...remoteKeys.scope(scope), "project-candidates", search] as const,
  childSnapshot: (scope: QueryScope, sessionID: string, revision: number) => [...remoteKeys.scope(scope), "child-snapshot", sessionID, revision] as const,
  childTeam: (scope: QueryScope, familyID: string, parentID: string, cursor?: string) => [...remoteKeys.scope(scope), "child-team", familyID, parentID, cursor ?? ""] as const,
}

export type CoordinationOverview = { readonly groups: readonly ProjectBundle[]; readonly central: CentralPolicy | undefined }
export type CoordinationOperation = "coordination.create" | "coordination.update" | "coordination.delete" | "coordination.attach" | "coordination.detach"
export type CoordinationFailure = { readonly reached: false; readonly message: string; readonly unconfirmed?: true }
export type CoordinationChange = { readonly reached: true; readonly project?: ProjectDetail } | CoordinationFailure

export type FsBrowseEntry = {
  readonly name: string
  readonly path: string
  readonly type: "directory" | "file"
  readonly size?: number
}

export type FsBrowseListing = {
  readonly directory: string
  readonly parent?: string
  readonly home: string
  readonly entries: readonly FsBrowseEntry[]
  readonly truncated: boolean
}

export type WorkspaceOpenInput =
  | { readonly directory: string; readonly create?: boolean }
  | { readonly parent: string; readonly name: string }

export type WorkspaceOpenOutcome =
  | { readonly reached: true; readonly workspace: RemoteWorkspaceInfo }
  | { readonly reached: false; readonly unconfirmed?: true; readonly unsupported?: true; readonly message: string }

export type IncidentGuidanceQueryInput = RemoteIncidentGuidanceInput & { readonly sessionID?: string }

type DashboardInput = RemoteUsageDashboardInput
type ReportChange = readonly [string, UsageSection<UsageReport> | undefined]
type DashboardView = {
  recoveredRevision?: number
  input: DashboardInput
  keys: string[]
  visible: boolean
  waiting: boolean
  trailing: boolean
  readonly flights: Set<{ readonly restore: () => void; readonly publication: boolean; readonly quiet: boolean; readonly supersededBy: (keys: readonly string[]) => boolean }>
}

const dashboardView = (): DashboardView => ({ input: {}, keys: [], visible: false, waiting: false, trailing: false, flights: new Set() })
const reportLimit = 32
const reportByteLimit = 2 * 1024 * 1024
const encoder = new TextEncoder()

function dashboardCache() {
  const main = dashboardView()
  const stats = dashboardView()
  const sizes = new Map<string, number>()
  const payloadBytes = new WeakMap<UsageReport, number>()
  let bytes = 1
  let lastBreakdown: string | undefined
  const weight = (key: string, section: UsageSection<UsageReport>) => {
    if (!section.data) return encoder.encode(JSON.stringify({ [key]: section })).byteLength - 1
    const payload = payloadBytes.get(section.data) ?? encoder.encode(JSON.stringify(section.data)).byteLength
    payloadBytes.set(section.data, payload)
    return encoder.encode(JSON.stringify({ [key]: { ...section, data: 0 } })).byteLength - 2 + payload
  }
  const touch = (key: string) => {
    const size = sizes.get(key)
    if (size === undefined) return
    sizes.delete(key)
    sizes.set(key, size)
  }
  const update = (reports: UsageStage["reports"], changes: readonly ReportChange[]) => {
    let next: Record<string, UsageSection<UsageReport>> | undefined
    for (const [key, section] of changes) {
      next ??= { ...reports }
      bytes -= sizes.get(key) ?? 0
      sizes.delete(key)
      if (section === undefined) {
        delete next[key]
        continue
      }
      next[key] = section
      const size = weight(key, section)
      sizes.set(key, size)
      bytes += size
    }
    const breakdown = main.keys.find((key) => key.startsWith("breakdown:"))
    const selected = breakdown && (next ?? reports)[breakdown]
    if (!main.visible || !breakdown || selected && selected.phase === "unsupported") lastBreakdown = undefined
    if (main.visible && selected && selected.data && selected.phase !== "unsupported") lastBreakdown = breakdown
    for (const [key, size] of sizes) {
      if (sizes.size <= reportLimit && bytes <= reportByteLimit) break
      if ((next ?? reports)[key]?.phase === "loading" || key === lastBreakdown || main.visible && main.keys.includes(key) || stats.visible && stats.keys.includes(key)) continue
      next ??= { ...reports }
      delete next[key]
      sizes.delete(key)
      bytes -= size
    }
    return next ?? reports
  }
  return { main, stats, update, touch, pending: new Map<string, Promise<void>>() }
}

export type UsageResult<T> = { readonly status: "ready"; readonly data: T } | { readonly status: "unsupported" }

export type UsageRead<T> = { readonly status: "idle" | "loading" | "ready" | "unsupported" | "error"; readonly data?: T; readonly message?: string }

type QueryView<T> = { readonly status: "pending" | "error" | "success"; readonly fetchStatus: "fetching" | "paused" | "idle"; readonly data: T | undefined; readonly error: Error | null }

/** Reading `data` of a pending Solid query suspends its nearest boundary, so every read helper settles the status first. */
export function usageRead<T>(query: QueryView<UsageResult<T>>): UsageRead<T> {
  if (query.status === "pending") return { status: query.fetchStatus === "fetching" ? "loading" : "idle" }
  const data = query.data?.status === "ready" ? query.data.data : undefined
  const kept = data === undefined ? {} : { data }
  if (query.fetchStatus === "fetching") return { status: "loading", ...kept }
  if (query.status === "error") return { status: "error", ...kept, message: query.error?.message ?? "Usage could not be loaded." }
  return query.data?.status === "unsupported" ? { status: "unsupported" } : { status: "ready", ...kept }
}

export function keepAwakeState(query: QueryView<KeepAwakeState>): KeepAwakeState {
  if (query.status === "pending") return { read: query.fetchStatus === "fetching" ? "loading" : "idle" }
  if (query.data?.read === "ready") return query.data
  if (query.fetchStatus === "fetching") return { read: "loading", ...(query.data?.change === undefined ? {} : { change: query.data.change }) }
  return query.data ?? { read: "idle" }
}

const isUnknown = (outcome: RemoteRequestOutcome) => (outcome.status === "failed" || outcome.status === "unknown") && outcome.error.code === "outcome_unknown"

export function createRemoteQueries(link: RemoteLink, client: QueryClient) {
  const refreshing = new Set<string>()
  const recoverUsage = async (scope: QueryScope, since: number, signal: AbortSignal, dashboard = false) => {
    const waiter = new AbortController()
    const cancel = () => waiter.abort()
    if (signal.aborted) return false
    signal.addEventListener("abort", cancel, { once: true })
    const fallback = Promise.withResolvers<boolean>()
    const timer = setTimeout(() => fallback.resolve(true), 1_000)
    return Promise.race([link.recovered(scope, since, waiter.signal, dashboard), fallback.promise]).finally(() => {
      clearTimeout(timer)
      signal.removeEventListener("abort", cancel)
      waiter.abort()
    })
  }
  /** A read whose one automatic retry after an unknown outcome also failed replays nothing until an explicit refresh; the failed query object carries the mark. */
  const exhausted = new WeakMap<object, Error>()

  const usageQuery = <T>(input: {
    readonly scope: QueryScope | undefined
    readonly enabled: boolean
    readonly key: (scope: QueryScope) => readonly unknown[]
    readonly operation: RemoteOperation
    readonly request: (refresh: boolean) => RemoteTransportRequest
    readonly read: (raw: unknown) => T | undefined
    readonly unsupported?: (outcome: RemoteRequestOutcome) => boolean
    readonly label: string
    readonly unreadable: string
  }) => {
    const scope = input.scope ?? idleScope
    const queryKey = input.key(scope)
    return queryOptions({
      queryKey,
      enabled: input.scope !== undefined && input.enabled,
      staleTime: 60_000,
      retry: false,
      queryFn: async ({ signal }): Promise<UsageResult<T>> => {
        const refresh = refreshing.delete(JSON.stringify(queryKey))
        const query = client.getQueryCache().find({ queryKey, exact: true })
        const failure = query === undefined ? undefined : exhausted.get(query)
        if (!refresh && failure !== undefined) throw failure
        if (query !== undefined) exhausted.delete(query)
        const since = link.recoveries()
        const usage = input.operation.startsWith("usage.") || input.operation.startsWith("providerUsage.")
        const withSignal = (request: RemoteTransportRequest) => usage ? { ...request, signal } : request
        let outcome = await link.request(scope, input.operation, withSignal(input.request(refresh)))
        for (let attempt = 1; attempt <= 3 && !signal.aborted && outcome.status === "unavailable" && (outcome.reason === "request-limit" || outcome.reason === "in-flight-limit"); attempt++) {
          await new Promise((resolve) => setTimeout(resolve, attempt * 1_000))
          outcome = await link.request(scope, input.operation, withSignal(input.request(refresh)))
        }
        if (usage && (signal.aborted || outcome.status === "unavailable" && outcome.reason === "cancelled")) {
          throw new Error(describeOutcome({ status: "unavailable", reason: "cancelled" }, input.label))
        }
        const timedOutAfterRecovery = usage && outcome.status === "failed" && outcome.error.code === "timeout" && link.recoveries() !== since
        const retried = isUnknown(outcome) || timedOutAfterRecovery
        if (retried) {
          const recovered = await (usage ? recoverUsage(scope, since, signal) : link.recovered(scope, since))
          if (!recovered || signal.aborted) throw new Error(describeOutcome({ status: "unavailable", reason: "cancelled" }, input.label))
          outcome = await link.request(scope, input.operation, withSignal(input.request(false)))
        }
        if (input.unsupported?.(outcome)) return { status: "unsupported" }
        const raw = outcome.status === "ok" && typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
        const data = input.read(raw)
        if (data !== undefined) return { status: "ready", data }
        const error = new Error(outcome.status === "ok" ? input.unreadable : outcome.status === "failed" && outcome.error.code === "service_unavailable" && input.operation === "providerUsage.list" ? "Provider quotas are not available on this machine right now." : describeOutcome(outcome, input.label))
        const failed = client.getQueryCache().find({ queryKey, exact: true })
        if (retried && failed !== undefined) exhausted.set(failed, error)
        throw error
      },
    })
  }

  const usageProviders = (scope: QueryScope | undefined, enabled: boolean) => usageQuery<readonly UsageProvider[]>({
    scope, enabled, key: remoteKeys.usageProviders, operation: "providerUsage.list",
    request: (refresh) => refresh ? { input: { refresh: true } } : {},
    read: readUsageProviders, label: "Usage", unreadable: "The device returned unreadable usage data.",
  })

  const usageSummary = (scope: QueryScope | undefined, enabled: boolean) => usageQuery<UsageSummary>({
    scope, enabled, key: remoteKeys.usageSummary, operation: "usage.get", request: () => ({}),
    read: readUsageMetrics, label: "Usage", unreadable: "The device returned unreadable usage data.",
  })

  const usageForecast = (scope: QueryScope | undefined, enabled: boolean) => usageQuery<RemoteUsageForecast>({
    scope, enabled, key: remoteKeys.usageForecast, operation: "providerUsage.forecast", request: () => ({ input: { localScope: "backend" } }),
    read: readUsageForecast, label: "Usage forecast", unreadable: "The device returned an unreadable usage forecast.",
  })

  const usageReport = (scope: QueryScope | undefined, enabled: boolean, report: UsageReportInput) => usageQuery<UsageReport>({
    scope, enabled: enabled && (report.limit === undefined || Number.isInteger(report.limit) && report.limit >= 1 && report.limit <= 200),
    key: (current) => remoteKeys.usageReport(current, report), operation: "usage.report", request: () => ({ input: report }),
    read: (raw) => readUsageReport(raw, report.group),
    unsupported: (outcome) => outcome.status === "failed" && reportNeedsNewerConnector(report) && outcome.error.code === "invalid_message",
    label: "Usage report", unreadable: "The device returned an unreadable usage report.",
  })

  const usageStage = (scope: QueryScope | undefined) => queryOptions<UsageStage>({
    queryKey: remoteKeys.usageStage(scope ?? idleScope), queryFn: skipToken, enabled: false, gcTime: Infinity,
  })
  const usageStageOwner = (options: ReturnType<typeof usageStage>) =>
    client.getQueryCache().build<UsageStage, Error, UsageStage, QueryKey>(client, options)

  const dashboards = new WeakMap<object, ReturnType<typeof dashboardCache>>()
  const usageReportKeys = (input: DashboardInput) => usageReportSlots.flatMap((slot) => {
    const report = input[slot]
    return report === undefined ? [] : [usageStageReportKey(slot, report)]
  })
  const dashboardFor = (owner: object) => {
    const stored = dashboards.get(owner)
    if (stored !== undefined) return stored
    const next = dashboardCache()
    dashboards.set(owner, next)
    return next
  }

  const selectUsageDashboardInput = (scope: QueryScope, input: DashboardInput, stats = false) => {
    const owner = usageStageOwner(usageStage(scope))
    const cache = dashboardFor(owner)
    const view = stats ? cache.stats : cache.main
    const keys = usageReportKeys(input)
    view.visible = true
    keys.forEach(cache.touch)
    if (keys.length === view.keys.length && keys.every((key, i) => view.keys[i] === key)) return false
    const superseded = view.waiting || view.trailing || [...view.flights].some((flight) => flight.publication)
    view.input = input
    view.recoveredRevision = undefined
    view.keys = keys
    view.waiting = false
    view.trailing = false
    const flights = [...view.flights].filter((flight) => flight.supersededBy(keys))
    flights.forEach((flight) => view.flights.delete(flight))
    flights.forEach((flight) => flight.restore())
    const current = owner.state.data
    if (current) {
      const reports = cache.update(current.reports, [])
      if (reports !== current.reports) owner.setData({ ...current, reports })
    }
    return superseded
  }

  const releaseUsageDashboard = (scope: QueryScope, stats: boolean) => {
    const owner = client.getQueryCache().find<UsageStage>({ queryKey: remoteKeys.usageStage(scope), exact: true })
    const cache = owner && dashboards.get(owner)
    if (!owner || !cache) return
    const view = stats ? cache.stats : cache.main
    view.visible = false
    view.trailing = false
    const current = owner.state.data
    if (!current) return
    const reports = cache.update(current.reports, [])
    if (reports !== current.reports) owner.setData({ ...current, reports })
  }

  const loadUsageDashboard = async (scope: QueryScope, input: DashboardInput, reason: "entry" | "filter" | "refresh" | "retry" | "settle" | "publication" | "stats" | "stats-publication" | "reconnect" | "reconcile", target?: UsageSectionName): Promise<void> => {
    const options = usageStage(scope)
    const owner = usageStageOwner(options)
    const active = () => client.getQueryCache().find({ queryKey: options.queryKey, exact: true }) === owner
    const cache = dashboardFor(owner)
    const stats = reason === "stats" || reason === "stats-publication"
    const view = stats ? cache.stats : cache.main
    const settling = reason === "settle" || reason === "reconcile"
    const published = reason === "publication" || reason === "stats-publication"
    if (!settling && reason !== "retry") selectUsageDashboardInput(scope, reason === "filter" ? { ...view.input, ...input } : input, stats)
    if ((settling || reason === "reconnect") && (view.flights.size > 0 || view.waiting)) return
    if ((reason === "settle" || published) && view.recoveredRevision !== undefined && view.recoveredRevision === link.inventoryRevision?.()) return
    if (reason !== "reconcile") view.recoveredRevision = undefined
    if (published && (view.flights.size > 0 || view.waiting)) {
      view.trailing = true
      return
    }
    const quiet = reason === "reconnect" && target === "quota"
    if (reason === "refresh" || reason === "retry" && (target === undefined || target === "quota")) {
      view.flights.forEach((flight) => {
        if (!flight.quiet) return
        view.flights.delete(flight)
        flight.restore()
      })
    }
    const current = owner.state.data ?? { reports: {} }
    const wants = (section: UsageSectionName, previous: UsageSection<unknown> | undefined) => {
      if (target !== undefined && section !== target || previous?.phase === "loading") return false
      if (settling) return previous?.phase === "preparing"
      return reason !== "filter" || previous?.data === undefined || previous.revision !== current.overview?.revision
    }
    const overview = !stats && (reason === "filter" ? !current.overview : wants("overview", current.overview))
    const quota = !stats && (reason === "filter" ? !current.quota : wants("quota", current.quota))
    const reports = usageReportSlots.flatMap((slot) => {
      const report = input[slot] ?? (reason === "filter" ? view.input[slot] : undefined)
      if (report === undefined || report.limit !== undefined && (!Number.isInteger(report.limit) || report.limit < 1 || report.limit > 200)) return []
      const key = usageStageReportKey(slot, report)
      if (!input[slot] && current.reports[key]) return []
      return wants(slot, current.reports[key]) ? [{ slot, key, report }] : []
    })
    if (!overview && !quota && reports.length === 0) return

    const refresh = reason === "refresh" || reason === "retry"
    const requestKey = JSON.stringify(reports.map(({ key }) => key))
    const pendingRead = settling ? cache.pending.get(requestKey) : undefined
    if (pendingRead !== undefined) {
      const selection = view.keys
      view.waiting = true
      await pendingRead
      if (!active() || view.keys !== selection) return
      view.waiting = false
      await loadUsageDashboard(scope, input, reason, target)
      return
    }
    const previousOverview = current.overview
    const previousQuota = current.quota
    const previousReports = reports.map(({ key }) => [key, current.reports[key]] as const)
    const controller = new AbortController()
    const flight = {
      quiet,
      publication: settling || published || reason === "entry" || reason === "refresh" || reason === "reconnect",
      supersededBy: (keys: readonly string[]) => reason !== "retry" || reports.some(({ key }) => !keys.includes(key)),
      restore: () => {
        controller.abort()
        const pending = owner.state.data!
        owner.setData({
          overview: overview ? previousOverview : pending.overview,
          quota: quota ? previousQuota : pending.quota,
          reports: cache.update(pending.reports, previousReports),
        })
      },
    }
    view.flights.add(flight)
    const finished = settling ? Promise.withResolvers<void>() : undefined
    if (finished) cache.pending.set(requestKey, finished.promise)

    const loading = <T>(previous: UsageSection<T> | undefined): UsageSection<T> => ({ ...previous, phase: "loading", message: undefined })
    owner.setData({
      overview: overview ? loading(current.overview) : current.overview,
      quota: quota && !quiet ? loading(current.quota) : current.quota,
      reports: cache.update(current.reports, previousReports.map(([key, section]) => [key, loading(section)])),
    })

    const request = Object.fromEntries(reports.map(({ slot, report }) => [slot, report]))
    const read = (refresh: boolean) => link.request(scope, "usage.dashboard", { input: { ...request, refresh }, signal: controller.signal })
    const revision = link.inventoryRevision?.()
    const since = link.recoveries() + (revision ?? 0)
    const deadline = Promise.withResolvers<RemoteRequestOutcome>()
    const timer = setTimeout(() => {
      deadline.resolve({ status: "failed", error: { code: "timeout", message: "The dashboard request timed out." } })
      controller.abort()
    }, 30_000)
    const requestDashboard = async () => {
      const first = await read(refresh)
      if (!isUnknown(first) || !view.flights.has(flight)) return first
      if (!await recoverUsage(scope, since, controller.signal, true) || controller.signal.aborted || !active() || !view.flights.has(flight)) return first
      const recovered = link.inventoryRevision?.()
      if (reason !== "filter" && reason !== "retry" && recovered !== revision) view.recoveredRevision = recovered
      return read(false)
    }
    const outcome = await Promise.race([requestDashboard(), deadline.promise])
      .catch((error: unknown): RemoteRequestOutcome => ({ status: "failed", error: { code: "internal_error", message: error instanceof Error ? error.message : "Usage could not be loaded." } }))
      .finally(() => clearTimeout(timer))
    if (finished) {
      cache.pending.delete(requestKey)
      finished.resolve()
    }
    if (!view.flights.delete(flight) || !active()) return

    const unreadable = { phase: "error", message: "The device returned unreadable usage data." } as const
    const raw = outcome.status === "ok" && usageRecord(outcome.value) ? outcome.value.data : undefined
    const failure = outcome.status === "ok" ? unreadable : ({ phase: "error", message: describeOutcome(outcome, "Usage") } as const)
    const unavailable = outcome.status === "failed" && outcome.error.code === "unknown_operation"
    const data = usageRecord(raw) && raw.status === "ready" && count(raw.asOf) && typeof raw.revision === "string" ? { value: raw, asOf: raw.asOf, revision: raw.revision } : undefined
    const common = unavailable ? { phase: "unsupported" } as const
      : usageRecord(raw) && raw.status === "preparing" ? { phase: "preparing", message: typeof raw.notice === "string" ? raw.notice : undefined } as const
      : usageRecord(raw) && raw.status === "error" && typeof raw.message === "string" ? { phase: "error", message: raw.message } as const
      : failure
    const pending = owner.state.data!
    const publication = settling && data !== undefined
    const base = data === undefined ? common : ((overview || publication) && readUsageOverview(data.value)) || unreadable
    const readQuota = (quota || publication) && data !== undefined ? readDashboardQuota(data.value.quota) : undefined
    const nextQuota = data === undefined ? common : readQuota === undefined ? unreadable
      : readQuota.status === "preparing" ? { phase: "preparing" } as const
      : readQuota.status === "error" ? { phase: "error", message: readQuota.message } as const
      : { phase: "ready", asOf: readQuota.forecast.asOf, data: readQuota } as const
    const olderBatch = data !== undefined && pending.overview?.asOf !== undefined &&
      data.asOf < pending.overview.asOf && data.revision !== pending.overview.revision
    const updates = reports.map(({ slot, key, report }) => {
      if (olderBatch && pending.reports[key]?.data !== undefined)
        return [key, settleUsageSection(pending.reports[key], { phase: "preparing" })] as const
      const value = data === undefined ? undefined : readUsageReport(data.value[slot], report.group)
      const result = outcome.status === "failed" && outcome.error.code === "invalid_message" && reportNeedsNewerConnector(report)
        ? { phase: "unsupported", message: unsupportedReportMessage(report) } as const
        : data === undefined ? common : data.value[slot] === undefined ? { phase: "preparing" } as const : value === undefined ? unreadable : { phase: "ready", asOf: data.asOf, revision: data.revision, data: value } as const
      return [key, settleUsageSection(pending.reports[key], result)] as const
    })
    const revoked = outcome.status === "failed" && ["unauthorized", "forbidden", "telemetry_disabled"].includes(outcome.error.code)
    const nextOverview: UsageSection<UsageOverview> | undefined = revoked ? failure : overview || (publication && base.phase === "ready" && pending.overview?.phase !== "loading")
      ? settleUsageSection(pending.overview, base) : pending.overview
    const stale = publication && nextOverview?.revision !== pending.overview?.revision ? usageReportSlots.flatMap((slot) => {
      const report = input[slot]
      if (!report || reports.some((item) => item.slot === slot)) return []
      const key = usageStageReportKey(slot, report)
      const previous = pending.reports[key]
      return previous?.phase === "ready" && previous.revision !== nextOverview?.revision ? [{ slot, key, report, previous }] : []
    }) : []
    owner.setData({
      overview: nextOverview,
      quota: quota || (publication && readQuota !== undefined && pending.quota?.phase !== "loading")
        ? settleUsageSection<UsageQuota>(pending.quota, nextQuota) : pending.quota,
      reports: cache.update(pending.reports, [...updates, ...stale.map(({ key, previous }) => [key, { ...previous, phase: "preparing" }] as const)]),
    })
    if (view.trailing && view.flights.size === 0) {
      view.trailing = false
      await loadUsageDashboard(scope, view.input, stats ? "stats-publication" : "publication")
    } else if (stale.length > 0) await loadUsageDashboard(scope, Object.fromEntries(stale.map(({ slot, report }) => [slot, report])), "reconcile")
  }

  const unsupportedIncident = (outcome: RemoteRequestOutcome) => outcome.status === "failed" && outcome.error.code === "unknown_operation"

  const incidentReport = (scope: QueryScope | undefined, enabled: boolean, input: RemoteIncidentReportInput) => usageQuery<RemoteIncidentReport["data"]>({
    scope, enabled: enabled && validIncidentReport(input), key: (current) => remoteKeys.incidentReport(current, input),
    operation: "incident.report", request: () => ({ input: reportInput(input) }),
    read: (raw) => readIncidentReport(raw, input.group),
    unsupported: unsupportedIncident, label: "Incident report", unreadable: "The device returned an unreadable incident report.",
  })

  const incidentRecent = (scope: QueryScope | undefined, enabled: boolean, input: RemoteIncidentRecentInput) => usageQuery<RemoteIncidentRecent["data"]>({
    scope, enabled: enabled && validIncidentRecent(input), key: (current) => remoteKeys.incidentRecent(current, input),
    operation: "incident.recent", request: () => ({ input: recentInput(input) }),
    read: readIncidentRecent,
    unsupported: unsupportedIncident, label: "Recent incidents", unreadable: "The device returned unreadable incident data.",
  })

  const incidentGuidance = (scope: QueryScope | undefined, enabled: boolean, input: IncidentGuidanceQueryInput) => usageQuery<RemoteIncidentGuidance["data"]>({
    scope, enabled: enabled && validModelPair(input) && (input.sessionID === undefined || input.sessionID.length > 0),
    key: (current) => remoteKeys.incidentGuidance(current, input),
    operation: "incident.guidance.get", request: () => guidanceRequest(input),
    read: readIncidentGuidance,
    unsupported: unsupportedIncident, label: "Model guidance", unreadable: "The device returned unreadable model guidance.",
  })

  const clearIncidentGuidance = async (scope: QueryScope, input: IncidentGuidanceQueryInput): Promise<RemoteIncidentGuidance["data"]> => {
    const outcome = await link.request(scope, "incident.guidance.clear", guidanceRequest(input))
    if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Clear model guidance"))
    const guidance = readIncidentGuidance(typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined)
    if (guidance === undefined) throw new Error("The device returned unreadable model guidance.")
    await client.invalidateQueries({ queryKey: remoteKeys.incidentGuidanceModel(scope, input) }, { cancelRefetch: false })
    return guidance
  }

  /** Explicit refresh or retry: the next read of each key sends any refresh flag, skips an exhausted error, and replaces a read in flight. */
  const refetchFresh = async (keys: readonly (readonly unknown[])[]) => {
    keys.forEach((key) => refreshing.add(JSON.stringify(key)))
    await Promise.all(keys.map((queryKey) => client.refetchQueries({ queryKey, type: "all" })))
  }

  const rereadUsage = async (scope: QueryScope) => {
    await Promise.all(
      [remoteKeys.usageSummary(scope), remoteKeys.usageForecast(scope), remoteKeys.usageProviders(scope)]
        .map((queryKey) => client.refetchQueries({ queryKey, type: "all" }, { cancelRefetch: false })),
    )
  }

  const refreshUsage = async (scope: QueryScope) => {
    await Promise.all([
      refetchFresh([remoteKeys.usageSummary(scope), remoteKeys.usageForecast(scope)]),
      refetchFresh([remoteKeys.usageProviders(scope)]).then(() => refetchFresh([remoteKeys.usageForecast(scope)])),
    ])
  }

  const retryUsageReport = (scope: QueryScope, input: UsageReportInput) => refetchFresh([remoteKeys.usageReport(scope, input)])
  const retryIncidentReport = (scope: QueryScope, input: RemoteIncidentReportInput) => refetchFresh([remoteKeys.incidentReport(scope, input)])
  const retryIncidentRecent = (scope: QueryScope, input: RemoteIncidentRecentInput) => refetchFresh([remoteKeys.incidentRecent(scope, input)])
  const retryIncidentGuidance = (scope: QueryScope, input: IncidentGuidanceQueryInput) => refetchFresh([remoteKeys.incidentGuidance(scope, input)])

  const monitoring = (scope: QueryScope | undefined, enabled: boolean) => {
    const current = scope ?? idleScope
    return queryOptions({
      queryKey: remoteKeys.monitoring(current), enabled: scope !== undefined && enabled,
      staleTime: 60_000, refetchOnMount: "always", retry: false,
      queryFn: async (): Promise<UsageResult<Monitoring>> => {
        const outcome = await link.request(current, "monitoring.get", { timeoutMs: 5_000 })
        if (outcome.status === "failed" && outcome.error.code === "unknown_operation") return { status: "unsupported" }
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Monitoring"))
        const data = readMonitoring(typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined)
        if (data === undefined) throw new Error("The machine returned unreadable monitoring data.")
        return { status: "ready", data }
      },
    })
  }

  const sessionDefaults = (scope: QueryScope | undefined, enabled: boolean) => {
    const current = scope ?? idleScope
    const queryKey = remoteKeys.sessionDefaults(current)
    return queryOptions({
      queryKey,
      enabled: scope !== undefined && enabled,
      staleTime: 15_000,
      refetchOnMount: "always",
      retry: false,
      queryFn: async (): Promise<SessionDefaultsState> => {
        const prior = client.getQueryData<SessionDefaultsState>(queryKey)
        if (prior?.sending) return prior
        const outcome = await link.request(current, "autonomyDefaults.get", { input: { includeExecution: true }, timeoutMs: 5_000 })
        const defaults = outcome.status === "ok" ? readSessionDefaults(outcome.value) : undefined
        if (defaults) return { read: "ready", defaults, ...(prior?.message ? { message: prior.message } : {}) }
        return {
          read: "failed",
          message: outcome.status === "ok" ? "The machine returned unreadable defaults." : describeOutcome(outcome, "Workspace defaults"),
        }
      },
    })
  }

  const sessionDefaultsMutation = (scope: QueryScope | undefined) => {
    const current = scope ?? idleScope
    const queryKey = remoteKeys.sessionDefaults(current)
    return {
      mutationKey: [...queryKey, "set"] as const,
      mutationFn: async (change: SessionDefaultsChange): Promise<{ readonly reload: boolean }> => {
        const prior = client.getQueryData<SessionDefaultsState>(queryKey)
        const defaults = prior?.defaults
        if (!defaults || prior.sending) return { reload: false }
        await client.cancelQueries({ queryKey })
        client.setQueryData<SessionDefaultsState>(queryKey, { read: "ready", defaults, sending: change })
        const outcome = await link.request(current, "autonomyDefaults.set", { input: { ...change, includeExecution: true } })
        if (client.getQueryData(queryKey) === undefined) return { reload: false }
        const saved = outcome.status === "ok" ? readSessionDefaults(outcome.value) : undefined
        client.setQueryData<SessionDefaultsState>(queryKey, saved
          ? { read: "ready", defaults: saved }
          : {
              read: "ready",
              defaults,
              message: outcome.status === "ok" || outcome.status === "unknown"
                ? "The change is unconfirmed. The switch shows what the machine reports; nothing was sent again."
                : describeOutcome(outcome, "Workspace defaults"),
            })
        return { reload: !saved && (outcome.status === "ok" || outcome.status === "unknown") }
      },
      onSettled: async (result: { readonly reload: boolean } | undefined) => {
        if (result?.reload) await client.invalidateQueries({ queryKey }, { cancelRefetch: false })
      },
    }
  }

  const keepAwake = (scope: QueryScope | undefined, enabled: boolean) => {
    const current = scope ?? idleScope
    const queryKey = remoteKeys.keepAwake(current)
    return queryOptions({
      queryKey,
      enabled: scope !== undefined && enabled,
      staleTime: 15_000,
      refetchOnMount: "always",
      retry: false,
      queryFn: async (): Promise<KeepAwakeState> => {
        const prior = client.getQueryData<KeepAwakeState>(queryKey)
        if (prior?.change?.state === "sending") return prior
        const outcome = await link.request(current, "keepAwake.get", { timeoutMs: 5_000 })
        return keepAwakeAnswer(outcome, prior?.change?.state === "unknown" ? { change: prior.change } : {})
      },
    })
  }

  const machineUpdate = (scope: QueryScope | undefined, enabled: boolean) => {
    const current = scope ?? idleScope
    return queryOptions({
      queryKey: remoteKeys.machineUpdate(current),
      enabled: scope !== undefined && enabled,
      staleTime: 0,
      refetchOnMount: "always",
      retry: false,
      queryFn: async (): Promise<MachineUpdateState> =>
        machineUpdateAnswer(await link.request(current, "update.get", { timeoutMs: 5_000 })),
    })
  }

  const keepAwakeMutation = (scope: QueryScope | undefined) => {
    const current = scope ?? idleScope
    const queryKey = remoteKeys.keepAwake(current)
    return {
      mutationKey: [...queryKey, "set"] as const,
      mutationFn: async (enabled: boolean): Promise<{ readonly reached: boolean; readonly reload: boolean }> => {
        const prior = client.getQueryData<KeepAwakeState>(queryKey)
        if (prior?.read !== "ready" || prior.status === undefined || prior.status.state === "unsupported" || prior.change?.state === "sending")
          return { reached: false, reload: false }
        const status = prior.status
        await client.cancelQueries({ queryKey })
        client.setQueryData<KeepAwakeState>(queryKey, { read: "ready", status, change: { state: "sending", enabled } })
        const outcome = await link.request(current, "keepAwake.set", { input: { enabled } })
        if (client.getQueryData(queryKey) === undefined) return { reached: false, reload: false }
        const write = (next: KeepAwakeState) => client.setQueryData<KeepAwakeState>(queryKey, next)
        const unconfirmed = (message: string) => write({ read: "ready", status, change: { state: "unknown", enabled, message } })
        const verb = enabled ? "on" : "off"
        if (outcome.status === "ok") {
          const answered = readKeepAwakeStatus(outcome.value)
          if (answered === undefined) {
            unconfirmed(`The machine answered unreadably, so the result of turning it ${verb} is unconfirmed. The state shown is what it last reported.`)
            return { reached: false, reload: true }
          }
          const heldByDefer = !enabled && answered.state === "on" && answered.deferHold === true
          const reached = answered.manual === undefined
            ? heldByDefer || answered.state === (enabled ? "on" : "off")
            : answered.manual === enabled
          const mismatch = (answered.state === "on" || answered.state === "off") && !reached
          write({
            read: "ready",
            status: answered,
            ...(mismatch
              ? {
                  change: {
                    state: "failed" as const,
                    enabled,
                  message: answered.manual === undefined
                    ? `The machine reports it is ${answered.state === "on" ? "On" : "Off"}.`
                    : `The machine reports its manual preference is ${answered.manual ? "On" : "Off"}.`,
                  },
                }
              : {}),
          })
          return { reached, reload: false }
        }
        if (outcome.status === "unknown") {
          unconfirmed(`The result of turning it ${verb} is unconfirmed. The state shown is what the machine reports now; nothing was sent again.`)
          return { reached: false, reload: true }
        }
        write({ read: "ready", status, change: { state: "failed", enabled, message: describeOutcome(outcome, "Keep machine awake") } })
        return { reached: false, reload: false }
      },
      onSettled: async (result: { readonly reload: boolean } | undefined) => {
        if (result?.reload) await client.invalidateQueries({ queryKey }, { cancelRefetch: false })
      },
    }
  }

  const toggleKeepAwake = async (scope: QueryScope): Promise<{ readonly reached: boolean; readonly message?: string }> => {
    const state = await client.fetchQuery(keepAwake(scope, true))
    if (state.read !== "ready" || state.status === undefined) return { reached: false, message: state.message ?? "Keep machine awake could not be read." }
    if (state.status.state === "unsupported") return { reached: false, message: state.status.message ?? "This machine cannot be kept awake from YCoding." }
    const mutation = keepAwakeMutation(scope)
    const result = await mutation.mutationFn(!(state.status.manual ?? state.status.state === "on"))
    await mutation.onSettled(result)
    return { reached: result.reached }
  }

  const workspaces = (scope: QueryScope | undefined, enabled: boolean) => {
    const current = scope ?? idleScope
    return queryOptions({
      queryKey: remoteKeys.workspaces(current),
      enabled: scope !== undefined && enabled,
      staleTime: 60_000,
      retry: false,
      queryFn: async (): Promise<readonly RemoteWorkspaceInfo[]> => {
        const outcome = await link.request(current, "workspace.list")
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Workspaces"))
        const listed = readWorkspaces(outcome.value)
        if (listed === undefined) throw new Error("The device returned an unreadable workspace list.")
        return listed
      },
    })
  }

  const browseDirectory = (
    scope: QueryScope | undefined,
    enabled: boolean,
    options: { readonly directory?: string; readonly showHidden?: boolean; readonly includeFiles?: boolean },
  ) => {
    const current = scope ?? idleScope
    const directory = options.directory?.trim() ?? ""
    const showHidden = options.showHidden === true
    const includeFiles = options.includeFiles !== false
    return queryOptions({
      queryKey: remoteKeys.fsBrowse(current, directory, showHidden, includeFiles),
      enabled: scope !== undefined && enabled,
      staleTime: 5_000,
      retry: false,
      queryFn: async (): Promise<FsBrowseListing> => {
        const input: Record<string, unknown> = { showHidden, includeFiles }
        if (directory.length > 0) input.directory = directory
        const outcome = await link.request(current, "fs.browse", { input, timeoutMs: 10_000 })
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Folder browser"))
        const listing = readFsBrowse(outcome.value)
        if (listing === undefined) throw new Error("The device returned an unreadable directory listing.")
        return listing
      },
    })
  }

  const openWorkspace = async (scope: QueryScope, input: WorkspaceOpenInput): Promise<WorkspaceOpenOutcome> => {
    const outcome = await link.request(scope, "workspace.open", { input, timeoutMs: 15_000 })
    if (outcome.status === "ok") {
      const opened = readOpenedWorkspace(outcome.value)
      if (!opened) return { reached: false, message: "The device returned an unreadable workspace." }
      const queryKey = remoteKeys.workspaces(scope)
      if (client.getQueryData(queryKey) === undefined) {
        await client.invalidateQueries({ queryKey, exact: true })
      } else {
        await client.cancelQueries({ queryKey, exact: true })
        client.setQueryData<readonly RemoteWorkspaceInfo[]>(queryKey, current => {
          if (!current) return undefined
          if (!current.some(item => item.id === opened.id)) return [...current, opened]
          return current.map(item => item.id === opened.id ? opened : item)
        })
      }
      return { reached: true, workspace: opened }
    }
    if (outcome.status === "unknown") {
      await client.invalidateQueries({ queryKey: remoteKeys.workspaces(scope) }).catch(() => undefined)
      return { reached: false, unconfirmed: true, message: `${describeOutcome(outcome, "Open folder")}. Refresh workspaces before trying again.` }
    }
    const unsupported = outcome.status === "failed" && outcome.error.code === "unknown_operation"
    return { reached: false, ...(unsupported ? { unsupported: true } : {}), message: describeOutcome(outcome, "Open folder") }
  }

  const unreadable = new Error("The device returned an unreadable project answer.")
  const coordination = (scope: QueryScope | undefined, enabled: boolean) => {
    const current = scope ?? idleScope
    return queryOptions({
      queryKey: remoteKeys.coordination(current),
      enabled: scope !== undefined && enabled,
      staleTime: 15_000,
      refetchOnMount: "always",
      retry: false,
      queryFn: async (): Promise<CoordinationOverview> => {
        const listed = await link.request(current, "coordination.list", { timeoutMs: 10_000 })
        if (listed.status !== "ok") throw projectReadError(listed, "Projects")
        const summaries = readProjects(listed.value)
        if (summaries === undefined) throw unreadable
        const groups: ProjectBundle[] = []
        for (let start = 0; start < summaries.length; start += 3) {
          groups.push(...await Promise.all(summaries.slice(start, start + 3).map(async (summary) => {
            const outcome = await link.request(current, "coordination.get", { input: { groupID: summary.id }, timeoutMs: 10_000 })
            if (outcome.status !== "ok") throw projectReadError(outcome, "Projects")
            const detail = readProject(outcome.value)
            if (detail === undefined || detail.id !== summary.id) throw unreadable
            return { summary, detail }
          })))
        }
        const settings = await link.request(current, "coordination.settings", { timeoutMs: 10_000 })
        return { groups, central: settings.status === "ok" ? readCentralPolicy(settings.value) : undefined }
      },
    })
  }

  const refreshCoordination = (scope: QueryScope) => refetchFresh([remoteKeys.coordination(scope)])

  const projectShells = async (scope: QueryScope, roots: readonly string[], rootID: string, signal?: AbortSignal) => {
    const result = await link.request(scope, "session.team.shell.list", { sessionID: rootID, signal })
    if (result.status !== "ok") throw new Error(describeOutcome(result, "Project shells"))
    const value = result.value
    if (!value || typeof value !== "object" || Reflect.get(value, "truncated") === true) throw new Error("The machine did not return every Project shell.")
    const rows = Reflect.get(value, "data")
    if (!Array.isArray(rows)) throw unreadable
    const shells = new Map<string, TeamShellView>()
    for (const row of rows) {
      const shell = readTeamShell(row)
      if (!shell || !shell.id || !shell.ownerID || shells.has(shell.id) || roots.includes(shell.ownerID) && shell.ownerID !== rootID) throw unreadable
      shells.set(shell.id, shell)
    }
    return [...shells.values()]
  }

  const projectFamilies = async (scope: QueryScope, project: ProjectDetail, signal?: AbortSignal) => {
    const roots = [project.master, ...project.members].map(member => member.sessionID)
    if (new Set(roots).size !== roots.length) throw unreadable
    const children = async (rootID: string) => {
      const tasks = new Map<string, TeamTaskView>()
      const cursors = new Set<string>()
      let cursor: string | undefined
      do {
        const result = await link.request(scope, "session.subagent.list", { sessionID: rootID, signal, ...(cursor ? { input: { cursor } } : {}) })
        if (result.status !== "ok") throw new Error(describeOutcome(result, "Project subagents"))
        const page = readTeamChildren(result.value && typeof result.value === "object" ? Reflect.get(result.value, "data") : undefined, rootID)
        if (!page || page.next && cursors.has(page.next)) throw unreadable
        for (const task of page.tasks) {
          if (tasks.has(task.sessionID) || roots.includes(task.sessionID)) throw unreadable
          tasks.set(task.sessionID, task)
        }
        cursor = page.next
        if (cursor) cursors.add(cursor)
      } while (cursor)
      return [...tasks.values()]
    }
    const read = async (rootID: string) => {
      const [tasks, shells] = await Promise.all([children(rootID), projectShells(scope, roots, rootID, signal)])
      return { rootID, tasks, shells }
    }
    const families: Awaited<ReturnType<typeof read>>[] = []
    for (let i = 0; i < roots.length; i += 3) families.push(...await Promise.all(roots.slice(i, i + 3).map(read)))
    return families
  }

  const projectWork = (scope: QueryScope | undefined, project: ProjectDetail, enabled: boolean) => {
    const current = scope ?? idleScope
    return queryOptions({
      queryKey: [...remoteKeys.projectWork(current, project.id), project.revision],
      enabled: !!scope && enabled,
      retry: false,
      queryFn: async ({ signal }) => {
        const families = await projectFamilies(current, project, signal)
        const receipt = client.getQueryData<readonly string[]>([...remoteKeys.projectWork(current, project.id), project.revision, "stopped"])
        return { families, restartable: !!receipt?.length }
      },
    })
  }

  const projectCommands = new Set<string>()
  const controlProjectTasks = async (scope: QueryScope, groupID: string, revision: number, intent: "stop" | "restart" | "remove") => {
    const action = intent === "remove" ? "stop" : intent
    const workKey = [...remoteKeys.projectWork(scope, groupID), revision] as const
    const key = [...workKey, "stopped"] as const
    const command = JSON.stringify(key)
    const failed = (message: string) => ({ status: "failed" as const, message })
    if (projectCommands.has(command)) return failed("A Project action is already pending.")
    projectCommands.add(command)
    const verify = async () => {
      const result = await link.request(scope, "coordination.get", { input: { groupID } })
      if (result.status !== "ok") throw new Error(describeOutcome(result, "Project membership"))
      const project = readProject(result.value)
      if (project?.id !== groupID || project.revision !== revision) throw new Error("Project membership changed. Refresh before trying again.")
      return project
    }
    const run = async () => {
      const project = await verify()
      const families = await projectFamilies(scope, project)
      if (families.some(family => family.tasks.some(task => task.state === "paused"))) return failed("A Project task is paused. Resolve it on the machine first.")
      const stopped = new Set(client.getQueryData<readonly string[]>(key))
      const targets = families.flatMap(({ rootID, tasks, shells }) => [
        ...tasks.map(task => ({ rootID, id: task.sessionID, kind: "task" as const, status: task.state, revision: task.revision, stamp: JSON.stringify([rootID, task.sessionID, task.startedAt]) })),
        ...shells.map(shell => ({ rootID, id: shell.id, kind: "shell" as const, status: shell.status, revision: 0, stamp: JSON.stringify([rootID, shell.id, shell.ownerID, shell.startedAt]) })),
      ]).filter(row => action === "restart" ? stopped.has(row.stamp) : ["starting", "running", "waiting", "supervising"].includes(row.status))
      if (action === "restart") for (const row of targets.filter(row => row.kind === "task" && ["starting", "running", "waiting", "supervising"].includes(row.status))) {
        stopped.delete(row.stamp)
        targets.splice(targets.indexOf(row), 1)
      }
      if (action === "restart" && (!targets.length || targets.length !== stopped.size || targets.some(row => row.kind === "task" ? row.status !== "cancelled" : row.status !== "killed"))) return failed("Only the tasks stopped together in this Project can restart. Refresh their status first.")
      if (action === "stop" && families.some(f => f.tasks.some(task => task.state === "cancelling"))) return failed("A task is still stopping. Check the Project again before removing it.")
      await verify()
      const results = await Promise.all(targets.map(async row => {
        const result = row.kind === "shell"
          ? await link.request(scope, "session.team.shell.control", { sessionID: row.rootID, input: { shellID: row.id, action } })
          : action === "stop" ? await link.request(scope, "session.subagent.cancel", { sessionID: row.rootID, input: { childID: row.id } })
          : await link.request(scope, "session.subagent.message", { sessionID: row.rootID, input: restartMessage(row.id, row.revision) })
        if (result.status !== "ok") return describeOutcome(result, row.id)
        const reply = result.value && typeof result.value === "object" ? result.value : undefined
        if (row.kind === "task") {
          const task = readTeamTask(reply && Reflect.get(reply, "data"))
          if (task?.sessionID !== row.id || task.parentID !== row.rootID) return `Unconfirmed subagent: ${row.id}`
        } else if (action === "restart") {
          const next = reply && Reflect.get(reply, "shellID")
          if (typeof next !== "string" || !next.startsWith("sh_") || next === row.id) return `Unconfirmed shell restart: ${row.id}`
        }
        if (action === "stop") stopped.add(row.stamp)
        if (action === "restart") stopped.delete(row.stamp)
        return undefined
      }))
      client.setQueryData(key, [...stopped])
      const errors = results.filter(Boolean)
      if (errors.length) return failed(errors.join("; "))
      if (intent !== "remove" && targets.every(row => row.kind === "shell")) {
        const query = client.getQueryCache().find({ queryKey: workKey, exact: true })
        if (query?.isActive() && query.state.fetchStatus === "idle") {
          const publication = query.state
          const roots = families.map(family => family.rootID)
          const affected = new Set(targets.map(row => row.rootID))
          const refreshed = await Promise.all(families.map(async family => affected.has(family.rootID)
            ? { ...family, shells: await projectShells(scope, roots, family.rootID) } : family)).catch(() => undefined)
          if (refreshed && query.state === publication && query.isActive()) {
            client.setQueryData(workKey, { families: refreshed, restartable: stopped.size > 0 })
            return { status: "ok" as const, refreshed: true }
          }
        }
      }
      return { status: "ok" as const }
    }
    const outcome = await run().catch((error: unknown) => failed(error instanceof Error ? error.message : "Project status could not be confirmed."))
    projectCommands.delete(command)
    if ("refreshed" in outcome && outcome.refreshed) return { status: "ok" as const }
    const removed = intent === "remove" && outcome.status === "ok"
    void client.invalidateQueries({ queryKey: remoteKeys.projectWork(scope, groupID), refetchType: removed ? "none" : "active" })
    return outcome
  }

  const projectContinuity = (scope: QueryScope | undefined, enabled: boolean, target: ContinuityTarget) => {
    const current = scope ?? idleScope
    return queryOptions<CoordinationContinuity>({
      queryKey: remoteKeys.projectContinuity(current, target),
      enabled: scope !== undefined && enabled ? (query) => !(query.state.error instanceof ProjectReadError && query.state.error.requiresRetry) : false,
      retry: false,
      refetchOnMount: "always",
      queryFn: async ({ signal }) => {
        const outcome = await link.request(current, "coordination.continuity", { input: { groupID: target.id }, timeoutMs: 10_000, signal })
        if (outcome.status !== "ok") throw projectReadError(outcome, "Project publication")
        const snapshot = readProjectContinuity(outcome.value, target)
        if (snapshot === undefined) throw new ProjectReadError("Project publication is unreadable or belongs to a different Project revision. Refresh Projects to confirm the current Master and Project state.", true)
        return snapshot
      },
    })
  }

  const swarmBoard = (scope: QueryScope | undefined, enabled: boolean, masterSessionID: string, groupID: string) => {
    const current = scope ?? idleScope
    return queryOptions({
      queryKey: remoteKeys.swarmBoard(current, masterSessionID, groupID),
      enabled: scope !== undefined && enabled,
      retry: false,
      queryFn: async ({ signal }) => {
        const outcome = await link.request(current, "coordination.board", { input: { groupID }, timeoutMs: 10_000, signal })
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Swarm Board"))
        const value = outcome.value
        const board = (typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined) as CoordinationBoard | undefined
        if (board?.groupID !== groupID || !board.nodes.some((node) => node.role === "master" && node.sessionID === masterSessionID))
          throw new Error("The device returned a Board for a different Project or Master Session.")
        return board
      },
    })
  }

  const projectBundle = (detail: ProjectDetail): ProjectBundle => ({
    detail,
    summary: {
      id: detail.id,
      name: detail.name,
      revision: detail.revision,
      active: detail.active,
      ...(detail.pausedReason === undefined ? {} : { pausedReason: detail.pausedReason }),
      masterSessionID: detail.master.sessionID,
      memberCount: detail.members.length,
      settings: detail.settings,
      created: detail.created,
      updated: detail.updated,
    },
  })

  const mergeCreatedProject = (current: CoordinationOverview | undefined, created: ProjectDetail): CoordinationOverview => {
    const bundle = projectBundle(created)
    const groups = current?.groups ?? []
    const index = groups.findIndex((item) => item.detail.id === created.id)
    if (index === -1) return { groups: [...groups, bundle], central: current?.central }
    const existing = groups[index]
    if (current !== undefined && existing !== undefined && existing.detail.revision >= created.revision) return current
    return { groups: groups.map((item, position) => position === index ? bundle : item), central: current?.central }
  }

  const settleCoordination = async (
    scope: QueryScope,
    outcome: RemoteRequestOutcome,
    isCurrent?: () => boolean,
  ): Promise<CoordinationChange> => {
    const reread = () => isCurrent !== undefined && !isCurrent()
      ? Promise.resolve(undefined)
      : client.refetchQueries({ queryKey: remoteKeys.coordination(scope), type: "all" }).catch(() => undefined)
    if (outcome.status === "ok") {
      await reread()
      return { reached: true }
    }
    if (outcome.status === "unknown") {
      await reread()
      return { reached: false, unconfirmed: true, message: `${describeOutcome(outcome, "Projects")}. The result is unconfirmed and was not sent again; the list below shows what the machine reports now.` }
    }
    if (outcome.status === "failed") await reread()
    return { reached: false, message: describeOutcome(outcome, "Projects") }
  }

  const changeCoordination = async (
    scope: QueryScope,
    operation: CoordinationOperation,
    input: Readonly<Record<string, unknown>>,
    isCurrent?: () => boolean,
  ): Promise<CoordinationChange> => {
    const outcome = await link.request(scope, operation, { input })
    if (operation !== "coordination.create" || outcome.status !== "ok") return settleCoordination(scope, outcome, isCurrent)
    const expectedMaster = typeof input.masterSessionID === "string" && input.masterSessionID.length > 0 ? input.masterSessionID : undefined
    const created = readProject(outcome.value)
    const queryKey = remoteKeys.coordination(scope)
    const reread = () => isCurrent !== undefined && !isCurrent()
      ? Promise.resolve(undefined)
      : client.refetchQueries({ queryKey, type: "all" }).catch(() => undefined)
    if (created === undefined || expectedMaster === undefined || created.master.sessionID !== expectedMaster) {
      await reread()
      return { reached: false, message: "The device returned an unreadable or mismatched Project. Check Projects before trying again." }
    }
    if (isCurrent !== undefined && !isCurrent()) return { reached: true, project: created }
    await client.cancelQueries({ queryKey, exact: true })
    if (isCurrent !== undefined && !isCurrent()) return { reached: true, project: created }
    client.setQueryData<CoordinationOverview>(queryKey, (current) => mergeCreatedProject(current, created))
    await reread()
    if (isCurrent !== undefined && !isCurrent()) return { reached: true, project: created }
    const settled = client.getQueryState<CoordinationOverview>(queryKey)
    if (settled === undefined || (settled.status === "success" && !settled.data?.groups.some((item) => item.detail.id === created.id && item.detail.revision >= created.revision))) {
      client.setQueryData<CoordinationOverview>(queryKey, (current) => mergeCreatedProject(current, created))
    }
    return { reached: true, project: created }
  }

  const deleteProjectSession = async (scope: QueryScope, sessionID: string): Promise<CoordinationChange> => {
    const key = JSON.stringify([scope.deviceID, scope.generation, "session.remove", sessionID])
    if (projectCommands.has(key)) return { reached: false, message: "This Session is already being deleted." }
    projectCommands.add(key)
    const outcome = await link.request(scope, "session.remove", { sessionID, input: { commandID: crypto.randomUUID() } }).finally(() => projectCommands.delete(key))
    return settleCoordination(scope, outcome)
  }

  const createProjectSession = async (scope: QueryScope, target: { readonly workspace: string } | { readonly directory: string }, id = `ses_${crypto.randomUUID().replaceAll("-", "")}`, title?: string): Promise<{ readonly reached: true; readonly sessionID: string } | CoordinationFailure> => {
    let workspaceID = "workspace" in target ? target.workspace : undefined
    let directDirectory = "directory" in target ? target.directory : undefined
    if (directDirectory !== undefined) {
      const opened = await openWorkspace(scope, { directory: directDirectory, create: true })
      if (opened.reached) {
        workspaceID = opened.workspace.id
        directDirectory = undefined
      } else if (!opened.unsupported) {
        return opened.unconfirmed
          ? { reached: false, unconfirmed: true, message: opened.message }
          : { reached: false, message: opened.message }
      }
    }
    const outcome = await link.request(scope, "session.create", {
      ...(workspaceID !== undefined ? { workspaceID } : {}),
      input: {
        id,
        ...(directDirectory !== undefined ? { location: { directory: directDirectory } } : {}),
        ...(title === undefined ? {} : { title }),
      },
    })
    if (outcome.status === "ok") {
      const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
      const echoed = typeof data === "object" && data !== null ? Reflect.get(data, "id") : undefined
      return echoed === id ? { reached: true, sessionID: id } : { reached: false, message: "The device returned a different Session than the one requested. Check Sessions before trying again." }
    }
    if (outcome.status === "unknown") return { reached: false, unconfirmed: true, message: `${describeOutcome(outcome, "Session creation")}. The Session may already exist; it was not created again.` }
    return { reached: false, message: describeOutcome(outcome, "Session creation") }
  }

  const projectCandidates = (scope: QueryScope | undefined, enabled: boolean, search: string) => {
    const current = scope ?? idleScope
    const needle = search.trim()
    return queryOptions({
      queryKey: remoteKeys.projectCandidates(current, needle),
      enabled: scope !== undefined && enabled,
      staleTime: 10_000,
      retry: false,
      queryFn: async (): Promise<readonly SessionCandidate[]> => {
        const outcome = await link.request(current, "session.list", { input: { limit: 25, order: "active", parentID: null, background: "exclude", searchFields: "summary", ...(needle === "" ? {} : { search: needle }) }, timeoutMs: 10_000 })
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Sessions"))
        return readSessionCandidates(outcome.value)
      },
    })
  }

  const childSnapshot = (scope: QueryScope | undefined, enabled: boolean, sessionID: string, revision: number) => {
    const current = scope ?? idleScope
    return queryOptions({
      queryKey: remoteKeys.childSnapshot(current, sessionID, revision),
      enabled: scope !== undefined && enabled && sessionID.length > 0,
      staleTime: Infinity,
      retry: false,
      queryFn: async ({ signal }) => {
        const outcome = await link.request(current, "session.snapshot", { sessionID, input: { limit: 40 }, hydrateLive: false, signal })
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Child conversation"))
        const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
        const snapshot = readSnapshot(data)
        if (snapshot?.sessionID !== sessionID || snapshot.watermarkSessionID !== undefined && snapshot.watermarkSessionID !== sessionID) throw new Error("The device returned a different or unreadable child conversation.")
        return snapshot
      },
    })
  }

  const childTeam = (scope: QueryScope | undefined, enabled: boolean, familyID: string, parentID: string, cursor?: string) => {
    const current = scope ?? idleScope
    return queryOptions({
      queryKey: remoteKeys.childTeam(current, familyID, parentID, cursor),
      enabled: scope !== undefined && enabled && parentID.length > 0,
      staleTime: 15_000,
      retry: false,
      queryFn: async () => {
        const outcome = await link.request(current, "session.subagent.list", { sessionID: parentID, ...(cursor === undefined ? {} : { input: { cursor } }) })
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Child subagents"))
        const data = typeof outcome.value === "object" && outcome.value !== null ? Reflect.get(outcome.value, "data") : undefined
        const page = readTeamChildren(data, parentID)
        if (!page || page.next !== undefined && page.next === cursor || page.tasks.some(task => task.sessionID === familyID)) throw new Error("The device returned an unreadable or unrelated child list.")
        return page
      },
    })
  }

  return {
    coordination, projectWork, controlProjectTasks, projectContinuity, swarmBoard, refreshCoordination, changeCoordination, deleteProjectSession, createProjectSession, projectCandidates, childSnapshot, childTeam,
    usageProviders, usageSummary, usageForecast, usageReport, usageStage, selectUsageDashboardInput, releaseUsageDashboard, loadUsageDashboard, refreshUsage, rereadUsage, retryUsageReport,
    incidentReport, incidentRecent, incidentGuidance, clearIncidentGuidance, retryIncidentReport, retryIncidentRecent, retryIncidentGuidance,
    monitoring, request: link.request, sessionDefaults, sessionDefaultsMutation, machineUpdate, keepAwake, keepAwakeMutation, toggleKeepAwake, workspaces, browseDirectory, openWorkspace,
  }
}

export type RemoteQueries = ReturnType<typeof createRemoteQueries>

const integerIn = (value: unknown, minimum: number, maximum: number) =>
  value === undefined || (typeof value === "number" && Number.isSafeInteger(value) && value >= minimum && value <= maximum)
const name = (value: unknown): value is string => typeof value === "string" && value.length > 0 && value.length <= 128
const count = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0

const validModelPair = (input: RemoteIncidentGuidanceInput) => name(input.provider) && name(input.model)

const validIncidentReport = (input: RemoteIncidentReportInput) =>
  (input.group === "model" || input.group === "agent") && integerIn(input.from, 0, Number.MAX_SAFE_INTEGER) && integerIn(input.to, 0, Number.MAX_SAFE_INTEGER) &&
  integerIn(input.offset, 0, Number.MAX_SAFE_INTEGER) && integerIn(input.limit, 1, 200) &&
  (input.from === undefined || input.to === undefined || input.from <= input.to)

const validIncidentRecent = (input: RemoteIncidentRecentInput) =>
  validModelPair(input) && (input.agent === undefined || name(input.agent)) && integerIn(input.limit, 1, 50)

const reportInput = (input: RemoteIncidentReportInput): RemoteIncidentReportInput => ({
  group: input.group,
  ...(input.from === undefined ? {} : { from: input.from }),
  ...(input.to === undefined ? {} : { to: input.to }),
  ...(input.offset === undefined ? {} : { offset: input.offset }),
  ...(input.limit === undefined ? {} : { limit: input.limit }),
})

const recentInput = (input: RemoteIncidentRecentInput): RemoteIncidentRecentInput => ({
  provider: input.provider,
  model: input.model,
  ...(input.agent === undefined ? {} : { agent: input.agent }),
  ...(input.limit === undefined ? {} : { limit: input.limit }),
})

const guidanceRequest = (input: IncidentGuidanceQueryInput): RemoteTransportRequest => ({
  input: { provider: input.provider, model: input.model },
  ...(input.sessionID === undefined ? {} : { sessionID: input.sessionID }),
})

export function readIncidentReport(value: unknown, group: RemoteIncidentReportInput["group"]): RemoteIncidentReport["data"] | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const raw: unknown = Reflect.get(value, "rows")
  const groups: unknown = Reflect.get(value, "groups")
  if (!Array.isArray(raw) || !count(groups)) return undefined
  const rows = raw.flatMap((row: unknown) => {
    if (typeof row !== "object" || row === null) return []
    const agent = Reflect.get(row, "agent")
    const providerID = Reflect.get(row, "providerID")
    const modelID = Reflect.get(row, "modelID")
    const fallbacks = Reflect.get(row, "fallbacks")
    const escalated = Reflect.get(row, "escalated")
    const rejected = Reflect.get(row, "rejected")
    const last = Reflect.get(row, "last")
    if (!name(providerID) || !name(modelID) || (group === "agent") !== (agent !== undefined) || (agent !== undefined && !name(agent)) ||
      !count(fallbacks) || !count(escalated) || !count(rejected) || !count(last)) return []
    return [{ providerID, modelID, ...(agent === undefined ? {} : { agent }), fallbacks, escalated, rejected, last }]
  })
  if (rows.length !== raw.length || rows.length > groups) return undefined
  return { rows, groups }
}

const incidentKinds = ["fallback", "guardrail-escalated", "guardrail-rejected"] as const

function readModelRef(value: unknown) {
  if (typeof value !== "object" || value === null) return undefined
  const id = Reflect.get(value, "id")
  const providerID = Reflect.get(value, "providerID")
  const variant = Reflect.get(value, "variant")
  const profile = Reflect.get(value, "profile")
  if (!name(id) || !name(providerID) || (variant !== undefined && !name(variant)) || (profile !== undefined && !name(profile))) return undefined
  return { id, providerID, ...(variant === undefined ? {} : { variant }), ...(profile === undefined ? {} : { profile }) }
}

function readIncidentRetry(value: unknown) {
  if (typeof value !== "object" || value === null) return undefined
  const sessionID = Reflect.get(value, "sessionID")
  const requestID = Reflect.get(value, "requestID")
  return name(sessionID) && name(requestID) ? { sessionID, requestID } : undefined
}

export function readIncidentRecent(value: unknown): RemoteIncidentRecent["data"] | undefined {
  const items = typeof value === "object" && value !== null ? Reflect.get(value, "items") : undefined
  if (!Array.isArray(items)) return undefined
  const read = items.flatMap((item: unknown) => {
    if (typeof item !== "object" || item === null) return []
    const id = Reflect.get(item, "id")
    const time = Reflect.get(item, "time")
    const kind = Reflect.get(item, "kind")
    const category = Reflect.get(item, "category")
    const ruleIDs = Reflect.get(item, "ruleIDs")
    const agent = Reflect.get(item, "agent")
    const variant = Reflect.get(item, "variant")
    const profile = Reflect.get(item, "profile")
    const decidedBy = Reflect.get(item, "decidedBy")
    const target = Reflect.get(item, "target") === undefined ? undefined : readModelRef(Reflect.get(item, "target"))
    if (!name(id) || !count(time) || !incidentKinds.includes(kind) || typeof category !== "string" || category.length > 128 ||
      !Array.isArray(ruleIDs) || !ruleIDs.every((rule) => typeof rule === "string" && rule.length <= 128) || !name(agent) ||
      (variant !== undefined && !name(variant)) || (profile !== undefined && !name(profile)) ||
      (decidedBy !== undefined && decidedBy !== "decision-model" && decidedBy !== "client") ||
      (Reflect.get(item, "target") !== undefined && target === undefined)) return []
    const retry = readIncidentRetry(Reflect.get(item, "retry"))
    return [{ id, time, kind, category, ruleIDs: [...ruleIDs], agent,
      ...(variant === undefined ? {} : { variant }), ...(profile === undefined ? {} : { profile }),
      ...(target === undefined ? {} : { target }), ...(decidedBy === undefined ? {} : { decidedBy }),
      ...(retry === undefined ? {} : { retry }) }]
  })
  return read.length === items.length ? { items: read } : undefined
}

export function readIncidentGuidance(value: unknown): RemoteIncidentGuidance["data"] | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const enabled = Reflect.get(value, "enabled")
  const text = Reflect.get(value, "text")
  const clearedAt = Reflect.get(value, "clearedAt")
  if (typeof enabled !== "boolean" || (text !== undefined && (typeof text !== "string" || text.length > 4_096)) || (clearedAt !== undefined && !count(clearedAt))) return undefined
  return { enabled, ...(text === undefined ? {} : { text }), ...(clearedAt === undefined ? {} : { clearedAt }) }
}

function readUsageProviders(value: unknown): readonly UsageProvider[] | undefined {
  return Array.isArray(value) && value.every(validUsageProvider) ? value : undefined
}

const usageRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const usageAmount = (value: unknown): value is number => usageNumber(value) && value >= 0
const usageLiteral = <const T extends string>(value: unknown, values: readonly T[]): value is T => values.some((literal) => literal === value)

function validUsageProvider(value: unknown): value is UsageProvider {
  return usageRecord(value) && typeof value.providerID === "string" && typeof value.label === "string" &&
    usageLiteral(value.status, ["available", "stale", "unsupported", "unauthorized", "error"]) &&
    usageLiteral(value.source, ["provider_api", "local_client_rpc", "response_headers", "response_stream", "provider_internal_api", "local_session"]) &&
    usageLiteral(value.stability, ["stable", "client_contract", "observed", "best_effort"]) &&
    usageNumber(value.updatedAt) && !Number.isNaN(new Date(value.updatedAt).getTime()) &&
    (value.profile === undefined || typeof value.profile === "string") && (value.message === undefined || typeof value.message === "string") &&
    Array.isArray(value.windows) && value.windows.every((window: unknown) => usageRecord(window) &&
      typeof window.id === "string" && typeof window.label === "string" && (window.group === undefined || typeof window.group === "string" && window.group !== "") &&
      usageLiteral(window.unit, ["percent", "usd", "requests", "tokens", "count"]) &&
      [window.used, window.limit, window.remaining, window.resetAt, window.periodSeconds].every((amount) => amount === undefined || usageAmount(amount)) &&
      (window.unlimited === undefined || typeof window.unlimited === "boolean"))
}

function validOutcomes(value: unknown) {
  return value === undefined || typeof value === "object" && value !== null && ["completed", "failed", "cancelled"].every((key) => count(Reflect.get(value, key)))
}

const speedAmounts = ["generationP50TokensPerSecond", "generationP90TokensPerSecond", "generationP95TokensPerSecond", "meanTokensPerSecond", "firstOutputP50Ms", "firstOutputP95Ms", "firstOutputP99Ms", "totalP50Ms", "totalP95Ms", "totalP99Ms", "outputTokensPerSecond"]

function validSpeed(speed: unknown): speed is UsageReport["speed"] {
  return speed === undefined || usageRecord(speed) &&
    ["generationSamples", "providerTimedSamples", "observedSamples", "samples"].every((key) => count(speed[key])) &&
    speedAmounts.every((key) => speed[key] === undefined || usageAmount(speed[key]))
}

function readUsageMetrics(value: unknown): UsageSummary | undefined {
  return validUsageSummary(value) ? value : undefined
}

function validUsageTokens(value: unknown): value is RemoteUsageTokens {
  return usageRecord(value) && [value.input, value.output, value.reasoning].every(usageNumber) &&
    usageRecord(value.cache) && [value.cache.read, value.cache.write].every(usageNumber)
}

function validUsageMetrics(value: unknown): value is RemoteUsageMetrics & Record<string, unknown> {
  return usageRecord(value) && [value.logical, value.physical, value.helpers, value.continued, value.fallback].every(usageAmount) &&
    validUsageTokens(value.tokens) &&
    (value.cacheReadReported === undefined || typeof value.cacheReadReported === "boolean") && (value.cacheWriteReported === undefined || typeof value.cacheWriteReported === "boolean") && (value.cacheReportedInput === undefined || usageNumber(value.cacheReportedInput)) && validOutcomes(value.outcomes) &&
    (value.costCoverage === undefined || usageRecord(value.costCoverage) && count(value.costCoverage.pricedRequests) && count(value.costCoverage.unpricedRequests))
}

function validUsageModel(value: unknown): value is NonNullable<UsageSummary["models"]>[number]["model"] & Record<string, unknown> {
  return usageRecord(value) && typeof value.providerID === "string" && typeof value.id === "string" &&
    (value.variant === undefined || typeof value.variant === "string")
}

function validUsageSummary(value: unknown): value is UsageSummary {
  return usageRecord(value) && validUsageMetrics(value) &&
    (value.cost === undefined || usageNumber(value.cost)) &&
    (value.costProvenance === undefined || usageLiteral(value.costProvenance, ["recorded", "current_catalog"])) &&
    (value.latestInvalidation === undefined || typeof value.latestInvalidation === "string") &&
    (value.latestNamespace === undefined || typeof value.latestNamespace === "string") &&
    (value.latestTiming === undefined || usageRecord(value.latestTiming) &&
      [value.latestTiming.promptEvalDurationNs, value.latestTiming.generationDurationNs, value.latestTiming.loadDurationNs].every((amount) => amount === undefined || usageNumber(amount))) &&
    (value.models === undefined || Array.isArray(value.models) && value.models.every((model: unknown) => usageRecord(model) &&
      validUsageModel(model.model) && count(model.requests) && validUsageTokens(model.tokens) &&
      (model.cacheReadReported === undefined || typeof model.cacheReadReported === "boolean") && (model.cacheWriteReported === undefined || typeof model.cacheWriteReported === "boolean") && (model.cacheReportedInput === undefined || usageNumber(model.cacheReportedInput)) &&
      validReportPrice(model)))
}

const liveRate = (value: unknown) => value === undefined || typeof value === "number" && Number.isFinite(value) && value >= 0

export function readUsageOverview(value: unknown): UsageSection<UsageOverview> | undefined {
  if (!usageRecord(value) || value.status !== "ready" || !count(value.asOf) || typeof value.revision !== "string" ||
    !validUsageSummary(value.summary) || value.backfilling !== undefined && typeof value.backfilling !== "boolean") return undefined
  const live = readDashboardLive(value.live)
  if (!live) return undefined
  const features = readFeatureReport(value.features, value.revision, value.asOf)
  const evidence = value.features === undefined ? {} : features ? { features } : { featureIssue: "Feature evidence could not be verified for this update." }
  return { phase: "ready", asOf: value.asOf, revision: value.revision, data: { live, backfilling: value.backfilling, ...evidence } }
}

function readDashboardLive(value: unknown): Extract<RemoteUsageDashboard, { readonly status: "ready" }>["live"] | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const asOf = Reflect.get(value, "asOf")
  const active = Reflect.get(value, "active")
  const streaming = Reflect.get(value, "streaming")
  const rate = Reflect.get(value, "outputTokensPerSecond")
  const models = Reflect.get(value, "models")
  const history = Reflect.get(value, "history")
  if (!count(asOf) || !count(active) || !count(streaming) || !liveRate(rate) || !Array.isArray(models) || models.length > 50 || !Array.isArray(history) || history.length > 120) return undefined
  const readModels = models.flatMap((entry: unknown) => {
    if (typeof entry !== "object" || entry === null) return []
    const model = readModelRef(Reflect.get(entry, "model"))
    const modelActive = Reflect.get(entry, "active")
    const modelStreaming = Reflect.get(entry, "streaming")
    const modelRate = Reflect.get(entry, "outputTokensPerSecond")
    if (model === undefined || !count(modelActive) || !count(modelStreaming) || !liveRate(modelRate)) return []
    return [{ model, active: modelActive, streaming: modelStreaming, ...(modelRate === undefined ? {} : { outputTokensPerSecond: modelRate }) }]
  })
  const readHistory = history.flatMap((entry: unknown) => {
    if (typeof entry !== "object" || entry === null) return []
    const at = Reflect.get(entry, "at")
    const pointActive = Reflect.get(entry, "active")
    const pointRate = Reflect.get(entry, "outputTokensPerSecond")
    if (!count(at) || !count(pointActive) || !liveRate(pointRate)) return []
    return [{ at, active: pointActive, ...(pointRate === undefined ? {} : { outputTokensPerSecond: pointRate }) }]
  })
  if (readModels.length !== models.length || readHistory.length !== history.length) return undefined
  return { asOf, active, streaming, ...(rate === undefined ? {} : { outputTokensPerSecond: rate }), models: readModels, history: readHistory }
}

function readDashboardQuota(value: unknown): Extract<RemoteUsageDashboard, { readonly status: "ready" }>["quota"] | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const status = Reflect.get(value, "status")
  if (status === "preparing") return { status }
  if (status === "error") {
    const message = Reflect.get(value, "message")
    return typeof message === "string" ? { status, message } : undefined
  }
  if (status !== "ready") return undefined
  const providers = readUsageProviders(Reflect.get(value, "providers"))
  const forecast = readUsageForecast(Reflect.get(value, "forecast"))
  return providers === undefined || forecast === undefined ? undefined : { status, providers, forecast }
}

export function readUsageReport(value: unknown, group: UsageReportInput["group"]): UsageReport | undefined {
  return validUsageReport(value, group) ? value : undefined
}

function validUsageReport(value: unknown, group: UsageReportInput["group"]): value is UsageReport {
  if (!usageRecord(value) || value.group !== group || !Array.isArray(value.rows) ||
    !Number.isInteger(value.rowCount) || !usageAmount(value.rowCount) ||
    (value.nextOffset !== undefined && (!Number.isInteger(value.nextOffset) || !usageAmount(value.nextOffset))) ||
    !validUsageMetrics(value.total) || !validReportPrice(value.total) || !validSpeed(value.speed)) return false
  const typed = ["provider", "provider-profile-model", "provider-model", "model-id", "profile", "prompt", "task"].includes(group)
  return value.rows.every((row: unknown) => usageRecord(row) && typeof row.key === "string" && typeof row.label === "string" &&
    validUsageMetrics(row) && validReportPrice(row) &&
    validSpeed(row.speed) && (row.concurrency === undefined || usageAmount(row.concurrency)) &&
    (row.model === undefined || usageRecord(row.model) && validUsageModel(row.model) && (row.model.profile === undefined || typeof row.model.profile === "string")) &&
    (row.dimensions === undefined || validUsageDimensions(row.dimensions)) &&
    (!typed || row.model === undefined && usageRecord(row.dimensions) && row.dimensions.group === group))
}

function validUsageDimensions(value: unknown): value is NonNullable<UsageReport["rows"][number]["dimensions"]> {
  if (!usageRecord(value)) return false
  if (value.group === "provider") return typeof value.providerID === "string"
  if (value.group === "model-id") return typeof value.modelID === "string"
  if (value.group === "provider-model") return typeof value.providerID === "string" && typeof value.modelID === "string"
  if (value.group === "profile" || value.group === "provider-profile-model") return typeof value.providerID === "string" &&
    (value.group === "profile" || typeof value.modelID === "string") &&
    usageLiteral(value.profileState, ["recorded", "provider-default"]) &&
    (value.profile === undefined || typeof value.profile === "string") && (value.profileState === "recorded") === (typeof value.profile === "string")
  if (value.group === "prompt") return usageLiteral(value.attribution, ["complete", "partial", "unattributed"]) &&
    (value.anchor === undefined || usageRecord(value.anchor) && typeof value.anchor.sessionID === "string" && typeof value.anchor.inputID === "string")
  if (value.group === "task") return usageLiteral(value.attribution, ["complete", "partial", "unattributed"]) &&
    (value.sessionID === undefined || typeof value.sessionID === "string")
  return false
}

export function readWorkspaces(payload: unknown): readonly RemoteWorkspaceInfo[] | undefined {
  if (typeof payload !== "object" || payload === null) return undefined
  const data = Reflect.get(payload, "data")
  if (!Array.isArray(data)) return undefined
  const workspaces = data.flatMap((value: unknown) => {
    const parsed = readWorkspaceItem(value)
    return parsed ? [parsed] : []
  })
  if (workspaces.length !== data.length || new Set(workspaces.map((workspace) => workspace.id)).size !== workspaces.length) return undefined
  return workspaces
}

function readWorkspaceItem(value: unknown): RemoteWorkspaceInfo | undefined {
  if (typeof value !== "object" || value === null) return undefined
  const id = Reflect.get(value, "id")
  const projectID = Reflect.get(value, "projectID")
  const directory = Reflect.get(value, "directory")
  const name = Reflect.get(value, "name")
  const workspaceID = Reflect.get(value, "workspaceID")
  const branch = Reflect.get(value, "branch")
  if (
    typeof id !== "string" ||
    id.length === 0 ||
    typeof projectID !== "string" ||
    projectID.length === 0 ||
    typeof directory !== "string" ||
    directory.length === 0 ||
    (name !== undefined && typeof name !== "string") ||
    (workspaceID !== undefined && typeof workspaceID !== "string") ||
    (branch !== undefined && typeof branch !== "string")
  ) return undefined
  return {
    id,
    projectID,
    directory,
    ...(workspaceID === undefined ? {} : { workspaceID }),
    ...(name === undefined ? {} : { name }),
    ...(branch === undefined ? {} : { branch }),
  }
}

export function readOpenedWorkspace(payload: unknown): RemoteWorkspaceInfo | undefined {
  if (typeof payload !== "object" || payload === null) return undefined
  const data = Reflect.get(payload, "data")
  if (typeof data !== "object" || data === null) return undefined
  return readWorkspaceItem(Reflect.get(data, "workspace"))
}

export function readFsBrowse(payload: unknown): FsBrowseListing | undefined {
  if (typeof payload !== "object" || payload === null) return undefined
  const data = Reflect.get(payload, "data")
  if (typeof data !== "object" || data === null) return undefined
  const directory = Reflect.get(data, "directory")
  const parent = Reflect.get(data, "parent")
  const home = Reflect.get(data, "home")
  const rawEntries = Reflect.get(data, "entries")
  const truncated = Reflect.get(data, "truncated")
  if (typeof directory !== "string" || directory.length === 0 || typeof home !== "string" || home.length === 0 || !Array.isArray(rawEntries) || typeof truncated !== "boolean") return undefined
  if (parent !== undefined && typeof parent !== "string") return undefined
  const entries: FsBrowseEntry[] = []
  for (const item of rawEntries) {
    if (typeof item !== "object" || item === null) return undefined
    const entryName = Reflect.get(item, "name")
    const entryPath = Reflect.get(item, "path")
    const entryType = Reflect.get(item, "type")
    const entrySize = Reflect.get(item, "size")
    if (typeof entryName !== "string" || entryName.length === 0 || typeof entryPath !== "string" || entryPath.length === 0) return undefined
    if (entryType !== "directory" && entryType !== "file") return undefined
    if (entrySize !== undefined && (typeof entrySize !== "number" || !Number.isFinite(entrySize) || entrySize < 0)) return undefined
    entries.push({ name: entryName, path: entryPath, type: entryType, ...(entrySize === undefined ? {} : { size: entrySize }) })
  }
  return { directory, ...(parent === undefined ? {} : { parent }), home, entries, truncated }
}
