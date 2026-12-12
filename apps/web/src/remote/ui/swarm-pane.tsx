import { For, Show, createEffect, createMemo, createSignal, on, type JSX } from "solid-js"
import {
  blockedReasonText, followAdvance, followPause, followResume, swarmBoardColumns, swarmCounts, swarmFollowStart, swarmGraph, swarmGraphNode, swarmIndex, swarmLatest, swarmRoster,
  swarmDrillTarget, swarmStateLabel, swarmStatusRow, type SwarmExecutionView, type SwarmFeedEntry, type SwarmFollow, type SwarmMember,
} from "./team-model"
import "./swarm-pane.css"

const views = ["board", "members", "graph"] as const
export type SwarmPaneView = (typeof views)[number]
type View = SwarmPaneView
const viewLabels: Readonly<Record<View, string>> = { board: "Board", members: "Members", graph: "Graph" }
const feedLimit = 30

export type SwarmPaneProps = {
  readonly initialView?: View
  readonly execution: () => SwarmExecutionView
  readonly selectedSessionID?: () => string | undefined
  readonly selectedEventID?: () => string | undefined
  readonly onOpenSession: (sessionID: string) => void
  readonly onOpenEvent: (eventID: string) => void
}

export function SwarmPane(props: SwarmPaneProps): JSX.Element {
  const [view, setView] = createSignal<View>(props.initialView ?? "board")
  const [follow, setFollow] = createSignal<SwarmFollow>(swarmFollowStart)
  const [localEventID, setLocalEventID] = createSignal<string>()
  const [dismissedEventID, setDismissedEventID] = createSignal<string>()
  let body: HTMLDivElement | undefined
  const index = createMemo(() => swarmIndex(props.execution().members, props.execution().blocked))
  const status = createMemo(() => swarmStatusRow(swarmCounts(index().byID.values())))
  const latest = createMemo(() => swarmLatest(props.execution().feed))
  const recent = createMemo(() => props.execution().feed.slice(-feedLimit).toReversed())
  const eventID = () => props.selectedEventID?.() ?? localEventID()
  const selectedEvent = createMemo((): SwarmFeedEntry | undefined => {
    const id = eventID()
    return id === undefined || id === dismissedEventID() ? undefined : props.execution().feed.find((entry) => entry.eventID === id)
  })
  createEffect(() => { const feed = props.execution().feed; setFollow((current) => followAdvance(current, feed)) })
  createEffect(on(() => follow().focusID, (id) => {
    if (id === undefined || !follow().following || body === undefined) return
    body.querySelector<HTMLElement>(`[data-focus-id="${CSS.escape(id)}"]`)?.scrollIntoView?.({ block: "nearest", inline: "nearest" })
  }))
  const pause = () => setFollow(followPause)
  const toggleFollow = () => setFollow((current) => current.following ? followPause(current) : followResume(current, props.execution().feed))
  const showEvent = (id: string) => { setDismissedEventID(undefined); setLocalEventID(id); props.onOpenEvent(id) }
  const moveView = (event: KeyboardEvent, position: number) => {
    const next = event.key === "ArrowRight" ? (position + 1) % views.length : event.key === "ArrowLeft" ? (position + views.length - 1) % views.length
      : event.key === "Home" ? 0 : event.key === "End" ? views.length - 1 : undefined
    if (next === undefined) return
    event.preventDefault()
    const tabs = (event.currentTarget as HTMLElement).parentElement
    setView(views[next]!)
    queueMicrotask(() => tabs?.querySelector<HTMLButtonElement>(`[data-view="${views[next]}"]`)?.focus())
  }
  const open = (member: SwarmMember) => { const target = swarmDrillTarget(member); if (target.kind === "event") showEvent(target.id); else props.onOpenSession(target.id) }
  const Latest = (item: { readonly id: string }): JSX.Element => <Show when={latest().get(item.id)}>{(entry) =>
    <button type="button" class="swarm-pane__latest" data-event-id={entry().eventID} aria-label={`Event details: ${entry().summary}`} onClick={() => showEvent(entry().eventID)}>{entry().summary}</button>}</Show>
  const Badge = (item: { readonly member: SwarmMember }): JSX.Element => <span class="swarm-pane__state" data-state={item.member.state ?? "unreported"}>{swarmStateLabel(item.member)}</span>
  const Reason = (item: { readonly member: SwarmMember }): JSX.Element => <Show when={blockedReasonText(item.member)}>{(reason) => <p class="swarm-pane__reason" role="status">Blocked: {reason()}</p>}</Show>
  const OpenSession = (item: { readonly member: SwarmMember }): JSX.Element => <Show when={item.member.state !== "blocked"}>
    <button type="button" class="swarm-pane__open" data-action="open-session" aria-label={`Open session ${item.member.title}`} onClick={() => props.onOpenSession(item.member.id)}>Open session</button></Show>
  const Item = (item: { readonly id: string; readonly depth?: number }): JSX.Element => {
    const member = () => index().byID.get(item.id)!
    return <li class="swarm-pane__item" data-focus-id={item.id} data-state={member().state ?? "unreported"} data-role={member().role}
      data-focused={follow().focusID === item.id ? "true" : undefined} data-selected={props.selectedSessionID?.() === item.id ? "true" : undefined}
      style={item.depth === undefined ? undefined : { "--swarm-depth": item.depth }}>
      <div class="swarm-pane__row"><strong class="swarm-pane__title">{member().title}</strong><Badge member={member()} /></div>
      <p class="swarm-pane__meta">{member().role === "master" ? "Master" : member().role}{member().agent ? ` · ${member().agent}` : ""}</p>
      <Reason member={member()} />
      <Latest id={item.id} />
      <OpenSession member={member()} />
    </li>
  }
  const graph = createMemo(() => swarmGraph(index()))
  return <section class="swarm-pane" aria-label="Swarm monitor">
    <header class="swarm-pane__header">
      <p class="swarm-pane__status" role="status" aria-label="Swarm status" data-active={status().active} data-waiting={status().waiting} data-blocked={status().blocked}>{status().text}</p>
      <button type="button" class="swarm-pane__follow" data-action="follow" aria-pressed={follow().following} onClick={toggleFollow}>{follow().following ? "Following live" : "Resume live"}</button>
    </header>
    <div class="swarm-pane__tabs" role="tablist" aria-label="Swarm views">
      <For each={views}>{(value, position) => <button type="button" role="tab" data-view={value} aria-selected={view() === value} tabIndex={view() === value ? 0 : -1}
        onClick={() => setView(value)} onKeyDown={(event) => moveView(event, position())}>{viewLabels[value]}</button>}</For>
    </div>
    <div class="swarm-pane__body" ref={body} data-following={follow().following ? "true" : "false"} onWheel={pause} onTouchMove={pause} onPointerDown={pause}
      onKeyDown={(event) => { if (["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End"].includes(event.key) && !(event.target instanceof HTMLButtonElement && event.target.getAttribute("role") === "tab")) pause() }}>
      <Show when={index().byID.size > 0} fallback={<p class="swarm-pane__empty">No swarm activity reported.</p>}>
        <Show when={view() === "board"}><div class="swarm-pane__board" role="tabpanel" aria-label="Board">
          <For each={swarmBoardColumns(index()).map((column) => column.key)}>{(key) => {
            const column = () => swarmBoardColumns(index()).find((entry) => entry.key === key)!
            return <section class="swarm-pane__column" data-column={key} aria-label={`${column().label} column`}>
              <h4>{column().label}<span>{column().members.length}</span></h4>
              <Show when={column().members.length > 0} fallback={<p class="swarm-pane__none">None</p>}><ul><For each={column().members.map((member) => member.id)}>{(id) => <Item id={id} />}</For></ul></Show>
            </section>
          }}</For>
        </div></Show>
        <Show when={view() === "members"}><ul class="swarm-pane__roster" role="tabpanel" aria-label="Members">
          <For each={swarmRoster(index()).map((row) => `${row.depth}:${row.member.id}`)}>{(key) => <Item id={key.slice(key.indexOf(":") + 1)} depth={Number(key.slice(0, key.indexOf(":")))} />}</For>
        </ul></Show>
        <Show when={view() === "graph"}><div class="swarm-pane__graph-scroll" role="tabpanel" aria-label="Graph" tabindex="0">
          <div class="swarm-pane__graph" style={{ "inline-size": `${graph().width}px`, "block-size": `${graph().height}px` }}>
            <svg width={graph().width} height={graph().height} aria-hidden="true"><For each={graph().edges}>{(edge) => <path d={edge.path} data-from={edge.from} data-to={edge.to} />}</For></svg>
            <For each={graph().nodes.map((node) => node.member.id)}>{(id) => {
              const node = () => graph().nodes.find((entry) => entry.member.id === id)!
              return <button type="button" class="swarm-pane__node" data-focus-id={id} data-state={node().member.state ?? "unreported"} data-role={node().member.role}
                data-focused={follow().focusID === id ? "true" : undefined} data-selected={props.selectedSessionID?.() === id ? "true" : undefined}
                aria-label={`${node().member.state === "blocked" ? "Event details" : "Open session"} ${node().member.title}, ${swarmStateLabel(node().member)}`}
                style={{ left: `${node().x}px`, top: `${node().y}px`, "inline-size": `${swarmGraphNode.width}px`, "block-size": `${swarmGraphNode.height}px` }} onClick={() => open(node().member)}>
                <span class="swarm-pane__title">{node().member.title}</span><Badge member={node().member} />
              </button>
            }}</For>
          </div>
        </div></Show>
      </Show>
    </div>
    <section class="swarm-pane__feed" aria-label="Live feed">
      <h4>Live feed</h4>
      <Show when={recent().length > 0} fallback={<p class="swarm-pane__none">No events recorded.</p>}>
        <ol><For each={recent().map((entry) => entry.eventID)}>{(id) => {
          const entry = () => recent().find((item) => item.eventID === id)!
          return <li data-event-id={id} data-selected={selectedEvent()?.eventID === id ? "true" : undefined}><button type="button" data-action="open-event" onClick={() => showEvent(id)}><span class="swarm-pane__label">{entry().label}</span> {entry().summary}</button></li>
        }}</For></ol>
      </Show>
    </section>
    <Show when={selectedEvent()}>{(entry) => <section class="swarm-pane__details" aria-label="Event details">
      <div class="swarm-pane__row"><h4>Event details</h4><button type="button" data-action="close-event" aria-label="Close event details" onClick={() => setDismissedEventID(entry().eventID)}>Close</button></div>
      <dl>
        <div><dt>Event</dt><dd>{entry().eventID}</dd></div>
        <div><dt>Type</dt><dd>{entry().type}</dd></div>
        <div><dt>What happened</dt><dd>{entry().label} · {entry().summary}</dd></div>
        <div><dt>Session</dt><dd>{index().byID.get(entry().sessionID)?.title ?? entry().sessionID}</dd></div>
        <div><dt>Time</dt><dd>{new Date(entry().created).toISOString()}</dd></div>
      </dl>
      <Show when={index().byID.get(entry().sessionID)}>{(member) => <button type="button" class="swarm-pane__open" data-action="open-session" aria-label={`Open session ${member().title}`} onClick={() => props.onOpenSession(member().id)}>Open session</button>}</Show>
      <pre tabindex="0">{JSON.stringify(entry().detail, null, 2)}</pre>
    </section>}</Show>
  </section>
}
