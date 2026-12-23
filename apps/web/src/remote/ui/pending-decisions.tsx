import { Icon, type IconName } from "../../ui/icon"
import { For, Show, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { useRemote } from "../context"
import { actionableDecisions } from "../decision-dock"
import { collapsedDecisionLabel, guardrailCommand, type DockedDecision } from "../decision-dock"
import { guardrailWaiting } from "../guardrail-wait"
import { permissionDisplay } from "../projection"
import type { TeamPanelData } from "./team-model"

export type PendingDecisionRow = {
  readonly key: string
  readonly title: string
  readonly requester: string
  readonly scope: string
  readonly waiting?: { readonly label: string; readonly stale: boolean }
}

type Family = {
  readonly sessionID: string
  readonly team?: TeamPanelData
  readonly sessions: readonly { readonly id: string; readonly title: string }[]
}

function requesterName(id: string, family: Family): string {
  if (id === family.sessionID) return "This Session"
  const team = family.team?.rootID === family.sessionID ? family.team : undefined
  const task = team?.tasks.find((item) => item.sessionID === id)
  if (task) return `${task.agent ?? "Subagent"} · ${task.description}`
  const chat = team?.sideChats.find((item) => item.id === id)
  if (chat) return `Side chat · ${chat.title}`
  return family.sessions.find((item) => item.id === id)?.title ?? id
}

export function pendingDecisionRows(input: Family & { readonly decisions: readonly DockedDecision[]; readonly now: number }): readonly PendingDecisionRow[] {
  return input.decisions.flatMap((decision): PendingDecisionRow[] => {
    if (decision.source !== "live") return []
    const title = collapsedDecisionLabel(decision).kind
    const row = (heading: string, requester: string, scope: string, created: number | undefined): PendingDecisionRow[] => {
      const waiting = guardrailWaiting(created, input.now)
      return [{ key: decision.key, title: heading, requester, scope, ...(waiting ? { waiting } : {}) }]
    }
    if (decision.kind === "subagent_question")
      return row(title, `${decision.task.agent ?? "Subagent"} · ${decision.task.description}`, decision.question.text, decision.question.created)
    if (decision.kind === "guardrail")
      return row(`${title} · ${decision.request.action}`, requesterName(decision.request.sessionID, input),
        guardrailCommand(decision.request) ?? decision.request.resources.join(", "), decision.request.created)
    if (decision.kind === "permission") {
      const display = permissionDisplay(decision.request)
      return row(`${title} · ${display.action}`, requesterName(decision.request.sessionID ?? input.sessionID, input), display.resources.join(", "), decision.request.created)
    }
    return row(title, requesterName(decision.request.form.sessionID, input), decision.request.form.title, decision.request.created)
  })
}

export function PendingDecisions(props: Family & { readonly decisions: readonly DockedDecision[]; readonly onOpen: (key: string) => void }): JSX.Element {
  const [now, setNow] = createSignal(Date.now())
  const ticker = setInterval(() => setNow(Date.now()), 15_000)
  onCleanup(() => clearInterval(ticker))
  const rows = createMemo(() => pendingDecisionRows({ decisions: props.decisions, sessionID: props.sessionID, team: props.team, sessions: props.sessions, now: now() }))
  return <Show when={rows().length > 0}>
    <section aria-label="Pending decisions">
      <h3 class="companion__heading">Pending decisions</h3>
      <div class="companion__decisions">
        <For each={rows().map((row) => row.key)}>{(key) => {
          const row = () => rows().find((item) => item.key === key)
          const icon = (): IconName => {
            const kind = props.decisions.find((decision) => decision.key === key)?.kind
            return kind === "guardrail" ? "shield" : kind === "permission" ? "folder" : kind === "form" ? "list" : "help"
          }
          return <button type="button" class="companion__action companion__decision" data-decision-key={key} onClick={() => props.onOpen(key)}>
            <Icon name={icon()} size={16} />
            <span class="companion__decision-title">{row()?.title}</span>
            <Show when={row()?.scope}>{(scope) => <span class="companion__note companion__scope">{scope()}</span>}</Show>
            <span class="companion__note">{row()?.requester}<Show when={row()?.waiting}>{(waiting) => <> · {waiting().label}<Show when={waiting().stale}> <span class="request__badge request__badge--stale">Stale</span></Show></>}</Show></span>
            <Icon name="chevron-right" size={16} />
          </button>
        }}</For>
      </div>
    </section>
  </Show>
}

export function WaitingRequests(props: { readonly reviews: number; readonly reviewsReady: boolean; readonly empty: string; readonly onOpenSession: (sessionID: string) => void }): JSX.Element {
  const remote = useRemote()
  const decisions = createMemo(() => actionableDecisions({ view: remote.state().view, team: remote.state().team, activeSessionID: remote.state().activeSessionID }).filter((decision) => decision.source === "live"))
  const read = () => remote.state().view?.requestsStatus
  const open = (key: string) => {
    const decision = decisions().find((item) => item.key === key)
    if (!decision) return
    const target = decision.kind === "subagent_question" ? decision.task.sessionID
      : decision.kind === "form" ? decision.request.form.sessionID
      : decision.kind === "guardrail" || decision.kind === "permission" ? decision.request.sessionID : undefined
    const sessionID = target ?? remote.state().activeSessionID
    if (sessionID) props.onOpenSession(sessionID)
  }
  const clear = () => props.reviewsReady && props.reviews === 0 && decisions().length === 0
  return <>
    <PendingDecisions decisions={decisions()} sessionID={remote.state().activeSessionID ?? ""} team={remote.state().team} sessions={remote.state().sessions} onOpen={open} />
    <Show when={read() === "error"}><p class="request__note" role="alert">Pending approvals could not be loaded. <button type="button" class="button button--secondary button--small" onClick={() => void remote.store.reloadReview()}>Retry</button></p></Show>
    <Show when={clear() && read() === undefined}><p role="status">Gathering what needs you…</p></Show>
    <Show when={clear() && read() === "ready"}><p class={props.empty}>Nothing waiting on you.</p></Show>
  </>
}
