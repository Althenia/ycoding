import { For, Show, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { formatPartDuration } from "../projection"
import { relativeStamp, type RiverSegment, type Swimlanes, type TimelineLane, type TimelineNode } from "./timeline-model"
import "./timeline.css"

const riverWord: Readonly<Record<RiverSegment["state"], string>> = { done: "Done", running: "Running", waiting: "Waiting on you", failed: "Failed", interrupted: "Interrupted" }
const laneWord: Readonly<Record<TimelineNode["state"], string>> = { done: "Done", running: "Running", waiting: "Waiting on you", failed: "Failed" }
const ROW = 64
const COLUMN = 28
const ORIGIN = 18
const x = (column: number) => ORIGIN + column * COLUMN

/**
 * The Timeline's ribbon: one continuous river of every resident unit, proportional to reported
 * durations, led by a control that pages older history. Arrow keys move the selection.
 */
export function River(props: { readonly segments: readonly RiverSegment[]; readonly current?: number; readonly running: boolean; readonly onJump: (index: number) => void; readonly onOlder?: () => void; readonly olderLoading?: boolean; readonly olderHistory: boolean }): JSX.Element {
  let track: HTMLOListElement | undefined
  const move = (event: KeyboardEvent) => {
    const step = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0
    if (step === 0 || props.current === undefined) return
    const next = Math.max(0, Math.min(props.segments.length - 1, props.current + step))
    event.preventDefault()
    props.onJump(next)
    queueMicrotask(() => track?.querySelectorAll<HTMLButtonElement>(".river__segment")[next]?.focus())
  }
  return <nav class="river" aria-label="Timeline">
    <Show when={props.olderHistory}><button type="button" class="river__older" disabled={props.olderLoading} aria-label="Load older history" onClick={() => props.onOlder?.()}>{props.olderLoading ? "Loading…" : "Earlier"}</button></Show>
    <ol ref={track} class="river__track" onKeyDown={move}>
      <For each={props.segments}>{(segment) => <li class="river__item" style={{ "flex-grow": String(segment.weight) }}>
        <button type="button" class="river__segment" data-state={segment.state} data-capped={segment.capped ? "" : undefined} aria-current={props.current === segment.index ? "step" : undefined} tabindex={props.current === undefined || props.current === segment.index ? 0 : -1}
          aria-label={`${segment.label} · ${riverWord[segment.state]}`} onClick={() => props.onJump(segment.index)}>
          <span class="river__fill" aria-hidden="true" />
          <span class="river__tip" role="tooltip"><strong class="river__title">{segment.label}</strong><span>{[riverWord[segment.state], segment.duration === undefined ? undefined : formatPartDuration(segment.duration), segment.steps > 0 ? `${segment.steps} ${segment.steps === 1 ? "step" : "steps"}` : undefined].filter((part) => part !== undefined).join(" · ")}</span></span>
        </button>
      </li>}</For>
    </ol>
    <Show when={props.running}><span class="river__now" aria-hidden="true" /></Show>
  </nav>
}

function lanePath(lane: TimelineLane, last: number, open: boolean, y: (row: number) => number): string {
  const lx = x(lane.column)
  if (lane.column === 0) return `M ${lx} ${y(lane.from)} L ${lx} ${y(lane.to)}`
  const bend = ROW * 0.55
  const start = y(lane.from)
  const fork = `M ${x(0)} ${start} C ${x(0)} ${start + bend * 0.7}, ${lx} ${start + bend * 0.3}, ${lx} ${start + bend}`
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
    <Show when={props.node.kind === "tool" || props.node.kind === "merge"}><circle class="swimlanes__ring" cx={cx()} cy={cy()} r="6" /></Show>
    <Show when={props.node.kind === "reply" || props.node.kind === "fork"}><circle class="swimlanes__dot" cx={cx()} cy={cy()} r={props.node.kind === "fork" ? 5 : 4} /></Show>
  </g>
}

/**
 * The selected unit as a git-graph chronology: a relative time gutter, the root agent's thread,
 * subagent lanes that fork off and merge back, and one compact card per event hung off its node.
 * A pending gate's row opens into its decision card, so the graph measures each row's top.
 */
export function SwimlaneGraph(props: { readonly lanes: Swimlanes; readonly onOpen: (node: TimelineNode) => void; readonly renderGate: (key: string) => JSX.Element }): JSX.Element {
  let list: HTMLOListElement | undefined
  const [tops, setTops] = createSignal<readonly number[]>([])
  onMount(() => {
    const measure = () => {
      if (!list) return
      const origin = list.getBoundingClientRect().top
      const next = [...list.children].map((row) => row.getBoundingClientRect().top - origin)
      const all = [...next, list.getBoundingClientRect().height]
      setTops((previous) => previous.length === all.length && previous.every((value, index) => Math.abs(value - all[index]!) < 0.5) ? previous : all)
    }
    const resize = new ResizeObserver(measure)
    const observe = () => { resize.disconnect(); if (!list) return; resize.observe(list); for (const row of list.children) resize.observe(row); measure() }
    const rows = new MutationObserver(observe)
    if (list) rows.observe(list, { childList: true })
    observe()
    onCleanup(() => { resize.disconnect(); rows.disconnect() })
  })
  const y = (row: number) => (tops()[row] ?? row * ROW) + ROW / 2
  const gate = (node: TimelineNode) => node.kind === "gate" ? node.gateKey : undefined
  const last = () => Math.max(props.lanes.nodes.length - 1, 0)
  const columns = () => Math.max(...props.lanes.lanes.map((lane) => lane.column)) + 1
  const width = () => ORIGIN * 2 + (columns() - 1) * COLUMN + 16
  const height = () => tops()[props.lanes.nodes.length] ?? props.lanes.nodes.length * ROW
  const openLane = (lane: TimelineLane) => !lane.merged && (lane.column === 0 ? props.lanes.running : lane.state === "running" || lane.state === "waiting")
  return <section class="swimlanes" aria-label="Events of the selected unit" style={{ "--graph-width": `${width()}px`, "--row": `${ROW}px` }}>
    <svg class="swimlanes__graph" width={width()} height={height() + ROW / 2} aria-hidden="true">
      <For each={props.lanes.lanes}>{(lane) => <g class="swimlanes__lane" data-lane={lane.column === 0 ? "root" : "child"} data-state={lane.state}>
        <path class="swimlanes__glow" d={lanePath(lane, last(), openLane(lane), y)} />
        <path class="swimlanes__thread" d={lanePath(lane, last(), openLane(lane), y)} />
        <Show when={openLane(lane)}><path class="swimlanes__tip" d={`M ${x(lane.column)} ${y(last())} L ${x(lane.column)} ${y(last()) + ROW / 2}`} /></Show>
        <Show when={lane.state === "failed" && lane.column > 0}><rect class="swimlanes__cap" x={x(lane.column) - 5} y={(lane.merged ? y(lane.to) - ROW * 0.55 : y(lane.to)) - 1.5} width="10" height="3" rx="1.5" /></Show>
      </g>}</For>
      <For each={props.lanes.nodes}>{(node, row) => <>
        <path class="swimlanes__leader" d={`M ${x(node.column) + 9} ${y(row())} L ${width()} ${y(row())}`} />
        <NodeMark node={node} cy={y(row())} />
      </>}</For>
    </svg>
    <ol ref={list} class="swimlanes__rows">
      <For each={props.lanes.nodes}>{(node) => <li class="swimlanes__row" classList={{ "swimlanes__row--gate": gate(node) !== undefined }} data-kind={node.kind}>
        <span class="swimlanes__time">{node.at === undefined ? "" : relativeStamp(node.at)}</span>
        <Show when={gate(node)} fallback={
          <button type="button" class="swimlanes__card" data-kind={node.kind} data-state={node.state} data-sheet-id={`event:${node.id}`} onClick={() => props.onOpen(node)}>
            <span class="swimlanes__title">{node.label}</span>
            <Show when={node.summary}>{(summary) => <span class="swimlanes__summary">{summary()}</span>}</Show>
            <span class="sheet-status" data-status={node.state === "waiting" ? "waiting" : node.state === "done" ? "done" : node.state}><span class="sheet-status__dot" aria-hidden="true" /><span>{laneWord[node.state]}</span></span>
          </button>
        }>{(key) => <div class="swimlanes__decision" data-sheet-id={`event:${node.id}`}>{props.renderGate(key())}</div>}</Show>
      </li>}</For>
    </ol>
  </section>
}
