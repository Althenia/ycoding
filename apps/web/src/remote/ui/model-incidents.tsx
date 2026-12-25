import { batch, createEffect, createMemo, createSignal, For, Show, untrack } from "solid-js"
import { Modal } from "../../ui/modal"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { usageRead } from "../queries"
import { LoadingPlaceholder } from "./loading"
import {
  decidedByLabel, guidanceIndicator, incidentCount, incidentGuidanceInput, incidentKindLabel, incidentModelLabel, incidentPageSize, incidentPageSummary, incidentRecentInput,
  incidentReportInput, incidentRetrier, incidentRetryAbsent, incidentRowKey, incidentSummaryTotal, incidentTime, incidentTotal, type IncidentEntry, type IncidentGroup, type IncidentGuidance, type IncidentRange, type IncidentReport, type IncidentReportInput, type IncidentRetry, type IncidentRow,
} from "./model-incident-model"
import { customUsageRange } from "./usage-filter-model"
import { UsageHeading } from "./usage-sections"
import "./model-incidents.css"

const ranges = [{ value: "last7", label: "7 days" }, { value: "last30", label: "30 days" }, { value: "all", label: "All retained" }, { value: "custom", label: "Custom UTC" }] as const
const groups = [{ value: "model", label: "Model" }, { value: "agent", label: "Agent" }] as const
const unsupportedMessage = "Update YCoding on this machine to see model incidents."

export function ModelIncidents(props: { readonly phone?: boolean; readonly usageLost?: boolean }) {
  const remote = useRemote()
  const [group, setGroup] = createSignal<IncidentGroup>("model")
  const [range, setRange] = createSignal<IncidentRange>("all")
  const [anchor, setAnchor] = createSignal(Date.now())
  const [custom, setCustom] = createSignal<{ readonly from: number; readonly to: number }>()
  const [customOpen, setCustomOpen] = createSignal(false)
  const [from, setFrom] = createSignal("")
  const [to, setTo] = createSignal("")
  const [rangeError, setRangeError] = createSignal(false)
  const [offset, setOffset] = createSignal(0)
  const [selected, setSelected] = createSignal<{ readonly key: string; readonly row: IncidentRow }>()
  const [shown, setShown] = createSignal<{ readonly report: IncidentReport; readonly input: IncidentReportInput }>()
  const [confirming, setConfirming] = createSignal<{ readonly trigger: HTMLElement }>()
  const [clearing, setClearing] = createSignal(false)
  const [clearError, setClearError] = createSignal<string>()
  const [status, setStatus] = createSignal<{ readonly key: string; readonly text: string }>()
  const [cleared, setCleared] = createSignal<{ readonly key: string; readonly value: IncidentGuidance; readonly base: IncidentGuidance | undefined }>()
  const connected = createMemo(() => remote.state().transport.kind === "open")

  const reportInput = createMemo(() => incidentReportInput(group(), range(), anchor(), offset(), custom()))
  const reportQuery = createRemoteQuery(remote.store.queryClient, () => ({
    ...remote.queries.incidentReport(remote.scope(), connected(), reportInput()),
    staleTime: 0,
  }))
  const report = () => usageRead(reportQuery())
  const detailRow = () => selected()?.row
  const recentQuery = createRemoteQuery(remote.store.queryClient, () => remote.queries.incidentRecent(remote.scope(), connected() && selected() !== undefined,
    detailRow() ? incidentRecentInput(detailRow()!) : { provider: "", model: "" }))
  const guidanceQuery = createRemoteQuery(remote.store.queryClient, () => remote.queries.incidentGuidance(remote.scope(), connected() && selected() !== undefined,
    detailRow() ? incidentGuidanceInput(detailRow()!) : { provider: "", model: "" }))
  const recent = () => usageRead(recentQuery())
  const guidanceRead = () => usageRead(guidanceQuery())
  const modelKey = () => detailRow() ? incidentModelLabel(detailRow()!) : ""
  const guidance = () => {
    const override = cleared()
    return override?.key === modelKey() && (guidanceRead().data === override.base || guidanceRead().data === undefined) ? override.value : guidanceRead().data
  }
  const retryReport = () => {
    const scope = remote.scope()
    if (scope !== undefined) void remote.queries.retryIncidentReport(scope, reportInput())
  }
  const inventoryRevision = remote.select((state) => state.inventoryRevision ?? 0)
  let seenRevision = inventoryRevision()
  createEffect(() => {
    const revision = inventoryRevision()
    if (seenRevision === revision) return
    seenRevision = revision
    if (untrack(connected)) untrack(retryReport)
  })
  const retryRecent = () => {
    const scope = remote.scope()
    const row = detailRow()
    if (scope !== undefined && row !== undefined) void remote.queries.retryIncidentRecent(scope, incidentRecentInput(row))
  }
  const retryGuidance = () => {
    const scope = remote.scope()
    const row = detailRow()
    if (scope !== undefined && row !== undefined) void remote.queries.retryIncidentGuidance(scope, incidentGuidanceInput(row))
  }
  const [retryResults, setRetryResults] = createSignal<Readonly<Record<string, string>>>({})
  const [retrying, setRetrying] = createSignal<string>()
  const sendRetry = incidentRetrier(async (target) => {
    const scope = remote.scope()
    if (scope === undefined) return { status: "unavailable", reason: "not-connected" }
    return remote.queries.request(scope, "session.guardrail.request.retry", { sessionID: target.sessionID, input: { requestID: target.requestID } })
  }, () => { retryRecent(); retryReport() })
  const retryIncident = (target: IncidentRetry) => {
    setRetrying(target.requestID)
    void sendRetry(target).then((result) => {
      if (result === undefined) return
      batch(() => {
        setRetryResults((results) => ({ ...results, [target.requestID]: result }))
        setRetrying(undefined)
      })
    })
  }
  const updating = () => shown() !== undefined && shown()!.input !== reportInput() && (report().status === "loading" || report().status === "idle")

  createEffect(() => {
    const result = report()
    if (result.status === "ready" && result.data) setShown({ report: result.data, input: reportInput() })
  })
  createEffect(() => {
    remote.scope()
    batch(() => { setShown(undefined); setSelected(undefined); setOffset(0); setRetryResults({}); setRetrying(undefined) })
  })

  const reset = (next: () => void) => batch(() => { next(); setOffset(0); setSelected(undefined); setStatus(undefined) })
  const chooseRange = (next: IncidentRange) => {
    if (next === "custom") {
      setCustomOpen(!customOpen())
      return
    }
    setCustomOpen(false)
    reset(() => { setRange(next); setAnchor(Date.now()) })
  }
  const applyCustom = (event: SubmitEvent) => {
    event.preventDefault()
    const bounds = customUsageRange(from(), to())
    setRangeError(bounds === undefined)
    if (bounds) reset(() => { setCustom(bounds); setRange("custom") })
  }
  const move = (next: number) => batch(() => { setOffset(next); setSelected(undefined) })
  const toggleDetails = (row: IncidentRow) => {
    const key = incidentRowKey(row)
    setStatus(undefined)
    setSelected(selected()?.key === key ? undefined : { key, row })
  }
  const clear = (close: () => void) => {
    const scope = remote.scope()
    const target = selected()
    if (!scope || !target || clearing()) return
    const key = incidentModelLabel(target.row)
    setClearing(true)
    setClearError(undefined)
    void remote.queries.clearIncidentGuidance(scope, incidentGuidanceInput(target.row)).then((value) => {
      batch(() => {
        setCleared({ key, value, base: guidanceRead().data })
        setStatus({ key, text: `Guidance cleared for ${key}.` })
      })
      close()
    }, (error: unknown) => setClearError(error instanceof Error ? error.message : "Guidance could not be cleared.")).finally(() => setClearing(false))
  }

  const detailPanel = () => <Show when={selected()}>{(target) => {
      const label = () => `${incidentModelLabel(target().row)}${target().row.agent === undefined ? "" : ` · ${target().row.agent}`}`
      const indicator = () => guidance() ? guidanceIndicator(guidance()!) : undefined
      return <section id="incident-detail" class="incidents__detail" aria-label={`Incident details for ${label()}`}>
        <h3>{label()}</h3>
        <div><h4>Recent incidents</h4>
          <Show when={recent().status === "loading" && !recent().data}><LoadingPlaceholder kind="usage" label="Loading recent incidents…" /></Show>
          <Show when={recent().status === "unsupported"}><p class="usage-message" role="status">{unsupportedMessage}</p></Show>
          <Show when={recent().status === "error"}><p class="incidents__error" role="alert">{recent().message} <button class="button button--secondary" type="button" onClick={retryRecent}>Retry</button></p></Show>
          <Show when={recent().data}>{(data) => <Show when={data().items.length > 0} fallback={<p class="usage-message" role="status">No recent incidents.</p>}>
            <ol class="incidents__recent" aria-label="Recent incidents"><For each={data().items}>{(item: IncidentEntry) => <li>
              <div class="incidents__item-head"><strong class="incidents__kind">{incidentKindLabel[item.kind]}</strong><time datetime={new Date(item.time).toISOString()}>{incidentTime(item.time)}</time><span class="incidents__item-meta">{item.category}</span></div>
              <Show when={item.ruleIDs.length > 0}><span class="incidents__rules incidents__item-meta"><For each={item.ruleIDs}>{(rule) => <code>{rule}</code>}</For></span></Show>
              <span class="incidents__item-meta">Agent {item.agent}{item.variant ? ` · variant ${item.variant}` : ""}{item.profile ? ` · profile ${item.profile}` : ""}{item.target ? ` · fallback target ${item.target.providerID}/${item.target.id}` : ""}{item.decidedBy ? ` · decided by ${decidedByLabel[item.decidedBy]}` : ""}</span>
              <Show when={item.retry} fallback={<span class="incidents__item-meta">{incidentRetryAbsent(item)}</span>}>{(target) => <>
                <button type="button" class="button button--secondary button--small" data-incident-retry aria-busy={retrying() === target().requestID ? "true" : "false"} onClick={() => retryIncident(target())}>Retry</button>
                <Show when={retryResults()[target().requestID]}>{(result) => <span class="incidents__item-meta" role="status">{result()}</span>}</Show>
              </>}</Show>
            </li>}</For></ol>
          </Show>}</Show>
        </div>
        <div class="incidents__guidance"><div class="incidents__guidance-head"><h4>Model guidance</h4>
          <Show when={indicator()}>{(state) => <span class="incidents__indicator" data-enabled={String(state().enabled)}>{state().label}</span>}</Show></div>
          <Show when={guidanceRead().status === "loading" && !guidance()}><LoadingPlaceholder kind="usage" label="Loading guidance…" /></Show>
          <Show when={guidanceRead().status === "unsupported"}><p class="usage-message" role="status">{unsupportedMessage}</p></Show>
          <Show when={guidanceRead().status === "error" && !guidance()}><p class="incidents__error" role="alert">{guidanceRead().message} <button class="button button--secondary" type="button" onClick={retryGuidance}>Retry</button></p></Show>
          <Show when={indicator()}>{(state) => <>
            <Show when={state().preview} fallback={<p class="incidents__hint">No guidance text.</p>}>{(text) => <pre class="incidents__preview">{text()}</pre>}</Show>
            <Show when={state().cleared}>{(text) => <p class="incidents__hint">{text()}</p>}</Show>
            <p class="incidents__hint">Reflects the backend default setting.</p>
            <button type="button" class="button button--ghost incidents__clear" data-incident-clear disabled={state().preview === undefined || clearing()}
              onClick={(event) => { setClearError(undefined); setConfirming({ trigger: event.currentTarget }) }}><Icon name="reset" />Clear guidance</button>
          </>}</Show>
        </div>
      </section>
    }}</Show>

  return <section class="incidents" aria-labelledby="incidents-title">
    <div class="incidents__head"><UsageHeading level={2} id="incidents-title">Model incidents</UsageHeading>
      <p>Fallbacks and guardrail escalations or rejections retained by this backend. Guidance belongs to a model and applies across agents and Sessions.</p></div>
    <div class="incidents__controls">
      <div class={`usage-toggle${group() === "agent" ? " usage-toggle--tokens" : ""}`} role="group" aria-label="Incident grouping">
        <For each={groups}>{(item) => <button type="button" aria-pressed={group() === item.value} onClick={() => reset(() => setGroup(item.value))}><Icon name={item.value === "model" ? "cpu" : "team"} />{item.label}</button>}</For>
      </div>
      <Show when={props.phone} fallback={<div class="usage-toggle incidents__range" role="group" aria-label="Incident range">
        <For each={ranges}>{(item) => <button type="button" aria-pressed={range() === item.value} aria-expanded={item.value === "custom" ? customOpen() : undefined} onClick={() => chooseRange(item.value)}><Icon name="sessions" />{item.label}</button>}</For>
      </div>}>
        <div class="incidents__range-select field"><span class="field__label"><Icon name="sessions" />Range</span>
          <CustomSelect label="Incident range" placeholder="Choose range" value={range() === "custom" || customOpen() ? "custom" : range()} options={ranges}
            onChange={(value) => { const next = ranges.find((item) => item.value === value); if (next) chooseRange(next.value) }} /></div>
      </Show>
    </div>
    <Show when={customOpen()}><form class="incidents__range-form" onSubmit={applyCustom}>
      <label class="field"><span class="field__label">From UTC (inclusive)</span><input class="input" aria-label="Incident from UTC" placeholder="YYYY-MM-DD" value={from()} onInput={(event) => setFrom(event.currentTarget.value)} /></label>
      <label class="field"><span class="field__label">To UTC (exclusive)</span><input class="input" aria-label="Incident to UTC" placeholder="YYYY-MM-DD" value={to()} onInput={(event) => setTo(event.currentTarget.value)} /></label>
      <button type="submit" class="button button--secondary"><Icon name="check" />Apply range</button>
      <Show when={rangeError()}><p role="alert">Enter valid UTC dates with From before To.</p></Show>
    </form></Show>

    <div class="incidents__panel" aria-busy={updating() ? "true" : "false"}>
      <Show when={!shown() && !connected() && report().status === "idle"}><p class="usage-message" role="status">Connect to a machine to see model incidents.</p></Show>
      <Show when={!shown() && connected() && (report().status === "loading" || report().status === "idle")}><LoadingPlaceholder kind="usage" label="Loading model incidents…" /></Show>
      <Show when={!shown() && report().status === "unsupported"}><p class="usage-message" role="status">{unsupportedMessage}</p></Show>
      <Show when={!shown() && report().status === "error"}><p class="usage-message" role="alert">{report().message} <button class="button button--secondary" type="button" onClick={retryReport}>Retry</button></p></Show>
      <Show when={shown()}>{(page) => <>
        <Show when={!props.usageLost}><div class="usage-summary">
          <article class="usage-tile"><h3>Model incidents</h3><strong>{incidentSummaryTotal(page().report)}</strong></article>
          <article class="usage-tile"><h3>Recovered</h3><strong>not reported</strong></article>
        </div></Show>
        <h3 class="usage-summary__heading">Incident details</h3>
        <p class="incidents__feedback" role="status">{!connected() ? "Stale · offline" : report().status === "error" ? "Stale · read failed" : report().status === "loading" ? "Updating incidents…" : "Report freshness unknown"}</p>
        <Show when={report().status === "error"}><p class="incidents__feedback" role="alert">{report().message} <button class="button button--secondary" type="button" onClick={retryReport}>Retry</button></p></Show>
        <Show when={page().report.rows.length > 0} fallback={<p class="usage-message" role="status">No model incidents in this period.</p>}>
          <div class="incidents__table-wrap usage-table-wrap"><table class="incidents__table"><caption>{page().input.group === "agent" ? "Incidents by model and agent" : "Incidents by model"}</caption>
            <thead><tr><th scope="col">Model</th><Show when={page().input.group === "agent"}><th scope="col">Agent</th></Show><th scope="col">Fallbacks</th><th scope="col">Escalated</th><th scope="col">Rejected</th><th scope="col">Total</th><th scope="col">Last incident</th><th scope="col"><span class="visually-hidden">Details</span></th></tr></thead>
            <tbody><For each={page().report.rows}>{(row) => {
              const key = incidentRowKey(row)
              const name = `${incidentModelLabel(row)}${row.agent === undefined ? "" : ` · ${row.agent}`}`
              return <><tr data-incident-row classList={{ "is-selected": selected()?.key === key }}>
                <th scope="row" data-label="Model">{incidentModelLabel(row)}</th>
                <Show when={page().input.group === "agent"}><td data-label="Agent">{row.agent}</td></Show>
                <td data-label="Fallbacks">{incidentCount(row.fallbacks)}</td><td data-label="Escalated">{incidentCount(row.escalated)}</td><td data-label="Rejected">{incidentCount(row.rejected)}</td>
                <td data-label="Total">{incidentCount(incidentTotal(row))}</td>
                <td data-label="Last incident"><time datetime={new Date(row.last).toISOString()}>{incidentTime(row.last)}</time></td>
                <td><button type="button" class="incidents__details" data-incident-details aria-expanded={selected()?.key === key} aria-controls="incident-detail" aria-label={`Details for ${name}`} data-tooltip="Details" onClick={() => toggleDetails(row)}><Icon name="chevron-right" /><span class="usage-action-label">Details</span></button></td>
              </tr>
              <Show when={props.phone && selected()?.key === key}><tr class="incidents__detail-row"><td colspan="8">{detailPanel()}</td></tr></Show></>
            }}</For></tbody></table></div>
          <div class="incidents__pagination"><span class="incidents__summary">{incidentPageSummary(page().input.offset ?? 0, page().report.rows.length, page().report.groups)}</span>
            <div><button type="button" aria-label="Previous incident groups" data-tooltip="Previous page" disabled={updating() || (page().input.offset ?? 0) === 0} onClick={() => move(Math.max(0, (page().input.offset ?? 0) - incidentPageSize))}><Icon name="arrow-left" /><span class="usage-action-label">Previous</span></button>
              <button type="button" aria-label="Next incident groups" data-tooltip="Next page" disabled={updating() || (page().input.offset ?? 0) + page().report.rows.length >= page().report.groups} onClick={() => move((page().input.offset ?? 0) + incidentPageSize)}><span class="usage-action-label">Next</span><Icon name="arrow-right" /></button></div></div>
        </Show>
      </>}</Show>
    </div>

    <Show when={status()?.key === modelKey() ? status() : undefined}>{(done) => <p class="incidents__status" role="status">{done().text}</p>}</Show>
    <Show when={!props.phone}>{detailPanel()}</Show>
    <Show when={confirming()} keyed>{(target) => {
      let close: (() => void) | undefined
      return <Modal class="overlay--confirm" label="Clear model guidance" returnFocus={target.trigger} onClose={() => setConfirming(undefined)} requestClose={(handoff) => { close = handoff }}>
        <p>Clear the guidance for {modelKey()}? This clears it for every agent and Session on this backend. Incident counts are kept.</p>
        <Show when={clearError()}><p role="alert" class="incidents__error">{clearError()}</p></Show>
        <div class="device-cleanup-actions">
          <button type="button" class="button button--secondary" onClick={() => close?.()}>Cancel</button>
          <button type="button" class="button button--danger" disabled={clearing()} onClick={() => clear(() => close?.())}>{clearing() ? "Clearing…" : "Clear guidance"}</button>
        </div>
      </Modal>
    }}</Show>
  </section>
}
