import { batch, createEffect, createMemo, createSignal, For, onCleanup, onMount, Show, untrack } from "solid-js"
import { QuotaInterval } from "./quota-interval"
import { readUsagePeriod, usagePeriodEvent, writeUsagePeriod } from "./usage-period"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { keepUsageCurrent } from "./usage-reread"
import { Icon } from "../../ui/icon"
import type { RemoteUsageForecast } from "@ycoding-ai/remote"
import { UsageReportSummary } from "./usage-report-summary"
import { UsageFilterControls, UsageFilterSummary, UsageGroupControl } from "./usage-filters"
import { defaultUsageFilters, defaultUsageGroup, usageGroups, type UsageFiltersPresentation, type UsageGroupPresentation } from "./usage-filter-model"
import { createUsagePhone } from "./usage-phone"
import { ModelIncidents } from "./model-incidents"
import { ProviderLogo } from "./provider-logo"
import { QuotaForecastStatus, UsageDetails, UsageStatisticsDetails } from "./usage-cost"
import { GenerationOverview, ModelSpeedComparison, UsageTrends } from "./usage-speed"
import { UsageDock } from "./usage-dock"
import { parseScreenHash } from "./screen-index-model"
import { MISSING_REPORT_RETRY_DELAYS_MS, usageTickRead, nextPreparingSettleDelay, rebindTodayFilters, resolveUsageDockScreen, resolveUsageScreen, shouldRetainBreakdown, usageRangeLabel, usageRowNavigation, usageSectionVisibility, usageTaskOwner, usageViewForGroup, USAGE_SCREEN_VIEWS } from "./usage-screens"
import { UsageHeading, UsageSectionFeedback } from "./usage-sections"
import { UsageFeatures } from "./usage-features"
import { dailyScopeLabel, speedCells } from "./usage-speed-model"
import { costCoverage, consumptionNeedsProfile, consumptionRow, forecastDetails, joinParts, providerProvenanceLines } from "./usage-accounting"
import { cacheHitFigure, cacheReadFigure, cacheWriteFigure, usageStatus, reportingProviders, breakdownRowNote, compactUsageTotal, dailySpend, dayCostText, donutGeometry, matchingQuotaForecast, reportIdentity, promptRowName, reportLabel, reportCost, reportCostText, taskDurationText, money, providerDistribution, providerFilterOptions, providerHeading, quotaGroupHeading, quotaWindow, relativeFreshness, sortProvidersActiveFirst, spendMetrics, spendCostText, tokenFigure, tokenLowerBound, totalTokenFigure, tooltipPosition, usageReportInputs, usageStatsInputs, usageReportSlots, usageScopeLabel, usageZoneKey, visibleProviders, providerLimitStatus, zonedTime, type SpendDay, usageCoverage, usageProviderKey, usageStageReportKey, type UsageReportSlot, type UsageSectionName, type UsageProvider, type UsageReportInput, type UsageBreakdown, type UsageReportRow, type UsageWindow } from "./usage-model"
import "./usage.css"

const views = [
  ["Overview", "usage-spend-title"], ["Usage", "usage-allowances"], ["Models", "usage-breakdown-title", "model"],
  ["Daily", "usage-breakdown-title", "day"], ["Hourly", "usage-breakdown-title", "hour"], ["Monthly", "usage-breakdown-title", "month"],
  ["Sessions", "usage-breakdown-title", "session"], ["Projects", "usage-breakdown-title", "project"], ["Stats", "usage-stats-title"],
  ["Agents", "usage-breakdown-title", "agent"], ["Prompts", "usage-breakdown-title", "prompt"], ["Tasks", "usage-breakdown-title", "task"],
  ["Incidents", "incidents-title"],
] as const
const groups = usageGroups.map((group) => group.value)
type BreakdownInput = UsageReportInput & UsageBreakdown
const names = { day: "Day", hour: "Hour", month: "Month", model: "Model", session: "Session", project: "Project", agent: "Agent", provider: "Provider", "provider-profile-model": "Provider / profile / model", "provider-model": "Provider / model", "model-id": "Model ID", profile: "Profile", prompt: "Prompt", task: "Task" }
const columns = [
  { key: "steps", label: "Requests" }, { key: "tokens", label: "Tokens" }, { key: "input", label: "Input" },
  { key: "output", label: "Output" }, { key: "reasoning", label: "Reasoning" }, { key: "cacheRead", label: "Cache read" }, { key: "cacheWrite", label: "Cache write" }, { key: "cost", label: "Cost" },
] as const
const count = (value: number) => new Intl.NumberFormat().format(value)
const distributionColors = ["var(--yc-accent-ink)", "var(--yc-warning-ink)", "var(--yc-ink-secondary)", "var(--yc-success-graphic)", "var(--yc-line-field)"]
const tileIDs = ["today", "yesterday", "last30"] as const
const tileLabels = { today: "Today", yesterday: "Yesterday", last30: "Last 30 days" }
export function UsagePage(props: { readonly active?: boolean; readonly screen?: number; readonly projectKey?: string }) {
  const remote = useRemote()
  const usagePhone = createUsagePhone()
  const [coarsePointer, setCoarsePointer] = createSignal(matchMedia("(pointer: coarse)").matches)
  onMount(() => {
    const query = matchMedia("(pointer: coarse)")
    const sync = () => setCoarsePointer(query.matches)
    query.addEventListener("change", sync)
    onCleanup(() => query.removeEventListener("change", sync))
  })
  const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone
  const [now, setNow] = createSignal(Date.now())
  const [zoneMode, setZoneMode] = createSignal<"utc" | "local">(localStorage.getItem(usageZoneKey) === "local" ? "local" : "utc")
  const initialScreen = resolveUsageScreen(props.screen ?? parseScreenHash(window.location?.hash ?? ""))
  const [group, setGroup] = createSignal<(typeof groups)[number]>(initialScreen?.group ?? defaultUsageGroup)
  const [filters, setFilters] = createSignal<UsageFiltersPresentation>({ ...(initialScreen?.view === "Overview" ? { ...defaultUsageFilters, range: "last7" as const } : defaultUsageFilters), ...readUsagePeriod() })
  const [sort, setSort] = createSignal<UsageReportInput["sort"]>("cost")
  const [order, setOrder] = createSignal<UsageReportInput["order"]>("desc")
  const [offset, setOffset] = createSignal(0)
  const [tableOpen, setTableOpen] = createSignal(false)
  const [breakdownTableOpen, setBreakdownTableOpen] = createSignal(false)
  const [distributionMetric, setDistributionMetric] = createSignal<"spend" | "tokens">("spend")
  const [chartMetric, setChartMetric] = createSignal<"cost" | "tokens" | "requests">(initialScreen?.view === "Overview" ? "tokens" : "cost")
  const [selectedDayKey, setSelectedDayKey] = createSignal<string>()
  const [compactTotal, setCompactTotal] = createSignal(true)
  const [minimumRowsHeight, setMinimumRowsHeight] = createSignal(0)
  const [activeDay, setActiveDay] = createSignal<SpendDay>()
  const [activeProvider, setActiveProvider] = createSignal<string>()
  const [dayPosition, setDayPosition] = createSignal({ left: 0, top: 0 })
  const [providerPosition, setProviderPosition] = createSignal({ left: 0, top: 0 })
  let mobileRows: HTMLDivElement | undefined
  let dayCard: HTMLDivElement | undefined
  let dayTooltip: HTMLDivElement | undefined
  let providerCard: HTMLDivElement | undefined
  let providerTooltip: HTMLDivElement | undefined
  let distributionChart: HTMLDivElement | undefined
  let distributionProbe: HTMLSpanElement | undefined
  let distributionCaption: HTMLSpanElement | undefined
  let distributionResizeObserver: ResizeObserver | undefined
  let deviceID = remote.state().activeDeviceID
  const connected = createMemo(() => remote.state().transport.kind === "open")
  const adoptPeriod = () => {
    const period = readUsagePeriod()
    if (!period) return
    batch(() => { setFilters({ ...filters(), ...period }); setOffset(0) })
  }
  onMount(() => {
    window.addEventListener(usagePeriodEvent, adoptPeriod)
    onCleanup(() => window.removeEventListener(usagePeriodEvent, adoptPeriod))
  })
  const selectedZone = () => zoneMode() === "local" ? localZone : undefined
  const zoneLabel = () => zoneMode() === "local" ? `Local · ${localZone}` : "UTC"
  const todayBounds = () => {
    const date = new Date(now())
    const from = zoneMode() === "local" ? new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime() : Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate())
    const to = zoneMode() === "local" ? new Date(date.getFullYear(), date.getMonth(), date.getDate() + 1).getTime() : from + 86_400_000
    return { from, to }
  }
  let previousTodayBounds = todayBounds()
  createEffect(() => {
    const next = todayBounds()
    const previous = previousTodayBounds
    if (next.from === previous.from && next.to === previous.to) return
    previousTodayBounds = next
    const current = untrack(filters)
    const rebound = rebindTodayFilters(current, previous, next)
    if (rebound !== current) setFilters(rebound)
  })
  const [statsOpen, setStatsOpen] = createSignal(initialScreen?.view === "Stats")
  const dayStart = createMemo(() => todayBounds().from)
  const utcDay = createMemo(() => Math.floor(now() / 86_400_000) * 86_400_000)
  const statsInputs = createMemo(() => usageStatsInputs(utcDay(), filters()))
  const reports = createMemo(() => usageReportInputs(dayStart(), selectedZone(), { group: group(), offset: offset(), sort: sort(), order: order(), providerID: filters().provider, profile: filters().profile, modelID: filters().model, selectedEffort: filters().effort, range: filters().range, from: filters().from, to: filters().to }))
  const stageQuery = createRemoteQuery(remote.store.queryClient, () => remote.queries.usageStage(remote.scope()))
  const stage = () => stageQuery().data
  createEffect(() => {
    if (stage()) setNow(Date.now())
  })
  const scopeKey = () => `${remote.state().activeDeviceID}:${remote.state().generation}`
  let enteredScope: string | undefined
  let disconnected = false
  let enteredInput: ReturnType<typeof reports> | undefined
  const [supersededSettlement, setSupersededSettlement] = createSignal(false)
  createEffect(() => {
    const scope = remote.scope()
    if (scope && props.active !== false) onCleanup(() => remote.queries.releaseUsageDashboard(scope, false))
  })
  createEffect(() => {
    const scope = remote.scope()
    if (scope && props.active !== false && statsOpen()) onCleanup(() => remote.queries.releaseUsageDashboard(scope, true))
  })
  createEffect(() => {
    const input = reports()
    const scope = remote.scope()
    const key = scopeKey()
    if (props.active === false || scope === undefined) {
      enteredScope = undefined
      enteredInput = undefined
      disconnected = false
      return
    }
    if (!connected()) {
      disconnected = true
      return
    }
    if (!disconnected && enteredScope === key && enteredInput === input) return
    if (untrack(() => remote.queries.selectUsageDashboardInput(scope, input))) setSupersededSettlement(true)
    const reason = enteredScope !== key ? "entry" : disconnected ? "reconnect" : "filter"
    disconnected = false
    const requested = reason !== "filter" ? input : Object.fromEntries(usageReportSlots.flatMap((slot) => {
      const previous = enteredInput?.[slot]
      return previous !== undefined && usageStageReportKey(slot, previous) === usageStageReportKey(slot, input[slot]) ? [] : [[slot, input[slot]]]
    }))
    enteredScope = key
    enteredInput = input
    untrack(() => void remote.queries.loadUsageDashboard(scope, requested, reason))
  })
  const [preparingExhausted, setPreparingExhausted] = createSignal(false)
  let preparingKey: string | undefined
  let preparingAttempts = 0
  let keeper: ReturnType<typeof keepUsageCurrent> | undefined
  const rereadQuota = () => {
    const scope = remote.scope()
    if (scope === undefined || !connected() || props.active === false) return undefined
    const read = usageTickRead(usagePhases())
    return remote.queries.loadUsageDashboard(scope, reports(), read.reason, "section" in read ? read.section : undefined)
  }
  onMount(() => {
    if (typeof document === "undefined") return
    keeper = keepUsageCurrent(rereadQuota)
    onCleanup(() => keeper?.stop())
  })
  const retry = (section?: UsageSectionName) => {
    const scope = remote.scope()
    if (scope !== undefined && connected()) {
      preparingAttempts = 0
      setPreparingExhausted(false)
      void remote.queries.loadUsageDashboard(scope, reports(), section === undefined ? "refresh" : "retry", section)
      keeper?.afterCheck()
    }
  }
  const overview = () => stage()?.overview
  const info = () => overview()?.data
  const quota = () => stage()?.quota
  const forecastData = () => quota()?.data?.forecast
  const quotaForecastState = () => forecastData()?.quotas !== undefined ? "ready" : quota()?.phase === "ready" ? "error" : quota()?.phase ?? "idle"
  const providerData = () => quota()?.data?.providers
  const report = (slot: UsageReportSlot, input: UsageReportInput = reports()[slot]) => stage()?.reports[usageStageReportKey(slot, input)]
  const stats = (slot: UsageReportSlot) => report(slot, statsInputs()[slot])
  const daily = () => report("daily")
  const dailyData = () => daily()?.data
  const dailyScope = () => dailyScopeLabel(filters().provider, filters().model, filterProviders().find((provider) => provider.id === filters().provider)?.label)
  const monthly = () => report("monthly")
  const monthlyData = () => monthly()?.data
  const breakdownInput = () => reports().breakdown
  const breakdown = () => report("breakdown")
  const presentationScope = () => JSON.stringify([scopeKey(), selectedZone(), filters()])
  const [lastBreakdown, setLastBreakdown] = createSignal<{ readonly scope: string; readonly input: BreakdownInput }>()
  createEffect(() => {
    if (breakdown()?.data !== undefined) setLastBreakdown({ scope: presentationScope(), input: breakdownInput() })
  })
  const shownInput = () => {
    const previous = lastBreakdown()
    return breakdown()?.data === undefined && shouldRetainBreakdown(previous, presentationScope(), breakdownInput().group, breakdown()?.phase) ? previous!.input : breakdownInput()
  }
  const breakdownPending = () => breakdown()?.phase === "loading" || (breakdown()?.phase === "preparing" && !preparingExhausted())
  const displayed = () => report("breakdown", shownInput())?.data
  const rowIdentity = (row: UsageReportRow) => reportIdentity(row, providerData() ?? [], promptRowName(row,
    (shownInput().offset ?? 0) + (displayed()?.rows.findIndex((item) => item.key === row.key) ?? 0) + 1, remote.state().sessions, remote.state().view))
  const updating = () => displayed() !== undefined && breakdownPending()
  const usagePhases = () => [overview()?.phase, quota()?.phase, daily()?.phase, monthly()?.phase, breakdown()?.phase]
  const busy = () => usagePhases().includes("loading")
  const inventory = remote.select((state) => state.inventoryRevision ?? 0)
  const [inventoryRevision, setInventoryRevision] = createSignal(inventory())
  createEffect(() => {
    const revision = inventory()
    let current = true
    onCleanup(() => { current = false })
    queueMicrotask(() => { if (current) setInventoryRevision(revision) })
  })
  let statsRead: { scope: string; input: ReturnType<typeof statsInputs>; revision: number } | undefined
  const loadStats = (retry = false) => {
    const scope = remote.scope()
    if (!scope || !statsOpen() || props.active === false) {
      statsRead = undefined
      return
    }
    if (!connected()) {
      if (statsRead) statsRead.revision = -1
      return
    }
    const input = statsInputs()
    const key = scopeKey()
    const revision = inventoryRevision()
    const publication = !retry && statsRead?.scope === key && statsRead.input === input
    if (publication && statsRead?.revision === revision) return
    if (usageReportSlots.some((slot) => stats(slot)?.phase === "loading")) return
    statsRead = { scope: key, input, revision }
    untrack(() => void remote.queries.loadUsageDashboard(scope, input, publication ? "stats-publication" : "stats"))
  }
  createEffect(() => loadStats())
  let settlementScope: string | undefined
  let settledRevision = inventoryRevision()
  createEffect(() => {
    const scope = remote.scope()
    const revision = inventoryRevision()
    const activeScope = props.active === false || scope === undefined ? undefined : scopeKey()
    if (activeScope === undefined || settlementScope !== activeScope) {
      settlementScope = activeScope
      settledRevision = revision
      setSupersededSettlement(false)
    }
    if (scope === undefined || activeScope === undefined || !connected()) return
    const input = reports()
    if (revision === settledRevision && !supersededSettlement()) return
    const phases = usagePhases()
    if (phases.includes("loading")) return
    settledRevision = revision
    setSupersededSettlement(false)
    untrack(() => void remote.queries.loadUsageDashboard(scope, input, phases.includes("preparing") ? "settle" : "publication"))
  })
  const settleState = createMemo(() => JSON.stringify([remote.scope() !== undefined, props.active === false, scopeKey(), inventoryRevision(), reports(), connected(),
    busy(), overview()?.phase, usageReportSlots.some(slot => report(slot)?.phase === "preparing")]))
  createEffect(() => {
    settleState()
    untrack(() => {
      const scope = remote.scope()
      const revision = inventoryRevision()
      const activeScope = props.active === false || scope === undefined ? undefined : scopeKey()
      const input = reports()
      if (activeScope !== undefined && busy()) return
      const dashboardPreparing = overview()?.phase === "preparing"
      const missingReport = usageReportSlots.some(slot => report(slot)?.phase === "preparing")
      const key = activeScope === undefined || (!dashboardPreparing && !missingReport) ? undefined : JSON.stringify([activeScope, revision, input, dashboardPreparing])
      if (key !== preparingKey) {
        preparingKey = key
        preparingAttempts = 0
        setPreparingExhausted(false)
      }
      if (scope === undefined || key === undefined || !connected()) return
      const delay = dashboardPreparing ? nextPreparingSettleDelay(preparingAttempts) : MISSING_REPORT_RETRY_DELAYS_MS[preparingAttempts]
      if (delay === undefined) {
        setPreparingExhausted(true)
        return
      }
      const timer = setTimeout(() => {
        preparingAttempts += 1
        void remote.queries.loadUsageDashboard(scope, input, "settle")
      }, delay)
      onCleanup(() => clearTimeout(timer))
    })
  })
  const holdRows = () => setMinimumRowsHeight(Math.max(minimumRowsHeight(), mobileRows?.offsetHeight ?? 0))
  const providers = createMemo(() => sortProvidersActiveFirst(visibleProviders(providerData() ?? [])))
  const providerKeys = createMemo(() => providers().map(usageProviderKey))
  const machine = () => {
    const connection = remote.state().connection
    return connection.kind === "connected" || connection.kind === "offline" ? connection.deviceName : undefined
  }
  const freshness = createMemo(() => {
    const sections = [overview(), daily(), monthly(), breakdown(), quota()]
    const sampled = [overview(), daily(), monthly(), breakdown()].flatMap((section) => (section?.asOf ? [section.asOf] : []))
    const asOf = sampled.length === 0 ? 0 : Math.min(...sampled)
    const failed = sections.find((section) => section?.phase === "error" || section?.phase === "unsupported")
    const time = asOf && asOf <= now() ? zonedTime(asOf, selectedZone()) : undefined
    return usageStatus({
      connected: connected(), machine: machine(), phases: usagePhases(), retained: sections.some((section) => section?.data !== undefined), time,
      failure: failed === undefined ? undefined : { message: failed.message, unsupported: failed.phase === "unsupported" },
      staleLimits: providers().some((provider) => provider.status === "stale"), backfilling: info()?.backfilling === true,
    })
  })
  const distribution = createMemo(() => providerDistribution(monthlyData(), providerData() ?? [], distributionMetric()))
  const monthlyTokenNote = () => {
    const report = monthlyData()
    if (!report) return undefined
    return usageCoverage(report.total) ?? (tokenLowerBound(report.total) ? "Some cache counts are missing. Token totals are lower bounds." : undefined)
  }
  const dayCost = (entry: SpendDay) => dayCostText(entry)
  const dayTokenNote = (entry: SpendDay | ReturnType<typeof spendMetrics>) => {
    const value = tokenFigure(entry, entry.tokens)
    return value === undefined ? usageCoverage(entry) : `${value} tokens`
  }
  const bound = () => distributionMetric() === "tokens" && monthlyTokenNote() ? "≥" : ""
  const segmentTokens = (segment: { readonly value: number; readonly lowerBound?: boolean }) => `${segment.lowerBound ? "≥" : ""}${count(segment.value)}`
  const totalLabel = () => distributionMetric() === "spend" ? `Exact known USD subtotal: ${money(distribution().total)}` : `${monthlyTokenNote() ? "Reported token subtotal" : "Exact token total"}: ${bound()}${count(distribution().total)}`
  const emptyDistribution = () => {
    const total = monthlyData()?.total
    if (total === undefined) return undefined
    if (distributionMetric() === "spend") {
      const cost = reportCostText(total)
      return cost === "" ? "No positive spend this month." : `Cost ${cost} · no positive spend this month.`
    }
    if (total.usageReportedRequests === undefined || total.logical === 0) return "No recorded tokens this month."
    const figure = tokenFigure(total, 0)
    return figure === undefined ? undefined : `${figure} tokens recorded this month.`
  }
  const exactTotal = () => distributionMetric() === "spend" ? money(distribution().total) : `${bound()}${count(distribution().total)}`
  const shownTotal = () => compactTotal() ? `${bound()}${compactUsageTotal(distribution().total, distributionMetric())}` : exactTotal()
  const arcs = createMemo(() => donutGeometry(distribution().segments, 72))
  const segmentIDs = createMemo(() => distribution().segments.map((segment) => segment.providerID))
  const activeSegment = () => arcs().find((segment) => segment.providerID === activeProvider())
  const placeDay = (x: number, y: number) => {
    if (!dayCard || !dayTooltip) return
    setDayPosition(tooltipPosition(dayCard.getBoundingClientRect(), { width: window.innerWidth, height: window.innerHeight }, { x, y }, dayTooltip.getBoundingClientRect()))
  }
  const placeProvider = (x: number, y: number) => {
    if (!providerCard || !providerTooltip) return
    setProviderPosition(tooltipPosition(providerCard.getBoundingClientRect(), { width: window.innerWidth, height: window.innerHeight }, { x, y }, providerTooltip.getBoundingClientRect()))
  }
  const measureDistributionTotal = () => {
    if (!distributionChart || !distributionProbe || !distributionCaption) return
    const chart = distributionChart.getBoundingClientRect()
    const radius = Math.min(chart.width, chart.height) * 59 / 200
    const centerX = chart.left + chart.width / 2
    const centerY = chart.top + chart.height / 2
    const insideHole = (element: Element) => {
      const rect = element.getBoundingClientRect()
      return [[rect.left, rect.top], [rect.right, rect.top], [rect.left, rect.bottom], [rect.right, rect.bottom]]
        .every(([x, y]) => Math.hypot(x! - centerX, y! - centerY) <= radius)
    }
    setCompactTotal(!insideHole(distributionProbe) || !insideHole(distributionCaption))
  }
  const days = createMemo(() => dailySpend(dailyData(), now(), selectedZone()))
  const isToday = () => filters().range === "custom" && filters().from === todayBounds().from && filters().to === todayBounds().to
  const periodDays = () => filters().range === "last7" ? 7 : isToday() ? 1 : 30
  const chartDays = createMemo(() => days().slice(-periodDays()))
  const periodTotal = createMemo(() => spendMetrics(chartDays()))
  const barWidth = () => Math.min(64, 480 / periodDays())
  const dayKeys = createMemo(() => chartDays().map((entry) => entry.key))
  const chartMetricValue = (entry: SpendDay) => {
    if (chartMetric() === "cost") return entry.cost
    if (chartMetric() === "requests") return entry.requests
    return entry.usageReportedRequests === 0 ? 0 : entry.tokens
  }
  const chartMetricMax = createMemo(() => Math.max(1, ...chartDays().map(chartMetricValue)))
  const chartPeriod = () => periodDays() === 1 ? `Today · ${zoneLabel()}` : `last ${periodDays()} ${zoneLabel()} days`
  const chartTitle = () => `Daily ${chartMetric() === "cost" ? "spend" : chartMetric()} (${chartPeriod()})`
  const selectedDay = () => chartDays().find((entry) => entry.key === selectedDayKey()) ?? chartDays().at(-1)
  const chartReadoutValue = (entry: SpendDay) => {
    if (chartMetric() === "cost") return spendCostText(entry) || "—"
    if (chartMetric() === "tokens") return dayTokenNote(entry)
    return `${count(entry.requests)} requests`
  }
  const tileValue = (id: (typeof tileIDs)[number]) => spendMetrics(id === "today" ? days().slice(-1) : id === "yesterday" ? days().slice(-2, -1) : days())
  const sparkline = createMemo(() => {
    const costs = days().map((entry) => entry.cost)
    const highest = Math.max(1, ...costs)
    return costs.map((cost, index) => `${(index / 29 * 96).toFixed(1)},${(28 - cost / highest * 24).toFixed(1)}`).join(" ")
  })
  const selectGroup = (next: (typeof groups)[number]) => {
    holdRows()
    batch(() => {
      if (next !== "project") {
        scrolledProjectKey = undefined
        setSelectedProjectKey(undefined)
      }
      setGroup(next)
      setActiveView(usageViewForGroup(next))
      setOffset(0)
      setSort("cost")
      setOrder("desc")
    })
  }
  const [activeView, setActiveView] = createSignal<(typeof views)[number][0]>(initialScreen?.view ?? "Overview")
  const [dockMode, setDockMode] = createSignal<16 | 17 | undefined>(props.screen === 16 || props.screen === 17 ? props.screen : undefined)
  const [scopedView, setScopedView] = createSignal(props.screen !== undefined || initialScreen !== undefined)
  const [selectedProjectKey, setSelectedProjectKey] = createSignal<string | undefined>(props.projectKey)
  let lastPropProjectKey = props.projectKey
  let scrolledProjectKey: string | undefined
  createEffect(() => {
    const next = props.projectKey
    if (next === lastPropProjectKey) return
    lastPropProjectKey = next
    scrolledProjectKey = undefined
    setSelectedProjectKey(next)
    if (next !== undefined && (props.screen === 123 || untrack(activeView) === "Projects") && untrack(group) !== "project") {
      selectGroup("project")
    }
  })
  const activeScreenEntry = createMemo(() => USAGE_SCREEN_VIEWS.find((entry) => entry.view === activeView()) ?? USAGE_SCREEN_VIEWS[0]!)
  const sections = createMemo(() => {
    if (dockMode() !== undefined) return usageSectionVisibility("Dock")
    const base = usageSectionVisibility(activeView())
    if (!scopedView()) {
      return {
        ...base,
        overview: true,
        quotas: true,
        breakdown: true,
        incidents: true,
      }
    }
    return base
  })
  const reportingKeys = createMemo(() => reportingProviders(providers()).map(usageProviderKey))
  const limitsScreen = () => dockMode() === undefined && scopedView() && activeScreenEntry().screen === 129
  const lastChecked = () => {
    const checked = Math.max(0, ...providers().map((provider) => provider.updatedAt))
    return checked > 0 ? `Last checked ${relativeFreshness(checked, now())}` : undefined
  }
  const providerList = (keys: () => readonly string[]) => <div class="usage-providers"><For each={keys()}>{(key) => {
        const initial = providers().find((provider) => usageProviderKey(provider) === key)!
        return <ProviderCard provider={() => providers().find((provider) => usageProviderKey(provider) === key) ?? initial} now={now()} providers={providerData() ?? []} forecasts={forecastData()?.quotas} forecastAsOf={forecastData()?.asOf} forecastState={quotaForecastState()} timeZone={selectedZone()} retry={() => retry("quota")} retryDisabled={!connected() || quota()?.phase === "loading"} />
      }}</For></div>
  let viewsNav: HTMLElement | undefined
  const handleViewsKeyDown = (index: number, event: KeyboardEvent) => {
    const next = event.key === "ArrowLeft"
      ? (index + views.length - 1) % views.length
      : event.key === "ArrowRight"
        ? (index + 1) % views.length
        : event.key === "Home"
          ? 0
          : event.key === "End"
            ? views.length - 1
            : undefined
    if (next === undefined) return
    event.preventDefault()
    jump(views[next]!)
    viewsNav?.querySelectorAll<HTMLButtonElement>("button").item(next)?.focus()
  }
  const jump = (view: (typeof views)[number]) => {
    setDockMode(undefined)
    setScopedView(true)
    setActiveView(view[0])
    if (view[0] !== "Projects") {
      scrolledProjectKey = undefined
      setSelectedProjectKey(undefined)
    }
    setStatsOpen(view[0] === "Stats")
    if (view[2]) selectGroup(view[2])
    queueMicrotask(() => {
      const heading = document.getElementById(view[1])
      if (!heading) return
      heading.tabIndex = -1
      heading.focus({ preventScroll: true })
      ;(view[1] === "usage-allowances" ? heading : heading.closest(".usage-page")?.querySelector(".usage-head") ?? heading).scrollIntoView({ block: "start" })
    })
  }
  const applyFilters = (nextGroup: UsageGroupPresentation, nextFilters: UsageFiltersPresentation) => {
    holdRows()
    batch(() => {
      if (nextGroup !== group()) {
        if (nextGroup !== "project") {
          scrolledProjectKey = undefined
          setSelectedProjectKey(undefined)
        }
        setGroup(nextGroup)
        setActiveView(usageViewForGroup(nextGroup))
        setSort("cost")
        setOrder("desc")
      }
      setFilters(nextFilters)
      writeUsagePeriod(nextFilters)
      setOffset(0)
    })
  }
  const hasDimensionFilter = () =>
    filters().provider !== "" || filters().profile !== "" || filters().model !== "" || filters().effort !== ""
  const openSession = (sessionID: string) => (event: MouseEvent) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
    event.preventDefault()
    window.dispatchEvent(new CustomEvent("ycoding:open-session", { detail: { sessionID, deviceID: remote.state().activeDeviceID } }))
  }
  const renderTaskOwner = (row: UsageReportRow) => {
    const owner = usageTaskOwner(row, remote.state().activeDeviceID)
    if (!owner) return undefined
    if (!owner.href) return <span>{owner.name}</span>
    return <a class="usage-row-link" href={owner.href} aria-label={`Open owner ${owner.name}`} onClick={openSession(owner.sessionID)}>{owner.name}</a>
  }
  const renderRowAction = (row: UsageReportRow) => {
    const action = usageRowNavigation(row, shownInput().group, remote.state().activeDeviceID)
    if (!action) return undefined
    if (action.kind === "drill-provider-models") {
      const providerName = reportIdentity(row, providerData() ?? [])?.provider ?? action.providerID
      return <button type="button" class="usage-drill" aria-label={`Show ${providerName} models`} onClick={() => applyFilters("provider-model", { ...filters(), provider: action.providerID })}>{action.label}</button>
    }
    if (action.kind === "drill-model-id") {
      return <button type="button" class="usage-row-link" aria-label={`Show ${action.modelID} by provider`} onClick={() => applyFilters("provider-model", { ...filters(), model: action.modelID })}>{action.label}</button>
    }
    if (action.kind === "drill-profile") {
      return <button type="button" class="usage-row-link" aria-label={`Show ${action.profile} models`} onClick={() => applyFilters("provider-profile-model", { ...filters(), provider: action.providerID, profile: action.profile })}>{action.label}</button>
    }
    if (action.kind === "open-session") {
      return <a class="usage-row-link" href={action.href} onClick={openSession(action.sessionID)}>{action.label}</a>
    }
    return <a class="usage-row-link" href={action.href} onClick={(event) => {
      if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
      event.preventDefault()
      window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: 7 }))
    }}>{action.label}</a>
  }
  const filterProviders = createMemo(() => providerFilterOptions(providerData() ?? []))
  const setSorting = (next: NonNullable<UsageReportInput["sort"]>) => {
    holdRows()
    const direction = sort() === next && order() === "desc" ? "asc" : "desc"
    batch(() => {
      setSort(next)
      setOrder(direction)
      setOffset(0)
    })
  }
  const nextPage = () => {
    const next = displayed()?.nextOffset
    if (next === undefined || updating()) return
    holdRows()
    setOffset(next)
  }
  const previousPage = () => {
    if (updating()) return
    holdRows()
    const next = Math.max(0, (shownInput().offset ?? 0) - 25)
    setOffset(next)
  }
  createEffect(() => localStorage.setItem(usageZoneKey, zoneMode()))
  createEffect(() => {
    distribution().total
    distributionMetric()
    setCompactTotal(true)
    if (distributionChart) distributionResizeObserver?.observe(distributionChart)
    queueMicrotask(measureDistributionTotal)
  })
  createEffect(() => {
    const current = remote.state().activeDeviceID
    if (current !== deviceID || current === undefined || remote.state().connection.kind === "signed-out") {
      deviceID = current
      scrolledProjectKey = undefined
      setSelectedProjectKey(undefined)
      setMinimumRowsHeight(0)
    }
  })
  createEffect(() => {
    const key = selectedProjectKey()
    if (!key) {
      scrolledProjectKey = undefined
      return
    }
    if (shownInput().group !== "project") return
    const rows = displayed()?.rows
    if (!rows || !rows.some((row) => row.key === key)) return
    if (scrolledProjectKey === key) return
    scrolledProjectKey = key
    queueMicrotask(() => {
      const matches = Array.from(document.querySelectorAll<HTMLElement>(`[data-row-key="${CSS.escape(key)}"]`))
      const target = matches.find((element) => element.getClientRects().length > 0) ?? matches[0]
      target?.scrollIntoView({ block: "nearest" })
    })
  })
  const applyScreen = (detail: unknown) => {
    if (resolveUsageDockScreen(detail)) {
      setScopedView(true)
      setDockMode(detail === 17 ? 17 : 16)
      setStatsOpen(false)
      queueMicrotask(() => {
        const dock = document.getElementById("usage-dock")
        if (!dock) return
        dock.tabIndex = -1
        dock.focus({ preventScroll: true })
        dock.scrollIntoView({ block: "start" })
      })
      return
    }
    const target = resolveUsageScreen(detail)
    if (!target) return
    const view = views.find((entry) => entry[0] === target.view)
    if (view) jump(view)
  }
  let lastPropScreen: number | undefined = props.screen
  createEffect(() => {
    const next = props.screen
    if (next === undefined || next === lastPropScreen) return
    lastPropScreen = next
    applyScreen(next)
  })
  onMount(() => {
    const clock = setInterval(() => setNow(Date.now()), 15_000)
    if (typeof window.location?.hash === "string") {
      applyScreen(parseScreenHash(window.location.hash))
    }
    const onScreen = (event: Event) => {
      const detail = event instanceof CustomEvent ? event.detail : Reflect.get(event, "detail")
      applyScreen(detail)
    }
    window.addEventListener("ycoding-screen", onScreen)
    distributionResizeObserver = new ResizeObserver(measureDistributionTotal)
    if (distributionChart) distributionResizeObserver.observe(distributionChart)
    document.fonts.addEventListener("loadingdone", measureDistributionTotal)
    void document.fonts.ready.then(measureDistributionTotal)
    onCleanup(() => {
      clearInterval(clock)
      window.removeEventListener("ycoding-screen", onScreen)
      distributionResizeObserver?.disconnect()
      distributionResizeObserver = undefined
      document.fonts.removeEventListener("loadingdone", measureDistributionTotal)
    })
  })

  const cacheHit = () => {
    const total = monthlyData()?.total
    return total === undefined ? undefined : cacheHitFigure(total)
  }

  const generationOverview = () => <GenerationOverview live={info()?.live} monthly={monthlyData()} feedback={<UsageSectionFeedback state={overview()} connected={connected()} label="generation overview" retry={() => retry("overview")} />} />

  return <div class="usage-page" ref={usagePhone.ref} data-active-report={dockMode() !== undefined ? "Dock" : activeView()} data-report-screen={dockMode() ?? activeScreenEntry().screen}>
    <header class="usage-head"><div class="usage-head__title"><p class="usage-head__eyebrow">Usage reports</p><h1>{dockMode() !== undefined ? "Usage" : activeScreenEntry().title}</h1><p aria-live="polite">{overview()?.phase === "preparing" && overview()?.message ? overview()?.message : info()?.backfilling ? "Loading older usage. Totals are partial." : `Quotas and spend from ${machine() ?? "your machine"}`}</p></div>
      <div class="usage-head__actions"><span class="usage-head__freshness" classList={{ "usage-head__freshness--message": !freshness().startsWith("Updated ") }} role="status">{freshness()}</span>
        <details class="usage-controls"><summary>Range and reports</summary><div class="usage-controls__body">
        <div class="usage-toggle" role="group" aria-label="Usage range"><For each={["today", "last7", "last30"] as const}>{(range) => <button type="button" aria-pressed={range === "today" ? isToday() : filters().range === range} onClick={() => {
          batch(() => { setActiveDay(undefined); setSelectedDayKey(undefined); setFilters({ ...filters(), range: range === "today" ? "custom" : range, ...(range === "today" ? todayBounds() : { from: undefined, to: undefined }) }); writeUsagePeriod(filters()); setOffset(0) })
        }}>{range === "today" ? "Today" : range === "last7" ? "7 days" : "30 days"}</button>}</For></div>
        <div class={`usage-zone usage-toggle${zoneMode() === "local" ? " usage-zone--local" : ""}`} role="group" aria-label="Usage time zone">
          <button type="button" aria-pressed={zoneMode() === "utc"} onClick={() => setZoneMode("utc")}>UTC</button>
          <button type="button" aria-pressed={zoneMode() === "local"} onClick={() => setZoneMode("local")}>Local</button>
        </div>
        <button class="usage-refresh" type="button" aria-label="Refresh provider limits" data-tooltip="Refresh provider limits" aria-busy={busy() ? "true" : "false"} disabled={busy() || !connected()} onClick={() => retry()}><Icon name="refresh" /><span>Refresh</span></button>
    <nav class="usage-toggle" aria-label="Usage views" ref={viewsNav}><For each={views}>{(view, index) =>
      <button type="button" aria-current={dockMode() === undefined && activeView() === view[0] ? "true" : undefined} onKeyDown={(event) => handleViewsKeyDown(index(), event)} onClick={() => jump(view)}>{view[0]}</button>
    }</For></nav>
        </div></details>
      </div>
    </header>
    <Show when={sections().dock}>
      <div class="usage-dock-panel">
        <UsageDock
          screen={dockMode()}
          initialRange={dockMode() === 17 ? "4w" : "7d"}
          initialMetric={dockMode() === 17 ? "cost" : "tokens"}
          initialOpenQuota={dockMode() === 17}
      dailyReport={dailyData()}
      projectReport={group() === "project" ? displayed() : undefined}
      providers={providerData() ?? undefined}
      timeZone={selectedZone()}
      now={now()}
      onRefreshQuotas={() => retry("quota")}
      onOpenReports={() => jump(views[0])}
      onOpenProject={(projectKey) => {
        scrolledProjectKey = undefined
        setSelectedProjectKey(projectKey)
        applyFilters("project", filters())
        jump(views[7])
      }}
      onOpenContext={() => window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: 14 }))}
    />
      </div>
    </Show>
    <Show when={sections().stats}>
      <Show when={monthlyData()}>{(data) => <div class="usage-summary">
        <article class="usage-tile"><h3>First token (P95)</h3><strong>{speedCells(data().speed).ttft || "not reported"}</strong></article>
        <article class="usage-tile"><h3>Cache hit</h3><strong>{cacheHit() ?? "not reported"}</strong></article>
      </div>}</Show>
      <UsageSectionFeedback state={daily()} connected={connected()} kind="chart" label="performance trends" preparingTimedOut={preparingExhausted()} retry={() => retry("daily")} />
      <Show when={dailyData()}><UsageTrends periodDays={periodDays()} daily={dailyData()} now={now()} timeZone={selectedZone()} zoneLabel={zoneLabel()} scope={dailyScope()} /></Show>
      <h3 class="usage-summary__heading">Breakdown</h3>
      <dl class="usage-mobile-row">
        <dt>Output per second</dt><dd>{(monthlyData() && speedCells(monthlyData()!.speed).average) || "not reported"}</dd>
        <dt>Cache read</dt><dd>{(monthlyData() && cacheReadFigure(monthlyData()!.total)) || "not reported"}</dd>
        <Show when={monthlyData() && cacheWriteFigure(monthlyData()!.total)}>{(write) => <><dt>Cache write</dt><dd>{write()}</dd></>}</Show>
      </dl>
      <details class="usage-controls usage-more"><summary>More</summary><div class="usage-controls__body">
      <section aria-labelledby="usage-stats-title">
        <div class="usage-section-head"><UsageHeading level={2} id="usage-stats-title"><Icon name="usage" />Stats</UsageHeading><p>Retained activity · 52 weeks through today (UTC)</p></div>
        <Show when={!connected()}><p class="usage-message" role="status">Offline · showing saved statistics</p></Show>
        <div class="usage-tiles"><For each={usageReportSlots}>{(slot) => {
          const label = { daily: "Days with requests", monthly: "Top model by tokens", breakdown: "Sessions" }[slot]
          return <article class="usage-tile"><h3>{label}</h3>
            <UsageSectionFeedback state={stats(slot)} connected={connected()} label={label} retry={() => loadStats(true)} />
            <Show when={stats(slot)?.data}>{(data) => <>
              <strong>{slot !== "monthly" ? count(data().rowCount) : data().rowCount === 0 ? "No requests" : data().total.usageReportedRequests === 0 ? "No token counts" : data().rows[0]?.label ?? "No model rows"}</strong>
              <p class="usage-tile__meta">{usageCoverage(data().total) ?? `${count(data().total.logical)} requests`}</p>
            </>}</Show>
          </article>
        }}</For></div>
      </section>
      {generationOverview()}
      <UsageSectionFeedback state={monthly()} connected={connected()} kind="chart" label="model speed comparison" preparingTimedOut={preparingExhausted()} retry={() => retry("monthly")} />
      <Show when={monthlyData()}><ModelSpeedComparison monthly={monthlyData()} providers={providerData() ?? []} /></Show>
      </div></details>
    </Show>
    <Show when={sections().overview}>
    <section class="usage-spend" aria-labelledby="usage-spend-title">
      <div class="visually-hidden"><UsageHeading level={2} id="usage-spend-title">Recorded cost</UsageHeading></div>
      <Show when={dailyScope()}>{(scope) => <p class="usage-spend__scope">Spend, daily charts and trends filtered to {scope()}</p>}</Show>
      <UsageSectionFeedback state={daily()} connected={connected()} label="spend" preparingTimedOut={preparingExhausted()} retry={() => retry("daily")} />
      <Show when={dailyData()}>
          <div class="usage-tiles usage-tiles--period">
            <article class="usage-tile"><h3>Total spend</h3><strong>{spendCostText(periodTotal()) || "—"}</strong>
              <p class="usage-tile__meta">{chartPeriod()} · estimate · not a bill<Show when={periodTotal().costCoverage}>{(coverage) => <> · {costCoverage(coverage())}</>}</Show></p>
            </article>
            <article class="usage-tile"><h3>Recorded steps</h3><strong>{count(periodTotal().logical)}</strong><p class="usage-tile__meta">{dayTokenNote(periodTotal())}</p></article>
          </div>
      </Show>
    </section>

    </Show>
    <Show when={sections().quotas}>
    <section class="usage-quotas" aria-labelledby="usage-allowances">
      <div class="usage-section-head"><UsageHeading level={2} id="usage-allowances"><Icon name="usage" />Provider limits</UsageHeading><p>Account-reported limits · separate from this backend's consumption</p></div>
      <Show when={!connected() && quota()?.data}><p class="usage-message" role="status">Offline · showing the last saved limits</p></Show>
      <UsageSectionFeedback state={quota()} connected={connected()} label="provider quotas" retry={() => retry("quota")} />
      <Show when={!providerData() && !connected() && !quota()}><p class="usage-message" role="status">Connect to a machine to see usage.</p></Show>
      <Show when={providerData() && providers().length === 0}><p class="usage-message">No provider accounts are configured on this machine.</p></Show>
      <Show when={limitsScreen()} fallback={providerList(providerKeys)}>
        <QuotaInterval variant="limits" providerCount={reportingProviders(providers()).length} lastCheckedLabel={lastChecked()}
          onRefresh={() => retry("quota")} onOpenSettings={() => { window.location.hash = "#screen/54" }}>
          {providerList(reportingKeys)}
          <Show when={providers().length > reportingKeys().length}>
            <details class="quota-interval__more">
              <summary>More · {providers().length - reportingKeys().length} providers without limits</summary>
              {providerList(() => providerKeys().filter((key) => !reportingKeys().includes(key)))}
            </details>
          </Show>
        </QuotaInterval>
      </Show>
    </section>

    </Show>
    <Show when={sections().overview}>
    <section class="usage-visuals" aria-label="Usage charts">
        <Show when={sections().overview}>
        <div class="usage-chart" ref={dayCard}>
          <div class="usage-chart__head"><div><UsageHeading level={3}><Icon name="usage" />{chartTitle()}</UsageHeading><p>{zoneLabel()} day boundary · Today highlighted<Show when={dailyScope()}> · {dailyScope()}</Show></p></div><div class="usage-chart__controls"><div class="usage-toggle" role="group" aria-label="Activity metric"><For each={[["tokens", "Tokens"], ["cost", "Cost"], ["requests", "Requests"]] as const}>{([value, label]) => <button type="button" aria-pressed={chartMetric() === value} onClick={() => setChartMetric(value)}>{label}</button>}</For></div><button type="button" aria-expanded={tableOpen()} aria-controls="usage-daily-table" onClick={() => setTableOpen(!tableOpen())}><Icon name="sessions" />{tableOpen() ? "Hide table" : "View table"}</button></div></div>
          <UsageSectionFeedback state={daily()} connected={connected()} kind="chart" label="daily spend" preparingTimedOut={preparingExhausted()} retry={() => retry("daily")} />
          <Show when={dailyData()}>
            <p class="usage-chart__today">Today: {joinParts([spendCostText(tileValue("today")), `${count(days().at(-1)?.requests ?? 0)} requests`])}</p>
            <svg viewBox="0 0 900 180" role="group" aria-label={`${chartTitle()}, with ${chartMetric() === "tokens" && (periodTotal().partialCache || usageCoverage(periodTotal())) ? "reported" : "exact"} values in the table`} preserveAspectRatio="none" onClick={(event) => {
              const box = event.currentTarget.getBoundingClientRect()
              const key = dayKeys()[Math.min(dayKeys().length - 1, Math.max(0, Math.floor((event.clientX - box.left) / box.width * dayKeys().length)))]
              const entry = days().find((item) => item.key === key)
              if (!entry) return
              setSelectedDayKey(entry.key)
              setActiveDay(entry)
              queueMicrotask(() => placeDay(event.clientX, event.clientY))
            }}>
              <line x1="0" y1="156" x2="900" y2="156" class="usage-chart__axis" />
              <For each={dayKeys()}>{(key, index) => {
                const entry = () => days().find((item) => item.key === key)!
                const height = () => chartMetricValue(entry()) === 0 ? 2 : Math.max(4, chartMetricValue(entry()) / chartMetricMax() * 138)
                const selected = () => selectedDay()?.key === key
                return <rect x={(index() + 0.5) * 900 / periodDays() - barWidth() / 2} y={156 - height()} width={barWidth()} height={height()} rx="2" class={`usage-chart__bar${index() === periodDays() - 1 ? " usage-chart__bar--today" : ""}${selected() ? " usage-chart__bar--selected" : ""}`}
                  tabindex={coarsePointer() ? undefined : "0"} role="button" aria-pressed={selected() ? "true" : "false"} data-cursor="action" aria-label={joinParts([`${key}:`, joinParts([dayCost(entry()) === "" ? undefined : `estimated cost ${dayCost(entry())}`, `${count(entry().requests)} requests`, dayTokenNote(entry())], ", ")], " ")}
                  onPointerEnter={(event) => { if (event.pointerType !== "touch") { setActiveDay(entry()); queueMicrotask(() => placeDay(event.clientX, event.clientY)) } }}
                  onPointerMove={(event) => { if (event.pointerType !== "touch") placeDay(event.clientX, event.clientY) }} onPointerLeave={(event) => { if (event.pointerType !== "touch") setActiveDay(undefined) }}
                  onFocus={(event) => { const rect = event.currentTarget.getBoundingClientRect(); setActiveDay(entry()); queueMicrotask(() => placeDay(rect.left + rect.width / 2, rect.top + rect.height / 2)) }}
                  onBlur={() => setActiveDay(undefined)}
                  onKeyDown={(event) => { if (event.key !== "Enter" && event.key !== " ") return; event.preventDefault(); setSelectedDayKey(key); const rect = event.currentTarget.getBoundingClientRect(); setActiveDay(entry()); queueMicrotask(() => placeDay(rect.left + rect.width / 2, rect.top + rect.height / 2)) }}
                  onClick={(event) => { event.stopPropagation(); const rect = event.currentTarget.getBoundingClientRect(); setSelectedDayKey(key); setActiveDay(entry()); queueMicrotask(() => placeDay(event.clientX || rect.left + rect.width / 2, event.clientY || rect.top + rect.height / 2)) }} />
              }}</For>
            </svg>
            <Show when={activeDay()}>{(entry) => <div class="usage-chart__tooltip" ref={dayTooltip} style={{ left: `${dayPosition().left}px`, top: `${dayPosition().top}px` }} role="status"><strong>{entry().key}</strong><Show when={dayCost(entry()) !== ""}><span>Cost {dayCost(entry())}</span></Show><span>{count(entry().requests)} requests · {dayTokenNote(entry())}</span></div>}</Show>
            <div class="usage-chart__labels"><span>{periodDays() > 1 ? chartDays()[0]?.label : ""}</span><span>{chartDays()[Math.floor((periodDays() - 1) / 2)]?.label}</span><span>{periodDays() > 1 ? "Today" : ""}</span></div>
            <Show when={selectedDay()}>{(entry) => <div class="usage-chart__readout" role="status" aria-live="polite"><strong>{entry().key}</strong><span>{chartReadoutValue(entry())}</span></div>}</Show>
            <Show when={tableOpen()}><div id="usage-daily-table" class="usage-table-wrap"><table><caption>Daily usage, {chartPeriod()}</caption><thead><tr><th scope="col">Day</th><th scope="col">Cost</th><th scope="col">Tokens</th><th scope="col">Requests</th></tr></thead><tbody><For each={[...chartDays()].reverse()}>{(entry) => <tr><th scope="row">{entry.key}</th><td>{spendCostText(entry) || "—"}</td><td>{tokenFigure(entry, entry.tokens) ?? usageCoverage(entry)}</td><td>{count(entry.requests)}</td></tr>}</For></tbody></table></div></Show>
          </Show>
        </div>
        </Show>
    </section>
    </Show>
    <Show when={sections().overview}>
    <section class="usage-breakdown-section" aria-labelledby="usage-providers-breakdown">
      <h3 class="usage-summary__heading" id="usage-providers-breakdown">Breakdown</h3>
      <Show when={distribution().segments.length > 0} fallback={<p class="usage-message">No requests in this month.</p>}>
        <div class="usage-breakdown__mobile"><For each={distribution().segments}>{(segment) => <button type="button" class="usage-mobile-row usage-row-link" onClick={() => jump(views[2])}>
          <div class="usage-mobile-row__top"><div><strong class="usage-mobile-row__name"><Icon name="usage" size={16} />{segment.label}</strong><p>{Math.round(segment.share * 100)}% of this month</p></div><Icon name="chevron-right" size={16} /></div>
        </button>}</For></div>
      </Show>
    </section>
    <UsageFeatures state={overview()} connected={connected()} scope={scopeKey()} consent={remote.state().telemetryConsent} active={props.active}
      preparingTimedOut={preparingExhausted()} retry={() => {
        const scope = remote.scope()
        if (scope && connected() && props.active !== false) void remote.queries.loadUsageDashboard(scope, reports(), "reconnect", "overview")
      }} />
    <details class="usage-controls usage-more"><summary>More</summary><div class="usage-controls__body">
      <Show when={dailyData() && !scopedView()}>
          <div class="usage-tiles"><For each={tileIDs}>{(id) => <article class="usage-tile">
            <h3>{tileLabels[id]}</h3><strong>{spendCostText(tileValue(id)) || "—"}</strong>
            <p class="usage-tile__meta"><span>{count(tileValue(id).requests)} requests</span><span>{dayTokenNote(tileValue(id))}</span></p>
            <Show when={id === "last30"}><svg viewBox="0 0 100 32" aria-label="Spend trend over the last 30 days" role="img" preserveAspectRatio="none"><polyline points={sparkline()} /></svg></Show>
          </article>}</For></div>
      </Show>
      <div class="usage-overview-links" role="group" aria-label="Report shortcuts">
        <button type="button" class="usage-row-link" onClick={() => jump(views[1])}>View limits</button>
        <button type="button" class="usage-row-link" onClick={() => jump(views[12])}>Model incidents</button>
        <button type="button" class="usage-row-link" onClick={() => jump(views[2])}>View breakdown</button>
      </div>
    <section class="usage-visuals" aria-label="Provider distribution">
        <div class="usage-distribution" ref={providerCard} aria-labelledby="usage-distribution-title">
          <div class="usage-distribution__head"><div><h3 id="usage-distribution-title"><Icon name="package" />Provider distribution (current {zoneLabel()} month)</h3><p>Current {zoneLabel()} month</p></div>
            <div class="usage-distribution__controls"><div class={`usage-toggle${distributionMetric() === "tokens" ? " usage-toggle--tokens" : ""}`} role="group" aria-label="Distribution metric">
              <button type="button" aria-pressed={distributionMetric() === "spend"} onClick={() => setDistributionMetric("spend")}><Icon name="usage" />Spend</button>
              <button type="button" aria-pressed={distributionMetric() === "tokens"} onClick={() => setDistributionMetric("tokens")}><Icon name="hash" />Tokens</button>
            </div></div>
          </div>
          <Show when={monthlyData() && reportCostText(monthlyData()!.total) !== ""}><p class="usage-distribution__pricing">Pricing: {reportCostText(monthlyData()!.total)}</p></Show>
          <Show when={distributionMetric() === "tokens" && monthlyTokenNote()}>{(note) => <p class="usage-distribution__pricing">{note()}</p>}</Show>
          <UsageSectionFeedback state={monthly()} connected={connected()} kind="chart" label="monthly usage" preparingTimedOut={preparingExhausted()} retry={() => retry("monthly")} />
          <Show when={monthlyData()}><Show when={distribution().total > 0} fallback={<Show when={emptyDistribution()}>{(text) => <p class="usage-distribution__empty">{text()}</p>}</Show>}>
            <div class="usage-distribution__body">
              <div class="usage-distribution__chart" ref={distributionChart}>
              <svg class="usage-donut" viewBox="0 0 200 200" role="img" aria-label={`${distributionMetric() === "spend" ? "Estimated spend" : "Tokens"} by provider this ${zoneLabel()} month; ${bound() ? "reported" : "exact"} values are available in the legend`}>
                <circle class="usage-donut__track" cx="100" cy="100" r="72" fill="none" stroke-width="26" />
                <For each={segmentIDs()}>{(id, index) => {
                  const initial = arcs().find((segment) => segment.providerID === id)!
                  const segment = () => arcs().find((item) => item.providerID === id) ?? initial
                  return <circle class="usage-donut__arc" cx="100" cy="100" r="72" fill="none" stroke-width="26"
                    style={{ stroke: distributionColors[index() % distributionColors.length], "--usage-dash": `${segment().length} ${segment().circumference - segment().length}`, "--usage-circumference": segment().circumference, "stroke-dashoffset": segment().offset }}
                    tabindex="0" role="img" data-cursor="action" aria-label={`${segment().label}: ${joinParts([segment().costLabel === "" ? undefined : `cost ${segment().costLabel}`, `${Math.round(segment().share * 100)}% share`, distributionMetric() === "tokens" ? `${segmentTokens(segment())} ${monthlyTokenNote() ? "reported tokens" : "tokens"}` : undefined], ", ")}`}
                    onPointerEnter={(event) => { if (event.pointerType !== "touch") { setActiveProvider(id); queueMicrotask(() => placeProvider(event.clientX, event.clientY)) } }}
                    onPointerMove={(event) => { if (event.pointerType !== "touch") placeProvider(event.clientX, event.clientY) }} onPointerLeave={(event) => { if (event.pointerType !== "touch") setActiveProvider(undefined) }}
                    onFocus={(event) => { const rect = event.currentTarget.getBoundingClientRect(); setActiveProvider(id); queueMicrotask(() => placeProvider(rect.left + rect.width / 2, rect.top + rect.height / 2)) }}
                    onBlur={() => setActiveProvider(undefined)} onClick={(event) => { const rect = event.currentTarget.getBoundingClientRect(); setActiveProvider(id); queueMicrotask(() => placeProvider(event.clientX || rect.left + rect.width / 2, event.clientY || rect.top + rect.height / 2)) }} />
                }}</For>
              </svg>
              <div class="usage-donut__center">
                <strong class="usage-donut__total" role="img" tabindex={coarsePointer() ? undefined : "0"} aria-label={totalLabel()} data-tooltip={totalLabel()}>{shownTotal()}</strong>
                <span class="usage-donut__caption" ref={distributionCaption}>{distributionMetric() === "spend" ? "known USD" : monthlyTokenNote() ? "reported tokens" : "tokens"}</span>
              </div>
              <span class="usage-donut__probe" ref={distributionProbe} aria-hidden="true">{exactTotal()}</span>
              </div>
              <Show when={activeSegment()}>{(segment) => <div class="usage-distribution__tooltip" ref={providerTooltip} style={{ left: `${providerPosition().left}px`, top: `${providerPosition().top}px` }} role="status"><strong>{segment().label}</strong><span>{joinParts([segment().costLabel === "" ? undefined : `Cost ${segment().costLabel}`, `${Math.round(segment().share * 100)}% share`])}</span><Show when={distributionMetric() === "tokens"}><span>{segmentTokens(segment())} {monthlyTokenNote() ? "reported tokens" : "tokens"}</span></Show></div>}</Show>
              <ul class="usage-distribution__legend" aria-label={distributionMetric() === "spend" ? "Providers by estimated spend in USD" : "Providers by tokens"}><For each={segmentIDs()}>{(id, index) => {
                const initial = distribution().segments.find((segment) => segment.providerID === id)!
                const segment = () => distribution().segments.find((item) => item.providerID === id) ?? initial
                return <li>
                <span class="usage-distribution__swatch" style={{ background: distributionColors[index() % distributionColors.length] }} aria-hidden="true" />
                <span class="usage-distribution__name"><ProviderLogo providerID={segment().providerID} />{segment().label}</span><span>{Math.round(segment().share * 100)}%</span><strong>{distributionMetric() === "spend" ? segment().costLabel : segmentTokens(segment())}</strong>
              </li>
              }}</For></ul>
            </div>
          </Show></Show>
        </div>
    </section>
    {generationOverview()}
    <Show when={dailyData()}><UsageTrends periodDays={periodDays()} daily={dailyData()} now={now()} timeZone={selectedZone()} zoneLabel={zoneLabel()} scope={dailyScope()} /></Show>
    <Show when={monthlyData()}><ModelSpeedComparison monthly={monthlyData()} providers={providerData() ?? []} /></Show>

    </div></details>
    </Show>
    <Show when={sections().quotas}>
    <section class="usage-breakdown-section usage-consumption" aria-label="Recorded token consumption"><div class="usage-section-head"><UsageHeading level={2} id="usage-consumption-title"><Icon name="zap" />Recorded consumption · Backend</UsageHeading></div>
      <Show when={!connected() && quota()?.data}><p class="usage-message" role="status">Offline · showing the last saved rates</p></Show>
      <UsageSectionFeedback state={quota()} connected={connected()} label="recorded consumption" retry={() => retry("quota")} />
      <Show when={!forecastData() && !quota() && !connected()}><p class="usage-message" role="status">Connect to a machine to see recorded consumption.</p></Show>
      <Show when={forecastData()?.localRates?.length}><ul class="usage-consumption__list"><For each={forecastData()?.localRates}>{(rate) => {
        const row = consumptionRow(rate)
        return <li class="usage-consumption__row" data-needs-profile={consumptionNeedsProfile(forecastData()?.localRates ?? [], rate) ? "" : undefined}><span class="usage-consumption__identity"><ProviderLogo providerID={rate.providerID} /><span class="usage-consumption__name"><span>{row.parts.provider}</span><Show when={row.parts.model}><span> · {row.parts.model}</span></Show><span class="usage-consumption__profile"> · {row.parts.profile}</span></span></span><span class="usage-consumption__rates"><span class="usage-consumption__tokens">{row.tokens}</span><span class="usage-consumption__cost">{row.cost}</span></span>
          <UsageDetails label={row.identity} groups={[{ lines: row.details }]} /></li>
      }}</For></ul></Show>
      <Show when={forecastData()?.localRates?.length === 0}><p class="usage-message">No recorded consumption in the observation window.</p></Show>
    </section>

    </Show>
    <Show when={sections().breakdown}>
    <section class="usage-breakdown-section" aria-labelledby="usage-breakdown-title">
      <div class="usage-breakdown__head"><div class="visually-hidden"><UsageHeading level={2} id="usage-breakdown-title"><Icon name="sessions" />Breakdown</UsageHeading><p class="usage-message">{activeScreenEntry().title} · {activeScreenEntry().description}</p></div><Show when={displayed()?.rows.length}><span class="usage-breakdown__summary">Showing {(shownInput().offset ?? 0) + 1}–{(shownInput().offset ?? 0) + (displayed()?.rows.length ?? 0)} of {count(displayed()?.rowCount ?? 0)} {names[shownInput().group].toLowerCase()}s · {usageRangeLabel(filters(), todayBounds())}<Show when={usageScopeLabel(displayed()?.scope)}>{(scope) => <> · {scope()}</>}</Show></span></Show>
      </div>
      <details class="usage-controls"><summary>Filters and grouping</summary><div class="usage-controls__body">
      <Show when={!usagePhone.phone()}><UsageGroupControl value={group()} onChange={selectGroup} /></Show>
      <Show when={usagePhone.phone()} fallback={<UsageFilterControls value={filters()} providers={filterProviders()} onChange={(value) => { holdRows(); batch(() => { setFilters(value); writeUsagePeriod(value); setOffset(0) }) }} />}>
        <UsageFilterSummary group={group()} filters={filters()} providers={filterProviders()} onApply={applyFilters} />
      </Show>
      </div></details>
      <Show when={hasDimensionFilter()}><p class="usage-message"><button type="button" class="usage-row-link" onClick={() => applyFilters(group(), { ...filters(), provider: "", profile: "", model: "", effort: "" })}>Reset filters</button></p></Show>
      <Show when={breakdownRowNote(shownInput().group)}>{(note) => <p class="usage-message">{note()}</p>}</Show>
      <div id="usage-breakdown-panel" role="region" aria-label={`${names[shownInput().group]} usage breakdown`} class="usage-breakdown" aria-busy={breakdownPending() ? "true" : "false"}>
        <Show when={!connected() && displayed()}><p class="usage-message" role="status">Offline · showing the last saved breakdown</p></Show>
        <UsageSectionFeedback state={breakdown()} retained={displayed() !== undefined} connected={connected()} label="breakdown" preparingTimedOut={preparingExhausted()} retry={() => retry("breakdown")} />
        <Show when={displayed()}>
          <UsageReportSummary group={names[shownInput().group]} rows={displayed()!.rows} total={displayed()!.total} rowCount={displayed()!.rowCount} metric={chartMetric()} onMetric={setChartMetric}
            label={(row) => shownInput().group === "model" || row.dimensions ? rowIdentity(row)?.model ?? reportLabel(row, shownInput().group) : reportLabel(row, shownInput().group)} />
          <h3 class="usage-summary__heading">Breakdown</h3>
          <Show when={(displayed()?.rows.length ?? 0) > 0} fallback={<p class="usage-message">{hasDimensionFilter() ? "No requests match the current filters." : filters().range === "all" ? "No requests in retained history." : "No requests in this period."}</p>}>
          <div class="usage-breakdown__mobile" ref={mobileRows} style={{ "min-height": `${minimumRowsHeight()}px` }}><For each={displayed()?.rows}>{(row: UsageReportRow) => {
            const identity = () => shownInput().group === "model" || row.dimensions ? rowIdentity(row) : undefined
            return <article class={`usage-mobile-row${selectedProjectKey() === row.key && shownInput().group === "project" ? " usage-breakdown-row--selected" : ""}`} data-row-key={row.key}><div class="usage-mobile-row__top"><div><strong class="usage-mobile-row__name"><Icon name="usage" size={16} />{identity()?.model ?? reportLabel(row, shownInput().group)}</strong><Show when={identity()}><span class="usage-provider-chip">{identity()?.provider}</span></Show></div><b>{reportCostText(row)}</b></div>
              <p>{count(row.physical)} requests<Show when={tokenFigure(row, row.tokens.input)}>{(input) => <> · {input()} in / {tokenFigure(row, row.tokens.output)} out</>}</Show><Show when={cacheReadFigure(row)}>{(read) => <> · {read()} cache read</>}</Show><Show when={cacheWriteFigure(row)}>{(write) => <> · {write()} cache write</>}</Show></p>
              <Show when={row.dimensions?.group === "task" && row.dimensions.sessionID}><p>Duration: {taskDurationText(row)}</p></Show>
              <Show when={row.owner}><p>Owner: {renderTaskOwner(row)}</p></Show>
              <Show when={usageCoverage(row)}>{(note) => <p>{note()}</p>}</Show>
              <Show when={speedCells(row.speed).average !== "" || speedCells(row.speed).ttft !== ""}><p class="usage-mobile-row__speed">{joinParts([speedCells(row.speed).average === "" ? undefined : `${speedCells(row.speed).average} avg`, speedCells(row.speed).ttft === "" ? undefined : `P95 TTFT ${speedCells(row.speed).ttft}`])}</p></Show>
              <Show when={renderRowAction(row)}>{(action) => <div class="usage-mobile-row__actions">{action()}</div>}</Show>
              <UsageStatisticsDetails tokens={row.tokens} speed={row.speed} cost={reportCost(row)} tokenCoverage={row} />
            </article>
          }}</For></div>
          <button class="usage-breakdown__table-toggle" type="button" aria-expanded={breakdownTableOpen()} aria-controls="usage-breakdown-table" onClick={() => setBreakdownTableOpen(!breakdownTableOpen())}><Icon name="sessions" />{breakdownTableOpen() ? "Hide table" : "View table"}</button>
          <div id="usage-breakdown-table" class="usage-table-wrap usage-breakdown__table" classList={{ "usage-breakdown__table--open": breakdownTableOpen() }}><table><caption>{names[shownInput().group]} by usage</caption><thead><tr><th scope="col"><button type="button" aria-label={`Sort by ${names[shownInput().group]}`} onClick={() => setSorting("key")}>{names[shownInput().group]}{shownInput().sort === "key" ? shownInput().order === "asc" ? " ↑" : " ↓" : ""}</button></th><Show when={shownInput().group === "task"}><th scope="col" data-tooltip="First start to last end, idle time included">Duration</th><th scope="col" data-tooltip="Session that launched the task">Owner</th></Show><For each={columns}>{(column) => <th scope="col"><button type="button" aria-label={`Sort by ${column.label}`} onClick={() => setSorting(column.key)}>{column.label}{shownInput().sort === column.key ? shownInput().order === "asc" ? " ↑" : " ↓" : ""}</button></th>}</For><th scope="col" data-tooltip="Mean of per-request output rates">Avg tok/s</th><th scope="col" data-tooltip="Output tokens over generation time, all requests">Agg tok/s</th><th scope="col" data-tooltip="95th percentile of time to first output">P95 TTFT</th></tr></thead><tbody><For each={displayed()?.rows}>{(row: UsageReportRow) => {
            const identity = () => shownInput().group === "model" || row.dimensions ? rowIdentity(row) : undefined
            return <tr class={selectedProjectKey() === row.key && shownInput().group === "project" ? "usage-breakdown-row--selected" : undefined} data-row-key={row.key}><th scope="row"><span>{identity()?.model ?? reportLabel(row, shownInput().group)}</span><Show when={identity()}><span class="usage-provider-chip">{identity()?.provider}</span></Show>{renderRowAction(row)}<UsageStatisticsDetails tokens={row.tokens} speed={row.speed} cost={reportCost(row)} tokenCoverage={row} /></th><Show when={shownInput().group === "task"}><td>{row.dimensions?.group === "task" && row.dimensions.sessionID ? taskDurationText(row) : "—"}</td><td>{renderTaskOwner(row) ?? "—"}</td></Show><td>{count(row.physical)}</td><td>{totalTokenFigure(row)}</td><td>{tokenFigure(row, row.tokens.input)}</td><td>{tokenFigure(row, row.tokens.output)}</td><td>{tokenFigure(row, row.tokens.reasoning)}</td><td>{cacheReadFigure(row) ?? "not reported"}</td><td>{cacheWriteFigure(row) ?? "not reported"}</td><td class="usage-table__cost">{reportCostText(row)}<Show when={row.costProvenance === "current_catalog"}><small>estimate</small></Show></td><td>{speedCells(row.speed).average}</td><td>{speedCells(row.speed).aggregate}</td><td>{speedCells(row.speed).ttft}</td></tr>
          }}</For></tbody></table></div>
          <div class="usage-breakdown__feedback" aria-live="polite"><Show when={updating()}><span role="status">{breakdown()?.phase === "preparing" ? `Preparing ${names[group()].toLowerCase()} report…` : `Loading ${names[group()].toLowerCase()} report…`}</span></Show><Show when={!updating() && breakdown()?.phase === "preparing" && preparingExhausted()}><span role="status">Still preparing {names[group()].toLowerCase()} report. <button type="button" disabled={!connected()} onClick={() => retry("breakdown")}>Retry</button></span></Show></div>
          <div class="usage-pagination"><span>Showing {(shownInput().offset ?? 0) + 1}–{(shownInput().offset ?? 0) + (displayed()?.rows.length ?? 0)} of {count(displayed()?.rowCount ?? 0)}</span><div><button type="button" aria-label="Previous breakdown page" data-tooltip="Previous page" disabled={updating() || (shownInput().offset ?? 0) === 0} onClick={previousPage}><Icon name="arrow-left" /><span class="usage-action-label">Previous</span></button><button type="button" aria-label="Next breakdown page" data-tooltip="Next page" disabled={updating() || displayed()?.nextOffset === undefined} onClick={nextPage}><span class="usage-action-label">Next</span><Icon name="arrow-right" /></button></div></div>
          <Show when={usageCoverage(displayed()!.total)}>{(note) => <p class="usage-scope-total">{note()}</p>}</Show>
          <Show when={reportCostText(displayed()!.total) !== ""}><p class="usage-scope-total">Full scope: {reportCostText(displayed()!.total)}</p></Show>
          </Show>
        </Show>
      </div>
    </section>
    </Show>
    <Show when={sections().incidents}>
    <ModelIncidents phone={usagePhone.phone()} usageLost={daily()?.phase === "unsupported"} />
    </Show>
    <footer class="usage-cost-note">Costs are estimates from recorded usage and model pricing, not provider bills. Analytics use configurable request-date retention (default 30 days), independently of Session deletion. Session-owned prompt and task views can have a shorter retained history.</footer>
  </div>
}

function ProviderCard(props: { readonly provider: () => UsageProvider; readonly now: number; readonly providers: readonly UsageProvider[]; readonly forecasts?: RemoteUsageForecast["quotas"]; readonly forecastAsOf?: number; readonly forecastState: string; readonly timeZone?: string; readonly retry: () => void; readonly retryDisabled: boolean }) {
  const label = (value: string) => value.replaceAll("_", " ")
  const status = () => providerLimitStatus(props.provider(), props.timeZone)
  const heading = () => providerHeading(props.provider())
  const windowKey = (window: UsageWindow) => JSON.stringify([window.id, window.unit])
  const forecastFor = (window: UsageWindow) => matchingQuotaForecast(props.provider(), window, props.providers, props.forecasts)
  const detailGroups = () => [
    { lines: providerProvenanceLines(props.provider()) },
    ...props.provider().windows.flatMap((window) => {
      const forecast = forecastFor(window)
      return forecast === undefined ? [] : [{ title: window.label, lines: forecastDetails(forecast, props.now, props.forecastAsOf) }]
    }),
  ]
  return <article class="usage-provider" data-provider-id={props.provider().providerID}>
    <header class="usage-provider__head"><div class="usage-provider__identity"><h3><ProviderLogo providerID={props.provider().providerID} />{heading().name}</h3><span class={`usage-status usage-status--${props.provider().status}`} data-tooltip={label(props.provider().status)} aria-label={`${label(props.provider().status)} quota status`} /><Show when={heading().plan}><span class="usage-provider__plan">{heading().plan}</span></Show><Show when={props.provider().status !== "available"}><span class="usage-provider__state">{label(props.provider().status)}</span></Show></div>
      <span class="usage-provider__freshness">{props.provider().status === "available" ? "Synced" : props.provider().status === "stale" ? "Last success" : "Checked"} <time datetime={new Date(props.provider().updatedAt).toISOString()}>{relativeFreshness(props.provider().updatedAt, props.now)}</time></span></header>
    <Show when={status()}>{(value) => <p class="usage-message" role={props.provider().status === "error" || props.provider().status === "stale" && props.provider().message !== undefined ? "alert" : undefined}>{value().text}
      <Show when={value().action === "retry"}> <button class="button button--secondary" type="button" disabled={props.retryDisabled} aria-label={`Check ${heading().name} limits again`} onClick={props.retry}>Retry</button></Show>
      <Show when={value().action === "sign-in"}> <button class="button button--secondary" type="button" aria-label={`Sign in to ${heading().name}`} onClick={(event) => window.dispatchEvent(new CustomEvent("ycoding:connect-provider", { detail: { returnFocus: event.currentTarget } }))}>Sign in</button></Show>
    </p>}</Show>
    <Show when={props.provider().windows.length > 0}>
      <div class="usage-provider__windows"><For each={props.provider().windows.map(windowKey)}>{(key, index) => {
        const initial = props.provider().windows.find((window) => windowKey(window) === key)!
        const window = () => props.provider().windows.find((item) => windowKey(item) === key) ?? initial
        return <>
          <Show when={quotaGroupHeading(props.provider().windows, index())}>{(group) => <h4 class="usage-window-group">{group()}</h4>}</Show>
          <QuotaRow window={window} now={props.now} forecast={forecastFor(window())} forecastAsOf={props.forecastAsOf} forecastState={props.forecastState} />
        </>
      }}</For></div>
    </Show>
    <UsageDetails label={heading().name} groups={detailGroups()} />
  </article>
}

function QuotaRow(props: { readonly window: () => UsageWindow; readonly now: number; readonly forecast?: NonNullable<RemoteUsageForecast["quotas"]>[number]; readonly forecastAsOf?: number; readonly forecastState: string }) {
  const quota = () => quotaWindow(props.window(), props.now)
  const exhausted = () => quota().exhausted || props.forecast?.state === "exhausted"
  return <div class="usage-window" classList={{ "usage-window--exhausted": exhausted() }}><div class="usage-window__top"><span><strong>{props.window().label}</strong><Show when={quota().used}> <b>{quota().used} used</b></Show><Show when={quota().limit}> of {quota().limit}</Show><Show when={quota().remaining && !quota().used}> <b>{quota().remaining} remaining</b></Show></span>
      <Show when={exhausted()} fallback={<Show when={quota().pace}><span class={`usage-pace usage-pace--${quota().pace === "Ahead of pace" ? "ahead" : quota().pace === "Below pace" ? "below" : "on"}`}>{quota().pace?.toLowerCase()}</span></Show>}><span class="usage-pace usage-pace--exhausted">exhausted</span></Show>
    </div>
    <Show when={quota().fill !== undefined}><div class="usage-meter" role="progressbar" aria-label={`${props.window().label} used`} aria-valuenow={quota().fill} aria-valuemin="0" aria-valuemax="100"><span class="usage-meter__fill" style={{ width: `${quota().fill}%` }} /></div></Show>
    <div class="usage-window__details"><Show when={quota().reset}><span>{quota().reset}</span></Show><Show when={quota().remaining && quota().used}><span>{quota().remaining} {props.window().unit === "usd" ? "remaining" : "left"}</span></Show><Show when={props.window().unlimited}><span>Unlimited</span></Show></div>
    <Show when={props.forecast} fallback={<p class="usage-window__details">{props.forecastState === "loading" || props.forecastState === "idle" ? "Reading the forecast" : props.forecastState === "unsupported" ? "Update YCoding on this machine to see forecasts" : props.forecastState === "error" ? "The forecast lookup failed. Refresh provider limits to retry." : "No forecast for this window yet"}</p>}>{(value) => <QuotaForecastStatus forecast={value()} asOf={props.forecastAsOf ?? props.now} />}</Show>
  </div>
}
