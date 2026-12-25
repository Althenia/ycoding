import { For, Show, createMemo, createSignal, createUniqueId, type JSX } from "solid-js"
import type { CoordinationBoard, CoordinationPendingRequest } from "../presentation/contracts"
import { blockedReasonText, swarmCounts, swarmIndex, swarmStateLabel, swarmSummary, type BlockedSubagent, type SwarmMember } from "./team-model"
import { Icon } from "../../ui/icon"
import { Collapsible } from "../../ui/collapsible"
import "./swarm-board.css"

export type SwarmBoardView = {
  readonly participants: readonly SwarmMember[]
  readonly blocked?: readonly BlockedSubagent[]
  readonly tasks: readonly {
    readonly id: string
    readonly title: string
    readonly sessionID: string
    readonly ownerID: string
    readonly dependencies: readonly string[]
    readonly state: string
    readonly result?: { readonly messageID?: string; readonly summary?: string }
  }[]
  readonly handoffs: readonly { readonly sessionID: string; readonly fromID?: string; readonly toID?: string; readonly time: string }[]
  readonly reviews: readonly { readonly sessionID: string; readonly request: CoordinationPendingRequest }[]
}

export function swarmBoardView(board: CoordinationBoard, blocked: readonly BlockedSubagent[] = []): SwarmBoardView {
  return {
    blocked,
    participants: board.nodes.map((node) => ({ id: node.sessionID, parentID: node.parentSessionID, role: node.role, title: node.title, state: node.state, agent: node.agentID,
      model: node.model && `${node.model.providerID}/${node.model.id}${node.model.variant ? ` · ${node.model.variant}` : ""}${node.model.profile ? ` · ${node.model.profile}` : ""}` })),
    tasks: board.tasks.map((task) => ({ id: task.taskID, title: task.title, sessionID: task.sessionID, ownerID: task.ownerSessionID, dependencies: task.dependsOnTaskIDs, state: task.state, result: task.result })),
    handoffs: board.handoffs.map((entry) => ({ sessionID: entry.sessionID, fromID: entry.fromSessionID, toID: entry.toSessionID, time: new Date(entry.time).toLocaleString() })),
    reviews: board.reviews,
  }
}

export function SwarmHierarchy(props: { readonly members: () => readonly SwarmMember[]; readonly blocked?: () => readonly BlockedSubagent[]; readonly onOpenSession: (sessionID: string) => void }): JSX.Element {
  const index = createMemo(() => swarmIndex(props.members(), props.blocked?.() ?? []))
  const summary = createMemo(() => swarmSummary(swarmCounts(index().byID.values())))
  const Node = (node: { readonly id: string }): JSX.Element => {
    const entry = () => index().byID.get(node.id)!
    const descendants = () => index().children.get(node.id) ?? []
    const blocked = () => entry().state === "blocked"
    return <li data-session-id={node.id} data-state={entry().state ?? "unreported"} data-role={entry().role} class="swarm-board__node">
      <div class="swarm-board__participant"><div><span class="swarm-board__eyebrow">{entry().role === "master" ? "Master · main agent" : entry().role}</span><h4>{entry().title}</h4>
        <p class="swarm-board__meta"><span class="swarm-board__status">{swarmStateLabel(entry())}</span> · {blocked() ? "Requested subagent" : `Session ${entry().id}`}</p>
        <Show when={blockedReasonText(entry())}>{(reason) => <p class="swarm-board__reason" role="status">Blocked: {reason()}</p>}</Show>
        <p class="swarm-board__meta">Agent {entry().agent ?? "not recorded"} · Model {entry().model ?? "not recorded"}</p></div>
        <Show when={!blocked()}><button type="button" class="button button--ghost button--icon" onClick={() => props.onOpenSession(node.id)} aria-label={`Open session ${entry().title}`} data-tooltip={`Open session ${entry().title}`}><Icon name="external" size={16} /></button></Show></div>
      <Show when={descendants().length > 0}><ul><For each={descendants()}>{(id) => <Node id={id} />}</For></ul></Show>
    </li>
  }
  return <>
    <Show when={index().byID.size > 0}><p class="swarm-board__summary" role="status" aria-label="Live activity">{summary()}</p></Show>
    <Show when={index().roots.length > 0} fallback={<p>No participants reported.</p>}><ul class="swarm-board__tree"><For each={index().roots}>{(id) => <Node id={id} />}</For></ul></Show>
  </>
}

function BoardSection(props: { readonly label: string; readonly count: number; readonly children: JSX.Element }): JSX.Element {
  const id = createUniqueId()
  const [open, setOpen] = createSignal(true)
  return <section aria-label={props.label}>
    <h3><button type="button" class="swarm-board__disclosure" aria-expanded={open()} aria-controls={id} onClick={() => setOpen((value) => !value)}>
      <Icon name={open() ? "chevron-down" : "chevron-right"} size={16} /><span>{props.label}</span><span class="swarm-board__count">{props.count}</span>
    </button></h3>
    <Collapsible id={id} open={open()}>{props.children}</Collapsible>
  </section>
}

export type SwarmTaskLane = "planned" | "working" | "blocked" | "finished"

const swarmLaneDefs: readonly { readonly id: SwarmTaskLane; readonly label: string }[] = [
  { id: "planned", label: "Planned" },
  { id: "working", label: "Working" },
  { id: "blocked", label: "Needs input" },
  { id: "finished", label: "Finished" },
]

export function swarmTaskLane(state: string): SwarmTaskLane {
  const value = state.trim().toLowerCase()
  if (value === "completed" || value === "done" || value === "verified" || value === "cancelled") return "finished"
  if (value === "waiting" || value === "blocked" || value === "failed" || value === "lost" || value === "needs_input" || value === "needs-input") return "blocked"
  if (value === "running" || value === "starting" || value === "supervising" || value === "working" || value === "active" || value === "cancelling") return "working"
  return "planned"
}

export function SwarmBoard(props: { readonly view: () => SwarmBoardView; readonly onOpenSession: (sessionID: string) => void }): JSX.Element {
  const participants = createMemo(() => props.view().participants)
  const label = (id: string) => participants().find((entry) => entry.id === id)?.title ?? id
  const tasksByLane = createMemo(() => {
    const grouped: Record<SwarmTaskLane, SwarmBoardView["tasks"][number][]> = {
      planned: [],
      working: [],
      blocked: [],
      finished: [],
    }
    for (const task of props.view().tasks) grouped[swarmTaskLane(task.state)].push(task)
    return grouped
  })
  const owned = (id: string) => props.view().tasks.find((task) => task.ownerID === id)?.title
  return <div class="swarm-board">
    <div class="swarm-board__lanes"><For each={swarmLaneDefs}>{(lane) => {
      const laneTasks = () => tasksByLane()[lane.id]
      return <details class="swarm-board__lane" data-lane={lane.id} open>
        <summary class="swarm-board__lane-summary">{lane.label} · {laneTasks().length}</summary>
        <Show when={laneTasks().length > 0} fallback={<p class="swarm-board__meta">No tasks in this lane.</p>}>
          <ul class="swarm-board__list"><For each={laneTasks().map((task) => task.id)}>{(id) => {
            const task = () => laneTasks().find((entry) => entry.id === id)!
            return <li data-task-id={id} data-owner-id={task().ownerID} data-task-session-id={task().sessionID}>
              <button type="button" class="swarm-board__card" aria-label={`Open session ${label(task().sessionID)}`} onClick={() => props.onOpenSession(task().sessionID)}>
                <strong>{task().title}</strong><span>{label(task().ownerID)}</span>
              </button>
            </li>
          }}</For></ul>
        </Show>
      </details>
    }}</For></div>
    <h3>Owners</h3>
    <Show when={participants().length > 0} fallback={<p>No owners reported.</p>}><ul class="swarm-board__owners"><For each={participants().filter((member) => member.role !== "master" || participants().length === 1)}>{(member) =>
      <li data-owner-session-id={member.id}>
        <button type="button" class="swarm-board__owner" disabled={member.state === "blocked"} aria-label={`Open owner ${member.title}`} onClick={() => props.onOpenSession(member.id)}>
          <Icon name="cpu" size={16} /><span><strong>{member.title}</strong><small>{owned(member.id) ?? swarmStateLabel(member)}</small></span><Icon name="chevron-right" size={16} />
        </button>
      </li>
    }</For></ul></Show>
    <details class="preferences__more swarm-board__more"><summary>More<Show when={props.view().reviews.length > 0}> · {props.view().reviews.length} waiting</Show></summary>
    <BoardSection label="Hierarchy" count={participants().length}><SwarmHierarchy members={participants} blocked={() => props.view().blocked ?? []} onOpenSession={props.onOpenSession} /></BoardSection>
    <BoardSection label="Task details" count={props.view().tasks.length}><ul class="swarm-board__list"><For each={props.view().tasks}>{(task) => <li class="swarm-board__item">
      <div class="swarm-board__row"><strong>{task.title}</strong><span class="swarm-board__state">{task.state}</span></div>
      <p>Owner: {label(task.ownerID)} · Session {task.ownerID}</p>
      <p>Task Session: {label(task.sessionID)} · {task.sessionID}</p>
      <p>Dependencies: {task.dependencies.length ? task.dependencies.map((dependency) => props.view().tasks.find((entry) => entry.id === dependency)?.title ?? dependency).join(", ") : "Independent"}</p>
      <Show when={task.result}>{(result) => <p>Result: {result().summary ?? "No summary reported"}<Show when={result().messageID}> · Message {result().messageID}</Show></p>}</Show>
      <div class="swarm-board__actions"><button type="button" class="button button--ghost button--small" aria-label={`Open owner ${label(task.ownerID)}`} onClick={() => props.onOpenSession(task.ownerID)}>Open owner</button></div>
    </li>}</For></ul></BoardSection>
    <BoardSection label="Handoffs" count={props.view().handoffs.length}><Show when={props.view().handoffs.length > 0} fallback={<p>No handoffs reported.</p>}><ul class="swarm-board__list"><For each={props.view().handoffs}>{(handoff) => <li class="swarm-board__item"><strong>{label(handoff.sessionID)}</strong><p>From: {handoff.fromID ? label(handoff.fromID) : "Not recorded"} · To: {handoff.toID ? label(handoff.toID) : "Not recorded"}</p><p>{handoff.time}</p></li>}</For></ul></Show></BoardSection>
    <BoardSection label="Reviews" count={props.view().reviews.length}><Show when={props.view().reviews.length > 0} fallback={<p>Nothing waiting on you.</p>}><ul class="swarm-board__list"><For each={props.view().reviews}>{(review) => <li class="swarm-board__item"><div class="swarm-board__row"><strong>{review.request.kind}</strong><span class="swarm-board__state">Pending</span></div><p>{review.request.summary}</p><p>Reported by: {label(review.sessionID)} · {review.sessionID}</p><Show when={review.request.requestSessionID} fallback={<p>The requesting Session was not recorded.</p>}>{(target) => <button type="button" class="button button--ghost button--icon" aria-label="Open request Session" data-tooltip="Open request Session" onClick={() => props.onOpenSession(target())}><Icon name="external" size={16} /></button>}</Show></li>}</For></ul></Show></BoardSection>
    </details>
  </div>
}
