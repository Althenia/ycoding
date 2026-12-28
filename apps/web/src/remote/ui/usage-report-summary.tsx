import { For, Index, Show, createMemo, createSignal, type JSX } from "solid-js"
import { cacheReadFigure, reportCostText, reportLabel, taskDurationText, tokenCount, totalTokenFigure, type UsageReportRow } from "./usage-model"

export type ActivityMetric = "cost" | "tokens" | "requests"

const metrics = [["tokens", "Tokens"], ["cost", "Cost"], ["requests", "Requests"]] as const
const activityRows = 12

export function activityValue(row: UsageReportRow, metric: ActivityMetric): { readonly value?: number; readonly text: string } {
  if (metric === "requests") return { value: row.physical, text: `${row.physical.toLocaleString("en-US")} requests` }
  if (metric === "tokens") {
    const total = tokenCount(row.tokens)
    const figure = totalTokenFigure(row, total)
    return figure === undefined ? { text: "not reported" } : { value: total, text: `${figure} tokens` }
  }
  const text = reportCostText(row)
  return text === "" ? { text: "not reported" } : { value: row.cost, text }
}

export type SummaryCard = { readonly label: string; readonly value: string }

const absent = "not reported"
const whole = (value: number) => value.toLocaleString("en-US")

export function summaryCards(group: string, rows: readonly UsageReportRow[], total: Parameters<typeof reportCostText>[0] & Partial<UsageReportRow>, rowCount: number): readonly [SummaryCard, SummaryCard] {
  const busiest = rows.reduce<UsageReportRow | undefined>((best, row) => best === undefined || row.physical > best.physical ? row : best, undefined)
  const card = (label: string, value: string | undefined) => ({ label, value: value === undefined || value === "" ? absent : value })
  const requests = card("Requests", total.physical === undefined ? undefined : whole(total.physical))
  const profiles = () => {
    const values = new Set(rows.flatMap((row) => row.dimensions !== undefined && "profile" in row.dimensions && row.dimensions.profile ? [row.dimensions.profile] : []))
    return values.size === 0 ? undefined : whole(values.size)
  }
  if (group === "Model") return [card("Top model", busiest?.label), card("Profiles", profiles())]
  if (group === "Day") {
    const average = rowCount > 0 ? reportCostText({ ...total, cost: total.cost === undefined ? undefined : total.cost / rowCount }) : undefined
    return [card("Daily average", average), card("Most active", busiest?.label)]
  }
  if (group === "Hour") return [card("Busiest hour", busiest && reportLabel(busiest, "hour")), card("Peak requests", busiest === undefined ? undefined : whole(busiest.physical))]
  if (group === "Month") return [card("Monthly spend", reportCostText(total)), requests]
  if (group === "Session") return [card("Sessions", whole(rowCount)), requests]
  if (group === "Project") return [card("Projects", whole(rowCount)), requests]
  if (group === "Agent") return [card("Subagents", whole(rowCount)), requests]
  if (group === "Prompt") return [card("Turns", whole(rowCount)), card("Cached input", total.tokens === undefined ? undefined : cacheReadFigure(total as UsageReportRow))]
  const longest = rowCount > rows.length ? undefined : rows.reduce<UsageReportRow | undefined>((best, row) => row.duration !== undefined && row.duration.milliseconds > (best?.duration?.milliseconds ?? -1) ? row : best, undefined)
  if (group === "Task") return [card("Tasks", whole(rowCount)), card("Longest", longest === undefined ? undefined : taskDurationText(longest))]
  return [card("Entries", whole(rowCount)), card("Estimated cost", reportCostText(total))]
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
  const chronological = () => ["Day", "Hour", "Month"].includes(props.group)
  const shown = createMemo(() => chronological() ? [...props.rows].sort((left, right) => left.key.localeCompare(right.key)).slice(-activityRows) : props.rows.slice(0, activityRows))
  const selected = () => shown().find((row) => row.key === chosen()) ?? (chronological() ? shown().at(-1) : shown()[0])
  const cards = () => summaryCards(props.group, props.rows, props.total, props.rowCount)
  const values = createMemo(() => shown().map((row) => activityValue(row, props.metric)))
  const max = createMemo(() => Math.max(0, ...values().map((entry) => entry.value ?? 0)))
  return <>
    <div class="usage-summary">
      <Index each={cards()}>{(card) => <article class="usage-tile"><h3>{card().label}</h3><strong>{card().value}</strong></article>}</Index>
    </div>
    <h3 class="usage-summary__heading">{props.group === "Month" ? "Last six months" : props.group === "Hour" ? "Today · Local time" : "Activity"}</h3>
    <div class="usage-activity">
      <div class="usage-toggle" role="group" aria-label="Activity measure">
        <For each={metrics}>{([metric, label]) => <button type="button" aria-pressed={props.metric === metric} onClick={() => props.onMetric(metric)}>{label}</button>}</For>
      </div>
      <Show when={max() > 0 || (props.metric !== "requests" && values().some((entry) => entry.value === 0))} fallback={<p class="usage-message">No {props.metric === "requests" ? "requests" : props.metric === "cost" ? "cost" : "token counts"} reported for these rows.</p>}>
        <ul class="usage-activity__bars">
          <For each={shown()}>{(row) => {
            const measured = () => activityValue(row, props.metric)
            return <li><button type="button" aria-pressed={selected()?.key === row.key} aria-label={`${props.label(row)}: ${measured().text}`} onClick={() => setChosen(row.key)}>
              <span class="usage-activity__track" aria-hidden="true"><Show when={measured().value !== undefined}><span class="usage-activity__bar" style={{ height: `${(measured().value! / (max() || 1)) * 100}%` }} /></Show></span>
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
