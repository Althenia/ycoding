import { For, Show, createEffect, createMemo, createSignal, createUniqueId, on, onCleanup, onMount, type JSX } from "solid-js"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import type { PromptUnit } from "./prompt-units"
import { historyKey, historyMatches, relativeStamp, type Swimlanes, type TimelineLane, type TimelineNode, type TimelineRange } from "./timeline-model"
import { AnswerTrail } from "./intelligent/continuity"
import "./timeline.css"

const laneWord: Readonly<Record<TimelineNode["state"], string>> = { interrupted: "Interrupted", done: "Done", running: "Running", waiting: "Waiting on you", failed: "Failed" }
const kindLabel = { prompt: "Prompt", reply: "Reply", artifact: "Changes", tool: "Tool", control: "Live control", fork: "Delegation", merge: "Return", gate: "Request" } as const
const filters = [
  { value: "all", label: "All events" },
  { value: "checks", label: "Checks" },
  { value: "failed", label: "Failed" },
  { value: "changes", label: "Changes" },
] as const

export function createTimelineHistory(scope: () => string) {
  type Selection = TimelineRange & { readonly expanded: boolean }
  const [saved, setSaved] = createSignal<Selection & { readonly scope: string }>()
  const current = () => saved()?.scope === scope() ? saved() : undefined
  const reset = () => setSaved(undefined)
  createEffect(on(createMemo(scope), reset, { defer: true }))
  const update = (patch: Partial<Selection>) => {
    const previous = current()
    if (previous) setSaved({ ...previous, ...patch })
  }
  const toggle = (nodes: readonly TimelineNode[]) => {
    const previous = current()
    if (previous) return update({ expanded: !previous.expanded })
    const first = nodes.find(node => node.kind !== "gate")
    const last = nodes.findLast(node => node.kind !== "gate")
    if (first && last) setSaved({ scope: scope(), expanded: true, from: historyKey(first), through: historyKey(last), filter: "all" })
  }
  const inspect = (nodes: readonly TimelineNode[], key: string) => {
    const range = current()
    if (!range?.expanded) return undefined
    return historyMatches(nodes, range).events.find(node => historyKey(node) === key)
  }
  return { current, reset, toggle, update, inspect }
}

export type TimelineHistoryState = ReturnType<typeof createTimelineHistory>

const historyOption = (node: TimelineNode) => ({
  value: historyKey(node),
  label: `${node.label} · ${laneWord[node.state]} · ${node.id}`,
  detail: [node.at === undefined ? undefined : relativeStamp(node.at), node.summary].filter(Boolean).join(" · "),
})

export function TimelineHistory(props: {
  readonly lanes: Swimlanes
  readonly selectedKey?: string
  readonly inspection?: boolean
  readonly onSelect: (node: TimelineNode) => void
  readonly onLive: () => void
  readonly history: TimelineHistoryState
}): JSX.Element {
  const id = createUniqueId()
  let trigger: HTMLButtonElement | undefined
  const open = () => {
    const range = props.history.current()
    return range?.expanded ? range : undefined
  }
  const live = () => {
    trigger?.focus({ preventScroll: true })
    props.onLive()
    if (props.history.current()) props.history.reset()
  }
  return <section class="timeline-history" aria-label="Timeline history" onKeyDown={event => {
    if (event.key !== "Escape" || event.defaultPrevented || !open() || event.target instanceof Element && event.target.closest("dialog")) return
    event.preventDefault()
    event.stopPropagation()
    props.history.update({ expanded: false })
    trigger?.focus({ preventScroll: true })
  }}>
    <div class="timeline-history__actions">
      <button ref={trigger} class="button button--ghost button--small" type="button" aria-expanded={!!open()} aria-controls={id}
        disabled={!props.history.current() && !props.lanes.nodes.some(node => node.kind !== "gate")} onClick={() => props.history.toggle(props.lanes.nodes)}>
        <Icon name={open() ? "chevron-up" : "chevron-down"} size={16} />Inspect history
      </button>
      <Show when={props.history.current() || props.selectedKey || props.inspection}>
        <button class="button button--ghost button--small" type="button" onClick={live}>Return to live<Icon name="arrow-down" size={16} /></button>
      </Show>
    </div>
    <div id={id} hidden={!open()}>
      <Show when={open()}>{range => {
        const bounds = createMemo(() => props.lanes.nodes.filter(node => node.kind !== "gate").map(historyOption))
        const matches = createMemo(() => historyMatches(props.lanes.nodes, range()))
        const selected = () => matches().events.some(event => historyKey(event) === props.selectedKey) ? props.selectedKey : undefined
        const inspect = (key: string) => {
          const node = props.history.inspect(props.lanes.nodes, key)
          if (node) props.onSelect(node)
        }
        return <div class="timeline-history__sheet">
          <div class="timeline-history__range">
            <div><span class="timeline-history__label">From event</span><CustomSelect label="From event" placeholder="Quiet in this range" surfaceClass="timeline-options" value={range().from} options={bounds()} onChange={from => props.history.update({ from })} /></div>
            <div><span class="timeline-history__label">Through event</span><CustomSelect label="Through event" placeholder="Quiet in this range" surfaceClass="timeline-options" value={range().through} options={bounds()} onChange={through => props.history.update({ through })} /></div>
          </div>
          <div class="timeline-history__filters" role="group" aria-label="Filter history">
            <For each={filters}>{filter => <button class="button button--ghost button--small" type="button" aria-pressed={range().filter === filter.value} onClick={() => props.history.update({ filter: filter.value })}>{filter.label}</button>}</For>
          </div>
          <div><span class="timeline-history__label">Inspect event</span><CustomSelect label="Inspect event" placeholder="Choose an event" surfaceClass="timeline-options"
            disabled={!matches().events.length} value={selected()} options={matches().events.map(historyOption)} onChange={inspect} /></div>
          <p role="status">{matches().error ?? (matches().events.length ? `${matches().events.length} matching ${matches().events.length === 1 ? "event" : "events"}` : "No matches. Change the range or filter.")}</p>
        </div>
      }}</Show>
    </div>
  </section>
}

const clock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" })
const ROW = 64
const COLUMN = 28
const ORIGIN = 18
const x = (column: number) => ORIGIN + column * COLUMN

function lanePath(lane: TimelineLane, last: number, open: boolean, y: (row: number) => number): string {
  const lx = x(lane.column)
  if (lane.column === 0) return `M ${lx} ${y(lane.from)} L ${lx} ${y(lane.to)}`
  const bend = ROW * 0.55
  const start = y(lane.from)
  const fork = `M ${x(0)} ${start} C ${x(0)} ${start + bend * 0.7}, ${lx} ${start + bend * 0.3}, ${lx} ${start + bend}`
  if (lane.state === "failed") return `${fork} L ${lx} ${y(lane.to)}`
  const end = lane.merged ? y(lane.to) - bend : y(open ? last : lane.to)
  const merge = lane.merged ? ` C ${lx} ${end + bend * 0.7}, ${x(0)} ${end + bend * 0.3}, ${x(0)} ${y(lane.to)}` : ""
  return `${fork} L ${lx} ${end}${merge}`
}

function NodeMark(props: { readonly node: TimelineNode; readonly cy: number }): JSX.Element {
  const cx = () => x(props.node.column)
  const cy = () => props.cy
  return <g class="swimlanes__node" data-kind={props.node.kind} data-state={props.node.state}>
    <Show when={props.node.kind === "gate"}><path class="swimlanes__gate" d={`M ${cx()} ${cy() - 8} L ${cx() + 8} ${cy()} L ${cx()} ${cy() + 8} L ${cx() - 8} ${cy()} Z`} /></Show>
    <Show when={props.node.kind === "artifact"}><rect class="swimlanes__artifact" x={cx() - 5} y={cy() - 5} width="10" height="10" rx="2" /></Show>
    <Show when={props.node.kind === "tool" || props.node.kind === "control" || props.node.kind === "merge"}><circle class="swimlanes__ring" cx={cx()} cy={cy()} r="6" /></Show>
    <Show when={props.node.kind === "prompt" || props.node.kind === "reply" || props.node.kind === "fork"}><circle class="swimlanes__dot" cx={cx()} cy={cy()} r={props.node.kind === "reply" ? 4 : 5} /></Show>
  </g>
}

/**
 * All resident units as a git-graph chronology: a relative time gutter, the root agent's thread,
 * subagent lanes that fork off and merge back, and one compact card per event hung off its node.
 * A pending gate's row opens into its decision card, so the graph measures each row's top.
 */
export function SwimlaneGraph(props: { readonly selectedKey?: string; readonly lanes: Swimlanes; readonly onOpen: (node: TimelineNode) => void; readonly renderGate: (key: string) => JSX.Element; readonly renderAttachments: (attachments: PromptUnit["attachments"]) => JSX.Element }): JSX.Element {
  let list: HTMLOListElement | undefined
  const [tops, setTops] = createSignal<readonly number[]>([])
  const [centers, setCenters] = createSignal<readonly number[]>([])
  onMount(() => {
    const measure = () => {
      if (!list) return
      const origin = list.offsetTop
      const listRect = list.getBoundingClientRect()
      const children = [...list.children] as HTMLElement[]
      const next = children.map(row => row.offsetTop - origin)
      const nextCenters = children.map((row, index) => {
        const base = next[index]!
        if (row.classList.contains("swimlanes__row--gate")) {
          const header = row.querySelector<HTMLElement>(".request__header")
          if (header) {
            const box = header.getBoundingClientRect()
            if (box.height > 0) return box.top + box.height / 2 - listRect.top
          }
        }
        return base + ROW / 2
      })
      const all = [...next, list.offsetHeight]
      setTops((previous) => previous.length === all.length && previous.every((value, index) => Math.abs(value - all[index]!) < 0.5) ? previous : all)
      setCenters((previous) => previous.length === nextCenters.length && previous.every((value, index) => Math.abs(value - nextCenters[index]!) < 0.5) ? previous : nextCenters)
    }
    const resize = new ResizeObserver(measure)
    const observe = () => { resize.disconnect(); if (!list) return; resize.observe(list); for (const row of list.children) resize.observe(row); measure() }
    const rows = new MutationObserver(observe)
    if (list) rows.observe(list, { childList: true })
    observe()
    onCleanup(() => { resize.disconnect(); rows.disconnect() })
  })
  const y = (row: number) => centers()[row] ?? (tops()[row] ?? row * ROW) + ROW / 2
  const gate = (node: TimelineNode) => node.kind === "gate" ? node.gateKey : undefined
  const last = () => Math.max(props.lanes.nodes.length - 1, 0)
  const columns = () => Math.max(0, ...props.lanes.lanes.map((lane) => lane.column)) + 1
  const width = () => ORIGIN * 2 + (columns() - 1) * COLUMN + 16
  const height = () => tops()[props.lanes.nodes.length] ?? props.lanes.nodes.length * ROW
  const openLane = (lane: TimelineLane) => !lane.merged && (lane.column === 0 ? props.lanes.running : lane.state === "running" || lane.state === "waiting")
  return <section class="swimlanes" aria-label="Timeline" style={{ "--graph-width": `${width()}px`, "--row": `${ROW}px` }}>
    <svg class="swimlanes__graph" width={width()} height={height()} aria-hidden="true">
      <For each={props.lanes.lanes}>{(lane) => <g class="swimlanes__lane" data-lane={lane.column === 0 ? "root" : "child"} data-state={lane.state}>
        <Show when={lane.column > 0 && openLane(lane)}><path class="swimlanes__glow" d={lanePath(lane, last(), true, y)} /></Show>
        <path class="swimlanes__thread" d={lanePath(lane, last(), openLane(lane), y)} />
        <Show when={openLane(lane)}><path class="swimlanes__tip" d={`M ${x(lane.column)} ${y(last())} L ${x(lane.column)} ${y(last()) + ROW / 2}`} /></Show>
        <Show when={lane.state === "failed" && lane.column > 0}><rect class="swimlanes__cap" x={x(lane.column) - 5} y={y(lane.to) - 1.5} width="10" height="3" rx="1.5" /></Show>
      </g>}</For>
      <For each={props.lanes.nodes}>{(node, row) => <>
        <path class="swimlanes__leader" d={`M ${x(node.column) + 9} ${y(row())} L ${width()} ${y(row())}`} />
        <NodeMark node={node} cy={y(row())} />
      </>}</For>
    </svg>
    <ol ref={list} class="swimlanes__rows" onKeyDown={event => {
      if (event.defaultPrevented || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey || !["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return
      if (!(event.target instanceof HTMLButtonElement) || !event.target.matches(".swimlanes__card")) return
      const cards = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".swimlanes__card")]
      const index = event.key === "Home" ? 0 : event.key === "End" ? cards.length - 1 : cards.indexOf(event.target) + (event.key === "ArrowUp" ? -1 : 1)
      const next = cards[index]
      if (!next) return
      event.preventDefault()
      next.focus()
    }}>
      <For each={props.lanes.nodes}>{(node) => <li class="swimlanes__row" classList={{ "swimlanes__row--gate": gate(node) !== undefined }} data-kind={node.kind}>
        <span class="swimlanes__time">
          <Show when={node.timestamp !== undefined}><time datetime={new Date(node.timestamp!).toISOString()}>{clock.format(node.timestamp)}</time></Show>
          <Show when={node.at !== undefined}><span>{relativeStamp(node.at!)}</span></Show>
        </span>
        <Show when={gate(node)} fallback={
          <button type="button" class="swimlanes__card" data-kind={node.kind} data-state={node.state} data-sheet-id={`event:${node.id}`} data-event-key={historyKey(node)} aria-pressed={props.selectedKey === undefined ? undefined : props.selectedKey === historyKey(node)} onClick={() => props.onOpen(node)}>
            <span class="swimlanes__kind">{kindLabel[node.kind]}<Show when={node.column > 0}> · Lane {node.column}</Show></span>
            <span class="swimlanes__title">{node.label}</span>
            <Show when={node.summary}>{(summary) => <span class="swimlanes__summary">{summary()}</span>}</Show>
            <span class="sheet-status" data-status={node.state}><span class="sheet-status__dot" aria-hidden="true" /><span>{laneWord[node.state]}</span></span>
          </button>
        }>{(key) => <div class="swimlanes__decision" tabIndex={-1} data-sheet-id={`event:${node.id}`}>{props.renderGate(key())}</div>}</Show>
        <Show when={node.attachments}>{(attachments) => <div class="swimlanes__attachments">{props.renderAttachments(attachments())}</div>}</Show>
        <Show when={node.messageID ? node.answer : undefined}>{answer => <AnswerTrail messageID={node.messageID!} ordinal={answer().ordinal} text={answer().text} />}</Show>
      </li>}</For>
    </ol>
  </section>
}
