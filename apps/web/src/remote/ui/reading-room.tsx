import { For, Show, createEffect, createMemo, createRenderEffect, createSignal, on, onCleanup, onMount, type JSX } from "solid-js"
import { browserStorage, readStored, writeStored } from "../../lib/storage"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { actionableDecisions } from "../decision-dock"
import type { AtelierViewStore } from "./atelier-view"
import { createBoardExplore } from "./board"
import { sessionChanges } from "./board-model"
import { boardGates } from "./board-gates"
import { createEvidenceContext } from "./evidence-context"
import { EvidenceDesk } from "./evidence-desk"
import { FileChangeCard } from "./file-change-card"
import { FocusInspector } from "./focus-inspector"
import { promptUnits } from "./prompt-units"
import { createTimelineHistory } from "./timeline"
import { historyKey, relativeStamp, swimlanes, type TimelineNode } from "./timeline-model"
import { defaultWorkbench, migrateReadingPanels, panelOpen, readWorkbench, withOpen, workbenchKey, type PanelLayout, type SheetLayout, type WorkbenchPanel } from "./workbench-layout"
import { createWorkarea, WorkbenchPanelFrame, WorkbenchSheetHeader } from "./workbench-panel"
import { createChangesViews } from "./focus-changes-view"
import "./reading-room.css"

type Side = WorkbenchPanel

export function createReadingRoom(atelier: AtelierViewStore, active: () => boolean, phone: () => boolean) {
  const remote = useRemote()
  const state = () => remote.state()
  const [layout, setLayout] = createSignal(defaultWorkbench())
  const changesView = createChangesViews()
  const [saveFailed, setSaveFailed] = createSignal(false)
  const [selected, select] = createSignal<string>()
  const timeline = () => atelier.view() === "timeline"
  const enabled = () => active() && atelier.view() !== "board"
  const view = () => atelier.view()
  const label = (side: Side) => side === "sessions" ? "Sessions" : side === "companion" ? "Session companion" : timeline() ? "Inspector" : "Changes"
  const storage = browserStorage("localStorage")
  const key = createMemo(() => state().activeDeviceID === undefined ? undefined : workbenchKey(state().owner?.id, state().activeDeviceID!))
  createRenderEffect(on(key, (current) => {
    if (current === undefined) return
    setSaveFailed(false)
    setLayout(readWorkbench(readStored(storage, current, (value) => value)) ??
      migrateReadingPanels(readStored(browserStorage("sessionStorage"), "ycoding.reading-panels", (value) => value), state().activeDeviceID!))
  }))
  const save = () => {
    const current = key()
    if (current !== undefined) setSaveFailed(!writeStored(storage, current, JSON.stringify(layout())))
  }
  const panel = (side: Side) => layout().wide[side]
  const sheet = (side: Side) => layout().compact[side]
  const update = (side: Side, change: (current: PanelLayout) => PanelLayout, persist = true) => {
    setLayout((current) => ({ ...current, wide: { ...current.wide, [side]: change(current.wide[side]) } }))
    if (persist) save()
  }
  const updateSheet = (side: Side, change: (current: SheetLayout) => SheetLayout, persist = true) => {
    setLayout((current) => ({ ...current, compact: { ...current.compact, [side]: change(current.compact[side]) } }))
    if (persist) save()
  }
  const opened = (side: Side) => enabled() && panelOpen(phone() ? sheet(side) : panel(side), view())
  const sessions = () => opened("sessions")
  const changes = () => opened("changes")
  const setOpen = (side: Side, open: boolean) => phone() ? updateSheet(side, (current) => withOpen(current, view(), open)) : update(side, (current) => withOpen(current, view(), open))
  const trigger = (side: Side) => document.querySelector<HTMLButtonElement>(phone() ? ".reader-switch__menu" : `.reader-switch [aria-controls="reader-${side}"]`)
  const close = (side: Side) => {
    setOpen(side, false)
    trigger(side)?.focus({ preventScroll: true })
  }
  const toggle = (side: Side) => {
    if (opened(side)) return close(side)
    setOpen(side, true)
    if (!phone()) queueMicrotask(() => {
      const panel = document.getElementById(`reader-${side}`)
      const target = side === "sessions" ? panel?.querySelector<HTMLElement>("input[type=search]") : panel?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]') ?? panel?.querySelector<HTMLElement>(".reader-panel__grip")
      target?.focus({ preventScroll: true })
    })
  }
  const tab = (side: Side) => phone() ? sheet(side).tab : panel(side).tab
  const setTab = (side: Side, value: string) => {
    if (tab(side) === value) return
    if (phone()) updateSheet(side, (current) => ({ ...current, tab: value }))
    else update(side, (current) => ({ ...current, tab: value }))
  }
  const reset = () => {
    setLayout(defaultWorkbench())
    save()
    trigger("sessions")?.focus({ preventScroll: true })
  }
  onMount(() => {
    window.addEventListener("pagehide", save)
    onCleanup(() => window.removeEventListener("pagehide", save))
  })
  const decisions = createMemo(() => active() ? actionableDecisions({ view: state().view, team: state().team, activeSessionID: state().activeSessionID }) : [])
  const identity = createMemo(() => JSON.stringify([state().activeDeviceID, state().activeSessionID, state().view?.sourceEpoch]))
  createEffect(on(identity, () => select(undefined), { defer: true }))
  const explore = createBoardExplore(identity)
  const history = createTimelineHistory(identity)
  const transcript = remote.select(state => state.view)
  const tasks = remote.select(state => state.team?.tasks)
  const directory = remote.select(state => state.selectedSessionInfo?.directory)
  const readGraph = (includeGates = true) => {
    const view = transcript()
    const messages = view?.messages ?? []
    return swimlanes({ units: promptUnits(messages, view?.status), messages, tasks: tasks() ?? [],
      changes: sessionChanges((view?.capturedChanges ?? []).map(change => ({ placementMessageID: change.placementMessageID, files: change.files.length ? change.files : [change] })), directory()),
      gates: includeGates ? boardGates(decisions(), view?.id) : [] })
  }
  const graph = createMemo(() => enabled() && (timeline() || changes()) ? readGraph() : undefined)
  const events = () => graph()?.nodes ?? []
  const selectedID = remote.select(state => state.activeSessionID)
  const recent = () => {
    const view = transcript()
    if (!view || view.id !== selectedID()) return []
    const byMessage = new Map<string, TimelineNode[]>()
    for (const node of (graph() ?? readGraph(false)).nodes) {
      if (!node.messageID || node.kind === "gate") continue
      const rows = byMessage.get(node.messageID) ?? []
      rows.push(node)
      byMessage.set(node.messageID, rows)
    }
    const facts = new Map<string, { key: string; node: TimelineNode; time?: Date }>()
    const starts = new Map(view.messages.map(message => [message.id, "created" in message ? message.created : undefined]))
    for (let index = view.messages.length - 1; index >= 0 && facts.size < 45; index--) {
      const message = view.messages[index]!
      for (const node of byMessage.get(message.id)?.toReversed() ?? []) {
        const key = JSON.stringify([identity(), historyKey(node)])
        const start = starts.get(node.unitID)
        const time = start !== undefined && node.at !== undefined ? start + node.at : starts.get(message.id)
        const stamp = time ? new Date(time) : undefined
        facts.set(key, { key, node, time: stamp && Number.isFinite(stamp.getTime()) ? stamp : undefined })
        if (facts.size === 45) break
      }
    }
    return [...facts.values()]
  }
  const evidence = createEvidenceContext(atelier, state, () => (graph() ?? readGraph()).nodes, enabled)
  const current = createMemo(() => {
    if (!timeline()) return undefined
    if (selected()) return events().find(node => historyKey(node) === selected())
    const item = evidence.inspecting()?.item
    return item ? events().find(node => node.id === item.node.id && node.messageID === item.node.messageID && evidence.current(item)) : events().at(-1)
  })
  const open = (node: TimelineNode) => {
    const id = state().activeSessionID
    if (!id) return
    close("changes")
    evidence.clear()
    atelier.set("focus")
    atelier.remember(id, { anchor: { top: 0, key: node.messageID ?? node.unitID }, origin: { view: "timeline", sheet: `event:${node.id}` } })
  }
  return { changesView, enabled, phone, timeline, sessions, changes, label, opened, trigger, close, toggle, select, graph, events, recent, current, open, decisions, evidence, explore, history,
    panel, sheet, update, updateSheet, tab, setTab, reset, saveFailed }
}

export type ReadingRoom = ReturnType<typeof createReadingRoom>

export function ReaderSwitch(props: { readonly room: ReadingRoom }): JSX.Element {
  const room = props.room
  const [menu, setMenu] = createSignal(false)
  let group: HTMLDivElement | undefined
  createEffect(() => {
    if (!menu()) return
    const dismiss = (event: Event) => { if (event.target instanceof Node && !group?.contains(event.target)) setMenu(false) }
    document.addEventListener("pointerdown", dismiss)
    document.addEventListener("focusin", dismiss)
    onCleanup(() => {
      document.removeEventListener("pointerdown", dismiss)
      document.removeEventListener("focusin", dismiss)
    })
  })
  return <div ref={group} class="reader-switch" role="group" aria-label="Reading panels" onKeyDown={event => {
    if (event.key !== "Escape" || !menu()) return
    event.preventDefault()
    event.stopPropagation()
    setMenu(false)
    group?.querySelector<HTMLButtonElement>(".reader-switch__menu")?.focus()
  }}>
    <Show when={room.phone()}><button class="reader-switch__menu" type="button" aria-label="Panels" aria-expanded={menu()} aria-controls="reader-options" onClick={() => setMenu(!menu())}><Icon name="panel-left" size={18} class="reader-switch__icon" /><span class="reader-switch__label">Panels</span><Icon name={menu() ? "chevron-up" : "chevron-down"} size={14} class="reader-switch__chevron" /></button></Show>
    <Show when={!room.phone() || menu()}><div class="reader-switch__options" id="reader-options">
      <Show when={room.evidence.followed()}><button type="button" aria-label="Return to evidence" data-tooltip="Return to evidence" onClick={() => {
        setMenu(false)
        if (room.changes()) room.close("changes")
        if (room.phone() && room.sessions()) room.close("sessions")
        room.evidence.revisit()
      }}><Icon name="bookmark" size={16} /><Show when={room.phone()}>Return to evidence</Show></button></Show>
      <For each={["sessions", "changes"] as const}>{side => <button type="button" aria-controls={`reader-${side}`} aria-expanded={room.opened(side)} onClick={() => { setMenu(false); room.toggle(side) }}>
        <Icon name={side === "sessions" ? "list" : room.timeline() ? "target" : "diff"} size={16} />{room.label(side)}
      </button>}</For>
    </div></Show>
  </div>
}

function ReaderEvidence(props: { readonly room: ReadingRoom }): JSX.Element {
  const remote = useRemote()
  const room = props.room
  const files = createMemo(() => {
    const changes = remote.state().view?.capturedChanges ?? []
    const current = room.current()
    if (!current?.messageID) return []
    const linked = changes.filter(file => file.placementMessageID === current.messageID)
    return current.kind === "artifact" ? linked.filter((_, index) => current.id === `artifact:${current.messageID}:${index}`) : linked
  })
  const checks = createMemo(() => room.events().filter(node => node.check && node.unitID === room.current()?.unitID))
  const rows = (nodes: readonly TimelineNode[]) => <ul class="reader-evidence__events"><For each={nodes}>{node => <li data-state={node.state}>
    <span>{node.label}</span><span>{node.state}</span><Show when={node.summary}><small>{node.summary}</small></Show>
  </li>}</For></ul>
  return <div class="reader-evidence">
    <Show when={room.current()} fallback={<p>No event selected.</p>}>{node => <>
      <CustomSelect label="Selected event" value={historyKey(node())} placeholder="Select an event" onChange={room.select}
        options={room.events().map(item => ({ value: historyKey(item), label: item.label, detail: item.summary }))} />
      <p>{[node().at === undefined ? undefined : relativeStamp(node().at!), node().state, node().summary].filter(Boolean).join(" · ")}</p>
    </>}</Show>
    <Show when={files().length}>
      <FileChangeCard inCompanion previewFirst files={files} />
    </Show>
    <Show when={checks().length}><section><h3>Checks</h3>{rows(checks())}</section></Show>
    <Show when={room.current()}>{node => <>
      <button class="button button--ghost" type="button" onClick={() => room.open(node())}>Open in Focus<Icon name="arrow-right" size={16} /></button>
      <Show when={node().messageID && node().kind !== "gate"}><button class="button button--ghost" type="button" onClick={() => { room.close("changes"); room.evidence.open(node().id, node().messageID) }}>Inspect evidence<Icon name="target" size={16} /></button></Show>
    </>}</Show>
  </div>
}

export function ReaderPanels(props: { readonly room: ReadingRoom; readonly sessions: () => JSX.Element; readonly newChat: () => JSX.Element }): JSX.Element {
  const room = props.room
  const [workarea, area] = createWorkarea()
  const [sheetHeight, setSheetHeight] = createSignal<number>()
  const content = (side: Side) => side === "sessions" ? props.sessions() :
    <Show when={room.timeline()} fallback={<FocusInspector room={room} />}><ReaderEvidence room={room} /></Show>
  const sheetStyle = (side: Side) => {
    const height = sheetHeight() ?? (room.sheet(side).expanded ? 1 : room.sheet(side).height)
    return { "block-size": `calc((var(--overlay-viewport-height, 100dvh) - env(safe-area-inset-top)) * ${height})` }
  }
  return <>
  <Show when={!room.phone()}><div ref={area} class="reader-workarea" aria-hidden="true" style={workarea() ? { "block-size": `${workarea()!.height}px` } : undefined} /></Show>
  <Show when={room.saveFailed()}><p class="reader-layout-status" role="status">Layout changes will be lost when this window closes.</p></Show>
  <Show when={!room.changes() && (!room.phone() || !room.sessions()) && room.evidence.visible()}><EvidenceDesk desk={room.evidence} phone={room.phone()} /></Show>
  <For each={["sessions", "changes"] as const}>{side => <Show when={room.opened(side)}>
    <Show when={!room.phone()} fallback={<Modal class="overlay--sheet reader-sheet" label={room.label(side)} surfaceStyle={sheetStyle(side)} returnFocus={room.trigger(side)!} onClose={() => room.close(side)}
      header={<WorkbenchSheetHeader room={room} side={side} onHeight={setSheetHeight} />}>
      <div id={`reader-${side}`} class="reader-panel__body">{content(side)}</div>
    </Modal>}>
      <WorkbenchPanelFrame room={room} side={side} workarea={workarea} actions={side === "sessions" ? props.newChat() : undefined}>{content(side)}</WorkbenchPanelFrame>
    </Show>
  </Show>}</For></>
}

export function CompanionPanel(props: { readonly title?: string; readonly heading?: string; readonly room: ReadingRoom; readonly open: boolean; readonly class: string; readonly ref: (element: HTMLElement) => void; readonly onClose: () => void; readonly onDockSide?: (side: "left" | "right") => void; readonly children: JSX.Element }): JSX.Element {
  const [workarea, area] = createWorkarea()
  return <>
    <div ref={area} class="reader-workarea" aria-hidden="true" style={workarea() ? { "block-size": `${workarea()!.height}px` } : undefined} />
    <WorkbenchPanelFrame title={props.title} heading={props.heading} room={props.room} side="companion" workarea={workarea} id="session-companion-panel" class={props.class} ref={props.ref} inert={!props.open} onClose={props.onClose} onDockSide={props.onDockSide}>{props.children}</WorkbenchPanelFrame>
  </>
}
