import { batch, createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js"
import { browserStorage, readStored, writeStored } from "../../../../lib/storage"
import { createRemoteQuery } from "../../../query"
import type { RemoteStore } from "../../../store"
import { costCoverage, forecastDetails, providerProvenanceLines } from "../../usage-accounting"
import { UsageFeatures } from "../../usage-features"
import { commitUsageFilterDraft, defaultUsageFilters, usageFilterDraft, usageFilterSummary, usageGroups, usageRangeChoices, type UsageFiltersPresentation, type UsageGroupPresentation } from "../../usage-filter-model"
import {
  breakdownRowNote, cacheHitFigure, cacheReadFigure, cacheWriteFigure, dailySpend, matchingQuotaForecast, money, promptRowName, providerDistribution, providerHeading,
  providerLimitStatus, quotaWindow, reportCost, reportCostText, reportIdentity, reportLabel, sortProvidersActiveFirst, taskDurationText, tokenCount,
  totalTokenFigure, usageBounds, usageCoverage, usageProviderKey, usageReportInputs, usageScopeLabel, usageStageReportKey, usageZoneKey, visibleProviders,
  type UsageProvider, type UsageReport, type UsageReportInput, type UsageReportRow, type UsageSection, type UsageSectionName,
} from "../../usage-model"
import { readUsagePeriod, writeUsagePeriod } from "../../usage-period"
import { keepUsageCurrent } from "../../usage-reread"
import { MISSING_REPORT_RETRY_DELAYS_MS, nextPreparingSettleDelay, resolveUsageScreen, usageRowNavigation, usageTickRead } from "../../usage-screens"
import { latencyLabel, liveRate, rateLabel } from "../../usage-speed-model"
import { createDocumentVisibility } from "../../visibility"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { PageList } from "./paging"
import { dateLabel, Pick, SignalPlot, useDetail } from "./shared"

type Options = { filters: UsageFiltersPresentation; group: UsageGroupPresentation; offset: number; sort: UsageReportInput["sort"]; order: UsageReportInput["order"] }
const optionsByStore = new WeakMap<RemoteStore, { device: string; options: Options }>()
const initial: Options = { filters: { ...defaultUsageFilters, range: "last7" }, group: "model", offset: 0, sort: "cost", order: "desc" }
const sortKinds = [{ id: "cost", label: "Spend" }, { id: "tokens", label: "Tokens" }, { id: "steps", label: "Steps" }, { id: "key", label: "Name or date" }, { id: "input", label: "Input" }, { id: "output", label: "Output" }, { id: "reasoning", label: "Reasoning" }, { id: "cacheRead", label: "Cache reads" }, { id: "cacheWrite", label: "Cache writes" }] as const

function measuredCost(value: UsageReport["total"]) {
  return value.costCoverage?.pricedRequests === 0 ? undefined : value.cost
}

function price(value: UsageReport["total"]) {
  const coverage = value.costCoverage
  if (coverage?.pricedRequests === 0 && coverage.unpricedRequests > 0) return reportCostText(value)
  const amount = measuredCost(value)
  if (amount === undefined) return value.logical === 0 ? "No requests" : "Price not reported"
  if (value.costProvenance === "current_catalog") return `${money(amount)} estimated${coverage?.unpricedRequests ? " · incomplete" : ""}`
  return coverage?.unpricedRequests ? `${reportCostText(value)} · incomplete` : reportCostText(value)
}

function useReports(phone: PhoneProps) {
  const detail = useDetail(phone)
  const remote = detail.remote
  const store = remote.store
  const visible = createDocumentVisibility()
  const screen = resolveUsageScreen(phone.target.screen)
  const device = createMemo(() => JSON.stringify([detail.state().owner?.id, detail.state().activeDeviceID]))
  const retained = optionsByStore.get(store)
  const previous = retained?.device === device() ? retained.options : initial
  const [options, update] = createSignal({ ...previous, group: screen?.group ?? previous.group, offset: screen?.group ? 0 : previous.offset,
    filters: { ...previous.filters, ...readUsagePeriod() } })
  const [now, setNow] = createSignal(Date.now())
  const [local, setLocal] = createSignal(readStored(browserStorage(), usageZoneKey, value => value === "local") ?? false)
  const zone = createMemo(() => local() ? Intl.DateTimeFormat().resolvedOptions().timeZone : undefined)
  const date = createMemo(() => usageBounds(now(), zone(), 1).from)
  const inputs = createMemo(() => {
    const value = options()
    const f = value.filters
    return usageReportInputs(date(), zone(), { group: value.group, offset: value.offset, sort: value.sort, order: value.order, providerID: f.provider, modelID: f.model, profile: f.profile, selectedEffort: f.effort, range: f.range, from: f.from, to: f.to })
  })
  const updateOptions = (next: Partial<Options>) => {
    const merged = { ...options(), offset: 0, ...next }
    if (next.filters) writeUsagePeriod(next.filters)
    optionsByStore.set(store, { device: device(), options: merged })
    update(merged)
  }
  const chooseZone = (id: string) => {
    if (!writeStored(browserStorage(), usageZoneKey, id)) return phone.notify("Time zone could not be saved in this browser.", true)
    batch(() => { setLocal(id === "local"); updateOptions({ offset: 0 }) })
  }
  const stage = createRemoteQuery(store.queryClient, () => remote.queries.usageStage(remote.scope()))
  const overview = createMemo(() => stage().data?.overview)
  const quota = createMemo(() => stage().data?.quota)
  const daily = createMemo(() => stage().data?.reports[usageStageReportKey("daily", inputs().daily)])
  const breakdown = createMemo(() => stage().data?.reports[usageStageReportKey("breakdown", inputs().breakdown)])
  const monthly = createMemo(() => stage().data?.reports[usageStageReportKey("monthly", inputs().monthly)])
  const phases = createMemo(() => [overview()?.phase, quota()?.phase, daily()?.phase, monthly()?.phase, breakdown()?.phase])
  const supported = createMemo(() => visible() && detail.online() && !!remote.scope())
  const [settlingReports, setSettlingReports] = createSignal(false)
  const reading = createMemo(() => {
    if (!supported()) return false
    const shown = phone.id === "quota" ? [quota()?.phase] : [overview()?.phase, daily()?.phase, monthly()?.phase, breakdown()?.phase]
    return shown.includes("loading") || shown.includes("preparing") && (settlingReports() || phases().includes("loading"))
  })
  const revision = remote.select(s => s.inventoryRevision)
  const featureScope = createMemo(() => JSON.stringify([device(), detail.state().generation]))
  const retryFeatures = () => {
    const scope = remote.scope()
    if (scope && supported()) void remote.queries.loadUsageDashboard(scope, inputs(), "reconnect", "overview")
  }
  let entered: string | undefined
  let settleCount = 0
  let settling = ""
  let keeper: ReturnType<typeof keepUsageCurrent> | undefined
  createEffect(on(device, () => update(initial), { defer: true }))
  createEffect(on(remote.scope, scope => {
    if (scope) onCleanup(() => remote.queries.releaseUsageDashboard(scope, false))
  }))
  createEffect(on([supported, remote.scope, inputs], () => {
    const scope = remote.scope()
    if (!scope || !supported()) { entered = undefined; return }
    const requested = inputs()
    const key = JSON.stringify(scope)
    const reason = entered === key ? "filter" : "entry"
    entered = key
    void remote.queries.loadUsageDashboard(scope, requested, reason)
  }))
  createEffect(on(revision, () => {
    const scope = remote.scope()
    if (scope && supported()) void remote.queries.loadUsageDashboard(scope, inputs(), "publication")
  }, { defer: true }))
  createEffect(() => {
    const scope = remote.scope()
    const requested = inputs()
    if (!scope || !supported() || phases().includes("loading")) return
    const key = phases().includes("preparing") ? JSON.stringify([scope, requested, revision()]) : ""
    if (settling !== key) { settling = key; settleCount = 0 }
    const delay = overview()?.phase === "preparing" ? nextPreparingSettleDelay(settleCount) : MISSING_REPORT_RETRY_DELAYS_MS[settleCount]
    if (!key || delay === undefined) return
    let current = true
    setSettlingReports(true)
    const timer = setTimeout(() => {
      settleCount += 1
      void remote.queries.loadUsageDashboard(scope, requested, "settle").finally(() => {
        if (current) setSettlingReports(false)
      })
    }, delay)
    onCleanup(() => {
      current = false
      clearTimeout(timer)
      setSettlingReports(false)
    })
  })
  onMount(() => {
    keeper = keepUsageCurrent(() => {
      const scope = remote.scope()
      if (!scope || !supported()) return undefined
      const previous = date()
      setNow(Date.now())
      if (date() !== previous) return undefined
      const read = usageTickRead(phases())
      return remote.queries.loadUsageDashboard(scope, inputs(), read.reason, "section" in read ? read.section : undefined)
    })
    onCleanup(() => keeper?.stop())
  })
  const retry = (section?: UsageSectionName) => {
    const scope = remote.scope()
    if (!scope || !supported()) return
    settleCount = 0
    setNow(Date.now())
    void remote.queries.loadUsageDashboard(scope, inputs(), section ? "retry" : "refresh", section)
    keeper?.afterCheck()
  }
  return { phone, detail, screen, options, updateOptions, chooseZone, zone, inputs, now, overview, quota, daily, monthly, breakdown, supported, retry, phases, reading, featureScope, retryFeatures }
}

type Data = ReturnType<typeof useReports>
type Page = { data: Data }

function Status(props: Page & { section?: UsageSection<unknown>; id: UsageSectionName; name: string }) {
  const status = () => props.section?.phase
  const text = () => {
    if (!props.data.detail.online()) return props.section?.data ? `Offline · last reported ${props.name}` : `Connect to see ${props.name}.`
    if (props.section?.message) return props.section.message
    if (status() === "ready") return undefined
    if (status() === "preparing") return `Preparing ${props.name}…`
    if (status() === "unsupported") return `Update YCoding on this machine to see ${props.name}.`
    if (status() === "error") return `Could not read ${props.name}.`
    return `Reading ${props.name}…`
  }
  return <>
    <Show when={text()}>{word => <PhoneNotice error={status() === "error"}>{word()}{props.section?.data && props.data.detail.online() && status() !== "ready" ? " Showing last confirmed data." : ""}</PhoneNotice>}</Show>
    <Show when={props.section?.asOf}>{at => <p class="pd-detail">{props.name} · {dateLabel(at())}</p>}</Show>
    <Show when={status() === "error" || status() === "preparing"}><PhoneRow title={`Retry ${props.name}`} icon="refresh" disabled={!props.data.supported()} onClick={() => props.data.retry(props.id)}/></Show>
  </>
}

function Filters(props: Page) {
  const data = props.data
  const [open, show] = createSignal(false)
  const [draft, edit] = createSignal(usageFilterDraft(data.options().group, data.options().filters))
  const valid = createMemo(() => commitUsageFilterDraft(draft()))
  const names = [{ id: "provider", label: "Provider ID" }, { id: "model", label: "Model ID" }, { id: "profile", label: "Profile" }, { id: "effort", label: "Selected effort" }] as const
  return <>
    <PhoneRow title="Filters" icon="list" detail={usageFilterSummary(data.options().group, data.options().filters).join(" · ")} value={open() ? "Hide" : "Edit"} onClick={() => {
      edit(usageFilterDraft(data.options().group, data.options().filters)); show(value => !value)
    }}/>
    <Show when={open()}>
      <Pick title="Group by" options={usageGroups.map(item => ({ id: item.value, label: item.label }))} value={draft().group} onChange={group => edit(value => ({ ...value, group }))}/>
      <Pick title="Period" options={usageRangeChoices.map(item => ({ id: item.value, label: item.label }))} value={draft().range} onChange={range => edit(value => ({ ...value, range }))}/>
      <Show when={draft().range === "custom"}>
        <label class="phone__field">From, UTC<input type="date" value={draft().fromText} onInput={event => edit(value => ({ ...value, fromText: event.currentTarget.value }))}/></label>
        <label class="phone__field">To, UTC (exclusive)<input type="date" value={draft().toText} onInput={event => edit(value => ({ ...value, toText: event.currentTarget.value }))}/></label>
        <Show when={!valid()}><PhoneNotice error>Choose a start date before the end date.</PhoneNotice></Show>
      </Show>
      <For each={names}>{field => <label class="phone__field">{field.label}<input value={draft()[field.id]} maxlength={128} autocapitalize="off" onInput={event => edit(value => ({ ...value, [field.id]: event.currentTarget.value }))}/></label>}</For>
      <div class="pd-actions"><PhoneButton tone="secondary" onClick={() => edit(usageFilterDraft("model", initial.filters))}>Reset</PhoneButton><PhoneButton disabled={!valid()} onClick={() => {
        const next = valid()
        if (next) { data.updateOptions(next); show(false) }
      }}>Apply filters</PhoneButton></div>
    </Show>
    <Pick title="Time zone" options={[{ id: "utc", label: "UTC" }, { id: "local", label: Intl.DateTimeFormat().resolvedOptions().timeZone }]} value={data.zone() ? "local" : "utc"} onChange={data.chooseZone}/>
    <Pick title="Sort by" options={sortKinds} value={data.options().sort ?? "cost"} onChange={sort => data.updateOptions({ sort })}/>
    <Pick title="Order" options={[{ id: "asc", label: "Ascending" }, { id: "desc", label: "Descending" }]} value={data.options().order ?? "desc"} onChange={order => data.updateOptions({ order })}/>
  </>
}

function Metrics(props: { value: UsageReport["total"]; speed?: UsageReport["speed"] }) {
  const row = () => props.value
  const cost = createMemo(() => reportCost(row()))
  return <div class="pd-fact">
    <strong>{price(row())}</strong>
    <Show when={cost()}>{value => <p>{costCoverage(value())}</p>}</Show>
    <p>{row().logical.toLocaleString()} logical · {row().physical.toLocaleString()} provider requests</p>
    <p>Tokens · {totalTokenFigure(row()) ?? "No token count"}</p>
    <p>Cache read · {cacheReadFigure(row()) ?? "No read count"}</p>
    <p>Cache write · {cacheWriteFigure(row()) ?? "No write count"}</p>
    <Show when={cacheHitFigure(row())}>{ratio => <p>Cache hit · {ratio()}</p>}</Show>
    <Show when={usageCoverage(row())}>{label => <p>{label()}</p>}</Show>
    <Show when={props.speed}>{speed => <>
      <p>First output · p50 {latencyLabel(speed().firstOutputP50Ms) || "no sample"} · p95 {latencyLabel(speed().firstOutputP95Ms) || "no sample"}</p>
      <p>Generation · {rateLabel(speed().meanTokensPerSecond) || "no rate sample"} · {speed().generationSamples} samples</p>
    </>}</Show>
  </div>
}

function Row(props: Page & { entry: UsageReportRow; rank: number }) {
  const data = props.data
  const row = props.entry
  const [open, show] = createSignal(false)
  const group = () => data.options().group
  const name = createMemo(() => reportIdentity(row, data.quota()?.data?.providers ?? [], promptRowName(row, props.rank, data.detail.state().sessions, data.detail.view())))
  const title = () => row.model || row.dimensions ? name()?.model || row.label : reportLabel(row, group(), data.now())
  const nav = () => usageRowNavigation(row, group(), data.detail.state().activeDeviceID)
  const follow = () => {
    const item = nav()
    if (!item) return
    if (item.kind === "open-session") return data.phone.openSession(item.sessionID, row.dimensions?.group === "prompt" ? row.dimensions.anchor?.inputID : undefined)
    if (item.kind === "open-projects") return data.phone.go("projects")
    const filters = data.options().filters
    if (item.kind === "drill-profile") return data.updateOptions({ filters: { ...filters, provider: item.providerID, profile: item.profile }, group: "model" })
    if (item.kind === "drill-model-id") return data.updateOptions({ filters: { ...filters, model: item.modelID }, group: "provider" })
    data.updateOptions({ filters: { ...filters, provider: item.providerID }, group: "model" })
  }
  return <>
    <PhoneRow title={title()} icon="run" tone="info" value={price(row)} detail={name()?.provider || `${row.physical} requests`} onClick={() => show(value => !value)}/>
    <Show when={open()}>
      <Metrics value={row} speed={row.speed}/>
      <Show when={row.duration}><p class="pd-prose">Task · {taskDurationText(row)}</p></Show>
      <Show when={nav()}>{jump => <PhoneRow title={jump().label} icon="arrow-right" onClick={follow}/>}</Show>
      <Show when={row.model}>{model => <PhoneRow title="Model profile" detail={`${model().providerID} · ${model().id}`} icon="cpu" onClick={() => data.phone.go("profile", { itemID: JSON.stringify([model().providerID, model().id]), revision: model().profile })}/>}</Show>
    </Show>
  </>
}

const providerTitle = (provider: UsageProvider) => {
  const heading = providerHeading(provider)
  return [heading.name, heading.plan].filter(Boolean).join(" · ")
}

function windowReading(unlimited: boolean | undefined, details: ReturnType<typeof quotaWindow>) {
  if (unlimited) return "Unlimited"
  if (details.remaining !== undefined) return `${details.remaining} left`
  if (details.used !== undefined) return `${details.used} used`
  return details.limit !== undefined ? `Limit: ${details.limit}` : "No limit data"
}

function ProviderLimits(props: Page) {
  const data = props.data
  const providers = createMemo(() => sortProvidersActiveFirst(visibleProviders(data.quota()?.data?.providers ?? [])))
  return <Show when={providers().length}>
    <PhoneSection title="Provider limits"/>
    <ul class="phone-providers" aria-label="Provider limits">
      <For each={providers()}>{provider => {
        const summary = createMemo(() => provider.windows.map(window => {
          const details = quotaWindow(window, data.now())
          return `${window.label}: ${windowReading(window.unlimited, details)}`
        }).join(" · "))
        return <li><PhoneRow title={providerTitle(provider)} label={`Quota details for ${providerTitle(provider)}`} icon="usage" tone="info" popup
          detail={summary() || providerLimitStatus(provider, data.zone())?.text || "No limits reported"}
          onClick={() => data.phone.showSheet("quota", { itemID: usageProviderKey(provider) })}/></li>
      }}</For>
    </ul>
  </Show>
}

function Breakdown(props: Page) {
  const data = props.data
  const page = () => data.breakdown()?.data
  const filters = () => data.options().filters
  const days = createMemo(() => {
    const daily = data.daily()?.data
    if (!daily || !["last7", "last30"].includes(filters().range) || filters().profile || filters().effort) return undefined
    const keyed = new Map(daily.rows.map(row => [row.key, row]))
    return dailySpend(daily, data.now(), data.zone()).slice(filters().range === "last7" ? -7 : -30).map(day => ({ label: day.label, row: keyed.get(day.key) }))
  })
  const [measure, choose] = createSignal<"cost" | "tokens" | "requests">(data.phone.target.screen === 16 ? "tokens" : "cost")
  const distribution = createMemo(() => providerDistribution(data.monthly()?.data, data.quota()?.data?.providers ?? [], measure() === "tokens" ? "tokens" : "spend"))
  const rows = createMemo(() => days() ?? page()?.rows.map(row => ({ label: row.label, row })) ?? [])
  const amount = (row: UsageReport["total"]) => measure() === "cost" ? price(row) : measure() === "tokens" ? totalTokenFigure(row) === undefined ? "No token count" : `${totalTokenFigure(row)} tokens` : `${row.physical.toLocaleString()} requests`
  const values = createMemo(() => rows().map(({ row }) => !row ? undefined : measure() === "cost" ? measuredCost(row) : measure() === "tokens" ? totalTokenFigure(row) === undefined ? undefined : tokenCount(row.tokens) : row.physical))
  const options = data.options
  const title = () => usageRangeChoices.find(item => item.value === filters().range)?.label
  const offset = () => options().offset
  return <>
    <section class="pd-chart" aria-label="Usage over time">
      <header><strong>{page() ? amount(page()!.total) : "No usage total"}</strong><span>{title()}</span></header>
      <SignalPlot label={days() ? "Daily measurements" : "Current groups"} values={values()} format={(_, index) => {
        const point = rows()[index]
        return point?.row ? `${point.label} · ${amount(point.row)}` : "No reading for this point"
      }} empty="No measurements reported"/>
    </section>
    <Status data={data} section={data.breakdown()} name="Usage" id="breakdown"/>
    <Show when={days()}><Status data={data} section={data.daily()} name="Daily series" id="daily"/></Show>
    <Show when={days() && data.daily()?.revision !== data.breakdown()?.revision}><PhoneNotice>The daily series and totals are from different reports. Check their times.</PhoneNotice></Show>
    <Show when={data.overview()?.data?.backfilling}><PhoneNotice>Older usage is still being prepared.</PhoneNotice></Show>
    <Pick title="Measure" value={measure()} options={[{ id: "cost", label: "Cost · USD" }, { id: "tokens", label: "Tokens" }, { id: "requests", label: "Requests" }]} onChange={choose}/>
    <Show when={data.phone.id === "usage"}>
      <div class="pd-embed pd-features">
        <UsageFeatures state={data.overview()} connected={data.detail.online()} active={data.supported()}
          scope={data.featureScope()} consent={data.detail.state().telemetryConsent}
          preparingTimedOut={data.overview()?.phase === "preparing" && !data.reading()} retry={data.retryFeatures}/>
      </div>
      <PhoneRow title="Overview" value={title()} icon="run" tone="info" onClick={() => data.updateOptions(initial)}/>
      <PhoneRow title="By model" value="Cost" icon="run" tone="info" onClick={() => { data.updateOptions({ group: "model" }); data.phone.go("cost") }}/>
      <PhoneRow title="Quota" icon="run" tone="info" onClick={() => data.phone.go("quota")}/>
      <PhoneRow title="Incidents" icon="run" tone="info" onClick={() => data.phone.go("incidents")}/>
      <ProviderLimits data={data}/>
    </Show>
    <Show when={data.phone.id === "cost"}><PhoneRow title="Group by provider" icon="run" tone="info" onClick={() => data.updateOptions({ group: "provider" })}/></Show>
    <Filters data={data}/>
    <Show when={page()}>{report => <>
      <PhoneSection title={usageGroups.find(item => item.value === options().group)?.label ?? "Usage"}/>
      <p class="pd-detail">{usageScopeLabel(report().scope) ?? "Scope not reported"}</p>
      <Show when={breakdownRowNote(report().group)}>{note => <p class="pd-detail">{note()}</p>}</Show>
      <For each={report().rows} fallback={<PhoneNotice>No recorded requests in this range.</PhoneNotice>}>{(entry, i) => <Row data={data} entry={entry} rank={offset() + i() + 1}/>}</For>
      <Show when={offset() > 0 || report().nextOffset !== undefined}>
        <p class="pd-detail">{offset() + 1}–{offset() + report().rows.length} of {report().rowCount}</p>
        <div class="pd-actions"><PhoneButton tone="secondary" disabled={!offset()} onClick={() => data.updateOptions({ offset: Math.max(0, offset() - 25) })}>Previous</PhoneButton><PhoneButton tone="secondary" disabled={report().nextOffset === undefined} onClick={() => data.updateOptions({ offset: report().nextOffset ?? 0 })}>Next</PhoneButton></div>
      </Show>
      <Metrics value={report().total} speed={report().speed}/>
    </>}</Show>
    <PhoneSection title="Live output"/>
    <Status data={data} section={data.overview()} id="overview" name="Live readings"/>
    <Show when={data.overview()?.data?.live}>{live => <PhoneRow title={liveRate(live()) || "Rate not reported"} value={`${live().active} active`} detail={`${dateLabel(live().asOf)} · ${live().streaming} streaming`} icon="run" tone="info"/>}</Show>
    <PhoneSection title="This month"/>
    <Status data={data} section={data.monthly()} id="monthly" name="Monthly totals"/>
    <Show when={data.monthly()?.data}>{report => <Metrics value={report().total} speed={report().speed}/>}</Show>
    <Show when={measure() !== "requests" && distribution().segments.length}>
      <PhoneSection title={measure() === "tokens" ? "Share of reported tokens" : "Share of known spend"}/>
      <ul class="phone-distribution" aria-label={measure() === "tokens" ? "Providers by tokens" : "Providers by estimated spend in USD"}>
        <For each={distribution().segments}>{segment => <li>
          <strong>{segment.label}</strong><span>{Math.round(segment.share * 100)}%</span>
          <small>{measure() === "tokens" ? `${segment.lowerBound ? "At least " : ""}${segment.value.toLocaleString()} tokens` : segment.costLabel}</small>
        </li>}</For>
      </ul>
    </Show>
    <PhoneRow title="Refresh usage" icon="refresh" disabled={!data.supported() || data.phases().includes("loading")} onClick={() => data.retry()}/>
  </>
}

type LimitsData = Pick<Data, "detail" | "now" | "phone" | "quota" | "zone">

function Limits(props: { data: LimitsData; provider: UsageProvider }) {
  const data = props.data
  const provider = props.provider
  const state = createMemo(() => providerLimitStatus(provider, data.zone()))
  return <>
    <PhoneSection title={providerTitle(provider)}/>
    <Show when={state()}>{status => <PhoneNotice error={provider.status === "error" || provider.status === "unauthorized"}>{status().text}</PhoneNotice>}</Show>
    <For each={provider.windows}>{window => {
      const [open, show] = createSignal(false)
      const details = createMemo(() => quotaWindow(window, data.now()))
      const forecast = createMemo(() => {
        const quota = data.quota()
        const source = quota?.data
        if (!source || quota?.phase !== "ready" || !data.detail.online() || !source.providers.includes(provider)) return undefined
        const value = matchingQuotaForecast(provider, window, source.providers, source.forecast.quotas)
        return value && value.source === provider.source && value.updatedAt === provider.updatedAt ? value : undefined
      })
      return <>
        <PhoneRow title={window.label} value={windowReading(window.unlimited, details())} detail={window.resetAt === undefined ? "Reset not reported" : `Reset · ${dateLabel(window.resetAt)}`} icon="run" tone="info" onClick={() => show(value => !value)}/>
        <Show when={open()}><article class="pd-fact"><strong>{window.label} · {window.unit}</strong>
          <p>Used: {details().used ?? "No reading"} · Limit: {details().limit ?? (window.unlimited ? "Unlimited" : "No limit data")} · Left: {details().remaining ?? "No balance data"}</p>
          <p>{[details().reset, details().pace].filter(Boolean).join(" · ")}</p>
          <Show when={forecast()} fallback={<p>Forecast not reported for this reading.</p>}>{value => <For each={forecastDetails(value(), data.now(), data.quota()?.asOf)}>{line => <p>{line}</p>}</For>}</Show>
        </article></Show>
      </>
    }}</For>
    <For each={providerProvenanceLines(provider)}>{line => <p class="pd-detail">{line}</p>}</For>
    <Show when={state()?.action === "sign-in"}><PhoneRow title="Sign in to provider" icon="key" onClick={() => data.phone.go("connect", { itemID: provider.providerID })}/></Show>
  </>
}

function Quota(props: Page) {
  const data = props.data
  const providers = createMemo(() => sortProvidersActiveFirst(visibleProviders(data.quota()?.data?.providers ?? [])))
  const windows = createMemo(() => providers().flatMap(provider => {
    const heading = providerHeading(provider)
    return provider.windows.map(window => ({ label: [heading.name, heading.plan, window.label].filter(Boolean).join(" · "), fill: window.unlimited ? undefined : quotaWindow(window, data.now()).fill }))
  }))
  return <>
    <section class="pd-chart" aria-label="Provider quotas"><header><strong>{data.quota()?.data ? `${windows().length} windows` : "No quota report"}</strong><span>Used · %</span></header>
      <SignalPlot label="Quota used by reported window" maximum={100} values={windows().map(item => item.fill)} format={(value, index) => `${windows()[index]?.label} · ${Math.round(value)}% used`} empty="No measured limits"/>
    </section>
    <Status data={data} id="quota" section={data.quota()} name="Provider limits"/>
    <PageList items={providers()} fallback={data.quota()?.data && <PhoneNotice>No provider limits available for this machine.</PhoneNotice>}>{provider => <Limits data={data} provider={provider}/>}</PageList>
    <PhoneRow title="Provider registry" icon="server" value={data.quota()?.data ? String(providers().length) : undefined} onClick={() => data.phone.go("providers")}/>
    <PhoneButton disabled={!data.supported() || data.quota()?.phase === "loading"} onClick={() => data.retry("quota")}>Refresh quotas</PhoneButton>
  </>
}

function QuotaDetails(phone: PhoneProps) {
  const detail = useDetail(phone)
  const remote = detail.remote
  const stage = createRemoteQuery(remote.store.queryClient, () => remote.queries.usageStage(remote.scope()))
  const quota = createMemo(() => stage().data?.quota)
  const provider = createMemo(() => visibleProviders(quota()?.data?.providers ?? []).find(row => usageProviderKey(row) === phone.target.itemID))
  const local = readStored(browserStorage(), usageZoneKey, value => value === "local")
  const now = Date.now()
  const data = { detail, phone, quota, now: () => now, zone: () => local ? Intl.DateTimeFormat().resolvedOptions().timeZone : undefined }
  return <Show when={provider()} keyed fallback={<PhoneNotice>This provider is no longer in the current report.</PhoneNotice>}>{current => <>
    <Show when={!detail.online() || quota()?.phase !== "ready"}><PhoneNotice>Showing the last reported limits.</PhoneNotice></Show>
    <Limits data={data} provider={current}/>
  </>}</Show>
}

export function Usage(props: PhoneProps) {
  if (props.sheet === "quota") return <QuotaDetails {...props}/>
  const data = useReports(props)
  return <div aria-busy={data.reading()}>
    <Show when={props.id === "quota"} fallback={<Breakdown data={data}/>}><Quota data={data}/></Show>
  </div>
}
