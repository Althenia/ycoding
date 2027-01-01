import { batch, createEffect, createMemo, createSignal, For, on, Show } from "solid-js"
import { usageRead, type UsageRead } from "../../../queries"
import { createRemoteQuery } from "../../../query"
import type { RemoteStore } from "../../../store"
import {
  decidedByLabel, guidanceIndicator, incidentGuidanceInput, incidentKindLabel, incidentModelLabel, incidentPageSize, incidentPageSummary,
  incidentRecentInput, incidentReportInput, incidentRetrier, incidentRetryAbsent, incidentRowKey, incidentTime, incidentTotal,
  type IncidentEntry, type IncidentGroup, type IncidentGuidance, type IncidentRange, type IncidentRetry, type IncidentRow,
} from "../../model-incident-model"
import { customUsageRange, usageRangeChoices } from "../../usage-filter-model"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { Confirm, Pick, useDetail } from "./shared"

type Filter = { group: IncidentGroup; range: IncidentRange; anchor: number; offset: number; from: string; to: string }
const saved = new WeakMap<RemoteStore, { key: string; filters: Filter }>()
const fresh = (): Filter => ({ group: "model", range: "last7", anchor: Date.now(), offset: 0, from: "", to: "" })

function Reading(props: { name: string; value: UsageRead<unknown>; refresh: () => void; online: boolean }) {
  return <>
    <Show when={!props.online} fallback={<>
      <Show when={props.value.status === "loading"}><PhoneNotice>Reading {props.name}…</PhoneNotice></Show>
      <Show when={props.value.status === "unsupported"}><PhoneNotice>Update YCoding on this machine to read {props.name}.</PhoneNotice></Show>
      <Show when={props.value.status === "error"}><PhoneNotice error>{props.value.message} {props.value.data ? "Showing the last report." : ""}</PhoneNotice></Show>
    </>}><PhoneNotice>{props.value.data ? "Offline · showing the last report." : `Connect a machine to see ${props.name}.`}</PhoneNotice></Show>
    <Show when={props.online && props.value.status !== "loading"}><PhoneRow icon="refresh" title={`Refresh ${props.name}`} onClick={props.refresh}/></Show>
  </>
}

function RecordPage(props: { phone: PhoneProps; detail: ReturnType<typeof useDetail>; row: IncidentRow; current: boolean; refresh: () => void }) {
  const detail = props.detail
  const remote = detail.remote
  const scope = remote.scope
  const recentInput = () => incidentRecentInput(props.row)
  const guidanceInput = () => incidentGuidanceInput(props.row)
  const records = createRemoteQuery(remote.store.queryClient, () => remote.queries.incidentRecent(scope(), detail.online(), recentInput()))
  const advice = createRemoteQuery(remote.store.queryClient, () => remote.queries.incidentGuidance(scope(), detail.online(), guidanceInput()))
  const recent = createMemo(() => usageRead(records()))
  const guidance = createMemo(() => usageRead(advice()))
  const items = createMemo<readonly IncidentEntry[]>(() => recent().data?.items ?? [])
  const refreshRecent = () => {
    const device = scope()
    if (device && detail.online()) void remote.queries.retryIncidentRecent(device, recentInput())
  }
  const refreshGuidance = () => {
    const device = scope()
    if (device && detail.online()) void remote.queries.retryIncidentGuidance(device, guidanceInput())
  }
  const [confirmation, confirm] = createSignal<IncidentGuidance>()
  const [selected, select] = createSignal<IncidentRetry>()
  const [pending, setPending] = createSignal(false)
  const [failure, setFailure] = createSignal<string>()
  const [outcome, message] = createSignal<string>()
  const live = () => detail.online() && props.current && !pending()
  const clear = async () => {
    const device = scope()
    if (!device || !live() || guidance().status !== "ready" || !confirmation() || guidance().data !== confirmation()) return
    const owns = detail.ticket()
    setPending(true)
    setFailure(undefined)
    await remote.queries.clearIncidentGuidance(device, guidanceInput()).then(() => {
      if (owns()) props.phone.notify(`Guidance cleared for ${incidentModelLabel(props.row)}.`)
    }, (reason: unknown) => {
      if (!owns()) return
      setFailure(reason instanceof Error ? reason.message : "Clear was not confirmed. Check the current guidance.")
      refreshGuidance()
    })
    if (owns()) { setPending(false); confirm(undefined) }
  }
  const available = (target: IncidentRetry) => live() && recent().status === "ready" && items().some(entry => entry.kind === "guardrail-escalated" && entry.retry === target && !detail.state().hiddenSessionIDs?.includes(target.sessionID))
  const retry = incidentRetrier(async target => {
    const device = scope()
    if (!device || !detail.online()) return { status: "unavailable", reason: "not-connected" }
    return remote.queries.request(device, "session.guardrail.request.retry", { sessionID: target.sessionID, input: { requestID: target.requestID } })
  }, () => { if (detail.online() && props.current) { refreshRecent(); props.refresh() } })
  const returnReview = async (target: IncidentRetry) => {
    if (selected() !== target || !available(target)) return
    const owns = detail.ticket()
    setPending(true)
    message(undefined)
    const result = await retry(target).catch(() => "Retry not confirmed. Check the pending review before trying again.")
    if (owns()) { setPending(false); select(undefined); message(result) }
  }
  return <div aria-busy={records().isFetching || advice().isFetching}>
    <p class="pd-prose">{incidentModelLabel(props.row)} · {props.row.agent ?? "All agents"}</p>
    <PhoneRow title="Fallbacks" value={String(props.row.fallbacks)}/>
    <PhoneRow title="Escalated" value={String(props.row.escalated)}/>
    <PhoneRow title="Rejected" value={String(props.row.rejected)}/>
    <PhoneSection title="Recent incidents"/>
    <p class="pd-detail">Latest records in UTC, regardless of the report period.</p>
    <Reading name="recent incidents" value={recent()} refresh={refreshRecent} online={detail.online()}/>
    <Show when={outcome()}>{result => <PhoneNotice>{result()}</PhoneNotice>}</Show>
    <For each={items()} fallback={recent().status === "ready" && <PhoneNotice>No recent incidents for this selection.</PhoneNotice>}>{item => <>
      <article class="pd-fact"><strong>{incidentKindLabel[item.kind]} · {incidentTime(item.time)}</strong>
        <p>{item.category} · {item.agent}{item.variant ? ` · ${item.variant}` : ""}{item.profile ? ` · ${item.profile}` : ""}</p>
        <Show when={item.ruleIDs.length}><p>Rules · {item.ruleIDs.join(", ")}</p></Show>
        <Show when={item.target}>{model => <p>Fallback · {model().providerID}/{model().id}</p>}</Show>
        <Show when={item.decidedBy}>{source => <p>Decided by {decidedByLabel[source()]}</p>}</Show>
        <p class="pd-detail">{incidentRetryAbsent(item)}</p>
      </article>
      <Show when={item.retry && !detail.state().hiddenSessionIDs?.includes(item.retry.sessionID) ? item.retry : undefined}>{target => <>
        <PhoneRow title="Session" detail={target().sessionID} value="Open" icon="chat" onClick={() => props.phone.openSession(target().sessionID)}/>
        <Show when={selected() === target()} fallback={<PhoneRow title="Retry review" icon="refresh" disabled={!available(target())} onClick={() => select(target())}/>}>
          <Confirm title="Return this request to review?" submit="Retry review" disabled={!available(target())} busy={pending()} onCancel={() => select(undefined)} onConfirm={() => void returnReview(target())}>
            {target().requestID} · {target().sessionID}. No action will be approved or run.
          </Confirm>
        </Show>
      </>}</Show>
    </>}</For>
    <PhoneSection title="Model guidance"/>
    <Reading name="guidance" value={guidance()} refresh={refreshGuidance} online={detail.online()}/>
    <Show when={failure()}>{text => <PhoneNotice error>{text()}</PhoneNotice>}</Show>
    <Show when={guidance().data}>{advice => {
      const indication = () => guidanceIndicator(advice())
      return <>
        <article class="pd-fact" data-note><strong>{indication().label}</strong>{indication().preview ?? "No guidance text."}<p>{indication().cleared}</p></article>
        <Show when={advice().text && guidance().status === "ready"}>
          <Show when={confirmation() === advice()} fallback={<PhoneRow title="Clear guidance" icon="trash" tone="danger" disabled={!live()} onClick={() => confirm(advice())}/>}>
            <Confirm title="Clear model guidance?" submit="Clear guidance" disabled={!live()} busy={pending()} onCancel={() => confirm(undefined)} onConfirm={() => void clear()}>
              This clears {incidentModelLabel(props.row)} guidance for every agent and Session on this backend. Incident counts stay intact.
            </Confirm>
          </Show>
        </Show>
      </>
    }}</Show>
  </div>
}

export function Incidents(props: PhoneProps) {
  const detail = useDetail(props)
  const remote = detail.remote
  const key = createMemo(() => JSON.stringify([detail.state().owner?.id, detail.state().activeDeviceID]))
  const last = saved.get(remote.store)
  const [filters, setFilters] = createSignal(last?.key === key() ? last.filters : fresh())
  const [from, start] = createSignal(filters().from)
  const [to, end] = createSignal(filters().to)
  const [custom, dates] = createSignal(filters().range === "custom")
  const bounds = createMemo(() => customUsageRange(from(), to()))
  const update = (patch: Partial<Filter>) => {
    const next = { ...filters(), offset: 0, ...patch }
    saved.set(remote.store, { key: key(), filters: next })
    setFilters(next)
  }
  createEffect(on(key, () => { setFilters(fresh()); dates(false); start(""); end("") }, { defer: true }))
  const input = createMemo(() => incidentReportInput(filters().group, filters().range, filters().anchor, filters().offset, customUsageRange(filters().from, filters().to)))
  const query = createRemoteQuery(remote.store.queryClient, () => ({ ...remote.queries.incidentReport(remote.scope(), detail.online(), input()), staleTime: 0 }))
  const report = createMemo(() => usageRead(query()))
  const rows = () => report().data?.rows ?? []
  const chosen = createMemo(() => props.id === "incident" && props.target.revision === key() ? rows().find(row => incidentRowKey(row) === props.target.itemID) : undefined)
  const refresh = () => {
    const scope = remote.scope()
    if (scope && detail.online()) void remote.queries.retryIncidentReport(scope, input())
  }
  const revision = remote.select(state => state.inventoryRevision)
  createEffect(on(revision, refresh, { defer: true }))
  const range = (value: IncidentRange) => batch(() => {
    dates(value === "custom")
    if (value !== "custom") update({ range: value, anchor: Date.now() })
  })
  return <div aria-busy={query().isFetching}><Show when={chosen()} fallback={<>
    <Show when={props.id === "incident"}><PhoneNotice>{props.target.itemID ? "This group is no longer in the current report." : "Choose a model or agent to inspect incidents."}</PhoneNotice></Show>
    <p class="pd-prose">{usageRangeChoices.find(item => item.value === filters().range)?.summary} · UTC</p>
    <Pick title="Group by" value={filters().group} options={[{ id: "model", label: "Model" }, { id: "agent", label: "Agent" }]} onChange={group => update({ group })}/>
    <Pick title="Period" value={custom() ? "custom" : filters().range} options={usageRangeChoices.map(option => ({ id: option.value, label: option.label }))} onChange={range}/>
    <Show when={custom()}>
      <label class="phone__field">From, UTC<input type="date" value={from()} onInput={event => start(event.currentTarget.value)}/></label>
      <label class="phone__field">To, UTC (exclusive)<input type="date" value={to()} onInput={event => end(event.currentTarget.value)}/></label>
      <Show when={!bounds()}><PhoneNotice>Choose a start date before the end date.</PhoneNotice></Show>
      <PhoneButton disabled={!bounds()} onClick={() => { if (bounds()) update({ from: from(), to: to(), range: "custom" }) }}>Apply dates</PhoneButton>
    </Show>
    <For each={rows()} fallback={report().status === "ready" && <PhoneNotice>No incident groups in this range.</PhoneNotice>}>{row => <PhoneRow title={incidentModelLabel(row)} value={String(incidentTotal(row))} detail={[row.agent, incidentTime(row.last)].filter(Boolean).join(" · ")} icon="run" tone="info" onClick={() => {
      saved.set(remote.store, { key: key(), filters: filters() })
      props.go("incident", { itemID: incidentRowKey(row), revision: key() })
    }}/>}
    </For>
    <Reading name="incident report" value={report()} refresh={refresh} online={detail.online()}/>
    <Show when={report().data}>{page => <>
      <p class="pd-detail">{incidentPageSummary(filters().offset, rows().length, page().groups)}</p>
      <Show when={filters().offset || page().groups > incidentPageSize}><div class="pd-actions">
        <PhoneButton tone="secondary" disabled={!filters().offset || !detail.online()} onClick={() => update({ offset: Math.max(0, filters().offset - incidentPageSize) })}>Previous</PhoneButton>
        <PhoneButton tone="secondary" disabled={!detail.online() || filters().offset + rows().length >= page().groups} onClick={() => update({ offset: filters().offset + incidentPageSize })}>Next</PhoneButton>
      </div></Show>
    </>}</Show>
  </>}>{row => <RecordPage phone={props} detail={detail} row={row()} current={report().status === "ready"} refresh={refresh}/>}</Show></div>
}
