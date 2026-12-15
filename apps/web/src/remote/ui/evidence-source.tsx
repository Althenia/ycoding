import { Index, Show, createMemo, createSignal, createUniqueId, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { parseUnifiedPatch, type DiffCell, type ParsedDiff } from "../file-change-diff"
import "./evidence-source.css"

const pageSize = 100
export type Line = {
  readonly number: number
  readonly text: string
  readonly side?: "Before" | "After"
}
type Row = { readonly hunk?: string; readonly lines: readonly (Line & { readonly kind?: DiffCell["kind"] })[] }

function compareRows(diff: ParsedDiff): readonly Row[] {
  return diff.split.map((row): Row => row.kind === "hunk" ? { hunk: row.text, lines: [] } : {
    lines: [
      ...(row.old ? [{ ...row.old, side: "Before" as const }] : []),
      ...(row.new ? [{ ...row.new, side: "After" as const }] : []),
    ],
  })
}

export function EvidenceSource(props: {
  readonly kind: "code" | "diff" | "terminal"
  readonly text: string
  readonly path?: string
  readonly language?: string
  readonly initialLine?: Line
  readonly lineActive?: boolean
  readonly onLine?: (line: Line | undefined) => void
}): JSX.Element {
  const id = createUniqueId()
  const [wrap, setWrap] = createSignal(true)
  const initial = props.initialLine
  const [compare, setCompare] = createSignal(!!initial?.side)
  const [query, setQuery] = createSignal<string>()
  let scroll!: HTMLDivElement
  let filter!: HTMLButtonElement
  let input: HTMLInputElement | undefined

  const diff = createMemo(() => {
    if (props.kind !== "diff") return undefined
    const patch = parseUnifiedPatch(props.text)
    return patch?.unified.some(line => line.kind === "added" || line.kind === "removed") ? patch : undefined
  })
  const comparing = () => compare() && !!diff()
  const rows = createMemo<readonly Row[]>(() => {
    const patch = diff()
    if (patch && compare()) return compareRows(patch)
    if (!props.text) return []
    return props.text.replace(/\r?\n$/, "").split(/\r?\n/).map((text, index): Row => ({
      lines: [{
        text, number: index + 1,
        kind: patch && text.startsWith("+") && !text.startsWith("+++ ") ? "added"
          : patch && text.startsWith("-") && !text.startsWith("--- ") ? "removed" : undefined,
      }],
    }))
  })
  const same = (line: Line, saved: Line) => line.number === saved.number && line.side === saved.side && line.text === saved.text
  const position = initial ? rows().findIndex(row => row.lines.some(line => same(line, initial))) : -1
  const [offset, setOffset] = createSignal(Math.floor(Math.max(position, 0) / pageSize) * pageSize)
  const [selected, setSelected] = createSignal(position < 0 ? undefined : initial)
  const select = (line: Line | undefined) => {
    setSelected(line)
    props.onLine?.(line && { number: line.number, text: line.text, side: line.side })
  }
  const matches = createMemo(() => {
    const term = query()?.toLowerCase()
    return term ? rows().filter(row => row.hunk?.toLowerCase().includes(term) || row.lines.some(line => line.text.toLowerCase().includes(term))) : rows()
  })
  const start = () => Math.max(0, Math.min(offset(), Math.floor((matches().length - 1) / pageSize) * pageSize))
  const visible = createMemo(() => matches().slice(start(), start() + pageSize))
  const lines = createMemo(() => visible().flatMap(row => row.lines))
  const digits = createMemo(() => Math.max(1, ...lines().map(line => String(line.number).length)))
  const current = createMemo(() => {
    if (props.lineActive === false) return undefined
    const saved = selected()
    if (!saved || lines().includes(saved)) return saved
    return lines().find(line => same(line, saved))
  })
  const move = (next: number) => {
    setOffset(next)
    if (props.lineActive !== false && selected() && !current()) select(undefined)
    scroll.scrollTo(0, 0)
  }
  const closeFilter = () => {
    const filtered = !!query()
    setQuery(undefined)
    if (filtered) move(0)
    filter.focus()
  }
  const navigate: JSX.EventHandler<HTMLButtonElement, KeyboardEvent> = event => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return
    event.preventDefault()
    event.stopPropagation()
    const buttons = Array.from(scroll.querySelectorAll("button"))
    const index = buttons.indexOf(event.currentTarget)
    const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1 : index + (event.key === "ArrowUp" ? -1 : 1)
    if (!buttons[next]) return
    select(lines()[next])
    buttons[next].focus()
  }

  return <section class="evidence-source recess" aria-label={[props.kind, props.path, props.language].filter(Boolean).join(" · ")} data-wrap={wrap()} data-compare={comparing()}>
    <div class="evidence-source__head">
      <span class="evidence-source__title"><Icon name={props.kind} size={16} /><span data-path={!!props.path}>{props.path || props.language || props.kind}</span></span>
      <Show when={props.text}>
        <Show when={diff()}>
          <button type="button" class="button button--ghost button--icon" aria-label="Compare lines" data-tooltip="Compare lines" aria-pressed={comparing()} onClick={() => {
            if (current()) select(undefined)
            setCompare(!comparing())
            move(0)
          }}><Icon name="panel-left" size={16} /></button>
        </Show>
        <button type="button" class="button button--ghost button--icon" ref={filter} aria-label="Filter lines" data-tooltip="Filter lines" aria-expanded={query() !== undefined} aria-controls={query() === undefined ? undefined : `${id}-filter`} onClick={() => {
          if (query() !== undefined) return closeFilter()
          setQuery("")
          queueMicrotask(() => input?.focus())
        }}><Icon name="search" size={16} /></button>
        <button type="button" class="button button--ghost button--icon" aria-label="Wrap lines" data-tooltip="Wrap lines" aria-pressed={wrap()} onClick={() => setWrap(!wrap())}><Icon name="wrap" size={16} /></button>
      </Show>
    </div>
    <Show when={props.kind === "diff" && props.text && !diff()}>
      <p class="evidence-source__hunk" role="status">Line comparison unavailable. Showing the original text.</p>
    </Show>
    <Show when={query() !== undefined}>
      <div class="evidence-source__filter" id={`${id}-filter`}>
        <input ref={input} class="input" type="text" role="searchbox" placeholder="Filter lines" aria-label="Filter lines" aria-controls={id} value={query()} onInput={event => {
          setQuery(event.currentTarget.value)
          move(0)
        }} onKeyDown={event => {
          if (event.isComposing || event.key !== "Escape" && event.key !== "Enter") return
          event.preventDefault()
          event.stopPropagation()
          if (event.key === "Escape") closeFilter()
        }} />
        <span role="status">{matches().length} / {rows().length}</span>
        <button type="button" class="button button--ghost button--icon" aria-label="Clear filter" data-tooltip="Clear filter" onClick={closeFilter}><Icon name="close" size={16} /></button>
      </div>
    </Show>
    <div class="evidence-source__scroll" ref={scroll} id={id} role="region" aria-label="Recorded lines" tabindex="0">
      <div class="evidence-source__content" style={{ "--source-digits": `${digits()}ch` }}>
        <Show when={comparing() && visible().length}>
          <div class="evidence-source__columns"><span>Before</span><span>After</span></div>
        </Show>
        <Index each={visible()} fallback={<p role="status">{query() ? "No matching lines" : "No recorded lines"}</p>}>{(row, position) =>
          <div class="evidence-source__row">
            <Show when={row().hunk}>{hunk => <code class="evidence-source__hunk">{hunk()}</code>}</Show>
            <Index each={row().lines}>{(line, slot) => {
              const textID = `${id}-${position}-${slot}`
              return <div class="evidence-source__line" data-kind={line().kind} data-side={line().side} data-selected={current() === line()}>
                <button type="button" aria-label={["Select", line().side?.toLowerCase(), "line", line().number].filter(part => part !== undefined).join(" ")} aria-describedby={textID}
                  aria-pressed={current() === line()} tabindex={(current() ?? lines()[0]) === line() ? 0 : -1}
                  onClick={() => select(current() === line() ? undefined : line())} onKeyDown={navigate}>
                  <Show when={line().side}><span>{line().side}</span></Show><span>{line().number}</span>
                </button>
                <code id={textID}>{line().text}</code>
              </div>
            }}</Index>
          </div>
        }</Index>
      </div>
    </div>
    <Show when={matches().length > pageSize}>
      <div class="evidence-source__pages">
        <button type="button" class="button button--ghost button--icon" aria-label="Previous lines" data-tooltip="Previous lines" aria-disabled={!start()} onClick={() => { if (start()) move(start() - pageSize) }}><Icon name="arrow-left" size={16} /></button>
        <span role="status">{start() + 1}–{start() + visible().length} of {matches().length}</span>
        <button type="button" class="button button--ghost button--icon" aria-label="Next lines" data-tooltip="Next lines" aria-disabled={start() + pageSize >= matches().length} onClick={() => { if (start() + pageSize < matches().length) move(start() + pageSize) }}><Icon name="arrow-right" size={16} /></button>
      </div>
    </Show>
  </section>
}
