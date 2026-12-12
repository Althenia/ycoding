import { Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import { useRemote } from "../context"
import type { DockedDecision } from "../decision-dock"
import { CanvasView, TimelineView, type SheetHandlers } from "./board"
import { boardLayout, canvasLayout } from "./board-model"
import { boardGate, boardGates } from "./board-gates"
import { promptUnits } from "./prompt-units"
import { riverSegments, swimlanes } from "./timeline-model"

/**
 * The Board and Timeline views of the selected Session, derived only from resident Session
 * state: prompt units, Team tasks, captured changes and the pending decisions of the current turn.
 */
export function SessionBoard(props: {
  readonly mode: "board" | "timeline"
  readonly sessionID: string
  readonly picked?: number
  readonly zoom: number
  readonly onZoom: (zoom: number) => void
  readonly scrollTop: (mode: "board" | "timeline") => number | undefined
  readonly scroller: () => HTMLElement | undefined
  readonly onPick: (index: number | undefined) => void
  readonly decisions: readonly DockedDecision[]
  readonly renderDecision: (decision: () => DockedDecision) => JSX.Element
  readonly onOpenUnit: (unitID: string, index: number, sheetID: string) => void
  readonly onOpenSession: (sessionID: string) => void
  readonly onOpenTeam: () => void
  readonly returned?: string
  readonly onReturned: () => void
}): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const [olderLoading, setOlderLoading] = createSignal(false)
  const [now, setNow] = createSignal(Date.now())
  const running = () => state().view?.status === "running"
  createEffect(() => {
    if (!running()) return
    const timer = setInterval(() => setNow(Date.now()), 1_000)
    onCleanup(() => clearInterval(timer))
  })
  createEffect(on(() => [props.mode, props.sessionID] as const, ([mode]) => {
    const scroller = props.scroller()
    if (scroller && mode === "timeline") scroller.scrollTop = props.scrollTop(mode) ?? 0
  }))
  const units = createMemo(() => promptUnits(state().view?.messages ?? [], state().view?.status))
  const tasks = createMemo(() => (state().team?.tasks ?? []).map((task) => ({
    sessionID: task.sessionID, description: task.description, state: task.state,
    ...(task.agent === undefined ? {} : { agent: task.agent }),
    ...(task.modelLabel === undefined ? {} : { modelLabel: task.modelLabel }),
    ...(task.tokens === undefined ? {} : { tokens: task.tokens }),
  })))
  const changes = createMemo(() => (state().view?.capturedChanges ?? []).map((change) => ({ placementMessageID: change.placementMessageID, files: change.files.length > 0 ? change.files : [change] })))
  const olderHistory = () => state().history?.before !== undefined
  const canvas = createMemo(() => canvasLayout({ units: units(), tasks: tasks(), changes: changes(), gates: [], olderHistory: olderHistory(), ...(props.picked === undefined ? {} : { picked: props.picked }) }))
  const board = createMemo(() => boardLayout({ units: units(), tasks: tasks(), changes: changes(), gates: props.mode === "board" ? boardGates(props.decisions, state().view?.id) : [], rootSessionID: props.sessionID, olderHistory: olderHistory() }))
  const handlers: SheetHandlers = {
    now,
    renderGate: (key) => <Show when={props.decisions.find((decision) => decision.key === key)}>{(decision) => props.renderDecision(decision)}</Show>,
    onOpen: props.onOpenUnit,
    onOpenSession: props.onOpenSession,
    onOpenTeam: props.onOpenTeam,
  }
  const loadOlder = () => {
    if (olderLoading()) return
    setOlderLoading(true)
    void remote.store.loadOlderMessages().finally(() => setOlderLoading(false))
  }
  const segments = createMemo(() => props.mode === "timeline" ? riverSegments(units(), props.decisions.length > 0, now()) : [])
  const lanes = createMemo(() => {
    const unit = canvas().unit
    if (props.mode !== "timeline" || unit === undefined) return undefined
    const latest = canvas().latest
    return swimlanes({ unit, messages: state().view?.messages ?? [], tasks: tasks(), changes: changes(), gates: latest ? boardGates(props.decisions, state().view?.id) : [] })
  })
  return <Show when={props.mode === "board"} fallback={<TimelineView canvas={canvas()} segments={segments()} lanes={lanes()} handlers={handlers} onPick={props.onPick} onLoadOlder={loadOlder} olderLoading={olderLoading()} returned={props.returned} onReturned={props.onReturned} pending={props.decisions[0] === undefined ? undefined : boardGate(props.decisions[0], state().view?.id)} pendingCount={props.decisions.length} />}>
    <CanvasView board={board()} sessionID={props.sessionID} position={() => props.scrollTop("board")} zoom={props.zoom} onZoom={props.onZoom} handlers={handlers} onLoadOlder={loadOlder} olderLoading={olderLoading()} returned={props.returned} onReturned={props.onReturned} />
  </Show>
}
