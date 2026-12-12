import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { parseUnifiedPatch } from "../file-change-diff"
import { formatPartDuration } from "../projection"
import { userMessageDisplay } from "../view-model"
import { UserImage } from "./image"
import { CANVAS, allWithin, canvasWires, gateSheet, neighborSheet, revealDelta, type BoardGate, type Canvas, type CanvasSheet, type CanvasWire, type Frame, type Rect } from "./board-model"
import { wiresLive } from "./board-gates"
import { River, SwimlaneGraph } from "./timeline"
import { createDocumentVisibility } from "./visibility"
import { timelineLive, type RiverSegment, type Swimlanes, type TimelineNode } from "./timeline-model"
import { liveStatusLine, stepsLabel } from "./output-first"
import type { PromptUnit, UnitStatus } from "./prompt-units"
import { ATELIER_PANEL_ID, ATELIER_VIEWS, atelierTabID, atelierTabTarget, type AtelierView } from "./atelier-view"
import "./board.css"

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
        {option.label}
      </button>
    }</For>
  </div>
}

export type SheetHandlers = {
  readonly now: () => number
  readonly renderGate: (key: string) => JSX.Element
  /** Opens Focus at a unit, or at one of its messages; `index` is the unit's position among the resident units. */
  readonly onOpen: (unitID: string, index: number, sheetID: string, messageID?: string) => void
  readonly onOpenSession: (sessionID: string) => void
  readonly onOpenTeam: () => void
}

function StatusMark(props: { readonly status: string; readonly label: string }): JSX.Element {
  return <span class="sheet-status" data-status={props.status}><span class="sheet-status__dot" aria-hidden="true" /><span>{props.label}</span></span>
}

function duration(unit: PromptUnit): string | undefined {
  return unit.started !== undefined && unit.ended !== undefined && unit.ended >= unit.started ? formatPartDuration(unit.ended - unit.started) : undefined
}

function taskStatus(state: string | undefined): string {
  return state === undefined ? "Status unreported" : `${state[0]!.toUpperCase()}${state.slice(1)}`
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
function SheetBody(props: { readonly sheet: CanvasSheet; readonly canvas: Canvas; readonly handlers: SheetHandlers }): JSX.Element {
  const sheet = props.sheet
  if (sheet.kind === "prompt") {
    const unit = sheet.unit
    return <>
      <header class="board-sheet__head"><p class="board-sheet__kicker">Prompt sheet<Show when={sheet.ordinal}>{(ordinal) => <span class="board-sheet__more"> #{ordinal()}</span>}</Show></p><StatusMark status={unit.status} label={statusWord[unit.status]} /></header>
      <h3 class="board-sheet__title sheet__title">{unit.prompt ?? "Continued work"}</h3>
      <PromptAttachments attachments={unit.attachments} />
      <p class="board-sheet__meta"><span>{unit.tools === 1 ? "1 tool" : `${unit.tools} tools`}</span><Show when={duration(unit)}>{(value) => <span>{value()}</span>}</Show></p>
    </>
  }
  if (sheet.kind === "agent") {
    const unit = sheet.unit
    return <>
      <header class="board-sheet__head"><p class="board-sheet__kicker board-sheet__kicker--agent"><span class="board-sheet__pulse" aria-hidden="true" />{unit.agent ?? "Agent"}<Show when={unit.model}>{(model) => <span class="board-sheet__more"> · {model()}</span>}</Show></p><StatusMark status={unit.status} label={statusWord[unit.status]} /></header>
      <Show when={unit.status === "running"} fallback={<p class="board-sheet__summary">{unit.final?.text ?? (unit.error ? unit.error : "No answer reported")}</p>}>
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
    const preview = sheet.files.find((file) => file.diff && !file.unavailable)
    const diff = preview?.diff ? parseUnifiedPatch(preview.diff)?.unified : undefined
    return <>
    <header class="board-sheet__head"><p class="board-sheet__kicker">Diff sheet<span class="board-sheet__more"> · {sheet.files.length === 1 ? leaf(sheet.files[0]!.path) : `${sheet.files.length} files`}</span></p><span class="board-sheet__delta"><span class="board-sheet__added">+{sheet.additions}</span> <span class="board-sheet__removed">−{sheet.deletions}</span></span></header>
    <Show when={diff?.length}><div class="board-sheet__patch recess" role="region" aria-label={`Diff preview: ${preview?.path ?? "file"}`}>
      <For each={diff?.slice(0, 7)}>{(line) => <code data-line={line.kind}>{line.kind === "added" ? "+ " : line.kind === "removed" ? "− " : ""}{line.text}</code>}</For>
    </div></Show>
    <ul class="board-sheet__well recess"><For each={sheet.files.slice(0, CANVAS.files)}>{(file) => <li><code>{file.path}</code><span><span class="board-sheet__added">+{file.additions}</span> <span class="board-sheet__removed">−{file.deletions}</span></span></li>}</For></ul>
    <Show when={sheet.files.length > CANVAS.files}><p class="board-sheet__meta">+{sheet.files.length - CANVAS.files} more files</p></Show>
    </>
  }
  if (sheet.kind === "shell") return <>
    <header class="board-sheet__head"><p class="board-sheet__kicker">Terminal</p></header>
    <ul class="board-sheet__well recess"><For each={sheet.shells.slice(0, CANVAS.shells)}>{(shell) => <li><code>{shell.command}</code><span class="board-sheet__exit" data-ok={shell.exit === 0 ? "" : undefined}>{shell.exit === undefined ? shell.status : `exit ${shell.exit}`}</span></li>}</For></ul>
    <Show when={sheet.shells.length > CANVAS.shells}><p class="board-sheet__meta">+{sheet.shells.length - CANVAS.shells} more commands</p></Show>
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
  return `Approval gate: ${sheet.gate.title}`
}

const unitOf = (sheet: CanvasSheet) => sheet.kind === "prompt" || sheet.kind === "agent" ? sheet.unit.id : sheet.unitID

function activate(sheet: CanvasSheet, canvas: Canvas, handlers: SheetHandlers) {
  if (sheet.kind === "subagent") { handlers.onOpenSession(sheet.task.sessionID); return }
  if (sheet.kind === "more") { handlers.onOpenTeam(); return }
  handlers.onOpen(unitOf(sheet), canvas.index, sheet.id)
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
export function SheetView(props: { readonly sheet: CanvasSheet; readonly canvas: Canvas; readonly handlers: SheetHandlers; readonly onKey?: (event: KeyboardEvent, sheet: CanvasSheet) => void }): JSX.Element {
  const interactive = (target: EventTarget | null) => target instanceof Element && target.closest("button, a, input, textarea, select, [role='radio'], [contenteditable='true'], .request") !== null
  return <article class="board-sheet sheet" data-kind={props.sheet.kind} data-lane={props.sheet.lane} data-sheet-id={props.sheet.id} data-status={props.sheet.kind === "prompt" || props.sheet.kind === "agent" ? props.sheet.unit.status : props.sheet.kind === "subagent" ? props.sheet.task.state : undefined}
    tabindex="0" aria-label={sheetLabel(props.sheet)} data-cursor={props.sheet.kind === "gate" ? "surface" : "action"}
    aria-description={props.sheet.kind === "gate" ? "When this gate is focused, y allows once, a allows for this Session and n denies, for the actions it offers." : undefined}
    onClick={(event) => { if (props.sheet.kind !== "gate" && !interactive(event.target)) activate(props.sheet, props.canvas, props.handlers) }}
    onKeyDown={(event) => {
      if (props.sheet.kind === "gate" && !event.ctrlKey && !event.metaKey && !event.altKey && ["y", "a", "n"].includes(event.key) && !(event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [contenteditable='true']"))) {
        const action = event.currentTarget.querySelector<HTMLButtonElement>(`[data-decision-key="${event.key}"]:not(:disabled)`)
        if (action) { event.preventDefault(); action.click() }
        return
      }
      if (event.target !== event.currentTarget) return
      if (event.key === "Enter") { event.preventDefault(); activate(props.sheet, props.canvas, props.handlers); return }
      props.onKey?.(event, props.sheet)
    }}>
    <SheetBody sheet={props.sheet} canvas={props.canvas} handlers={props.handlers} />
  </article>
}

/** The part of the workspace a pending decision's actions must sit in: above the composer and inside the stage's edges. */
function openRegion(target: HTMLElement): Frame {
  const scroll = target.closest<HTMLElement>(".workspace__scroll")?.getBoundingClientRect()
  const bar = target.closest(".canvas, .timeline-view")?.querySelector(".canvas__pager, .board-bar")?.getBoundingClientRect()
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
    <Icon name="alert" size={16} /><span class="needs-you__label">Needs you</span>
    <Show when={props.count > 1}><span class="needs-you__count">{props.count}</span></Show>
    <span class="needs-you__kind">{props.gate.title}</span>
  </button>
}

function WireMark(props: { readonly wire: CanvasWire; readonly leaving?: () => void }): JSX.Element {
  const pending = () => props.wire.tone === "pending"
  return <g class="canvas__wire" data-tone={props.wire.tone} data-from={props.wire.from} data-to={props.wire.to} data-leaving={props.leaving === undefined ? undefined : ""} onAnimationEnd={() => props.leaving?.()}>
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

const unitLabel = (canvas: Canvas) => canvas.ordinal === undefined ? "Prompt" : `Prompt ${canvas.ordinal} of ${canvas.total}`

/**
 * The Canvas: the displayed prompt unit as role lanes on the desk. Prompt, agents, artifacts and
 * the pending decision keep fixed horizontal bands relative to the viewport; below 1280px the
 * lanes reflow into two columns and below 768px into one stack, without wires. Older and newer
 * units are reached with the pager and the Timeline; the Canvas follows the newest unit until the
 * reader picks another. Zoom is view state of this Canvas only, kept by the Atelier view memory while the Canvas is not mounted.
 */
export function CanvasView(props: {
  readonly canvas: Canvas
  readonly handlers: SheetHandlers
  readonly onPick: (index: number | undefined) => void
  readonly onLoadOlder: () => void
  readonly olderLoading: boolean
  readonly onReturned: () => void
  readonly returned?: string
  readonly zoom: number
  readonly onZoom: (zoom: number) => void
}): JSX.Element {
  let plane: HTMLDivElement | undefined
  const [entering, setEntering] = createSignal(true)
  const zoom = () => props.zoom
  const [rects, setRects] = createSignal<ReadonlyMap<string, Rect>>(new Map())
  const [size, setSize] = createSignal({ width: 0, height: 0 })
  let observer: ResizeObserver | undefined
  let observed = new Set<HTMLElement>()
  const locate = (id: string) => sheetElement(plane, id)
  const measure = () => {
    if (!plane) return
    const origin = plane.getBoundingClientRect()
    const scale = origin.width / Math.max(1, plane.offsetWidth)
    const next = new Set(plane.querySelectorAll<HTMLElement>("[data-sheet-id]"))
    for (const element of observed) if (!next.has(element)) observer?.unobserve(element)
    for (const element of next) if (!observed.has(element)) observer?.observe(element)
    observed = next
    setSize({ width: plane.offsetWidth, height: plane.offsetHeight })
    setRects(new Map([...next].map((element) => {
      const box = element.getBoundingClientRect()
      return [element.dataset.sheetId!, { x: (box.left - origin.left) / scale, y: (box.top - origin.top) / scale, width: box.width / scale, height: box.height / scale }] as const
    })))
  }
  let frame = 0
  const schedule = () => { if (frame === 0) frame = requestAnimationFrame(() => { frame = 0; measure() }) }
  onMount(() => {
    if (!plane) return
    observer = new ResizeObserver(schedule)
    observer.observe(plane)
    onCleanup(() => { observer?.disconnect(); cancelAnimationFrame(frame) })
    measure()
    if (props.returned !== undefined) restoreSheet(plane, props.returned, props.onReturned)
  })
  createEffect(on(() => [props.canvas, zoom()] as const, schedule))
  const wires = createMemo(() => canvasWires(props.canvas, rects()))
  const [leaving, setLeaving] = createSignal<readonly CanvasWire[]>([])
  createEffect(on(wires, (next, previous) => {
    const present = new Set(next.map((wire) => wire.id))
    const gone = (previous ?? []).filter((wire) => wire.tone === "pending" && !present.has(wire.id))
    setLeaving((current) => [...current.filter((wire) => !present.has(wire.id)), ...(staticMotion() ? [] : gone)])
  }))
  const [visible, setVisible] = createSignal(true)
  createEffect(() => {
    if (!wires().some((wire) => wire.tone === "pending")) return
    const sync = () => setVisible(document.visibilityState !== "hidden")
    sync()
    document.addEventListener("visibilitychange", sync)
    onCleanup(() => document.removeEventListener("visibilitychange", sync))
  })
  const live = () => wiresLive(wires(), visible())
  const gateCount = () => props.canvas.lanes.find((lane) => lane.id === "gate")?.sheets.length ?? 0
  const focusSheet = (id: string) => locate(id)?.focus({ preventScroll: false })
  const onKey = (event: KeyboardEvent, sheet: CanvasSheet) => {
    const direction = event.key === "ArrowLeft" ? "left" : event.key === "ArrowRight" ? "right" : event.key === "ArrowUp" ? "up" : event.key === "ArrowDown" ? "down" : undefined
    if (direction === undefined) return
    event.preventDefault()
    const next = neighborSheet(props.canvas, sheet.id, direction)
    if (next !== undefined) focusSheet(next)
  }
  const step = (direction: 1 | -1) => {
    const index = ZOOM_STEPS.findIndex((value) => value === zoom())
    props.onZoom(ZOOM_STEPS[Math.min(ZOOM_STEPS.length - 1, Math.max(0, index + direction))]!)
  }
  const pending = () => gateSheet(props.canvas)
  const gateElements = () => props.canvas.lanes.find((lane) => lane.id === "gate")?.sheets.flatMap((sheet) => locate(sheet.id) ?? []) ?? []
  const reach = createPendingReach(gateElements, () => [props.canvas, zoom(), size()])
  const revealGate = () => requestAnimationFrame(() => {
    const elements = gateElements()
    const next = elements.find((element) => !allWithin(actionBoxes(element), openRegion(element))) ?? elements[0]
    if (next) revealPending(next)
    reach.schedule()
  })
  const go = (index: number) => props.onPick(index >= props.canvas.total - 1 ? undefined : index)
  const scale = () => Math.min(136 / Math.max(1, size().width), 88 / Math.max(1, size().height))
  return <div class="canvas" data-latest={props.canvas.latest ? "" : undefined} data-live={live() ? "" : undefined} data-entering={entering() ? "" : undefined} onAnimationEnd={() => setEntering(false)}>
    <div class="canvas__pager" role="group" aria-label="Prompt units">
      <button type="button" class="canvas__step" aria-label="Previous prompt" disabled={props.canvas.index <= 0} onClick={() => go(props.canvas.index - 1)}><Icon name="arrow-left" size={16} /></button>
      <span class="canvas__position" role="status" aria-live="polite">{unitLabel(props.canvas)}</span>
      <button type="button" class="canvas__step" aria-label="Next prompt" disabled={props.canvas.latest} onClick={() => go(props.canvas.index + 1)}><Icon name="arrow-right" size={16} /></button>
      <Show when={props.canvas.index === 0 && props.canvas.olderHistory}><button type="button" class="button button--ghost button--small" disabled={props.olderLoading} onClick={props.onLoadOlder}>{props.olderLoading ? "Loading older…" : "Load older history"}</button></Show>
      <Show when={!props.canvas.latest}><button type="button" class="button button--ghost button--small canvas__follow" onClick={() => props.onPick(undefined)}>Follow latest</button></Show>
      <Show when={pending() !== undefined && !reach.clear() ? pending() : undefined}>{(sheet) => <NeedsYou gate={sheet().gate} count={gateCount()} onJump={revealGate} />}</Show>
    </div>
    <div ref={plane} class="canvas__plane" role="region" aria-label="Board" style={{ transform: zoom() === 1 ? undefined : `scale(${zoom()})` }}>
      <svg class="canvas__wires" width={size().width} height={size().height} aria-hidden="true">
        <defs><marker id="canvas-arrowhead" class="canvas__arrowhead" viewBox="0 0 10 10" refX="10" refY="5" markerWidth="12" markerHeight="12" markerUnits="userSpaceOnUse" orient="auto"><path d="M 0 0 L 10 5 L 0 10 z" /></marker></defs>
        <For each={wires()}>{(wire) => <WireMark wire={wire} />}</For>
        <For each={leaving()}>{(wire) => <WireMark wire={wire} leaving={() => setLeaving((current) => current.filter((entry) => entry.id !== wire.id))} />}</For>
      </svg>
      <For each={props.canvas.lanes}>{(lane) => <div class="canvas__lane" data-lane={lane.id}>
        <For each={lane.sheets}>{(sheet) => <SheetView sheet={sheet} canvas={props.canvas} handlers={props.handlers} onKey={onKey} />}</For>
      </div>}</For>
    </div>
    <Show when={props.canvas.index >= 0}>
      <div class="canvas__dock">
        <nav class="minimap" aria-label="Canvas minimap" style={{ "inline-size": `${size().width * scale()}px`, "block-size": `${size().height * scale()}px` }}>
          <svg class="minimap__plan" width={size().width * scale()} height={size().height * scale()} viewBox={`0 0 ${Math.max(1, size().width)} ${Math.max(1, size().height)}`} aria-hidden="true">
            <For each={[...rects()]}>{([id, box]) => <rect class="minimap__sheet" data-kind={id.slice(0, id.indexOf(":"))} x={box.x} y={box.y} width={box.width} height={box.height} rx="12" />}</For>
          </svg>
          <ol class="minimap__targets">
            <For each={[...rects()]}>{([id, box]) => <li><button type="button" class="minimap__target" aria-label={`Go to ${locate(id)?.getAttribute("aria-label") ?? "sheet"}`}
              style={{ "inset-inline-start": `${box.x * scale()}px`, "inset-block-start": `${box.y * scale()}px`, "inline-size": `${box.width * scale()}px`, "block-size": `${box.height * scale()}px` }}
              onClick={() => focusSheet(id)} /></li>}</For>
          </ol>
        </nav>
        <div class="board-zoom" role="group" aria-label="Zoom">
          <button type="button" class="board-zoom__step" aria-label="Zoom out" disabled={zoom() === ZOOM_STEPS[0]} onClick={() => step(-1)}><Icon name="minus" size={16} /></button>
          <button type="button" class="board-zoom__value" aria-label={`Zoom ${Math.round(zoom() * 100)}%. Reset to 100%`} onClick={() => props.onZoom(1)}>{Math.round(zoom() * 100)}%</button>
          <button type="button" class="board-zoom__step" aria-label="Zoom in" disabled={zoom() === ZOOM_STEPS.at(-1)} onClick={() => step(1)}><Icon name="plus" size={16} /></button>
        </div>
      </div>
    </Show>
  </div>
}

/**
 * The Timeline view: the river of every resident unit over the picked unit's swimlane graph.
 * It starts on the latest unit and keeps following it until the reader picks another.
 */
export function TimelineView(props: {
  readonly canvas: Canvas
  readonly segments: readonly RiverSegment[]
  readonly lanes?: Swimlanes
  readonly handlers: SheetHandlers
  readonly onPick: (index: number | undefined) => void
  readonly onLoadOlder: () => void
  readonly olderLoading: boolean
  readonly onReturned: () => void
  readonly returned?: string
  readonly pending?: BoardGate
  readonly pendingCount?: number
}): JSX.Element {
  let root: HTMLDivElement | undefined
  const [entering, setEntering] = createSignal(true)
  onMount(() => { if (props.returned !== undefined) restoreSheet(root, props.returned, props.onReturned) })
  const locate = () => root?.querySelector<HTMLElement>(".swimlanes__decision") ?? document.getElementById("pending-requests") ?? undefined
  const reach = createPendingReach(() => props.pending === undefined ? [] : [locate()].flatMap((element) => element ?? []), () => [props.canvas, props.pending?.key])
  const revealPendingDecision = () => {
    props.onPick(undefined)
    requestAnimationFrame(() => {
      const target = locate()
      if (target) revealPending(target)
      reach.schedule()
    })
  }
  const visible = createDocumentVisibility()
  const running = () => props.segments.some((segment) => segment.state === "running")
  const live = () => timelineLive({ visible: visible(), running: running(), waiting: props.pending !== undefined })
  const openEvent = (node: TimelineNode) => {
    if (node.kind === "gate") return revealPendingDecision()
    const unit = props.canvas.unit
    if (unit !== undefined) props.handlers.onOpen(unit.id, props.canvas.index, `event:${node.id}`, node.messageID)
  }
  return <div ref={root} class="timeline-view" data-live={live() ? "" : undefined} data-entering={entering() ? "" : undefined} onAnimationEnd={(event) => { if (event.animationName === "sheet-rise") setEntering(false) }}>
    <div class="board-bar">
      <River segments={props.segments} current={props.canvas.unit === undefined ? undefined : props.canvas.index} running={running()} olderHistory={props.canvas.olderHistory}
        onJump={(index) => props.onPick(index >= props.canvas.total - 1 ? undefined : index)} onOlder={props.onLoadOlder} olderLoading={props.olderLoading} />
      <Show when={props.pending !== undefined && !reach.clear() ? props.pending : undefined}>{(gate) => <NeedsYou gate={gate()} count={props.pendingCount ?? 1} onJump={revealPendingDecision} />}</Show>
    </div>
    <Show when={props.lanes} fallback={<p class="timeline-view__empty">No units in this Session yet.</p>}>{(lanes) =>
      <SwimlaneGraph lanes={lanes()} onOpen={openEvent} renderGate={props.handlers.renderGate} />
    }</Show>
  </div>
}
