import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { middlePath } from "./middle-path"
import { carryDockPeriod, readDockRange, rememberDockReturn, writeDockRange, takeDockReturn } from "./usage-period"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { usageRead } from "../queries"
import { createRemoteQuery } from "../query"
import { keepUsageCurrent } from "./usage-reread"
import { compactTokens } from "./focus-context-model"
import { buildUsageDockSeries, dockCost, usageDockProjectRows, usageDockOutsideProject, type UsageDockBar, type UsageDockMetric, type UsageDockRange } from "./usage-dock-model"
import { money, providerHeading, quotaWindow, relativeFreshness, visibleProviders, sortProvidersActiveFirst, usageBounds, usageProviderKey, type UsageProvider, type UsageReport, type UsageWindow } from "./usage-model"
import { parseScreenHash } from "./screen-index-model"
import { resolveUsageDockScreen } from "./usage-screens"
import "./usage-dock.css"

export type UsageDockProps = {
  readonly screen?: number
  readonly initialRange?: UsageDockRange
  readonly initialMetric?: UsageDockMetric
  readonly initialOpenQuota?: boolean
  readonly dailyReport?: UsageReport
  readonly projectReport?: UsageReport
  readonly providers?: readonly UsageProvider[]
  readonly timeZone?: string
  readonly now?: number
  readonly onRefreshQuotas?: () => void
  readonly returnScreen?: 16 | 17
  readonly onOpenProject?: (projectKey: string) => void
  readonly onOpenReports?: () => void
  readonly onOpenContext?: () => void
}

function displayTokens(value: number, partial: boolean, partialCache = false) {
  return `${partial || (partialCache && value > 0) ? "≥" : ""}${compactTokens(value)}`
}

function selectedTokens(bar: UsageDockBar) {
  if (!bar.tokensMeasured) return bar.cacheNote ?? (bar.requests > 0 ? "no token counts" : "no requests")
  const partial = bar.usageReportedRequests < bar.requests
  return `${displayTokens(bar.input, partial, bar.partialCache)} in · ${displayTokens(bar.output, partial)} out`
}

function formatAxisValue(value: number, metric: UsageDockMetric): string {
  return metric === "cost" ? money(value, 4) : compactTokens(value)
}

function quotaPercentLeft(window: UsageWindow, now: number): number | undefined {
  if (window.unlimited) return undefined
  const info = quotaWindow(window, now)
  if (info.fill !== undefined && Number.isFinite(info.fill)) {
    return Math.max(0, Math.min(100, Math.round(100 - info.fill)))
  }
  return undefined
}

function quotaFillClass(left: number | undefined): string {
  if (left === undefined) return "usage-dock__quota-fill usage-dock__quota-fill--unknown"
  if (left <= 15) return "usage-dock__quota-fill usage-dock__quota-fill--danger"
  if (left <= 35) return "usage-dock__quota-fill usage-dock__quota-fill--warn"
  return "usage-dock__quota-fill"
}

function quotaResetLabel(window: UsageWindow, timeZone: string | undefined): string | undefined {
  if (window.resetAt === undefined || !Number.isFinite(window.resetAt)) return window.label
  const formatter = new Intl.DateTimeFormat(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    ...(timeZone ? { timeZone } : {}),
  })
  return `${window.label} · Resets ${formatter.format(new Date(window.resetAt))}`
}

export function UsageDock(props: UsageDockProps): JSX.Element {
  const remote = useRemote()
  let entry: UsageDockRange = props.initialRange ?? "7d"
  let restored = takeDockReturn(props.returnScreen)
  const returned = () => restored?.screen === props.returnScreen ? restored : undefined
  const [range, setRange] = createSignal<UsageDockRange>(returned()?.range ?? readDockRange(entry) ?? entry)
  const [metric, setMetric] = createSignal<UsageDockMetric>(returned()?.metric ?? props.initialMetric ?? "tokens")
  const [quotasOpen, setQuotasOpen] = createSignal(returned()?.quotasOpen ?? props.initialOpenQuota ?? false)
  const [tick, setTick] = createSignal(0)
  const freshnessNow = () => (tick(), props.now ?? Date.now())
  const remember = () => { if (props.returnScreen) rememberDockReturn({ screen: props.returnScreen, range: range(), metric: metric(), quotasOpen: quotasOpen() }) }
  const [quotaOverrides, setQuotaOverrides] = createSignal<Readonly<Record<string, boolean>>>({})
  const [selectedIndex, setSelectedIndex] = createSignal<number>()
  let trackEl: HTMLDivElement | undefined

  const now = () => props.now ?? Date.now()
  const zone = () => props.timeZone ?? "UTC"
  const connected = () => remote.state().transport.kind === "open"
  const bounds = createMemo(() => usageBounds(now(), zone(), range() === "4w" ? 28 : 7))

  const dailyQuery = createRemoteQuery(remote.store.queryClient, () =>
    remote.queries.usageReport(remote.scope(), props.dailyReport === undefined && connected(), {
      group: "day",
      from: bounds().from,
      to: bounds().to,
      timeZone: zone(),
      limit: 30,
      sort: "key",
      order: "asc",
    }),
  )
  const projectQuery = createRemoteQuery(remote.store.queryClient, () =>
    remote.queries.usageReport(remote.scope(), props.projectReport === undefined && connected(), {
      group: "project",
      from: bounds().from,
      to: bounds().to,
      timeZone: zone(),
      limit: 12,
      sort: metric() === "cost" ? "cost" : "tokens",
      order: "desc",
    }),
  )
  const providerQuery = createRemoteQuery(remote.store.queryClient, () =>
    remote.queries.usageProviders(remote.scope(), props.providers === undefined && connected()),
  )

  const dailyRead = () => usageRead(dailyQuery())
  const projectRead = () => usageRead(projectQuery())
  const providerRead = () => usageRead(providerQuery())

  const dailyReport = () => props.dailyReport !== undefined ? props.dailyReport : dailyRead().data
  const projectReport = () => props.projectReport !== undefined ? props.projectReport : projectRead().data
  const providers = createMemo(() => sortProvidersActiveFirst(visibleProviders(props.providers ?? providerRead().data ?? []).filter(provider =>
    provider.windows.length > 0 || provider.status === "stale" || provider.status === "error")))
  const dailyError = () => props.dailyReport === undefined && dailyRead().status === "error" ? dailyRead().message : undefined
  const projectError = () => props.projectReport === undefined && projectRead().status === "error" ? projectRead().message : undefined
  const providerError = () => props.providers === undefined && providerRead().status === "error" ? providerRead().message : undefined

  const series = createMemo(() => buildUsageDockSeries(dailyReport(), range(), metric(), now(), zone()))
  const projects = createMemo(() => usageDockProjectRows(projectReport(), metric()))
  const outsideProject = createMemo(() => usageDockOutsideProject(projectReport(), metric()))

  const selectedBar = (): UsageDockBar | undefined => {
    const index = selectedIndex()
    return index === undefined ? undefined : series().bars[index]
  }

  const partialTokens = () => series().tokensMeasured && series().usageReportedRequests < series().totalRequests
  const headline = () => {
    const current = series()
    if (!current.hasReport) return "—"
    if (metric() === "tokens") {
      if (!current.tokensMeasured) return current.cacheNote ? "Cache only" : current.totalRequests > 0 ? "No token counts" : "—"
      return displayTokens(current.totalTokens, partialTokens(), current.partialCache)
    }
    if (!current.anyPriced || current.totalCost === undefined) return current.totalRequests > 0 ? "Not priced" : "—"
    return dockCost(current.totalCost, current.unpricedRequests)
  }

  const applyPreset = (detail: unknown) => {
    const preset = resolveUsageDockScreen(detail)
    if (!preset) return
    entry = preset.range
    setRange(returned()?.range ?? readDockRange(entry) ?? entry)
    setMetric(returned()?.metric ?? preset.metric)
    setQuotasOpen(returned()?.quotasOpen ?? preset.quotasOpen)
    setQuotaOverrides({})
    setSelectedIndex(undefined)
  }

  let lastPropScreen: number | undefined
  createEffect(() => {
    const next = props.screen
    if (next === undefined || next === lastPropScreen) return
    lastPropScreen = next
    applyPreset(next)
  })

  let keeper: ReturnType<typeof keepUsageCurrent> | undefined
  const rereadQuotas = () => {
    const scope = remote.scope()
    return scope && connected() ? remote.queries.rereadUsage(scope) : undefined
  }
  createEffect((previous: boolean) => {
    const open = connected()
    if (open && !previous) keeper?.reread()
    return open
  }, true)

  onMount(() => {
    if (typeof window === "undefined") return
    if (typeof document !== "undefined") {
      keeper = keepUsageCurrent(rereadQuotas)
      onCleanup(() => keeper?.stop())
    }
    const clock = setInterval(() => setTick((value) => value + 1), 15_000)
    onCleanup(() => clearInterval(clock))
    if (typeof window.location?.hash === "string") {
      applyPreset(parseScreenHash(window.location.hash))
    }
    if (typeof window.addEventListener !== "function") return
    const onScreen = (event: Event) => {
      const detail = event instanceof CustomEvent ? event.detail : Reflect.get(event, "detail")
      applyPreset(detail)
    }
    window.addEventListener("ycoding-screen", onScreen)
    onCleanup(() => window.removeEventListener("ycoding-screen", onScreen))
  })

  const selectMetric = (next: UsageDockMetric) => {
    restored = undefined
    setMetric(next)
  }

  const selectRange = (next: UsageDockRange) => {
    restored = undefined
    writeDockRange(entry, next)
    setRange(next)
    setSelectedIndex(undefined)
  }

  const toggleBar = (index: number) => {
    setSelectedIndex(current => current === index ? undefined : index)
  }

  const focusBar = (index: number) => {
    const buttons = trackEl?.querySelectorAll<HTMLButtonElement>(".usage-dock__bar-hit")
    buttons?.item(index)?.focus()
  }

  const handleBarKeyDown = (index: number, event: KeyboardEvent) => {
    const count = series().bars.length
    if (count === 0) return
    if (event.key === "Escape") {
      setSelectedIndex(undefined)
      event.preventDefault()
      return
    }
    const next = event.key === "ArrowLeft"
      ? (index + count - 1) % count
      : event.key === "ArrowRight"
        ? (index + 1) % count
        : event.key === "Home"
          ? 0
          : event.key === "End"
            ? count - 1
            : undefined
    if (next === undefined) return
    event.preventDefault()
    setSelectedIndex(next)
    focusBar(next)
  }

  const barAriaLabel = (bar: UsageDockBar) => {
    if (!series().hasReport) return `${bar.label} · no report loaded`
    if (metric() === "tokens") {
      if (!bar.tokensMeasured) return `${bar.label} · ${selectedTokens(bar)}`
      return `${bar.label} · ${displayTokens(bar.totalTokens, bar.usageReportedRequests < bar.requests, bar.partialCache)}`
    }
    if (bar.cost === undefined) return `${bar.label} · ${bar.requests > 0 ? "not priced" : "no requests"}`
    return `${bar.label} · ${dockCost(bar.cost, bar.unpricedRequests)}`
  }

  return <section id="usage-dock" class="usage-dock" aria-label="Usage summary">
    <div class="usage-dock__top">
      <button
        type="button"
        class="usage-dock__all-reports"
        onClick={() => {
          if (props.onOpenReports) {
            remember()
            props.onOpenReports()
            return
          }
          if (typeof window !== "undefined") {
            window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: 117 }))
          }
        }}
      >
        <span>All reports</span>
        <Icon name="chevron-right" size={14} />
      </button>
      <div class="usage-dock__seg" role="group" aria-label="Usage period">
        <button type="button" aria-pressed={range() === "7d"} onClick={() => selectRange("7d")}>7 days</button>
        <button type="button" aria-pressed={range() === "4w"} onClick={() => selectRange("4w")}>4 weeks</button>
      </div>
    </div>

    <div class="usage-dock__head">
      <div class="usage-dock__total">
        <small>{metric() === "cost" ? "Total spend" : "Total tokens"}</small>
        <strong>{headline()}</strong>
      </div>
      <div class="usage-dock__seg" role="group" aria-label="Usage metric">
        <button type="button" aria-pressed={metric() === "tokens"} onClick={() => selectMetric("tokens")}>Tokens</button>
        <button type="button" aria-pressed={metric() === "cost"} onClick={() => selectMetric("cost")}>Cost</button>
      </div>
    </div>

    <div class="usage-dock__bars" role="group" aria-label={range() === "7d" ? "Daily usage bars" : "Weekly usage bars"}>
      <div class="usage-dock__axis" aria-hidden="true">
        <span>{formatAxisValue(series().axisLimit, metric())}</span>
        <span>{formatAxisValue(series().axisLimit / 2, metric())}</span>
        <span>0</span>
      </div>
      <div class="usage-dock__track" ref={trackEl}>
        <For each={series().bars}>{(bar, index) => {
          const height = () => series().axisLimit > 0 && bar.value > 0 ? Math.max(2, bar.value / series().axisLimit * 100) : 0
          const outShare = () => metric() === "tokens" && bar.tokensMeasured && bar.totalTokens > 0 ? bar.output / bar.totalTokens * 100 : 0
          const faded = () => selectedIndex() !== undefined && selectedIndex() !== index()
          return <button
            type="button"
            class="usage-dock__bar-hit"
            aria-label={barAriaLabel(bar)}
            aria-pressed={selectedIndex() === index()}
            onKeyDown={(event) => handleBarKeyDown(index(), event)}
            onClick={() => toggleBar(index())}
          >
            <span class={`usage-dock__bar${height() > 0 ? " usage-dock__bar--active" : ""}${faded() ? " usage-dock__bar--fade" : ""}`} style={{ height: `${height()}%` }}>
              <Show when={outShare() > 0}>
                <span class="usage-dock__bar-out" style={{ height: `${outShare()}%` }} />
              </Show>
            </span>
            <span class="usage-dock__bar-label">{bar.label}</span>
          </button>
        }}</For>
      </div>
    </div>

    <div class="usage-dock__unit" role="status" aria-live="polite">
      <Show when={selectedBar()} fallback={
        <Show when={series().tokensMeasured} fallback={<span>{dailyError() ?? series().cacheNote ?? (!series().hasReport ? "Waiting for usage report" : series().totalRequests > 0 ? "No token counts reported" : "No requests in this period")}</span>}>
          <span><span class="usage-dock__swatch usage-dock__swatch--in" aria-hidden="true" />{displayTokens(series().totalInput, partialTokens(), series().partialCache)} input</span>
          <span><span class="usage-dock__swatch usage-dock__swatch--out" aria-hidden="true" />{displayTokens(series().totalOutput, partialTokens())} output</span>
          <Show when={partialTokens()}><span>{series().usageReportedRequests}/{series().totalRequests} reported</span></Show>
        </Show>
      }>
        {bar => <Show when={series().hasReport} fallback={<span>{dailyError() ?? "Waiting for usage report"}</span>}><span>{bar().label} · {selectedTokens(bar())} · {bar().cost !== undefined ? dockCost(bar().cost!, bar().unpricedRequests) : bar().requests > 0 ? "not priced" : "no spend"}</span></Show>}
      </Show>
    </div>

    <div class="usage-dock__section">
      <div class="usage-dock__section-head">
        <strong>Provider quotas</strong>
        <div class="usage-dock__section-actions">
          <small>{providers().length > 0 ? `${providers().length} reported` : connected() ? "No accounts" : "Connect machine"}</small>
          <Show when={props.onRefreshQuotas}>
            <button type="button" class="usage-dock__refresh" onClick={() => { props.onRefreshQuotas?.(); keeper?.afterCheck() }}>Refresh quotas</button>
          </Show>
        </div>
      </div>
      <For each={providers()} fallback={<p class="focus-meta">{providerError() ?? "No provider quota limits reported yet."}</p>}>{provider => {
        const key = usageProviderKey(provider)
        const heading = providerHeading(provider)
        const primary = provider.windows[0]
        const left = primary ? quotaPercentLeft(primary, now()) : undefined
        const open = () => quotaOverrides()[key] ?? quotasOpen()
        return <details
          class="usage-dock__quota"
          open={open()}
          onToggle={event => {
            const next = event.currentTarget.open
            setQuotaOverrides(current => ({ ...current, [key]: next }))
          }}
        >
          <summary>
            <span class="usage-dock__quota-row">
              <span>{[heading.name, heading.plan].filter(Boolean).join(" · ")}</span>
              <strong>{left !== undefined ? `${left}% left` : primary?.unlimited ? "Unlimited" : provider.status}</strong>
            </span>
            <span class="usage-dock__quota-track" aria-hidden="true">
              <Show when={left !== undefined} fallback={<span class={quotaFillClass(undefined)} data-quota-state="unknown" />}>
                <span class={quotaFillClass(left)} data-quota-state={left! <= 15 ? "danger" : left! <= 35 ? "warn" : "ok"} style={{ width: `${left}%` }} />
              </Show>
            </span>
          </summary>
          <For each={provider.windows}>{window => {
            const info = quotaWindow(window, now())
            const values = window.unlimited ? ["Unlimited"] : [
              info.used && `${info.used} used`, info.limit && `Limit ${info.limit}`, info.remaining && `${info.remaining} left`,
              window.unit !== "usd" && window.unit !== "percent" ? window.unit : undefined,
            ]
            return <p>{[window.group, quotaResetLabel(window, zone()), ...values].filter(Boolean).join(" · ")}</p>
          }}</For>
          <p>{[provider.status, provider.message, `${provider.status === "stale" ? "Last success" : provider.status === "available" ? "Synced" : "Checked"} ${relativeFreshness(provider.updatedAt, freshnessNow())}`].filter(Boolean).join(" · ")}</p>
        </details>
      }}</For>
    </div>

    <div class="usage-dock__section">
      <div class="usage-dock__section-head">
        <strong>By project</strong>
        <small>{metric() === "cost" ? "Spend" : "Tokens"}</small>
      </div>
      <For each={projects()} fallback={<Show when={!outsideProject()}><p class="focus-meta">{projectError() ?? "No project usage rows for this period."}</p></Show>}>{row =>
        <button type="button" class="usage-dock__project-btn" title={row.label} aria-label={`${row.label} ${row.valueText}`} onClick={() => { carryDockPeriod(range(), bounds()); remember(); props.onOpenProject?.(row.key) }}>
          <span class="usage-dock__project-path">{middlePath(row.label)}</span>
          <span class="usage-dock__project-value">{row.valueText} <Icon name="chevron-right" size={14} /></span>
        </button>
      }</For>
      <Show when={outsideProject()}>{row =>
        <p class="usage-dock__project-outside">
          <span class="usage-dock__project-path">Outside a project</span>
          <span class="usage-dock__project-value">{row().valueText}</span>
        </p>
      }</Show>
      <button
        type="button"
        class="usage-dock__context-link"
        onClick={() => {
          if (props.onOpenContext) {
            props.onOpenContext()
            return
          }
          if (typeof window !== "undefined") {
            window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: 14 }))
          }
        }}
      >
        <span>Context window</span>
        <Icon name="chevron-right" size={14} />
      </button>
    </div>
  </section>
}
