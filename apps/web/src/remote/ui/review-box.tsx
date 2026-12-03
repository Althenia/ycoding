import { For, Show, createEffect, createSignal, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import type { FormAnswerView, ReviewItemView, ReviewReason, SessionView } from "../projection"
import { permissionDisplay } from "../projection"
import type { ReviewDecision } from "../store"
import { FormRequest } from "./form-request"
import { TeamAnswerForm } from "./subagent-bar"
import { DecisionProvenance } from "./decision-grades"
import { escalationText } from "../decision-grades"
import { ProjectEscalationNote } from "./project-escalation"

export function ReviewBox(props: { readonly review: () => SessionView["review"]; readonly onOpenSession: (sessionID: string) => void }): JSX.Element {
  const remote = useRemote()
  const items = () => {
    return props.review()?.items ?? []
  }
  const failed = () => props.review()?.status === "error"
  const [selected, setSelected] = createSignal<string>()
  const [detail, setDetail] = createSignal(false)
  let selectedIndex = 0
  const scopeKey = () => `${remote.state().activeDeviceID}:${remote.state().generation}:${remote.state().activeSessionID}`
  let scope = ""
  createEffect(() => {
    const current = scopeKey()
    if (current === scope) return
    scope = current
    setSelected(undefined)
    setDetail(false)
  })
  createEffect(() => {
    if (selected() && !items().some((item) => item.itemID === selected())) {
      const next = items()[Math.min(selectedIndex, items().length - 1)]?.itemID
      const panel = document.getElementById("team-panel-review")
      const restore = panel !== null && !panel.hidden && (panel.contains(document.activeElement) || document.activeElement === document.body)
      setSelected(undefined)
      setDetail(false)
      if (restore) queueMicrotask(() => {
        const target = next ? document.querySelector<HTMLButtonElement>(`[data-review-row="${CSS.escape(next)}"]`) : document.querySelector<HTMLButtonElement>('[data-tab="review"]')
        target?.focus()
      })
    }
  })
  const back = () => {
    const id = selected()
    setDetail(false)
    queueMicrotask(() => document.querySelector<HTMLButtonElement>(`[data-review-row="${CSS.escape(id ?? "")}"]`)?.focus())
  }
  return (
    <section class="requests review-box" aria-labelledby="review-box-title">
      <h2 id="review-box-title" class="review-box__title">Review<Show when={items().length > 0}> · {items().length} waiting</Show></h2>
      <Show when={failed()}><p class="request__note" role="alert">Review items could not be loaded. <button type="button" class="button button--secondary button--small" onClick={() => void remote.store.reloadReview()}>Retry</button></p></Show>
      <Show when={props.review() === undefined}><p role="status">Loading review items…</p></Show>
      <Show when={props.review()?.status === "unsupported"}><p role="status">Review is unavailable on this machine.</p></Show>
      <Show when={!failed() && props.review()?.status === "ready" && items().length === 0}><p>No items waiting for review.</p></Show>
      <div class="review-box__layout" classList={{ "review-box__layout--detail": detail() }}>
        <ul class="review-box__list"><For each={items().map((item) => item.itemID)}>{(id) => {
          const item = () => items().find((entry) => entry.itemID === id)!
          return <li><button type="button" data-review-row={id} aria-pressed={selected() === id} onClick={(event) => { selectedIndex = items().findIndex((entry) => entry.itemID === id); setSelected(id); setDetail(true); const trigger = event.currentTarget; queueMicrotask(() => { const back = document.querySelector<HTMLButtonElement>(".review-box__back"); if (back?.getClientRects().length) back.focus(); else trigger.focus() }) }}><strong>{kindLabel[item().kind]}</strong><span>{attribution(item())}</span><span>{summary(item())}</span></button></li>
        }}</For></ul>
        <div class="review-box__details">
          <Show when={selected()}><button type="button" class="button button--secondary button--small review-box__back" onClick={back}>Back to review list</button></Show>
          <For each={[scopeKey()]}>{() => <For each={items().map((item) => item.itemID)}>{(id) => <div hidden={selected() !== id} inert={selected() !== id}><ReviewItemCard item={() => items().find((item) => item.itemID === id)!} onOpenSession={props.onOpenSession} /></div>}</For>}</For>
          <Show when={!selected() && items().length > 0}><p>Select an item to review.</p></Show>
        </div>
      </div>
    </section>
  )
}

function summary(item: ReviewItemView) {
  if (item.kind === "guardrail") return `${item.action} · ${item.detail}`
  if (item.kind === "permission") return permissionDisplay(item).action
  if (item.kind === "subagent_question") return item.text
  if (item.kind === "question") return item.form.title
  return "Uncertain tool calls"
}

function ReviewItemCard(props: { readonly item: () => ReviewItemView; readonly onOpenSession: (sessionID: string) => void }): JSX.Element {
  const remote = useRemote()
  const mutation = () => remote.state().mutations.find((entry) => entry.id === `review_${props.item().itemID}`)
  const busy = () => mutation()?.state === "sending" || remote.state().connection.kind !== "connected"
  const decide = (decision: ReviewDecision) => { if (!busy()) void remote.store.decideReview(props.item().itemID, decision) }
  const hard = () => { const item = props.item(); return item.kind === "guardrail" && item.hardReview }
  const guardrail = () => { const item = props.item(); return item.kind === "guardrail" ? item : undefined }
  const permission = () => { const item = props.item(); return item.kind === "permission" ? item : undefined }
  const permissionView = () => { const item = permission(); return item ? permissionDisplay(item) : undefined }
  const question = () => { const item = props.item(); return item.kind === "question" ? item : undefined }
  const subagent = () => { const item = props.item(); return item.kind === "subagent_question" ? item : undefined }
  const recovery = () => { const item = props.item(); return item.kind === "recovery" ? item : undefined }
  return <article class={`request request--review${hard() ? " request--hard" : ""}`} data-review-item={props.item().itemID} aria-busy={mutation()?.state === "sending" ? "true" : undefined}>
    <header class="request__header">
      <Icon name={props.item().kind === "guardrail" ? "alert" : props.item().kind === "permission" ? "shield" : props.item().kind === "recovery" ? "refresh" : "chat"} size={16} />
      <span>{kindLabel[props.item().kind]}</span>
      <Show when={hard()}><span class="request__badge">Hard review</span></Show>
    </header>
    <p class="request__note">From <button type="button" class="button button--ghost button--small" onClick={() => props.onOpenSession(props.item().sessionID)}>{attribution(props.item())}</button></p>
    <p class="request__note">{reasonLabel[props.item().reason]}<Show when={props.item().kind !== "guardrail" && props.item().choice !== undefined}> · model choice {props.item().choice}</Show><Show when={props.item().kind !== "guardrail" && props.item().confidence !== undefined}> · confidence {String(props.item().confidence)}</Show></p>
    <Show when={props.item().projectEscalation}>{(escalation) => <ProjectEscalationNote escalation={escalation()} />}</Show>
    <Show when={question()}>{(item) => <FormRequest form={() => item().form} review={{
      get busy() { return busy() },
      submit: (value) => decide({ kind: "question", answers: item().answers === "form" ? value : questionAnswers(item().form.fields.length, value) }),
      dismiss: () => decide({ kind: "question", dismissed: true }),
    }} />}</Show>
    <Show when={subagent()}>{(item) => <TeamAnswerForm question={{ id: item().itemID, text: item().text }} review={{
      get busy() { return busy() },
      submit: (text) => decide({ kind: "subagent_question", text }),
      dismiss: () => decide({ kind: "subagent_question", dismissed: true }),
    }} />}</Show>
    <Show when={guardrail()}>{(item) => <>
      <DecisionProvenance provenance={{ choice: item().choice, confidence: item().confidence, grades: item().grades }} />
      <p class="request__body"><strong>{item().action}</strong><span> — {item().detail}</span></p>
      <Show when={item().ruleIDs.length}><p class="request__note">Rules: <For each={item().ruleIDs}>{(rule) => <code>{rule}</code>}</For></p></Show>
      <Show when={item().resources.length}><p class="request__body">Targets / command: <For each={item().resources}>{(resource) => <code>{resource}</code>}</For></p></Show>
      <Show when={item().directories.length}><p class="request__note">Outside directories: <For each={item().directories}>{(directory) => <code>{directory}</code>}</For></p></Show>
      <div class="request__actions">
        <button type="button" class="button button--primary button--small" disabled={busy()} onClick={() => decide({ kind: "guardrail", reply: "once" })}>Approve once</button>
        <Show when={!item().hardReview && item().directories.length > 0}><button type="button" class="button button--secondary button--small" disabled={busy()} onClick={() => decide({ kind: "guardrail", reply: "always" })}>Always</button></Show>
        <button type="button" class="button button--danger button--small" disabled={busy()} onClick={() => decide({ kind: "guardrail", reply: "reject" })}>Reject</button>
      </div>
    </>}</Show>
    <Show when={permission()}>
      <p class="request__body"><strong>{permissionView()?.action}</strong><Show when={permissionView()?.resources.length}><span> on {permissionView()?.resources.join(", ")}</span></Show></p>
      <Show when={permissionView()?.always}>{(scope) => <p class="request__note">{scope()}</p>}</Show>
      <div class="request__actions">
        <button type="button" class="button button--primary button--small" disabled={busy()} onClick={() => decide({ kind: "permission", reply: "once" })}>Approve once</button>
        <Show when={permissionView()?.always}><button type="button" class="button button--secondary button--small" disabled={busy()} onClick={() => decide({ kind: "permission", reply: "always" })}>Always this session</button></Show>
        <button type="button" class="button button--danger button--small" disabled={busy()} onClick={() => decide({ kind: "permission", reply: "reject" })}>Reject</button>
      </div>
    </Show>
    <Show when={recovery()}>{(item) => <>
      <p class="request__body">This subagent was working when the service restarted. These tool calls may or may not have finished, so their results are unknown:</p>
      <For each={item().tools}>{(tool) => <p class="request__body" data-recovery-tool><code>{tool.name}</code><span> · call </span><code>{tool.callID}</code><span> · message </span><code>{tool.messageID}</code></p>}</For>
      <p class="request__note">The subagent waits for your choice. Continue resumes it; Stop leaves it stopped, and you can still Continue it later from Team.</p>
      <div class="request__actions">
        <button type="button" class="button button--primary button--small" disabled={busy()} onClick={() => decide({ kind: "recovery", choice: "continue" })}>Continue</button>
        <button type="button" class="button button--secondary button--small" disabled={busy()} onClick={() => decide({ kind: "recovery", choice: "stop" })}>Stop</button>
      </div>
    </>}</Show>
    <Show when={mutation()}>{(entry) => <p class="request__note" role={entry().state === "sending" ? "status" : "alert"}>{entry().state === "sending" ? "Sending your decision…" : entry().detail}</p>}</Show>
  </article>
}

const kindLabel: Readonly<Record<ReviewItemView["kind"], string>> = {
  question: "Question",
  subagent_question: "Subagent question",
  guardrail: "Guardrail review",
  permission: "Permission request",
  recovery: "Restart recovery",
}

const reasonLabel: Readonly<Record<ReviewReason, string>> = {
  disabled: "Automatic decisions are disabled",
  free_text: "Needs a written answer",
  refused: "The decision model declined to decide",
  low_confidence: "The decision model was not confident",
  escalated: "The decision model handed this to you",
  conflicting_grades: escalationText({ reason: "conflicting_grades" }),
  error: "The decision model failed",
  timeout: "The decision model timed out",
  unavailable: escalationText({ reason: "unavailable" }),
  "invalid-request": escalationText({ reason: "invalid-request" }),
  "provider-failed": escalationText({ reason: "provider-failed" }),
  "input-too-large": escalationText({ reason: "input-too-large" }),
  "invalid-output": escalationText({ reason: "invalid-output" }),
  "truncated-output": escalationText({ reason: "truncated-output" }),
  "unsupported-output": escalationText({ reason: "unsupported-output" }),
  defer_entry: "Pending when the family entered defer",
  sleep_entry: "Pending when the family entered defer",
  restart: "The service restarted while this subagent was working",
}

function attribution(item: ReviewItemView) {
  return item.child === undefined ? item.sessionTitle : `child · ${item.child.agent} · ${item.child.description}`
}

export function questionAnswers(count: number, answer: FormAnswerView): readonly (readonly string[])[] {
  return Array.from({ length: count }, (_, index) => {
    const value = answer[`q${index}`]
    if (Array.isArray(value)) return value
    return typeof value === "string" && value !== "" ? [value] : []
  })
}
