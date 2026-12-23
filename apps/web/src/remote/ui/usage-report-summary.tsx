import { For, Show, createMemo, createSignal, type JSX } from "solid-js"
import { reportCost, reportCostText, taskDurationText, tokenCount, tokenFigure, type UsageReportRow } from "./usage-model"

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

export type SummaryCard = { readonly label: string; readonly value: string }

const absent = "not reported"
const whole = (value: number) => value.toLocaleString("en-US")

export function summaryCards(group: string, rows: readonly UsageReportRow[], total: Parameters<typeof reportCostText>[0] & Partial<UsageReportRow>, rowCount: number): readonly [SummaryCard, SummaryCard] {
  const busiest = rows.reduce<UsageReportRow | undefined>((best, row) => best === undefined || row.physical > best.physical ? row : best, undefined)
  const cost = reportCostText(total)
  const card = (label: string, value: string | undefined) => ({ label, value: value === undefined || value === "" ? absent : value })
  const distinct = (key: "providerID" | "profile") => {
    const values = new Set(rows.flatMap((row) => {
      const dimensions = row.dimensions ?? { group: "model-id", modelID: "" } as const
      const value = key === "profile" ? "profile" in dimensions ? dimensions.profile : undefined : "providerID" in dimensions ? dimensions.providerID : undefined
      return value ? [value] : []
    }))
    return values.size === 0 ? undefined : whole(values.size)
  }
  if (group === "Model") return [card("Top model", busiest?.label), card("Profiles", distinct("profile"))]
  if (group === "Day") return [card("Daily average", rows.length > 0 && cost !== "" ? `$${((reportCost(total as UsageReportRow)?.known ?? 0) / rows.length).toFixed(2)}` : undefined), card("Most active", busiest?.label)]
  if (group === "Hour") return [card("Busiest hour", busiest?.label), card("Peak requests", busiest === undefined ? undefined : whole(busiest.physical))]
  if (group === "Month") return [card("Monthly spend", cost), card("Providers", distinct("providerID"))]
  if (group === "Session") return [card("Sessions", whole(rowCount)), card("Active", undefined)]
  if (group === "Project") return [card("Projects", whole(rowCount)), card("Machines", undefined)]
  if (group === "Agent") return [card("Subagents", whole(rowCount)), card("Active hosts", undefined)]
  if (group === "Prompt") return [card("Turns", whole(rowCount)), card("Cached input", total.tokens === undefined ? undefined : tokenFigure(total as UsageReportRow, total.tokens.cache.read))]
  const longest = rowCount > rows.length ? undefined : rows.reduce<UsageReportRow | undefined>((best, row) => row.duration !== undefined && row.duration.milliseconds > (best?.duration?.milliseconds ?? -1) ? row : best, undefined)
  if (group === "Task") return [card("Tasks", whole(rowCount)), card("Longest", longest === undefined ? undefined : taskDurationText(longest))]
  return [card("Entries", whole(rowCount)), card("Estimated cost", cost)]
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
  const max = createMemo(() => Math.max(0, ...shown().map((row) => activityValue(row, props.metric).value ?? 0)))
  return <>
    <div class="usage-summary">
      <For each={cards()}>{(card) => <article class="usage-tile"><h3>{card.label}</h3><strong>{card.value}</strong></article>}</For>
    </div>
    <h3 class="usage-summary__heading">{props.group === "Month" ? "Last six months" : props.group === "Hour" ? "Today · Local time" : "Activity"}</h3>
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
