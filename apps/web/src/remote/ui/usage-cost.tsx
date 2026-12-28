import { createSignal, For, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { costCoverage, forecastStatus, measuredSpeedLines, paceStatus, unitCostLines, type CostPresentation, type ForecastPresentation, type SpeedPresentation, type UnitCostPresentation } from "./usage-accounting"
import { cacheReadFigure, cacheWriteFigure, tokenFigure, usageCoverage, type UsageReportRow } from "./usage-model"
import "./usage-cost.css"

export function UsageStatisticsDetails(props: {
  readonly tokens: { readonly input: number; readonly output: number; readonly reasoning: number; readonly cache: { readonly read: number; readonly write: number } }
  readonly cost?: CostPresentation
  readonly tokenCoverage?: Pick<UsageReportRow, "logical" | "usageReportedRequests" | "cacheReadReported" | "cacheWriteReported">
  readonly speed?: SpeedPresentation
}) {
  const coverage = () => props.tokenCoverage ?? { logical: 0 }
  const count = (value: number) => tokenFigure(coverage(), value)
  const hasTokens = () => count(0) !== undefined
  const cache = () => ({ ...coverage(), tokens: props.tokens })
  const read = () => cacheReadFigure(cache())
  const write = () => cacheWriteFigure(cache())
  return <details class="usage-unit-cost__details usage-statistics-details"><summary><Icon name="chevron-right" size={12} /> Usage details</summary>
    <Show when={usageCoverage(cache())}>{(note) => <p>{note()}</p>}</Show>
    <Show when={hasTokens()}><p>Input {count(props.tokens.input)} · Output (excluding reported reasoning) {count(props.tokens.output)} · Reported reasoning {count(props.tokens.reasoning)}</p></Show>
    <Show when={hasTokens() || read() !== undefined || write() !== undefined}>
      <p classList={{ "usage-message": props.tokenCoverage?.usageReportedRequests === 0 }}>Cache read {read() ?? "not reported"} · Cache write {write() ?? "not reported"}</p>
    </Show>
    <Show when={props.cost}>{(cost) => <p>{costCoverage(cost())}</p>}</Show>
    <For each={measuredSpeedLines(props.speed)}>{(line) => <p>{line}</p>}</For>
  </details>
}

export function TaskCostDetails(props: { readonly unit: Omit<UnitCostPresentation, "inputID"> }) {
  const lines = () => unitCostLines(props.unit, "Task cost (inclusive)")
  return <details class="usage-unit-cost__details usage-statistics-details" aria-label="Recursive task cost"><summary><Icon name="chevron-right" size={12} /> {lines()[0]}</summary>
    <p>Includes descendants and later dispatches. Inclusive task rows overlap; do not add them for a family total.</p>
    <For each={lines().slice(1)}>{(line) => <p>{line}</p>}</For>
  </details>
}

export function QuotaForecastStatus(props: { readonly forecast: ForecastPresentation; readonly asOf: number }) {
  return <p class="usage-quota-forecast">{forecastStatus(props.forecast, props.asOf)}<Show when={props.forecast.pace}>{(pace) => <> · <span class="usage-quota-pace" data-verdict={pace().verdict}>Pace: {paceStatus(pace(), props.asOf)}</span></>}</Show></p>
}

export function UsageDetails(props: { readonly label: string; readonly groups: readonly { readonly title?: string; readonly lines: readonly string[] }[] }) {
  const [request, setRequest] = createSignal<{ readonly trigger: HTMLButtonElement; readonly pointerOpened: boolean }>()
  const label = () => `${props.label} details`
  return <>
    <button type="button" class="button button--ghost usage-details-trigger" data-cursor="action" aria-label={label()} data-tooltip="Details" aria-haspopup="dialog" onClick={(event) => setRequest({ trigger: event.currentTarget, pointerOpened: event.detail > 0 })}><Icon name="chevron-right" size={12} /><span class="usage-details-trigger__label">Details</span></button>
    <Show when={request()} keyed>{(selected) => <Portal><Modal class="overlay--usage-details" label={label()} returnFocus={selected.trigger} pointerOpened={selected.pointerOpened} onClose={() => setRequest(undefined)}>
      <div class="usage-details-content">
        <For each={props.groups}>{(group) => <section>
          <Show when={group.title}><p class="usage-details__title">{group.title}</p></Show>
          <For each={group.lines}>{(line) => <p>{line}</p>}</For>
        </section>}</For>
      </div>
    </Modal></Portal>}</Show>
  </>
}
