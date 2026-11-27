import { For, Show, createMemo, type JSX } from "solid-js"
import type { CoordinationBoard, CoordinationPendingRequest } from "../../../../../packages/client/src/promise/generated/types"
import { blockedReasonText, swarmCounts, swarmIndex, swarmStateLabel, swarmSummary, type BlockedSubagent, type SwarmMember } from "./team-model"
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
        <p class="swarm-board__meta swarm-board__status">{blocked() ? "Requested subagent" : `Session ${entry().id}`} · {swarmStateLabel(entry())}</p>
        <Show when={blockedReasonText(entry())}>{(reason) => <p class="swarm-board__reason" role="status">Blocked: {reason()}</p>}</Show>
        <p class="swarm-board__meta">Agent {entry().agent ?? "unreported"} · Model {entry().model ?? "unreported"}</p></div>
        <Show when={!blocked()}><button type="button" onClick={() => props.onOpenSession(node.id)} aria-label={`Open session ${entry().title}`}>Open session</button></Show></div>
      <Show when={descendants().length > 0}><ul><For each={descendants()}>{(id) => <Node id={id} />}</For></ul></Show>
    </li>
  }
  return <>
    <Show when={index().byID.size > 0}><p class="swarm-board__summary" role="status" aria-label="Live activity">{summary()}</p></Show>
    <Show when={index().roots.length > 0} fallback={<p>No participants reported.</p>}><ul class="swarm-board__tree"><For each={index().roots}>{(id) => <Node id={id} />}</For></ul></Show>
  </>
}

export function SwarmBoard(props: { readonly view: () => SwarmBoardView; readonly onOpenSession: (sessionID: string) => void }): JSX.Element {
  const participants = createMemo(() => props.view().participants)
  const label = (id: string) => participants().find((entry) => entry.id === id)?.title ?? id
  return <div class="swarm-board">
    <section aria-label="Hierarchy"><h3>Hierarchy</h3><SwarmHierarchy members={participants} blocked={() => props.view().blocked ?? []} onOpenSession={props.onOpenSession} /></section>
    <section aria-label="Tasks"><h3>Tasks</h3><Show when={props.view().tasks.length > 0} fallback={<p>No tasks reported.</p>}><ul class="swarm-board__list"><For each={props.view().tasks.map((task) => task.id)}>{(id) => {
      const task = () => props.view().tasks.find((entry) => entry.id === id)!
      return <li class="swarm-board__item" data-task-id={id}><div class="swarm-board__row"><strong>{task().title}</strong><span class="swarm-board__state">{task().state}</span></div><p>Owner: {label(task().ownerID)} · Session {task().ownerID}</p><p>Task Session: {label(task().sessionID)} · {task().sessionID}</p><p>Dependencies: {task().dependencies.length ? task().dependencies.map((dependency) => props.view().tasks.find((entry) => entry.id === dependency)?.title ?? dependency).join(", ") : "Independent"}</p><Show when={task().result}>{(result) => <p>Result: {result().summary ?? "No summary reported"}<Show when={result().messageID}> · Message {result().messageID}</Show></p>}</Show></li>
    }}</For></ul></Show></section>
    <section aria-label="Handoffs"><h3>Handoffs</h3><Show when={props.view().handoffs.length > 0} fallback={<p>No handoffs reported.</p>}><ul class="swarm-board__list"><For each={props.view().handoffs}>{(handoff) => <li class="swarm-board__item"><strong>{label(handoff.sessionID)}</strong><p>From: {handoff.fromID ? label(handoff.fromID) : "Unreported"} · To: {handoff.toID ? label(handoff.toID) : "Unreported"}</p><p>{handoff.time}</p></li>}</For></ul></Show></section>
    <section aria-label="Reviews"><h3>Reviews</h3><Show when={props.view().reviews.length > 0} fallback={<p>No pending reviews.</p>}><ul class="swarm-board__list"><For each={props.view().reviews}>{(review) => <li class="swarm-board__item"><div class="swarm-board__row"><strong>{review.request.kind}</strong><span class="swarm-board__state">Pending</span></div><p>{review.request.summary}</p><p>Reported by: {label(review.sessionID)} · {review.sessionID}</p><Show when={review.request.requestSessionID} fallback={<p>Request Session unreported.</p>}>{(target) => <button type="button" onClick={() => props.onOpenSession(target())}>Open request Session</button>}</Show></li>}</For></ul></Show></section>
  </div>
}
