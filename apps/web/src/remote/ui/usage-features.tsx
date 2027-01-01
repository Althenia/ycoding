import { For, Show, createMemo, createRenderEffect, createSignal, createUniqueId, on, untrack } from "solid-js"
import { Portal } from "solid-js/web"
import type { RemoteFeatureReport, RemoteFeatureRow } from "@ycoding-ai/remote"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import type { RemoteStoreState } from "../store"
import { FeatureReceipt } from "./usage-feature-receipt"
import { featureCacheBound, featureCost, featureDay, featureDimensions, featureLabel, featureNumber, featureSorts, featureSubtotal, featureTime, featureValues, hasFeatureCache, hasResources, selectFeatures, visibleFeatureReport, type FeatureDirection, type FeatureFilters, type FeatureSort } from "./usage-feature-model"
import type { UsageOverview, UsageSection } from "./usage-model"
import { UsageHeading, UsageSectionFeedback } from "./usage-sections"
import { scrollParent } from "./virtual-rows"
import "./usage-features.css"

export { FeatureReceipt }

function FeatureRow(props: { readonly row: RemoteFeatureRow; readonly onInspect: (trigger: HTMLButtonElement, pointer: boolean) => void }) {
  const row = () => props.row
  const id = createUniqueId()
  return <li data-feature-id={row().id}>
    <button class="usage-features__row" type="button" aria-haspopup="dialog" aria-label={`View evidence for ${row().label}`} aria-describedby={`${id}-basis ${id}-evidence ${id}-samples ${id}-resources`} onClick={(event) => props.onInspect(event.currentTarget, event.detail > 0)}>
      <span><strong>{row().label}</strong><small id={`${id}-basis`}>v{row().version} · {featureLabel(row().basis)}</small></span>
      <span id={`${id}-evidence`}><strong>{featureLabel(row().status)}</strong>
        <Show when={row().effect !== undefined}><small>Effect {featureNumber(row().effect!)}<Show when={row().lower !== undefined && row().upper !== undefined}> [{featureNumber(row().lower!)} to {featureNumber(row().upper!)}]</Show></small></Show>
        <Show when={row().reason}>{(reason) => <small>{featureLabel(reason())}</small>}</Show>
      </span>
      <span id={`${id}-samples`}><Show when={row().observations !== undefined} fallback={<small>No sample count</small>}>
        <strong>{featureNumber(row().observations!)}</strong><small>{featureLabel(row().unit)}</small>
      </Show><Show when={row().verified !== undefined}><small>{featureNumber(row().verified!)} verified<Show when={row().observations !== undefined}> of {featureNumber(row().observations!)}</Show></small></Show></span>
      <span id={`${id}-resources`}>
        <Show when={featureSubtotal(row())}>{(subtotal) => <><strong>{subtotal()}</strong><small>{row().costBasis ? featureLabel(row().costBasis!) : "Known subtotal"}</small></>}</Show>
        <Show when={row().costPerVerified !== undefined}><small>{featureCost(row().costPerVerified!)} per verified outcome</small></Show>
        <Show when={row().priced !== undefined && row().physical !== undefined}><small>{featureNumber(row().priced!)} of {featureNumber(row().physical!)} attempts priced</small></Show>
        <Show when={row().p95Ms !== undefined}><small>P95 {featureNumber(row().p95Ms!)} ms<Show when={row().latencySamples !== undefined}> · {featureNumber(row().latencySamples!)} samples</Show></small></Show>
        <Show when={row().contextTokens !== undefined}><small>{featureNumber(row().contextTokens!)} added tokens (estimate)</small></Show>
        <Show when={row().tokens}>{(tokens) => <small>Reported tokens · {featureNumber(tokens().input)} in · {featureNumber(tokens().output)} out</small>}</Show>
        <Show when={hasFeatureCache(row())}><small>Cache read tokens {featureCacheBound(row(), "read")} · Cache write tokens {featureCacheBound(row(), "write")}</small></Show>
      </span>
      <Icon name="chevron-right" size={16} />
    </button>
  </li>
}

function FeatureComparison(props: { readonly report: RemoteFeatureReport; readonly active?: boolean }) {
  const [filters, setFilters] = createSignal<FeatureFilters>({})
  const [expanded, setExpanded] = createSignal(false)
  const [sort, setSort] = createSignal<FeatureSort>("label")
  const [direction, setDirection] = createSignal<FeatureDirection>("asc")
  const [detail, setDetail] = createSignal<{ readonly id: string; readonly version: number; readonly trigger: HTMLButtonElement; readonly pointer: boolean }>()
  const [publication, setPublication] = createSignal(untrack(() => props.report))
  const rows = createMemo(() => new Map(selectFeatures(publication().rows, filters(), sort(), direction()).map((row) => [row.id, row])))
  const resources = createMemo(() => [...rows().values()].some(hasResources))
  const selected = createMemo(() => {
    const target = detail()
    const row = target && rows().get(target.id)
    return row && row.version === target?.version && props.active !== false ? row : undefined
  })
  const choices = createMemo(() => new Map(featureDimensions.map(({ key }) => {
    const values = new Set(publication().rows.flatMap((row) => featureValues(row, key)))
    const held = filters()[key]
    if (held) values.add(held)
    return [key, [...values].sort().map((value) => ({ value, label: key === "status" || key === "basis" ? featureLabel(value) : value }))]
  })))
  let list: HTMLUListElement | undefined
  let controls: HTMLButtonElement | undefined
  createRenderEffect(on(() => props.report, (next) => {
    const port = list && scrollParent(list)
    const focused = document.activeElement
    const action = detail()?.trigger ?? (focused instanceof HTMLElement && list?.contains(focused) ? focused : undefined)
    const top = port?.getBoundingClientRect().top ?? 0
    const visible = (node: HTMLElement) => {
      const bounds = node.getBoundingClientRect()
      return bounds.bottom > top && bounds.top < top + (port?.clientHeight ?? 0)
    }
    const anchor = action && visible(action) ? action : list && [...list.querySelectorAll<HTMLElement>("[data-feature-id]")].find(visible)
    const before = anchor?.getBoundingClientRect().top
    setPublication(next)
    if (anchor && before !== undefined && port) queueMicrotask(() => {
      if (!anchor.isConnected || !port.isConnected) return
      if (action === anchor && focused === action && document.activeElement === document.body) action.focus({ preventScroll: true })
      const shift = anchor.getBoundingClientRect().top - port.getBoundingClientRect().top - (before - top)
      if (Math.abs(shift) >= 1) port.scrollTop += shift
    })
  }, { defer: true }))
  createRenderEffect(() => {
    if (detail() && !selected()) {
      setDetail(undefined)
      if (props.active !== false) queueMicrotask(() => controls?.focus({ preventScroll: true }))
    }
  })
  const filtered = () => Object.values(filters()).some(Boolean)
  return <>
    <div class="usage-features__summary">
      <strong>{featureLabel(publication().status)}</strong>
      <span>Collection {publication().collection === "enabled" ? "on" : publication().collection === "disabled" ? "off" : "undecided"}</span>
      <span>Updated <time datetime={featureTime(publication().asOf)}>{featureTime(publication().asOf).replace("T", " ").slice(0, 19)} UTC</time></span>
    </div>
    <p class="usage-features__note">Backend · {publication().from === undefined ? "Retained evidence" : `From ${featureDay(publication().from!)}`}
      <Show when={publication().to !== undefined}> through {featureDay(publication().to!)} UTC</Show> · Separate from spend filters</p>
    <p class="usage-features__note">{featureNumber(publication().legacy)} legacy requests · {featureNumber(publication().unknown)} unknown exposures
      <Show when={publication().droppedSamples !== undefined}> · {featureNumber(publication().droppedSamples!)} dropped samples</Show></p>
    <Show when={publication().rows.length > 0} fallback={<p class="usage-message" role="status">No feature rows in this update.</p>}>
      <div class="usage-features__controls">
        <div class="usage-toggle" role="group" aria-label="Feature family">
          <button type="button" aria-pressed={!filters().family} onClick={() => setFilters({ ...filters(), family: undefined })}>All features</button>
          <button type="button" aria-pressed={filters().family === "harness"} onClick={() => setFilters({ ...filters(), family: "harness" })}>Harness²</button>
        </div>
        <button ref={controls} class="button button--secondary" type="button" aria-expanded={expanded()} aria-controls="usage-feature-options" onClick={() => setExpanded(!expanded())}>
          Sort and filter <Icon name={expanded() ? "chevron-up" : "chevron-down"} size={14} />
        </button>
        <Show when={filtered()}><button type="button" class="button button--ghost" onClick={() => { setFilters({}); controls?.focus({ preventScroll: true }) }}>Clear filters</button></Show>
      </div>
      <div id="usage-feature-options" hidden={!expanded()}><Show when={expanded()}>
        <div class="usage-filter-controls">
          <div class="field"><span class="field__label">Sort by</span><CustomSelect label="Sort features by" placeholder="Feature" value={sort()} options={featureSorts} onChange={(value) => {
            const next = featureSorts.find((choice) => choice.value === value)
            if (next) setSort(next.value)
          }} /></div>
          <div class="field"><span class="field__label">Order</span><CustomSelect label="Feature order" placeholder="Ascending" value={direction()}
            options={[{ value: "asc", label: "Ascending" }, { value: "desc", label: "Descending" }]} onChange={(value) => { if (value === "asc" || value === "desc") setDirection(value) }} /></div>
          <For each={featureDimensions}>{({ key, label }) => <Show when={choices().get(key)?.length}>
            <div class="field"><span class="field__label">{label}</span><CustomSelect label={`Filter features by ${label}`} placeholder="All" value={filters()[key] ?? ""}
              options={[{ value: "", label: "All" }, ...choices().get(key)!]} onChange={(value) => setFilters({ ...filters(), [key]: value })} /></div>
          </Show>}</For>
        </div>
      </Show></div>
      <p class="usage-features__note" role="status">{rows().size} of {publication().rows.length} features · {featureSorts.find((choice) => choice.value === sort())?.label} {direction() === "asc" ? "ascending" : "descending"}
        <Show when={filters().day}> · Trends for {filters().day} UTC only. Totals cover the full window.</Show>
      </p>
      <Show when={rows().size > 0} fallback={<p class="usage-message">No features match these filters.</p>}>
        <div class="usage-features__columns" data-resources={resources()} aria-hidden="true"><span>Feature</span><span>Evidence</span><span>Observations</span><Show when={resources()}><span>Resources</span></Show></div>
        <ul ref={list} class="usage-features__list" data-resources={resources()} aria-label="Feature comparison">
          <For each={[...rows().keys()]}>{(id) => <FeatureRow row={rows().get(id)!} onInspect={(trigger, pointer) => setDetail({ id, version: rows().get(id)!.version, trigger, pointer })} />}</For>
        </ul>
      </Show>
      <Show when={selected()}>{(row) => <Portal><Modal class="overlay--dialog overlay--feature-evidence" label={`${row().label} evidence`}
        returnFocus={detail()!.trigger} pointerOpened={detail()!.pointer} onClose={() => setDetail(undefined)}>
        <FeatureReceipt row={row()} report={publication()} day={filters().day} />
      </Modal></Portal>}</Show>
    </Show>
  </>
}

export function UsageFeatures(props: {
  readonly state: UsageSection<UsageOverview> | undefined
  readonly connected: boolean
  readonly scope?: string
  readonly active?: boolean
  readonly consent?: RemoteStoreState["telemetryConsent"]
  readonly preparingTimedOut?: boolean
  readonly retry?: () => void
}) {
  const report = createMemo(() => visibleFeatureReport(props.state, props.consent))
  const waiting = () => props.state?.phase === "loading" || props.state?.phase === "preparing"
  return <section class="usage-features" aria-labelledby="usage-feature-title">
    <div class="usage-section-head"><UsageHeading level={2} id="usage-feature-title">Feature comparison</UsageHeading></div>
    <UsageSectionFeedback state={props.state} connected={props.connected} label="feature comparisons" offline="Connect to a machine to see feature comparisons."
      preparingTimedOut={props.preparingTimedOut} retry={props.retry} />
    <Show when={props.state?.phase === "ready" && !report()}>
      <p class="usage-message" role="status">{props.state?.data?.featureIssue ?? (props.state?.data?.features ? "Waiting for evidence that matches the collection setting." : "Feature evidence is unavailable for this update.")}
        <Show when={props.retry && props.connected}> <button type="button" class="button button--secondary" onClick={props.retry}>Retry</button></Show>
      </p>
    </Show>
    <Show when={report()}>{(current) => <>
      <Show when={!props.connected || waiting() || props.state?.phase === "error"}>
        <p class="usage-features__note" role="status">{!props.connected ? "Offline" : waiting() ? "Updating" : "Refresh failed"} · Showing the last confirmed feature comparison</p>
      </Show>
      <Show when={props.scope ?? "current"} keyed>{(_scope) => <FeatureComparison report={current()} active={props.active} />}</Show>
    </>}</Show>
  </section>
}
