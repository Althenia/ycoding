import { Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import { useRemote } from "../context"
import type { DockedDecision } from "../decision-dock"
import { CanvasView, TimelineView, type SheetHandlers } from "./board"
import { boardLayout, sessionChanges } from "./board-model"
import { boardLive } from "../live-control"
import { boardGate, boardGates } from "./board-gates"
import { historyKey } from "./timeline-model"
import { promptUnits } from "./prompt-units"
import type { ReadingRoom } from "./reading-room"
import { hasTypedAnswer, workingGroup } from "./intelligent/answer-workspace"
import { WorkspaceOverview } from "./workspace-overview"
import { SessionBoardLanes } from "./session-board-lanes"

/**
 * The Board and Timeline views of the selected Session, derived only from resident Session
 * state: prompt units, Team tasks, captured changes and the pending decisions of the current turn.
 */
export function SessionBoard(props: {
  readonly reader: ReadingRoom
  readonly mode: "board" | "timeline"
  readonly sessionID: string
  readonly zoom: number
  readonly onZoom: (zoom: number) => void
  readonly scrollTop: (mode: "board" | "timeline") => number | undefined
  readonly decisions: readonly DockedDecision[]
  readonly renderDecision: (decision: () => DockedDecision) => JSX.Element
  readonly onOpenUnit: (unitID: string, sheetID: string, messageID?: string) => void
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
    if (props.mode !== "board" || !running()) return
    const timer = setInterval(() => setNow(Date.now()), 1_000)
    onCleanup(() => clearInterval(timer))
  })
  const units = createMemo(() => promptUnits(state().view?.messages ?? [], state().view?.status, state().view?.lastError?.message))
  const promptView = createMemo(() => hasTypedAnswer(units().find(unit => unit.id === workingGroup())?.final?.text))
  let workflow: HTMLDivElement | undefined
  let previewOrigin: { selector: string; top: number; scope: string } | undefined
  const rememberPreview = (selector: string) => {
    const scroller = workflow?.closest<HTMLElement>(".workspace__scroll")
    if (scroller) previewOrigin = { selector, top: scroller.scrollTop, scope: props.reader.explore.scope() }
  }
  createEffect(on(promptView, open => {
    const origin = previewOrigin
    if (!origin) return
    if (!open) previewOrigin = undefined
    queueMicrotask(() => {
      const scroller = workflow?.closest<HTMLElement>(".workspace__scroll")
      if (!scroller || origin.scope !== props.reader.explore.scope() || open !== promptView()) return
      scroller.scrollTop = open ? 0 : origin.top
      scroller.querySelector<HTMLElement>(open ? '[data-action="project-board"]' : origin.selector)?.focus({ preventScroll: true })
    })
  }, { defer: true }))
  const tasks = createMemo(() => (state().team?.tasks ?? []).map((task) => ({
    sessionID: task.sessionID, description: task.description, state: task.state,
    ...(task.agent === undefined ? {} : { agent: task.agent }),
    ...(task.modelLabel === undefined ? {} : { modelLabel: task.modelLabel }),
    ...(task.tokens === undefined ? {} : { tokens: task.tokens }),
    ...(task.startedAt === undefined ? {} : { startedAt: task.startedAt }),
    updatedAt: task.updatedAt,
  })))
  const changes = createMemo(() => sessionChanges((state().view?.capturedChanges ?? []).map((change) => ({ placementMessageID: change.placementMessageID, files: change.files.length > 0 ? change.files : [change] })), state().selectedSessionInfo?.directory))
  const olderHistory = () => state().history?.before !== undefined
  const unloaded = () => state().history?.gap !== undefined
  const live = createMemo(() => {
    const status = state().interaction?.status
    const device = state().devices.find((entry) => entry.id === state().activeDeviceID)
    return status === undefined || typeof status === "string" ? undefined : boardLive(status, device === undefined ? undefined : remote.deviceName(device))
  })
  const board = () => boardLayout({ units: units(), tasks: tasks(), changes: changes(), gates: boardGates(props.decisions, state().view?.id), rootSessionID: props.sessionID, olderHistory: olderHistory(), live: live() })
  const handlers: SheetHandlers = {
    now,
    workingResultID: () => promptView() ? undefined : units().at(-1)?.id,
    explore: props.reader.explore,
    onAttempt: props.reader.evidence.open,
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
  const lanes = () => props.reader.graph() ?? { nodes: [], lanes: [], running: false }
  const desk = props.reader.evidence
  const selected = () => desk.inspecting()?.item
  const inspected = () => props.reader.changes() ? props.reader.current() : selected() && desk.current(selected()!) ? selected()!.node : undefined
  const jumpTo = (selector: string, focus?: boolean) => {
    const target = document.querySelector<HTMLElement>(selector)
    if (!target) return
    const scroller = target.closest<HTMLElement>(".workspace__scroll")
    if (scroller) scroller.scrollTop += target.getBoundingClientRect().top - scroller.getBoundingClientRect().top - 12
    else target.scrollIntoView({ block: "start" })
    if (focus) target.focus({ preventScroll: true })
  }
  const empty = () => <section class="landing landing__body session-overview" data-transcript-state="empty" aria-label="No messages yet">
    <WorkspaceOverview selected view={props.mode} onOpenSession={props.onOpenSession} />
  </section>
  return <><Show when={unloaded()}><p class="canvas__older">Some messages between the older and the newest ones are not loaded. <button type="button" class="button button--ghost button--small" onClick={() => void remote.store.loadNewerMessages()}>Load them</button></p></Show><Show when={props.mode === "board"} fallback={<TimelineView empty={empty} title={state().selectedSessionInfo?.title}
    onOpenFocus={props.reader.open} history={props.reader.history} onHistory={node => { if (props.reader.changes()) props.reader.close("changes"); desk.open(node.id, node.messageID) }}
    onLive={() => { props.reader.select(undefined); desk.clear() }} inspection={!!selected() && !props.reader.changes()}
    selectedKey={inspected() && historyKey(inspected()!)}
    onInspect={props.reader.changes() ? props.reader.select : undefined} sessionID={props.sessionID} position={() => props.scrollTop("timeline")} olderHistory={olderHistory()} lanes={lanes()} handlers={handlers} onLoadOlder={loadOlder} olderLoading={olderLoading()} returned={props.returned} onReturned={props.onReturned} pending={props.decisions[0] === undefined ? undefined : boardGate(props.decisions[0], state().view?.id)} pendingCount={props.decisions.length} />}>
    <Show when={units().length > 0} fallback={<>{empty()}<CanvasView board={board()} sessionID={props.sessionID} position={() => props.scrollTop("board")} zoom={props.zoom} onZoom={props.onZoom} handlers={handlers} onLoadOlder={loadOlder} olderLoading={olderLoading()} returned={props.returned} onReturned={props.onReturned} /></>}>
      <Show when={!promptView()}>
        <SessionBoardLanes
          title={state().selectedSessionInfo?.title ?? "Workspace"}
          units={units()}
          changes={changes()}
          pendingCount={props.decisions.length}
          olderHistory={olderHistory()}
          olderLoading={olderLoading()}
          zoom={props.zoom}
          now={now}
          onOpenUnit={(unitID, messageID) => props.onOpenUnit(unitID, `prompt:${unitID}`, messageID)}
          onOpenSession={props.onOpenSession}
          onAttempt={props.reader.evidence.open}
          onLoadOlder={loadOlder}
          onPreview={rememberPreview}
          onJumpPending={() => jumpTo('.board-sheet[data-kind="gate"]', true)}
          onJumpWorkflow={() => jumpTo(document.querySelector('.canvas__group[data-latest]') ? '.canvas__group[data-latest]' : "#board-workflow")}
        />
      </Show>
      <div ref={workflow} class="session-board__workflow" id="board-workflow">
        <CanvasView autoReveal={false} board={board()} sessionID={props.sessionID} position={() => props.scrollTop("board")} zoom={props.zoom} onZoom={props.onZoom} handlers={handlers} onLoadOlder={loadOlder} olderLoading={olderLoading()} returned={props.returned} onReturned={props.onReturned} />
      </div>
    </Show>
  </Show></>
}
