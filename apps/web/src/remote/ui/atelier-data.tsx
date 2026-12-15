import { calculate, type Component } from "@ycoding-ai/remote/atelier"
import { For, Show, createMemo, createSignal, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import "./atelier-data.css"

const kinds = new Set(["chart", "diagram", "table", "artifact"])

type RowSelection = {
  readonly initialRows?: readonly number[]
  readonly onRows?: (rows: readonly number[]) => void
}

export function createDataView(item: Component, selection: RowSelection = {}) {
  const [query, filter] = createSignal("")
  const [order, setOrder] = createSignal<{ column: number; descending: boolean }>()
  const initial = [...new Set(selection.initialRows)].filter(index => Number.isInteger(index) && item.rows[index]).slice(0, 2)
  const [selected, setSelected] = createSignal<readonly number[]>(initial)
  const [operand, parameter] = createSignal<number>()
  const numeric = item.columns.map((_, column) => item.rows.every(row => !row[column] || /^-?\d+(?:\.\d+)?$/.test(row[column])))
  const sort = (column: number) => setOrder(current => current?.column !== column ? { column, descending: false }
    : current.descending ? undefined : { column, descending: true })
  const rows = () => {
    const term = query().trim().toLowerCase()
    const matches = item.rows.flatMap((row, index) => !term || row.some(cell => cell.toLowerCase().includes(term)) ? [index] : [])
    const by = order()
    if (!by) return matches
    return matches.sort((left, right) => {
      const a = item.rows[left]![by.column]!
      const b = item.rows[right]![by.column]!
      if (!a || !b) return Number(!a) - Number(!b)
      const result = numeric[by.column] ? Number(a) - Number(b) : a.localeCompare(b, undefined, { numeric: true })
      return by.descending ? -result : result
    })
  }
  const update = (rows: readonly number[]) => {
    setSelected(rows)
    selection.onRows?.(rows)
  }
  const select = (index: number) => update(selected().includes(index)
    ? selected().filter(value => value !== index) : [...selected().slice(0, 1), index])
  const result = () => {
    const value = operand()
    return value === undefined ? undefined : calculate(item, value)
  }
  return { item, numeric, rows, query, filter, order, sort, selected, select, clear: () => { if (selected().length) update([]) }, operand, parameter, result }
}

type View = ReturnType<typeof createDataView>

function localInput(event: KeyboardEvent) {
  if (event.key !== "Enter" || event.isComposing) return
  event.preventDefault()
  event.stopPropagation()
}

function Calculator(props: { readonly view: View }) {
  const view = props.view
  const item = view.item
  const symbol = item.operation === "add" ? "+" : item.operation === "subtract" ? "−" : item.operation === "multiply" ? "×" : item.operation === "divide" ? "÷" : undefined
  if (!symbol) return <p role="status">Calculation unavailable. The source data is shown below.</p>
  const invalid = () => view.operand() !== undefined && view.result() === undefined
  const message = () => view.operand() === undefined ? "Enter a number" : item.operation === "divide" && view.operand() === 0
    ? "Cannot divide by zero" : "Result unavailable"
  return <div class="atelier-data__calculation">
    <label>
      <span class="atelier-data__label">Row 1 · {item.columns.at(-1)}</span>
      <span class="atelier-data__expression">
        <span>{item.rows[0]?.at(-1)}</span>
        <span aria-hidden="true">{symbol}</span><span class="visually-hidden">{item.operation}</span>
        <input type="number" step="any" class="input" aria-label="Parameter" placeholder="Parameter" aria-invalid={invalid()}
          onKeyDown={localInput} onInput={event => {
            const input = event.currentTarget
            view.parameter(input.value || input.validity.badInput ? input.valueAsNumber : undefined)
          }} />
      </span>
    </label>
    <div><span class="atelier-data__label">Local result</span>
      <output aria-label="Local result" data-invalid={invalid()}>{view.result() ?? message()}</output>
    </div>
  </div>
}

function SelectionMark(props: { readonly selected: boolean }) {
  return <span class="atelier-data__mark" aria-hidden="true"><Show when={props.selected}><Icon name="check" size={14} /></Show></span>
}

function Plot(props: { readonly view: View }) {
  const view = props.view
  const item = view.item
  const chart = item.kind === "chart"
  const [focus, setFocus] = createSignal(view.selected()[0] ?? 0)
  let plot!: HTMLDivElement
  const navigate: JSX.EventHandler<HTMLButtonElement, KeyboardEvent> = event => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    const next = event.key === "Home" ? 0 : event.key === "End" ? item.rows.length - 1
      : event.key === "ArrowUp" ? focus() - 1 : event.key === "ArrowDown" ? focus() + 1 : undefined
    if (next === undefined) return
    event.preventDefault()
    event.stopPropagation()
    plot.querySelectorAll("button")[next]?.focus()
  }
  const values = chart ? item.rows.map(row => Number(row[1])) : []
  const low = Math.min(0, ...values)
  const range = Math.max(0, ...values) - low
  const percent = (value: number) => `${range ? value / range * 100 : 0}%`
  return <div class="atelier-data__plot" role="group" aria-label={item.title} ref={plot} style={{ "--origin": percent(-low) }}>
    <div class="atelier-data__columns atelier-data__label"><span>{item.columns[0]}</span><span>{item.columns[1]}</span></div>
    <For each={item.rows}>{(row, index) => {
      const value = values[index()]!
      const selected = () => view.selected().includes(index())
      return <button type="button" class="atelier-data__reading" aria-pressed={selected()}
        aria-label={chart ? `Select point ${index() + 1}: ${row[0]}, ${item.columns[1]}: ${row[1]}` : `Select relationship ${index() + 1}: ${row[0]} to ${row[1]}`}
        tabindex={focus() === index() ? 0 : -1} onFocus={() => setFocus(index())} onKeyDown={navigate} onClick={() => view.select(index())}>
        <SelectionMark selected={selected()} />
        <span>{row[0]}</span>
        <Show when={chart} fallback={<Icon name="arrow-right" size={20} />}>
          <span class="atelier-data__track" aria-hidden="true">
            <span style={{ "--start": percent(Math.min(0, value) - low), "--span": percent(Math.abs(value)) }} />
          </span>
        </Show>
        <span>{row[1]}</span>
      </button>
    }}</For>
  </div>
}

function Table(props: { readonly view: View }) {
  const view = props.view
  const item = view.item
  const interactive = item.kind === "table"
  const rows = createMemo(view.rows)
  let scroll!: HTMLDivElement
  return <>
    <Show when={interactive}>
      <div class="atelier-data__filter">
        <input class="input" type="text" role="searchbox" aria-label="Filter rows" placeholder="Filter rows" value={view.query()}
          onKeyDown={localInput} onInput={event => {
            view.filter(event.currentTarget.value)
            scroll.scrollTop = 0
          }} />
        <span role="status">{rows().length} / {item.rows.length}</span>
      </div>
    </Show>
    <div class="atelier-data__scroll table-scroll" role="region" aria-label={`${item.title} rows`} tabindex="0" ref={scroll}>
      <table aria-label={item.title}>
        <thead><tr>
          <Show when={interactive}><th scope="col"><span class="visually-hidden">Compare</span></th></Show>
          <For each={item.columns}>{(column, index) => {
            const order = () => view.order()?.column === index() ? view.order() : undefined
            return <th scope="col" aria-sort={order() ? order()?.descending ? "descending" : "ascending" : undefined} data-number={view.numeric[index()]}>
              <Show when={interactive} fallback={column}>
                <button type="button" aria-label={`Sort by ${column}`} onClick={() => {
                  view.sort(index())
                  scroll.scrollTop = 0
                }}>{column}<Icon name={!order() ? "chevron-down" : order()?.descending ? "arrow-down" : "arrow-up"} size={14} /></button>
              </Show>
            </th>
          }}</For>
        </tr></thead>
        <tbody><For each={rows()}>{index => {
          const selected = () => view.selected().includes(index)
          return <tr data-selected={selected()}>
            <Show when={interactive}>
              <td class="atelier-data__pick"><button type="button" aria-label={`Select row ${index + 1}`} aria-pressed={selected()} onClick={() => view.select(index)}>
                <SelectionMark selected={selected()} />
              </button></td>
            </Show>
            <For each={item.rows[index]}>{(cell, column) => <td data-number={view.numeric[column()]}>{cell}</td>}</For>
          </tr>
        }}</For></tbody>
      </table>
    </div>
    <Show when={!rows().length}><p role="status">No matching rows</p></Show>
  </>
}

function Comparison(props: { readonly view: View }) {
  const view = props.view
  const item = view.item
  const unit = item.kind === "chart" ? "point" : item.kind === "diagram" ? "relationship" : "row"
  return <div class="atelier-data__comparison">
    <div class="atelier-data__summary">
      <span role="status">{item.rows.length === 1 ? `Inspect ${unit}` : !view.selected().length ? `Select two ${unit}s to compare`
        : view.selected().length === 1 ? `Select another ${unit} to compare` : `Comparing ${unit}s`}</span>
      <button type="button" class="button button--ghost button--icon" aria-label="Clear comparison" data-tooltip="Clear comparison"
        aria-disabled={!view.selected().length} onClick={view.clear}><Icon name="reset" size={16} /></button>
    </div>
    <div class="atelier-data__pair" aria-live="polite">
      <For each={view.selected()}>{index => <div>
        <span class="atelier-data__label">{unit} {index + 1}</span>
        <dl><For each={item.columns}>{(column, position) => <div>
          <dt>{column}</dt><dd data-number={view.numeric[position()]}>{item.rows[index]![position()]}</dd>
        </div>}</For></dl>
      </div>}</For>
    </div>
  </div>
}

export function AtelierData(props: { readonly item: Component } & RowSelection): JSX.Element {
  const source = () => kinds.has(props.item.kind) && JSON.stringify([props.item.id, props.item.kind, props.item.title, props.item.operation, props.item.columns, props.item.rows])
  return <Show when={source()} keyed>{_ => {
    const view = createDataView(props.item, props)
    const kind = view.item.kind
    return <div class="atelier-data" data-kind={kind}>
      <Show when={props.item.text}><p class="atelier-data__text">{props.item.text}</p></Show>
      <div class="atelier-data__well recess">
        <Show when={kind === "artifact"}><Calculator view={view} /></Show>
        <Show when={kind === "chart" || kind === "diagram"} fallback={<Table view={view} />}>
          <Plot view={view} />
        </Show>
        <Show when={kind !== "artifact"}><Comparison view={view} /></Show>
      </div>
    </div>
  }}</Show>
}
