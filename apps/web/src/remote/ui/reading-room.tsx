import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import { browserStorage, readStored, writeStored } from "../../lib/storage"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { actionableDecisions } from "../decision-dock"
import type { AtelierViewStore } from "./atelier-view"
import { createBoardExplore } from "./board"
import { boardGates } from "./board-gates"
import { createEvidenceContext } from "./evidence-context"
import { EvidenceDesk } from "./evidence-desk"
import { FileChangeCard } from "./file-change-card"
import { FocusInspector } from "./focus-inspector"
import { promptUnits } from "./prompt-units"
import { createTimelineHistory } from "./timeline"
import { historyKey, relativeStamp, swimlanes, type TimelineNode } from "./timeline-model"
import "./reading-room.css"

type Side = "sessions" | "changes"

export function createReadingRoom(atelier: AtelierViewStore, active: () => boolean, phone: () => boolean) {
  const remote = useRemote()
  const state = () => remote.state()
  const [sessions, setSessions] = createSignal(false)
  const [changes, setChanges] = createSignal(false)
  const [selected, select] = createSignal<string>()
  const timeline = () => atelier.view() === "timeline"
  const enabled = () => active() && atelier.view() !== "board"
  const label = (side: Side) => side === "sessions" ? "Sessions" : timeline() ? "Inspector" : "Changes"
  const opened = (side: Side) => side === "sessions" ? sessions() : changes()
  const trigger = (side: Side) => document.querySelector<HTMLButtonElement>(phone() ? ".reader-switch__menu" : `.reader-switch [aria-controls="reader-${side}"]`)
  const close = (side: Side) => {
    if (side === "sessions") setSessions(false)
    if (side === "changes") setChanges(false)
    trigger(side)?.focus({ preventScroll: true })
  }
  const toggle = (side: Side) => {
    if (opened(side)) return close(side)
    if (side === "sessions") setSessions(true)
    if (side === "changes") setChanges(true)
    if (!phone()) queueMicrotask(() => document.querySelector<HTMLElement>(`#reader-${side} ${side === "sessions" ? "input[type=search]" : ".reader-panel__collapse"}`)?.focus({ preventScroll: true }))
  }
  const storage = browserStorage("sessionStorage")
  const key = "ycoding.reading-panels"
  const scope = createMemo(() => enabled() && state().activeSessionID
    ? JSON.stringify([state().activeDeviceID, state().activeSessionID, atelier.view(), phone()])
    : undefined)
  createEffect(on(scope, (current, previous) => {
    const saved = current && !previous && !phone() ? readStored(storage, key, value => value) : undefined
    setSessions(saved === `${current}:left` || saved === `${current}:both`)
    setChanges(saved === `${current}:right` || saved === `${current}:both`)
    select(undefined)
    if (previous) writeStored(storage, key, "")
  }))
  createEffect(() => {
    const current = scope()
    if (!current || phone()) return
    const intent = sessions() && changes() ? "both" : sessions() ? "left" : changes() ? "right" : "closed"
    writeStored(storage, key, `${current}:${intent}`)
  })
  const decisions = createMemo(() => active() ? actionableDecisions({ view: state().view, team: state().team, activeSessionID: state().activeSessionID }) : [])
  const identity = createMemo(() => JSON.stringify([state().activeDeviceID, state().activeSessionID, state().view?.sourceEpoch]))
  const explore = createBoardExplore(identity)
  const history = createTimelineHistory(identity)
  const readGraph = () => {
    const view = state().view
    const messages = view?.messages ?? []
    return swimlanes({ units: promptUnits(messages, view?.status), messages, tasks: state().team?.tasks ?? [],
      changes: (view?.capturedChanges ?? []).map(change => ({ placementMessageID: change.placementMessageID, files: change.files.length ? change.files : [change] })),
      gates: boardGates(decisions(), view?.id) })
  }
  const graph = createMemo(() => enabled() && (timeline() || changes()) ? readGraph() : undefined)
  const events = () => graph()?.nodes ?? []
  const evidence = createEvidenceContext(atelier, state, () => (graph() ?? readGraph()).nodes)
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
  return { enabled, phone, timeline, sessions, changes, label, opened, trigger, close, toggle, select, graph, events, current, open, decisions, evidence, explore, history }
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
    <Show when={room.phone()}><button class="reader-switch__menu" type="button" aria-expanded={menu()} aria-controls="reader-options" onClick={() => setMenu(!menu())}>Panels<Icon name={menu() ? "chevron-up" : "chevron-down"} size={14} /></button></Show>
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
  const content = (side: Side) => side === "sessions" ? props.sessions() :
    <Show when={room.timeline()} fallback={<FocusInspector room={room} />}><ReaderEvidence room={room} /></Show>
  return <>
  <Show when={!room.changes() && (!room.phone() || !room.sessions()) && room.evidence.visible()}><EvidenceDesk desk={room.evidence} phone={room.phone()} /></Show>
  <For each={["sessions", "changes"] as const}>{side => <Show when={room.opened(side)}>
    <Show when={!room.phone()} fallback={<Modal class="overlay--sheet reader-sheet" label={room.label(side)} returnFocus={room.trigger(side)!} onClose={() => room.close(side)}>
      <div id={`reader-${side}`} class="reader-panel__body">{content(side)}</div>
    </Modal>}>
      <aside class="reader-panel" id={`reader-${side}`} aria-label={room.label(side)} onKeyDown={event => {
        if (event.key !== "Escape" || event.defaultPrevented) return
        event.preventDefault()
        event.stopPropagation()
        room.close(side)
      }}>
        <Show when={side === "sessions" || room.timeline()}><header><h2>{room.label(side)}</h2><Show when={side === "sessions"}>{props.newChat()}</Show>
          <button class="reader-panel__collapse" type="button" aria-label={`Collapse ${room.label(side)}`} onClick={() => room.close(side)}><Icon name="panel-left" size={16} /></button>
        </header></Show>
        <div class="reader-panel__body">{content(side)}</div>
      </aside>
    </Show>
  </Show>}</For></>
}
