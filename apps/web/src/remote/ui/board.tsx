import { For, Index, Show, createComputed, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from "solid-js"
import { createStore, reconcile } from "solid-js/store"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { parseUnifiedPatch } from "../file-change-diff"
import { formatPartDuration } from "../projection"
import { userMessageDisplay } from "../view-model"
import { UserImage } from "./image"
import { CANVAS, allWithin, boardDetail, boardNeighbor, boardRelations, boardSheetKey, canvasWires, filterBoard, revealDelta, type Board, type BoardGate, type BoardGroup, type CanvasSheet, type CanvasWire, type Frame, type Rect } from "./board-model"
import { wiresLive } from "./board-gates"
import { BoardInspection, TerminalAttempts } from "./board-inspection"
import { SwimlaneGraph, TimelineHistory, type TimelineHistoryState } from "./timeline"
import { createDocumentVisibility } from "./visibility"
import { historyKey, timelineLive, timelineScrollTarget, type Swimlanes, type TimelineNode } from "./timeline-model"
import { liveStatusLine, stepsLabel } from "./unit-status"
import { responseReason, type PromptUnit, type UnitStatus } from "./prompt-units"
import { ATELIER_PANEL_ID, ATELIER_VIEWS, atelierTabID, atelierTabTarget, type AtelierView } from "./atelier-view"
import "./board.css"
import { answerProse } from "./intelligent/answer"
import { AnswerBoard, AnswerLive } from "./intelligent/continuity"
import { GroupWorkspace, closeWorkingGroup, hasTypedAnswer, openWorkingGroup, workingGroup } from "./intelligent/answer-workspace"

const statusWord: Readonly<Record<UnitStatus, string>> = { running: "Running", done: "Done", failed: "Failed", interrupted: "Interrupted" }

/** The Session view tabs: automatic activation, so arrow keys move focus and show the view at once. The indicator slides to the selected tab. */
export function AtelierViewTabs(props: { readonly value: AtelierView; readonly onChange: (view: AtelierView) => void }): JSX.Element {
  const [indicator, setIndicator] = createSignal({ left: 0, width: 0, ready: false })
  let list: HTMLDivElement | undefined
  const place = () => {
    const selected = list?.querySelector<HTMLElement>('[aria-selected="true"]')
    if (selected) setIndicator({ left: selected.offsetLeft, width: selected.offsetWidth, ready: true })
  }
  createEffect(() => { props.value; queueMicrotask(place) })
  onMount(() => {
    const observer = new ResizeObserver(place)
    if (list) {
      observer.observe(list)
      list.querySelectorAll('[role="tab"]').forEach((tab) => observer.observe(tab))
    }
    onCleanup(() => observer.disconnect())
  })
  return <div ref={list} class="atelier-tabs" role="tablist" aria-label="Session view" style={{ "--tab-left": `${indicator().left}px`, "--tab-width": `${indicator().width}px` }}>
    <span class="atelier-tabs__indicator" classList={{ "atelier-tabs__indicator--ready": indicator().ready }} aria-hidden="true" />
    <For each={ATELIER_VIEWS}>{(option) =>
      <button type="button" role="tab" id={atelierTabID(option.id)} class="atelier-tabs__tab" aria-selected={props.value === option.id} aria-controls={props.value === option.id ? ATELIER_PANEL_ID : undefined}
        aria-keyshortcuts={option.shortcut} data-tooltip={`${option.label} (${option.shortcut})`} tabIndex={props.value === option.id ? 0 : -1}
        onClick={() => props.onChange(option.id)}
        onKeyDown={(event) => {
          const target = atelierTabTarget(event, option.id)
          if (target === undefined) return
          event.preventDefault()
          props.onChange(target)
          document.getElementById(atelierTabID(target))?.focus()
        }}>
        <span class="atelier-tabs__label">{option.label}</span>
      </button>
    }</For>
  </div>
}

type BoardAnchor = { readonly id: string; readonly offset: number; readonly left: number }

export function initialCanvasPlacement(input: {
  readonly savedTop: number | undefined
  readonly autoReveal: boolean
  readonly hasAnchor: boolean
  readonly hasQuery: boolean
}): { readonly scrollTop?: number; readonly pinned: boolean } {
  if (input.savedTop !== undefined) return { scrollTop: input.savedTop, pinned: false }
  if (!input.autoReveal && !input.hasAnchor && !input.hasQuery) return { scrollTop: 0, pinned: false }
  return { pinned: input.autoReveal && !input.hasAnchor && !input.hasQuery }
}

export function visibleCanvasAnchor<T>(input: {
  readonly autoReveal: boolean
  readonly scrollTop: number
  readonly viewportTop: number
  readonly viewportBottom: number
  readonly scrollLeft: number
  readonly groups: readonly T[]
  readonly read: (group: T) => { readonly id: string; readonly top: number; readonly bottom: number }
}): BoardAnchor | undefined {
  if (!input.autoReveal && input.scrollTop <= 1) return undefined
  for (const group of input.groups) {
    const box = input.read(group)
    if (box.bottom > input.viewportTop && box.top < input.viewportBottom) {
      return { id: box.id, offset: box.top - input.viewportTop, left: input.scrollLeft }
    }
  }
  return undefined
}

export function createBoardExplore(scope: () => string) {
  const source = createMemo(scope)
  const anchors = createMemo(on(source, (): { current?: BoardAnchor; unfiltered?: BoardAnchor } => ({})))
  const [query, setQuery] = createSignal("")
  const position = () => query().trim() ? anchors().current : anchors().unfiltered
  const remember = (anchor: BoardAnchor | undefined) => {
    anchors().current = anchor
    if (!query().trim()) anchors().unfiltered = anchor
  }
  const [selected, setSelected] = createSignal<ReadonlySet<string>>(new Set())
  const clear = () => setSelected(new Set<string>())
  const toggle = (key: string) => setSelected(current => {
    const next = new Set(current)
    if (!next.delete(key)) next.add(key)
    return next
  })
  createComputed(on(source, () => {
    setQuery("")
    clear()
    if (workingGroup() !== undefined) closeWorkingGroup()
  }, { defer: true }))
  return { scope: source, position, remember, query, setQuery, selected, toggle, clear }
}

export type BoardExplore = ReturnType<typeof createBoardExplore>

export type SheetHandlers = {
  readonly now: () => number
  readonly workingResultID?: () => string | undefined
  readonly renderGate: (key: string) => JSX.Element
  readonly onOpen: (unitID: string, sheetID: string, messageID?: string) => void
  readonly onOpenSession: (sessionID: string) => void
  readonly onOpenTeam: () => void
  readonly onAttempt?: (eventID: string, messageID: string, sheetID: string) => void
  readonly explore?: BoardExplore
}

const liveWord = { pending: "Awaiting approval", active: "Active", paused: "Paused" } as const

function StatusMark(props: { readonly status: string; readonly label: string }): JSX.Element {
  return <span class="sheet-status" data-status={props.status}><span class="sheet-status__dot" aria-hidden="true" /><span>{props.label}</span></span>
}

function duration(unit: PromptUnit): string | undefined {
  return unit.started !== undefined && unit.ended !== undefined && unit.ended >= unit.started ? formatPartDuration(unit.ended - unit.started) : undefined
}

function taskStatus(state: string | undefined): string {
  return state === undefined ? "Status not received" : `${state[0]!.toUpperCase()}${state.slice(1)}`
}

/** Real images go through the transcript's managed-image read and preview; other files show their name only. */
function PromptAttachments(props: { readonly attachments: PromptUnit["attachments"] }): JSX.Element {
  const remote = useRemote()
  const display = () => userMessageDisplay({ text: "", attachments: props.attachments })
  return <>
    <Show when={display().images.length > 0}>
      <span class="board-sheet__images" role="group" aria-label={`${display().images.length} attached image${display().images.length === 1 ? "" : "s"}`}>
        <For each={display().images.slice(0, 2)}>{(image) => <UserImage name={image.name} mime={image.mime} digest={image.digest} deviceID={remote.state().activeDeviceID ?? ""} sessionID={remote.state().activeSessionID ?? ""} />}</For>
      </span>
    </Show>
    <Show when={display().files.length > 0 || display().images.length > 2}>
      <p class="board-sheet__chips"><For each={display().files.slice(0, 4)}>{(file) => <span class="board-sheet__chip">@{file.name}</span>}</For><Show when={display().images.length > 2}><span class="board-sheet__chip">+{display().images.length - 2} images</span></Show></p>
    </Show>
  </>
}

const leaf = (path: string) => path.split("/").at(-1) ?? path

/** The content of one sheet; every value shown is reported Session state. */
function SheetBody(props: { readonly sheet: CanvasSheet; readonly handlers: SheetHandlers; readonly detail?: ReturnType<typeof boardDetail> }): JSX.Element {
  const sheet = props.sheet
  if (sheet.kind === "prompt") {
    const unit = sheet.unit
    return <>
      <header class="board-sheet__head"><p class="board-sheet__kicker">Prompt</p><StatusMark status={unit.status} label={statusWord[unit.status]} /></header>
      <h3 class="board-sheet__title sheet__title">{unit.prompt ?? "Continued work"}</h3>
      <PromptAttachments attachments={unit.attachments} />
      <p class="board-sheet__meta"><span>{unit.tools === 1 ? "1 tool" : `${unit.tools} tools`}</span><Show when={duration(unit)}>{(value) => <span>{value()}</span>}</Show></p>
    </>
  }
  if (sheet.kind === "agent") {
    const unit = sheet.unit
    const inResult = () => props.handlers.workingResultID?.() === unit.id
    return <>
      <header class="board-sheet__head"><p class="board-sheet__kicker board-sheet__kicker--agent"><span class="board-sheet__pulse" aria-hidden="true" />{unit.agent ?? "Agent"}<Show when={unit.model}>{(model) => <span class="board-sheet__more"> · {model()}</span>}</Show></p><StatusMark status={unit.status} label={statusWord[unit.status]} /></header>
      <Show when={unit.status === "running"} fallback={<>
        <Show when={!inResult() || hasTypedAnswer(unit.final?.text)}>
          <Show when={unit.partial ?? unit.final}>{answer => <p class="board-sheet__summary">{answerProse(answer().text, hasTypedAnswer(unit.final?.text))}</p>}</Show>
          <Show when={responseReason(unit)}>{reason => <p class="board-sheet__summary">{reason()}</p>}</Show>
        </Show>
        <Show when={unit.final}>{final => <AnswerBoard unit={unit.id} messageID={final().messageID} ordinal={final().ordinal} text={final().text} />}</Show>
      </>}>
        <p class="board-sheet__summary board-sheet__live" role="status">{liveStatusLine(unit, props.handlers.now())}</p>
      </Show>
      <Show when={unit.recent.length > 0}>
        <ul class="board-sheet__tools"><For each={unit.recent}>{(tool) => <li data-tone={tool.tone}><span class="board-sheet__tool-mark" aria-hidden="true" /><span class="board-sheet__tool-name">{tool.summary}</span><Show when={tool.duration !== undefined}><span>{formatPartDuration(tool.duration!)}</span></Show></li>}</For></ul>
      </Show>
      <p class="board-sheet__meta"><span>{stepsLabel(unit.steps)}</span><Show when={unit.children.length > 0}><span>{unit.children.length === 1 ? "1 subagent" : `${unit.children.length} subagents`}</span></Show></p>
    </>
  }
  if (sheet.kind === "subagent") {
    const task = sheet.task
    return <>
      <header class="board-sheet__head"><p class="board-sheet__kicker board-sheet__kicker--agent"><span class="board-sheet__pulse" aria-hidden="true" />Subagent<Show when={task.agent}>{(agent) => <span class="board-sheet__more"> · {agent()}</span>}</Show></p><StatusMark status={task.state ?? "unreported"} label={taskStatus(task.state)} /></header>
      <p class="board-sheet__summary">{task.description ?? "Subagent task"}</p>
      <p class="board-sheet__meta"><Show when={task.modelLabel}>{(label) => <span>{label()}</span>}</Show><Show when={task.tokens !== undefined}><span>{task.tokens!.toLocaleString()} tokens</span></Show></p>
    </>
  }
  if (sheet.kind === "more") return <>
    <p class="board-sheet__kicker">Subagents</p>
    <p class="board-sheet__summary">{sheet.count === 1 ? "1 more subagent" : `${sheet.count} more subagents`}</p>
    <p class="board-sheet__actions"><button type="button" class="button button--secondary button--small" onClick={props.handlers.onOpenTeam}>Open Team</button></p>
  </>
  if (sheet.kind === "diff") {
    const preview = () => sheet.files.find((file) => file.diff && !file.unavailable)
    const diff = createMemo(() => {
      const patch = preview()?.diff
      return patch ? parseUnifiedPatch(patch)?.unified : undefined
    })
    const limit = () => props.detail === "overview" ? 1 : props.detail === "detail" ? CANVAS.files * 2 : CANVAS.files
    return <>
    <header class="board-sheet__head"><p class="board-sheet__kicker">Diff<span class="board-sheet__more"> · {sheet.files.length === 1 ? leaf(sheet.files[0]!.path) : `${sheet.files.length} files`}</span></p><span class="board-sheet__delta"><span class="board-sheet__added">+{sheet.additions}</span> <span class="board-sheet__removed">−{sheet.deletions}</span></span></header>
    <Show when={diff()?.length}><div class="board-sheet__patch recess" role="region" aria-label={`Diff preview: ${preview()?.path ?? "file"}`}>
      <For each={diff()?.slice(0, props.detail === "detail" ? 14 : 7)}>{(line) => <code data-line={line.kind}>{line.kind === "added" ? "+ " : line.kind === "removed" ? "− " : ""}{line.text}</code>}</For>
    </div></Show>
    <ul class="board-sheet__well recess"><For each={sheet.files.slice(0, limit())}>{(file) => <li><code>{file.path}</code><span><span class="board-sheet__added">+{file.additions}</span> <span class="board-sheet__removed">−{file.deletions}</span></span></li>}</For></ul>
    <Show when={sheet.files.length > limit()}><p class="board-sheet__meta">+{sheet.files.length - limit()} more files</p></Show>
    </>
  }
  if (sheet.kind === "live") return <>
    <header class="board-sheet__head"><p class="board-sheet__kicker"><Icon name="monitor" size={16} />Live control</p><StatusMark status={sheet.live.state} label={liveWord[sheet.live.state]} /></header>
    <p class="board-sheet__summary">{sheet.live.label}</p>
    <p class="board-sheet__meta"><Show when={sheet.live.machine}>{(machine) => <span>{machine()}</span>}</Show><Show when={sheet.live.detail}>{(detail) => <span>{detail()}</span>}</Show></p>
  </>
  if (sheet.kind === "shell") return <>
    <header class="board-sheet__head"><p class="board-sheet__kicker"><Icon name="terminal" size={16} />Shell</p><span class="board-sheet__meta">{sheet.shells.length === 1 ? "1 command" : `${sheet.shells.length} commands`}</span></header>
    <TerminalAttempts sheet={sheet} handlers={props.handlers} />
  </>
  return props.handlers.renderGate(sheet.gate.key)
}

function sheetLabel(sheet: CanvasSheet): string {
  if (sheet.kind === "prompt") return `Prompt: ${sheet.unit.prompt ?? "Continued work"}`
  if (sheet.kind === "agent") return `Agent work: ${statusWord[sheet.unit.status]}`
  if (sheet.kind === "subagent") return `Subagent: ${sheet.task.description ?? sheet.task.sessionID}`
  if (sheet.kind === "more") return `${sheet.count} more subagents`
  if (sheet.kind === "diff") return `Edited files: ${sheet.files.length}`
  if (sheet.kind === "shell") return "Terminal"
  if (sheet.kind === "live") return `Live control: ${sheet.live.label}`
  return `Approval gate: ${sheet.gate.title}`
}

const unitOf = (sheet: CanvasSheet) => sheet.kind === "prompt" || sheet.kind === "agent" ? sheet.unit.id : sheet.unitID

function activate(sheet: CanvasSheet, handlers: SheetHandlers) {
  if (sheet.kind === "subagent") { handlers.onOpenSession(sheet.task.sessionID); return }
  if (sheet.kind === "more") { handlers.onOpenTeam(); return }
  handlers.onOpen(unitOf(sheet), sheet.id)
}

const sheetElement = (root: HTMLElement | undefined, id: string) => root?.querySelector<HTMLElement>(`[data-sheet-id="${CSS.escape(id)}"]`) ?? undefined

function restoreSheet(root: HTMLElement | undefined, id: string, settled: () => void) {
  const frame = requestAnimationFrame(() => {
    const target = sheetElement(root, id) ?? root?.querySelector<HTMLElement>("[data-sheet-id]")
    target?.focus({ preventScroll: true })
    settled()
  })
  onCleanup(() => cancelAnimationFrame(frame))
}

/** One paper sheet; Enter or click opens its unit in Focus unless the press lands on a control inside it. */
export function SheetView(props: {
  readonly sheet: CanvasSheet
  readonly handlers: SheetHandlers
  readonly detail?: ReturnType<typeof boardDetail>
  readonly related?: boolean
  readonly explore?: BoardExplore
  readonly inspect?: (trigger: HTMLElement, keys: readonly string[]) => void
  readonly onKey?: (event: KeyboardEvent, sheet: CanvasSheet) => void
}): JSX.Element {
  const interactive = (target: EventTarget | null) => target instanceof Element && target.closest("button, a, input, textarea, select, [role='radio'], [contenteditable='true'], .request") !== null
  const key = () => boardSheetKey(props.sheet)
  const selected = () => props.explore?.selected().has(key()) === true
  const selectable = () => props.explore && props.sheet.kind !== "gate" && props.sheet.kind !== "more"
  return <article class="board-sheet sheet" data-kind={props.sheet.kind} data-lane={props.sheet.lane} data-sheet-id={props.sheet.id} data-status={props.sheet.kind === "prompt" || props.sheet.kind === "agent" ? props.sheet.unit.status : props.sheet.kind === "subagent" ? props.sheet.task.state : props.sheet.kind === "live" ? props.sheet.live.state : undefined}
    data-selected={selected() ? "" : undefined} data-related={props.related ? "" : undefined}
    data-working={(props.sheet.kind === "agent" || props.sheet.kind === "subagent") && props.sheet.working ? "" : undefined}
    tabindex="0" aria-label={sheetLabel(props.sheet)} data-cursor={props.sheet.kind === "gate" ? "surface" : "action"}
    aria-description={props.sheet.kind === "gate" ? "When this gate is focused, y allows once, a allows for this Session and n denies, for the actions it offers." : selectable() ? `${selected() ? "Selected" : "Not selected"}. Space toggles selection.` : undefined}
    onClick={(event) => { if (props.sheet.kind !== "gate" && !interactive(event.target)) activate(props.sheet, props.handlers) }}
    onKeyDown={(event) => {
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return
      if (props.sheet.kind === "gate" && !event.repeat && ["y", "a", "n"].includes(event.key) && !(event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [contenteditable='true']"))) {
        const action = event.currentTarget.querySelector<HTMLButtonElement>(`[data-decision-key="${event.key}"]:not(:disabled)`)
        if (action) { event.preventDefault(); action.click() }
        return
      }
      if (event.target !== event.currentTarget) return
      if (event.key === " " && selectable()) {
        event.preventDefault()
        if (!event.repeat) props.explore?.toggle(key())
        return
      }
      if (event.key === "Enter") {
        event.preventDefault()
        if (!event.repeat && props.sheet.kind !== "gate") activate(props.sheet, props.handlers)
        return
      }
      props.onKey?.(event, props.sheet)
    }}>
    <SheetBody sheet={props.sheet} handlers={props.handlers} detail={props.detail} />
    <Show when={selectable()}>
      <div class="board-sheet__actions">
        <button type="button" class="button button--small button--ghost" aria-label={`Inspect ${sheetLabel(props.sheet)}`} aria-haspopup="dialog" onClick={event => props.inspect?.(event.currentTarget, [key()])}><Icon name="search" size={14} />Inspect</button>
        <button type="button" class="button button--small button--ghost" aria-pressed={selected()} aria-label={`Select ${sheetLabel(props.sheet)}`} onClick={() => props.explore?.toggle(key())}><Icon name={selected() ? "check" : "plus"} size={14} />Select</button>
      </div>
    </Show>
  </article>
}

/** The part of the workspace a pending decision's actions must sit in: above the composer and inside the stage's edges. */
function openRegion(target: HTMLElement): Frame {
  const scroll = target.closest<HTMLElement>(".workspace__scroll")?.getBoundingClientRect()
  const bar = target.closest(".canvas, .timeline-view")?.querySelector(".canvas__bar")?.getBoundingClientRect()
  const composer = document.querySelector(".composer")?.getBoundingClientRect()
  return {
    top: Math.max(scroll?.top ?? 0, bar?.bottom ?? 0),
    bottom: Math.min(scroll?.bottom ?? innerHeight, composer?.top ?? innerHeight) - 10,
    left: scroll?.left ?? 0,
    right: scroll?.right ?? innerWidth,
  }
}

function actionBoxes(target: HTMLElement): readonly Frame[] {
  const boxes = [...target.querySelectorAll<HTMLElement>("button, a[href], input, textarea, select")].map((control) => control.getBoundingClientRect()).filter((box) => box.width > 0 && box.height > 0)
  return boxes.length > 0 ? boxes : [target.getBoundingClientRect()]
}

/** Brings a pending decision above the composer and focuses it; the composer and its draft are not touched. */
function revealPending(target: HTMLElement) {
  const delta = revealDelta(target.getBoundingClientRect(), openRegion(target))
  if (delta !== 0) target.closest<HTMLElement>(".workspace__scroll")?.scrollBy({ top: delta })
  target.focus({ preventScroll: true })
}

/** Tracks whether the pending decision's actions are all operable where they are, without moving anything. */
function createPendingReach(locate: () => readonly HTMLElement[], track: () => unknown) {
  const [clear, setClear] = createSignal(true)
  let frame = 0
  const measure = () => {
    frame = 0
    const targets = locate()
    setClear(targets.length > 0 && targets.every((target) => allWithin(actionBoxes(target), openRegion(target))))
  }
  const schedule = () => { if (frame === 0) frame = requestAnimationFrame(measure) }
  onMount(() => {
    const observer = new ResizeObserver(schedule)
    const composer = document.querySelector(".composer")
    if (composer) observer.observe(composer)
    document.addEventListener("scroll", schedule, { capture: true, passive: true })
    window.addEventListener("resize", schedule)
    onCleanup(() => {
      observer.disconnect()
      document.removeEventListener("scroll", schedule, { capture: true })
      window.removeEventListener("resize", schedule)
      cancelAnimationFrame(frame)
    })
  })
  createEffect(on(track, schedule))
  return { clear, schedule }
}

/** The jump to a pending decision that is not fully reachable; the decision itself stays where it is rendered once. */
function NeedsYou(props: { readonly gate: BoardGate; readonly count: number; readonly onJump: () => void }): JSX.Element {
  return <button type="button" class="needs-you" data-needs-you aria-label={props.count > 1 ? `${props.count} decisions pending, first: ${props.gate.title}. Jump to it` : `Decision pending: ${props.gate.title}. Jump to it`} onClick={props.onJump}>
    <span class="needs-you__seal" data-attention><Icon name="alert" size={16} /></span><span class="needs-you__label">Needs you</span>
    <Show when={props.count > 1}><span class="needs-you__count">{props.count}</span></Show>
    <span class="needs-you__kind">{props.gate.title}</span>
  </button>
}

function WireMark(props: { readonly wire: CanvasWire; readonly leaving?: () => void; readonly related?: boolean }): JSX.Element {
  const pending = () => props.wire.tone === "pending"
  return <g class="canvas__wire" data-tone={props.wire.tone} data-from={props.wire.from} data-to={props.wire.to} data-related={props.related ? "" : undefined} data-leaving={props.leaving === undefined ? undefined : ""} onAnimationEnd={() => props.leaving?.()}>
    <Show when={pending()}>
      <path class="canvas__wire-glow" d={props.wire.path} />
      <path class="canvas__wire-body" d={props.wire.outline} />
    </Show>
    <path class="canvas__wire-path" d={props.wire.path} marker-end={pending() ? "url(#canvas-arrowhead)" : undefined} />
    <Show when={pending()}>
      <path class="canvas__wire-spark" d={props.wire.path} pathLength="100" style={{ "--wire-phase": props.wire.phase }} />
      <circle class="canvas__wire-halo" cx={props.wire.start.x} cy={props.wire.start.y} r="9" />
    </Show>
    <circle class="canvas__wire-end" data-end="start" cx={props.wire.start.x} cy={props.wire.start.y} r="4.5" />
    <Show when={!pending()}><circle class="canvas__wire-end" data-end="end" cx={props.wire.end.x} cy={props.wire.end.y} r="4.5" /></Show>
  </g>
}

const staticMotion = () => document.documentElement.dataset.animations === "off" || matchMedia("(prefers-reduced-motion: reduce)").matches

const ZOOM_STEPS = [0.5, 0.67, 0.85, 1, 1.15, 1.3] as const
const ZOOM_MIN = ZOOM_STEPS[0]
const ZOOM_MAX = ZOOM_STEPS.at(-1)!
const MINIMAP_WIDTH = 136
const MINIMAP_HEIGHT = 200

const laneLabels = { prompt: "01 · Prompt", agents: "02 · Agents", artifacts: "03 · Artifacts", gate: "04 · Gate" } as const
const groupLabel = (group: BoardGroup) => `Prompt: ${group.unit.prompt ?? "Continued work"}`
const panTarget = (target: EventTarget | null) => target instanceof Element && target.closest(".board-sheet, button, a, input, textarea, select, .minimap, .board-zoom") === null

/**
 * The Board: every resident prompt unit on one continuous desk, oldest at the top. Each unit keeps
 * its role lanes (prompt, agents, artifacts, the pending decision); a chronological connector joins
 * each prompt to the next, apart from the dependency wires. Below 1280px the lanes reflow into two
 * columns and below 768px into one stack, keeping only the chronological connectors. The Board
 * opens on the newest unit, keeps the reader's place while sheets change, and follows a new unit
 * only while the reader is at the newest one. Older history loads only on request. The desk pans
 * by dragging with a mouse and zooms with the zoom control or a pinch; zoom is view state of this
 * Board only, kept by the Atelier view memory while the Board is not mounted.
 */
export function CanvasView(props: {
  readonly board: Board
  readonly sessionID: string
  readonly handlers: SheetHandlers
  readonly onLoadOlder: () => void
  readonly olderLoading: boolean
  readonly onReturned: () => void
  readonly returned?: string
  readonly position: () => number | undefined
  readonly zoom: number
  readonly onZoom: (zoom: number) => void
  readonly autoReveal?: boolean
}): JSX.Element {
  let root: HTMLDivElement | undefined
  let stage: HTMLDivElement | undefined
  let plane: HTMLDivElement | undefined
  let connectors: SVGSVGElement | undefined
  const [board, setBoard] = createStore<{ value: Board }>({ value: props.board })
  createEffect(on(() => props.board, (next) => setBoard("value", reconcile(next, { key: "id" })), { defer: true }))
  const explore = props.handlers.explore ?? createBoardExplore(() => props.sessionID)
  const query = createMemo(() => explore.query().trim().toLowerCase())
  const filtered = createMemo(() => filterBoard(board.value, query()))
  const sheets = createMemo(() => new Map(board.value.groups.flatMap(group => group.lanes.flatMap(lane => lane.sheets.map(sheet => [boardSheetKey(sheet), sheet] as const)))))
  const [inspection, setInspection] = createSignal<{ readonly trigger: HTMLElement; readonly keys: readonly string[] }>()
  const inspect = (trigger: HTMLElement, keys: readonly string[]) => setInspection({ trigger, keys })
  const [hover, setHover] = createSignal<string>()
  const [focus, setFocus] = createSignal<string>()
  const selectedIDs = createMemo(() => new Set([...explore.selected()].flatMap(key => sheets().get(key)?.id ?? [])))
  const related = createMemo(() => {
    const active = new Set(selectedIDs())
    const target = hover() ?? focus()
    if (target) active.add(target)
    return boardRelations(filtered(), active)
  })
  const sheetAt = (target: EventTarget | null) => target instanceof Element ? target.closest<HTMLElement>("[data-sheet-id]")?.dataset.sheetId : undefined
  createEffect(on(explore.scope, () => { setInspection(undefined); setHover(undefined); setFocus(undefined) }, { defer: true }))
  const work = createMemo(() => {
    const unit = workingGroup()
    const final = board.value.groups.find(group => group.unit.id === unit)?.unit
    return unit !== undefined && final?.final && hasTypedAnswer(final.final.text) ? { unitID: unit, prompt: final.prompt, messageID: final.final.messageID, ordinal: final.final.ordinal, text: final.final.text } : undefined
  })
  const typed = createMemo(() => board.value.groups.findLast(group => hasTypedAnswer(group.unit.final?.text))?.unit.id)
  const [entering, setEntering] = createSignal(true)
  const zoom = () => props.zoom
  const detail = createMemo(() => boardDetail(zoom()))
  const [rects, setRects] = createSignal<ReadonlyMap<string, Rect>>(new Map())
  const [size, setSize] = createSignal({ width: 0, height: 0, stage: 0 })
  const [view, setView] = createSignal({ top: 0, height: 0, newest: true })
  const scroller = () => plane?.closest<HTMLElement>(".workspace__scroll") ?? undefined
  let observer: ResizeObserver | undefined
  let observed = new Set<HTMLElement>()
  let anchor = explore.position()
  let positioned = false
  /** Holds the newest unit in view until the reader scrolls, pans or zooms the desk themselves. */
  let pinned = false
  const locate = (id: string) => sheetElement(plane, id)
  const groupElement = (id: string) => plane?.querySelector<HTMLElement>(`[data-group-id="${CSS.escape(id)}"]`) ?? undefined
  const viewportTop = () => {
    const box = scroller()?.getBoundingClientRect()
    const bar = root?.querySelector(".canvas__bar")?.getBoundingClientRect()
    return Math.max(box?.top ?? 0, bar && bar.height > 0 ? bar.bottom : 0)
  }
  const revealGroup = (id: string | undefined) => {
    const element = id === undefined ? undefined : groupElement(id)
    const target = scroller()
    if (element && target) target.scrollTop += element.getBoundingClientRect().top - viewportTop() - 12
  }
  const newestID = () => filtered().groups.at(-1)?.id
  const track = () => {
    const target = scroller()
    if (!plane || !target || !positioned) return
    const top = viewportTop()
    const bottom = target.getBoundingClientRect().bottom
    const groups = [...plane.querySelectorAll<HTMLElement>("[data-group-id]")]
    const newest = groups.at(-1)
    const newestBox = newest?.getBoundingClientRect()
    anchor = visibleCanvasAnchor({
      autoReveal: props.autoReveal ?? true,
      scrollTop: target.scrollTop,
      viewportTop: top,
      viewportBottom: bottom,
      scrollLeft: stage?.scrollLeft ?? 0,
      groups,
      read: (element) => {
        const box = element.getBoundingClientRect()
        return { id: element.dataset.groupId!, top: box.top, bottom: box.bottom }
      },
    })
    explore.remember(anchor)
    const origin = plane.getBoundingClientRect()
    const scale = origin.height / Math.max(1, plane.offsetHeight)
    setView({ top: (top - origin.top) / scale, height: (bottom - top) / scale, newest: newestBox === undefined || newestBox.top < bottom && newestBox.bottom > top })
  }
  /** After a layout change, holds the anchored unit where the reader left it. */
  const hold = () => {
    const target = scroller()
    if (!target || anchor === undefined) return
    const element = groupElement(anchor.id)
    if (!element) return
    const delta = element.getBoundingClientRect().top - viewportTop() - anchor.offset
    if (Math.abs(delta) >= 1) target.scrollTop += delta
  }
  const measure = () => {
    if (!plane) return
    if (!positioned && stage && zoom() !== 1) setSize({ width: stage.clientWidth, height: plane.offsetHeight, stage: stage.clientWidth })
    const origin = connectors?.getBoundingClientRect() ?? plane.getBoundingClientRect()
    const scale = plane.getBoundingClientRect().width / Math.max(1, plane.offsetWidth)
    const next = new Set(plane.querySelectorAll<HTMLElement>("[data-sheet-id], [data-group-id]"))
    for (const element of observed) if (!next.has(element)) observer?.unobserve(element)
    for (const element of next) if (!observed.has(element)) observer?.observe(element)
    observed = next
    setSize({ width: plane.offsetWidth, height: plane.offsetHeight, stage: stage?.clientWidth ?? plane.offsetWidth })
    setRects(new Map([...plane.querySelectorAll<HTMLElement>("[data-sheet-id]")].map((element) => {
      const box = element.getBoundingClientRect()
      return [element.dataset.sheetId!, { x: (box.left - origin.left) / scale, y: (box.top - origin.top) / scale, width: box.width / scale, height: box.height / scale }] as const
    })))
    if (!positioned) {
      positioned = true
      if (stage) stage.scrollLeft = anchor?.left ?? 0
      const placement = initialCanvasPlacement({
        savedTop: props.position(),
        autoReveal: props.autoReveal ?? true,
        hasAnchor: anchor !== undefined,
        hasQuery: query().length > 0,
      })
      const target = scroller()
      if (placement.scrollTop !== undefined && target) target.scrollTop = placement.scrollTop
      pinned = placement.pinned
    }
    if (pinned) revealGroup(newestID())
    else hold()
    track()
  }
  let frame = 0
  const schedule = () => { if (frame === 0) frame = requestAnimationFrame(() => { frame = 0; measure() }) }
  onMount(() => {
    if (!plane) return
    if (staticMotion()) setEntering(false)
    observer = new ResizeObserver(schedule)
    observer.observe(plane)
    if (stage) observer.observe(stage)
    const bar = root?.querySelector(".canvas__bar")
    if (bar) observer.observe(bar)
    const target = scroller()
    const release = () => { pinned = false }
    const inputs = ["wheel", "touchstart", "keydown", "pointerdown"] as const
    target?.addEventListener("scroll", track, { passive: true })
    for (const type of inputs) target?.addEventListener(type, release, { passive: true })
    stage?.addEventListener("scroll", track, { passive: true })
    stage?.addEventListener("wheel", pinch, { passive: false })
    onCleanup(() => {
      observer?.disconnect()
      cancelAnimationFrame(frame)
      target?.removeEventListener("scroll", track)
      for (const type of inputs) target?.removeEventListener(type, release)
      stage?.removeEventListener("scroll", track)
      stage?.removeEventListener("wheel", pinch)
    })
    measure()
    if (props.returned !== undefined) restoreSheet(plane, props.returned, props.onReturned)
  })
  createEffect(on(explore.scope, () => { positioned = false; pinned = false; anchor = undefined; schedule() }, { defer: true }))
  createEffect(on(query, value => {
    anchor = value ? undefined : explore.position()
    pinned = false
    const target = scroller()
    if (target && value) target.scrollTop = 0
    if (stage) stage.scrollLeft = anchor?.left ?? 0
    queueMicrotask(measure)
  }, { defer: true }))
  createEffect(on(() => board.value.groups.length, schedule))
  createEffect(on(() => [board.value, zoom()] as const, schedule))
  const [wires, setWires] = createStore<{ value: readonly CanvasWire[] }>({ value: [] })
  createEffect(() => setWires("value", reconcile(canvasWires(filtered(), rects(), 16), { key: "id" })))
  const [leaving, setLeaving] = createSignal<readonly CanvasWire[]>([])
  let shown: readonly CanvasWire[] = []
  createEffect(() => {
    const next = wires.value.map((wire): CanvasWire => ({ ...wire }))
    const present = new Set(next.map((wire) => wire.id))
    const gone = shown.filter((wire) => wire.tone === "pending" && !present.has(wire.id))
    shown = next
    setLeaving((current) => [...current.filter((wire) => !present.has(wire.id)), ...(staticMotion() ? [] : gone)])
  })
  const visible = createDocumentVisibility()
  const live = () => wiresLive(wires.value, visible())
  const latest = () => board.value.groups.at(-1)
  const gateLane = () => latest()?.lanes.find((lane) => lane.id === "gate")
  const gateCount = () => gateLane()?.sheets.length ?? 0
  const focusSheet = (id: string) => {
    const sheet = locate(id)
    if (!sheet) return
    sheet.focus()
    const region = openRegion(sheet)
    const box = sheet.getBoundingClientRect()
    const delta = box.height > region.bottom - region.top ? box.top - region.top : revealDelta(box, region)
    if (delta) scroller()?.scrollBy({ top: delta })
    track()
  }
  const onKey = (event: KeyboardEvent, sheet: CanvasSheet) => {
    const direction = event.key === "ArrowLeft" ? "left" : event.key === "ArrowRight" ? "right" : event.key === "ArrowUp" ? "up" : event.key === "ArrowDown" ? "down" : undefined
    if (direction === undefined) return
    event.preventDefault()
    const next = boardNeighbor(filtered(), sheet.id, direction)
    if (next !== undefined) focusSheet(next)
  }
  /** Zooms keeping the desk point under the given client position where it is. */
  const zoomTo = (value: number, at?: { readonly x: number; readonly y: number }) => {
    const next = Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, Math.round(value * 100) / 100))
    const target = scroller()
    if (!plane || !stage || !target || next === zoom()) return
    const box = stage.getBoundingClientRect()
    const point = at ?? { x: box.left + box.width / 2, y: (Math.max(box.top, viewportTop()) + Math.min(box.bottom, target.getBoundingClientRect().bottom)) / 2 }
    const before = plane.getBoundingClientRect()
    const desk = { x: (point.x - before.left) / zoom(), y: (point.y - before.top) / zoom() }
    const subject = boardDetail(next) === detail() ? undefined : document.elementFromPoint(point.x, point.y)?.closest<HTMLElement>("[data-sheet-id], [data-group-id]")
    const boxBefore = subject?.getBoundingClientRect()
    const fraction = boxBefore && boxBefore.height > 0 ? (point.y - boxBefore.top) / boxBefore.height : undefined
    pinned = false
    props.onZoom(next)
    setSize({ ...size(), height: plane.offsetHeight })
    const after = plane.getBoundingClientRect()
    stage.scrollLeft += after.left + desk.x * next - point.x
    const boxAfter = subject?.getBoundingClientRect()
    target.scrollTop += (boxAfter && fraction !== undefined ? boxAfter.top + boxAfter.height * fraction : after.top + desk.y * next) - point.y
    track()
    if (at) schedule()
    else queueMicrotask(measure)
  }
  const step = (direction: 1 | -1) => {
    const next = direction === 1 ? ZOOM_STEPS.find((value) => value > zoom() + 0.001) : [...ZOOM_STEPS].reverse().find((value) => value < zoom() - 0.001)
    if (next !== undefined) zoomTo(next)
  }
  function pinch(event: WheelEvent) {
    if (!event.ctrlKey && !event.metaKey) return
    event.preventDefault()
    zoomTo(zoom() * Math.exp(-event.deltaY / 300), { x: event.clientX, y: event.clientY })
  }
  let pan: { readonly id: number; x: number; y: number } | undefined
  const [panning, setPanning] = createSignal(false)
  const onPointerDown = (event: PointerEvent) => {
    if (event.pointerType !== "mouse" || event.button !== 0 || !panTarget(event.target)) return
    pan = { id: event.pointerId, x: event.clientX, y: event.clientY }
    stage?.setPointerCapture(event.pointerId)
    setPanning(true)
    event.preventDefault()
  }
  const onPointerMove = (event: PointerEvent) => {
    if (pan === undefined || event.pointerId !== pan.id) return
    const target = scroller()
    if (stage) stage.scrollLeft -= event.clientX - pan.x
    if (target) target.scrollTop -= event.clientY - pan.y
    pan.x = event.clientX
    pan.y = event.clientY
  }
  const endPan = (event: PointerEvent) => {
    if (pan === undefined || event.pointerId !== pan.id) return
    pan = undefined
    setPanning(false)
  }
  const pending = () => gateLane()?.sheets.find((sheet): sheet is Extract<CanvasSheet, { kind: "gate" }> => sheet.kind === "gate")
  const gateElements = () => gateLane()?.sheets.flatMap((sheet) => locate(sheet.id) ?? []) ?? []
  const reach = createPendingReach(gateElements, () => [board.value, zoom(), size()])
  const revealGate = () => requestAnimationFrame(() => {
    const elements = gateElements()
    const next = elements.find((element) => !allWithin(actionBoxes(element), openRegion(element))) ?? elements[0]
    if (next) revealPending(next)
    reach.schedule()
  })
  const laneCount = createMemo(() => new Set(filtered().groups.flatMap((group) => group.lanes.map((lane) => lane.id))).size)
  const groupBoxes = createMemo(() => filtered().groups.flatMap((group) => {
    const boxes = group.lanes.flatMap((lane) => lane.sheets.flatMap((sheet) => rects().get(sheet.id) ?? []))
    if (boxes.length === 0) return []
    const top = Math.min(...boxes.map((box) => box.y))
    return [{ group, x: 0, y: top, width: size().width, height: Math.max(...boxes.map((box) => box.y + box.height)) - top }]
  }))
  const [mapFocus, setMapFocus] = createSignal<string>()
  const [targetHeight, setTargetHeight] = createSignal(24)
  onMount(() => {
    const coarse = matchMedia("(pointer: coarse)")
    const update = () => setTargetHeight(coarse.matches ? 44 : 24)
    update()
    coarse.addEventListener("change", update)
    onCleanup(() => coarse.removeEventListener("change", update))
  })
  const scale = createMemo(() => groupBoxes().reduce((ratio, entry) => Math.max(ratio, targetHeight() / Math.max(1, entry.height)), MINIMAP_WIDTH / Math.max(1, size().width)))
  const mapHeight = () => Math.min(MINIMAP_HEIGHT, size().height * scale())
  const mapOffset = createMemo(() => {
    const selected = groupBoxes().find(entry => entry.group.id === mapFocus())
    const center = selected ? selected.y + selected.height / 2 : view().top + view().height / 2
    return Math.max(0, Math.min(size().height * scale() - mapHeight(), center * scale() - mapHeight() / 2))
  })
  const jumpMap = (event: MouseEvent & { readonly currentTarget: HTMLElement }) => {
    if (event.target !== event.currentTarget) return
    const target = scroller()
    if (!plane || !target) return
    const box = event.currentTarget.getBoundingClientRect()
    const desk = (event.clientY - box.top + mapOffset()) / scale()
    target.scrollTop += plane.getBoundingClientRect().top + desk * zoom() - viewportTop() - view().height * zoom() / 2
  }
  return <div ref={root} class="canvas" data-work={work() ? "" : undefined} data-detail={detail()} data-live={live() ? "" : undefined} data-visible={visible() ? "" : undefined} data-entering={entering() ? "" : undefined} onAnimationEnd={(event) => { if (event.animationName === "sheet-rise") setEntering(false) }}>
    <div class="canvas__bar" role="group" aria-label="Board">
      <Show when={!work() && typed()}>{unit => <button type="button" class="button button--ghost button--small canvas__prompt-view" data-action="prompt-view" onClick={() => openWorkingGroup(unit())}><Icon name="target" size={16} />Prompt view</button>}</Show>
      <Show when={!view().newest && filtered().groups.length > 1}><button type="button" class="button button--ghost button--small canvas__newest" onClick={() => { pinned = !query(); revealGroup(newestID()); track() }}><Icon name="arrow-down" size={16} />{explore.query().trim() ? "Last shown prompt" : "Newest prompt"}</button></Show>
      <Show when={pending() !== undefined && !reach.clear() ? pending() : undefined}>{(sheet) => <NeedsYou gate={sheet().gate} count={gateCount()} onJump={revealGate} />}</Show>
    </div>
    <div class="board-controls" role="group" aria-label="Board controls">
      <input class="input" type="search" aria-label="Filter Board" placeholder="Filter Board" value={explore.query()} onInput={event => explore.setQuery(event.currentTarget.value)} />
      <button type="button" class="button button--ghost button--small" disabled={!explore.query()} aria-label="Clear filter" data-tooltip="Clear filter" onClick={() => explore.setQuery("")}><Icon name="close" size={14} /></button>
      <button type="button" class="button button--ghost button--small" disabled={!explore.selected().size} aria-label="Inspect selected sheets" aria-description={`${explore.selected().size} selected`} data-tooltip="Inspect selected sheets" aria-haspopup="dialog" onClick={event => inspect(event.currentTarget, [...explore.selected()])}><Icon name="check-all" size={16} /><span>{explore.selected().size}<span> selected</span></span></button>
      <button type="button" class="button button--ghost button--small" disabled={!explore.selected().size} aria-label="Clear selection" data-tooltip="Clear selection" onClick={() => explore.clear()}><Icon name="reset" size={14} /></button>
    </div>
    <Show when={filtered().groups.length > 0}>
      <details class="preferences__more canvas__more"><summary>More</summary>
      <div class="canvas__dock">
        <div class="canvas__map">
          <div class="minimap__caption"><span>Minimap</span><span>{laneCount() === 1 ? "1 lane" : `${laneCount()} lanes`}</span></div>
          <nav class="minimap" data-cursor="action" aria-label="Board minimap" style={{ "inline-size": `${MINIMAP_WIDTH}px`, "block-size": `${mapHeight()}px` }} onClick={jumpMap}>
          <svg class="minimap__plan" preserveAspectRatio="none" width={MINIMAP_WIDTH} height={mapHeight()} viewBox={`0 ${mapOffset() / scale()} ${Math.max(1, size().width)} ${Math.max(1, mapHeight() / scale())}`} aria-hidden="true">
            <Index each={[...rects()]}>{(entry) => <rect class="minimap__sheet" data-selected={selectedIDs().has(entry()[0]) ? "" : undefined} data-kind={entry()[0].slice(0, entry()[0].indexOf(":"))} x={entry()[1].x} y={entry()[1].y} width={entry()[1].width} height={entry()[1].height} rx="12" />}</Index>
            <rect class="minimap__view" x="0" y={view().top} width={Math.max(1, size().width)} height={view().height} rx="16" />
          </svg>
          <ol class="minimap__targets">
            <For each={groupBoxes().map(entry => entry.group.id)}>{(id, index) => {
              const entry = () => groupBoxes()[index()]!
              return <li><button type="button" class="minimap__target" aria-label={`Go to ${groupLabel(entry().group)}`}
                style={{ "inset-block-start": `${entry().y * scale() - mapOffset()}px`, "block-size": `${entry().height * scale()}px` }}
                onFocus={(event) => { if (event.currentTarget.matches(":focus-visible")) setMapFocus(id) }} onBlur={() => setMapFocus(undefined)}
                onClick={() => { revealGroup(id); track(); locate(`prompt:${id}`)?.focus({ preventScroll: true }) }} /></li>
            }}</For>
          </ol>
          </nav>
        </div>
        <div class="board-zoom" role="group" aria-label="Zoom">
          <button type="button" class="board-zoom__step" aria-label="Zoom out" disabled={zoom() <= ZOOM_MIN} onClick={() => step(-1)}><Icon name="minus" size={16} /></button>
          <button type="button" class="board-zoom__value" aria-label={`Zoom ${Math.round(zoom() * 100)}%. Reset to 100%`} onClick={() => zoomTo(1)}>{Math.round(zoom() * 100)}%</button>
          <button type="button" class="board-zoom__step" aria-label="Zoom in" disabled={zoom() >= ZOOM_MAX} onClick={() => step(1)}><Icon name="plus" size={16} /></button>
        </div>
      </div>
      </details>
    </Show>
    <Show when={explore.query().trim()} fallback={<Show when={latest()}>{(last) => <header class="canvas__thread">
      <span>Thread</span>
      <span>{board.value.groups.length === 1 ? "1 prompt" : `${board.value.groups.length} prompts`}</span>
      <Icon name="arrow-right" size={14} />
      <Show when={gateCount() > 0} fallback={<StatusMark status={last().unit.status} label={statusWord[last().unit.status]} />}>
        <span class="canvas__pending">{gateCount() === 1 ? "1 request" : `${gateCount()} requests`}</span>
      </Show>
    </header>}</Show>}>
      <p class="board-filter-status" role="status">{filtered().groups.length ? `${filtered().groups.length} of ${board.value.groups.length} prompts shown` : "No matching prompts"}{gateCount() ? " · Pending requests stay visible" : ""}</p>
    </Show>
    <div ref={stage} class="canvas__stage" data-cursor={panning() ? "panning" : "pan"} onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={endPan} onPointerCancel={endPan} onLostPointerCapture={endPan}>
      <div class="canvas__sizer" style={zoom() === 1 ? undefined : { "inline-size": `${size().stage * zoom()}px`, "block-size": `${size().height * zoom()}px` }}>
        <div ref={plane} class="canvas__plane" role="region" aria-label="Board" style={zoom() === 1 ? undefined : { transform: `scale(${zoom()})`, position: "absolute", "inline-size": `${size().stage}px` }}
          onPointerOver={event => { if (event.pointerType === "mouse") setHover(sheetAt(event.target)) }} onPointerLeave={() => setHover(undefined)}
          onFocusIn={event => setFocus(sheetAt(event.target))} onFocusOut={event => setFocus(sheetAt(event.relatedTarget))}>
          <Show when={board.value.olderHistory}>
            <p class="canvas__older"><button type="button" class="button button--ghost button--small" disabled={props.olderLoading} onClick={props.onLoadOlder}>{props.olderLoading ? "Reaching further back…" : "Load older history"}</button></p>
          </Show>
          <svg ref={connectors} class="canvas__wires" width={size().width} height={size().height} aria-hidden="true">
            <defs><marker id="canvas-arrowhead" class="canvas__arrowhead" viewBox="0 0 10 10" refX="10" refY="5" markerWidth="12" markerHeight="12" markerUnits="userSpaceOnUse" orient="auto"><path d="M 0 0 L 10 5 L 0 10 z" /></marker></defs>
            <For each={wires.value}>{(wire) => <WireMark wire={wire} related={related().links.has(wire.id)} />}</For>
            <For each={leaving()}>{(wire) => <WireMark wire={wire} leaving={() => setLeaving((current) => current.filter((entry) => entry.id !== wire.id))} />}</For>
          </svg>
          <For each={filtered().groups}>{(group) =>
            <section class="canvas__group" data-group-id={group.id} data-latest={group.latest ? "" : undefined} aria-label={groupLabel(group)}>
              <For each={group.lanes}>{(lane) => <div class="canvas__lane" data-lane={lane.id}>
                <header class="canvas__lane-head"><span>{laneLabels[lane.id]}</span><Show when={lane.id === "gate"} fallback={<Show when={lane.sheets.length > 1}><span>{lane.sheets.length}</span></Show>}><span>Action required</span></Show></header>
                <For each={lane.sheets}>{(sheet) => <SheetView sheet={sheet} handlers={props.handlers} onKey={onKey} detail={detail()} explore={explore} inspect={inspect} related={related().sheets.has(sheet.id)} />}</For>
              </div>}</For>
            </section>
          }</For>
        </div>
      </div>
    </div>
    <Show when={work()}>{current => <GroupWorkspace answer={current()} onBack={closeWorkingGroup} />}</Show>
    <Show when={inspection()}>{current => <BoardInspection keys={current().keys} trigger={current().trigger} sheets={sheets()} board={board.value} handlers={props.handlers} onClose={() => setInspection(undefined)} />}</Show>
  </div>
}

export function TimelineView(props: {
  readonly empty?: () => JSX.Element
  readonly history?: TimelineHistoryState
  readonly onHistory?: (node: TimelineNode) => void
  readonly onOpenFocus?: (node: TimelineNode) => void
  readonly onLive?: () => void
  readonly inspection?: boolean
  readonly title?: string
  readonly selectedKey?: string
  readonly onInspect?: (id: string) => void
  readonly sessionID: string
  readonly position: () => number | undefined
  readonly olderHistory: boolean
  readonly lanes: Swimlanes
  readonly handlers: SheetHandlers
  readonly onLoadOlder: () => void
  readonly olderLoading: boolean
  readonly onReturned: () => void
  readonly returned?: string
  readonly pending?: BoardGate
  readonly pendingCount: number
}): JSX.Element {
  let root: HTMLDivElement | undefined
  const keyed = (lanes: Swimlanes) => ({ ...lanes, nodes: lanes.nodes.map(node => ({ ...node, key: historyKey(node) })), lanes: lanes.lanes.map(lane => ({ ...lane, key: lane.id })) })
  const [graph, setGraph] = createStore(keyed(props.lanes))
  createEffect(on(() => props.lanes, next => setGraph(reconcile(keyed(next), { key: "key" })), { defer: true }))
  const [entering, setEntering] = createSignal(true)
  const [following, setFollowing] = createSignal(true)
  const scroller = () => root?.closest<HTMLElement>(".workspace__scroll")
  let lastTop = 0
  let lastHeight = 0
  let lastClient = 0
  const settle = () => {
    const target = scroller()
    if (!target) return
    if (!graph.nodes.length) return
    const top = timelineScrollTarget(target, following() && !props.history?.current()?.expanded && !props.inspection)
    if (top !== undefined) {
      target.scrollTop = top
      lastTop = target.scrollTop
    }
    lastHeight = target.scrollHeight
    lastClient = target.clientHeight
  }
  const newest = () => {
    props.history?.reset()
    props.onLive?.()
    setFollowing(true)
    queueMicrotask(settle)
  }
  const pending = () => [...(root?.querySelectorAll<HTMLElement>(".swimlanes__decision") ?? [])]
  const reach = createPendingReach(pending, () => [graph.nodes.length, props.pending?.key])
  const revealPendingDecision = () => {
    const target = pending().find(item => !allWithin(actionBoxes(item), openRegion(item)))
    if (target) revealPending(target)
    reach.schedule()
  }
  createEffect(on(() => props.sessionID, () => {
    const target = scroller()
    if (!root || !target) return
    const top = props.position()
    lastTop = target.scrollTop
    lastHeight = target.scrollHeight
    lastClient = target.clientHeight
    const track = () => {
      const current = target.scrollTop
      const resized = target.scrollHeight !== lastHeight || target.clientHeight !== lastClient
      const atBottom = target.scrollHeight - target.clientHeight - current <= 1
      if (atBottom) setFollowing(true)
      else if (resized && following()) {
        settle()
        return
      } else if (current < lastTop - 1) setFollowing(false)
      lastTop = current
      lastHeight = target.scrollHeight
      lastClient = target.clientHeight
    }
    if (top === undefined && !graph.nodes.length) target.scrollTop = 0
    if (top === undefined) settle()
    else { target.scrollTop = top; lastTop = target.scrollTop; setFollowing(target.scrollHeight - target.clientHeight - target.scrollTop <= 1) }
    const resize = () => {
      settle()
      reach.schedule()
    }
    const observer = new ResizeObserver(resize)
    observer.observe(root)
    observer.observe(target)
    target.addEventListener("scroll", track, { passive: true })
    window.addEventListener("ycoding:composer-reserve", resize)
    onCleanup(() => {
      observer.disconnect()
      target.removeEventListener("scroll", track)
      window.removeEventListener("ycoding:composer-reserve", resize)
    })
  }))
  onMount(() => {
    if (staticMotion()) setEntering(false)
    if (props.returned !== undefined) restoreSheet(root, props.returned, props.onReturned)
  })
  const visible = createDocumentVisibility()
  const live = () => timelineLive({ visible: visible(), running: graph.running, waiting: props.pending !== undefined })
  const revealed = createMemo(() => {
    const id = props.inspection && props.selectedKey
    return id && graph.nodes.some(node => node.key === id) ? id : undefined
  })
  createEffect(on(revealed, id => {
    if (!id) return
    setFollowing(false)
    const reveal = () => {
      const el = root?.querySelector<HTMLElement>(`[data-event-key="${CSS.escape(id)}"]`)
      const target = scroller()
      if (!target || !el) return
      const height = target.clientHeight - (Number.parseFloat(getComputedStyle(target).paddingBottom) || 0)
      target.scrollTop += el.getBoundingClientRect().top - target.getBoundingClientRect().top - Math.max(0, height - el.offsetHeight) / 2
    }
    queueMicrotask(reveal)
    const frame = requestAnimationFrame(reveal)
    onCleanup(() => cancelAnimationFrame(frame))
  }))
  const openEvent = (node: TimelineNode) => props.onInspect ? props.onInspect(historyKey(node))
    : props.onHistory && (props.inspection || props.history?.current()?.expanded) ? props.onHistory(node)
      : props.handlers.onOpen(node.unitID, `event:${node.id}`, node.messageID)
  const currentEvent = createMemo(() => props.selectedKey
    ? graph.nodes.find(node => historyKey(node) === props.selectedKey)
    : graph.nodes.at(-1))
  const liveAnswer = createMemo(() => {
    const current = currentEvent()
    if (!current) return undefined
    const node = current.kind === "reply" ? current : graph.nodes.findLast(entry => entry.unitID === current.unitID && entry.kind === "reply")
    return node?.messageID && node.answer && hasTypedAnswer(node.answer.text)
      ? { messageID: node.messageID, ordinal: node.answer.ordinal, text: node.answer.text }
      : undefined
  })
  return <div ref={root} class="timeline-view" data-live={live() ? "" : undefined} data-entering={entering() ? "" : undefined} onAnimationEnd={(event) => { if (event.animationName === "sheet-rise") setEntering(false) }}>
    <Show when={graph.nodes.length > 0}>
      <div class="canvas__bar" role="group" aria-label="Timeline controls">
        <Show when={!following()}><button type="button" class="button button--ghost button--small canvas__newest" onClick={newest}><Icon name="arrow-down" size={16} />Newest prompt</button></Show>
        <Show when={!reach.clear() && props.pending}>{(gate) => <NeedsYou gate={gate()} count={props.pendingCount} onJump={revealPendingDecision} />}</Show>
      </div>
    </Show>
    <Show when={props.olderHistory}><p class="canvas__older"><button type="button" class="button button--ghost button--small" disabled={props.olderLoading} onClick={props.onLoadOlder}>{props.olderLoading ? "Reaching further back…" : "Load older history"}</button></p></Show>
    <Show when={graph.nodes.length > 0} fallback={props.empty?.() ?? <p class="timeline-view__empty">Nothing here yet. Send a prompt to begin.</p>}>
      <Show when={props.title}><header class="timeline-view__head"><h2>{props.title}</h2><button type="button" class="button button--ghost" onClick={newest}><Icon name="arrow-down" size={14} />Follow latest</button>
        <Show when={currentEvent()}>{node => <button type="button" class="button button--ghost" data-action="open-focus" onClick={() => props.onOpenFocus ? props.onOpenFocus(node()) : props.handlers.onOpen(node().unitID, `event:${node().id}`, node().messageID)}>Open in Focus</button>}</Show>
      </header></Show>
      <Show when={props.history}>{history => <TimelineHistory lanes={graph} inspection={props.inspection} selectedKey={props.selectedKey} history={history()} onSelect={node => props.onHistory?.(node)} onLive={newest} />}</Show>
      <div class="timeline-view__body" classList={{ "timeline-view__body--split": !!liveAnswer() }}>
        <SwimlaneGraph selectedKey={props.selectedKey} lanes={graph} onOpen={openEvent} renderGate={props.handlers.renderGate} renderAttachments={attachments => <PromptAttachments attachments={attachments} />} />
        <Show when={liveAnswer()}>{live => <section class="timeline-view__live" data-timeline-live aria-label="Live interactive view"><AnswerLive messageID={live().messageID} ordinal={live().ordinal} text={live().text} /></section>}</Show>
      </div>
    </Show>
  </div>
}
