import { For, Show, createMemo, createSignal, type JSX } from "solid-js"
import { reportCost, reportCostText, tokenCount, tokenFigure, type UsageReportRow } from "./usage-model"

export type ActivityMetric = "cost" | "tokens" | "requests"

const metrics = [["tokens", "Tokens"], ["cost", "Cost"], ["requests", "Requests"]] as const
const activityRows = 12

export function activityValue(row: UsageReportRow, metric: ActivityMetric): { readonly value?: number; readonly text: string } {
  if (metric === "requests") return { value: row.physical, text: `${row.physical.toLocaleString("en-US")} requests` }
  if (metric === "tokens") {
    const total = tokenCount(row.tokens)
    const figure = tokenFigure(row, total)
    return figure === undefined ? { text: "not reported" } : { value: total, text: `${figure} tokens` }
  }
  const text = reportCostText(row)
  return text === "" ? { text: "not reported" } : { value: reportCost(row)?.known ?? row.cost, text }
}

export function UsageReportSummary(props: {
  readonly group: string
  readonly rows: readonly UsageReportRow[]
  readonly total: Parameters<typeof reportCostText>[0]
  readonly rowCount: number
  readonly metric: ActivityMetric
  readonly onMetric: (metric: ActivityMetric) => void
  readonly label: (row: UsageReportRow) => string
}): JSX.Element {
  const [chosen, setChosen] = createSignal<string>()
  const shown = createMemo(() => props.rows.slice(0, activityRows))
  const selected = () => shown().find((row) => row.key === chosen()) ?? shown()[0]
  const max = createMemo(() => Math.max(0, ...shown().map((row) => activityValue(row, props.metric).value ?? 0)))
  return <>
    <div class="usage-summary">
      <article class="usage-tile"><h3>{props.group.includes("/") ? "Entries" : `${props.group}s`}</h3><strong>{props.rowCount.toLocaleString("en-US")}</strong></article>
      <article class="usage-tile"><h3>Estimated cost</h3><strong>{reportCostText(props.total) || "Cost not reported"}</strong></article>
    </div>
    <h3 class="usage-summary__heading">Activity</h3>
    <div class="usage-activity">
      <div class="usage-toggle" role="group" aria-label="Activity measure">
        <For each={metrics}>{([metric, label]) => <button type="button" aria-pressed={props.metric === metric} onClick={() => props.onMetric(metric)}>{label}</button>}</For>
      </div>
      <Show when={max() > 0} fallback={<p class="usage-message">No {props.metric === "requests" ? "requests" : props.metric === "cost" ? "cost" : "token counts"} reported for these rows.</p>}>
        <ul class="usage-activity__bars">
          <For each={shown()}>{(row) => {
            const measured = () => activityValue(row, props.metric)
            return <li><button type="button" aria-pressed={selected()?.key === row.key} aria-label={`${props.label(row)}: ${measured().text}`} onClick={() => setChosen(row.key)}>
              <span class="usage-activity__track" aria-hidden="true"><Show when={measured().value !== undefined}><span class="usage-activity__bar" style={{ height: `${(measured().value! / max()) * 100}%` }} /></Show></span>
              <span class="usage-activity__label" aria-hidden="true">{props.label(row)}</span>
            </button></li>
          }}</For>
        </ul>
      </Show>
      <Show when={selected()}>{(row) => <p class="usage-activity__readout" role="status"><strong>{props.label(row())}</strong><span>{activityValue(row(), props.metric).text}</span></p>}</Show>
      <Show when={props.rows.length > activityRows}><p class="usage-message">First {activityRows} rows of this page; every row is in the breakdown.</p></Show>
    </div>
  </>
}
