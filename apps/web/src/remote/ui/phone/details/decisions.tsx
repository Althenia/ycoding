import { createMemo, createSignal, For, Match, onCleanup, Show, Switch } from "solid-js"
import { appUpdate } from "../../../../pwa/update"
import { approvalWord, autonomyCategories, autonomyModes, executionModes, executionModeWord, type AutonomyCategory, type AutonomyMode, type ExecutionMode } from "../../../autonomy"
import { actionableDecisions, guardrailCommand, type DockedDecision } from "../../../decision-dock"
import type { GuardrailDecisionView } from "../../../decision-grades"
import { escapeDisplayText } from "../../../presentation/tool-display"
import { guardrailContextAvailable, isRestartRecoveryPromptText, permissionDisplay, reviewItemsInScope, type FormAnswerView, type FormFieldView, type FormView, type ReviewItemView, type SessionView } from "../../../projection"
import type { ReviewDecision, RemoteStore, RemoteStoreState } from "../../../store"
import { childQuestionBlocked, formInputState, safeFormLink, type FormDraft } from "../../../view-model"
import { DecisionProvenance } from "../../decision-grades"
import { FormAssessment, FormFieldInput } from "../../form-request"
import { ProjectEscalationNote } from "../../project-escalation"
import { attribution, filterDecisionHistory, questionAnswers, reasonLabel, recoveryExplanation, reviewSummary, type DecisionHistoryFilter } from "../../review-box"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import type { PhoneID, PhoneProps } from "../contract"
import { Code, dateLabel, NeedChat, Pick, SwitchRow, useActionHold, useDetail } from "./shared"

export function phoneDecisions(view: SessionView | undefined, team: RemoteStoreState["team"]): readonly DockedDecision[] {
  if (!view) return []
  const live = actionableDecisions({ view, team, activeSessionID: view.id }).filter(item => item.source === "live")
  const reviews = reviewItemsInScope(view)
  const held = new Set(reviews.filter(item => item.kind === "recovery").map(item => item.sessionID))
  return [...live, ...reviews.flatMap((item, order): DockedDecision[] => {
    if (item.kind === "subagent_question" && (held.has(item.sessionID) || item.reason === "restart" || isRestartRecoveryPromptText(item.text) || team?.tasks.some(task => task.sessionID === item.sessionID && task.stoppedRecovery))) return []
    return [{ key: `review:${item.itemID}`, source: "review", kind: item.kind, created: item.created, order: live.length + order, item }]
  })]
}

function route(item: DockedDecision): PhoneID {
  if (item.kind === "guardrail") return "guard"
  if (item.kind === "permission") return "approve"
  if (item.kind === "recovery") return "reviews"
  if (item.kind === "subagent_question") return "question"
  const form = item.source === "review" ? item.item.kind === "question" ? item.item.form : undefined : item.request.form
  return form?.metadata?.kind === "question" ? "question" : "form"
}

function requester(item: DockedDecision, active: string) {
  if (item.source === "review") return item.item.sessionID
  if (item.kind === "subagent_question") return item.task.sessionID
  return item.kind === "form" ? item.request.form.sessionID : item.request.sessionID ?? active
}

function heading(item: DockedDecision) {
  if (item.source === "review") return reviewSummary(item.item)
  if (item.kind === "subagent_question") return item.question.text
  if (item.kind === "form") return item.request.form.title
  if (item.kind === "guardrail") return `${item.request.action} · ${item.request.reason}`
  const display = permissionDisplay(item.request)
  return [display.action, ...display.resources].join(" · ")
}

function ticket(item: DockedDecision, sessionID: string) {
  return { sessionID, itemID: item.key, revision: String(item.created), taskID: requester(item, sessionID) }
}

export function PendingRows(props: { phone: PhoneProps; items: readonly DockedDecision[]; sessionID: string }) {
  const entries = createMemo(() => new Map(props.items.map(item => [item.key, item])))
  return <For each={[...entries().keys()]}>{id => {
    const item = () => entries().get(id)!
    return <PhoneRow title={heading(item())} value={item().kind === "recovery" ? "Recovery" : item().source === "review" ? "Deferred" : "Waiting"}
      detail={requester(item(), props.sessionID) === props.sessionID ? undefined : requester(item(), props.sessionID)}
      icon={item().kind === "guardrail" || item().kind === "permission" ? "shield" : "help"} tone="warning"
      onClick={() => props.phone.go(route(item()), ticket(item(), props.sessionID))}/>
  }}</For>
}

type Draft = { value: FormDraft; text: string }
const drafts = new WeakMap<RemoteStore, Map<string, Draft>>()

function FormField(props: { field: FormFieldView; value: FormDraft[string]; update: (value: FormDraft[string]) => void }) {
  const field = props.field
  const text = () => { const value = props.value; return typeof value === "number" || typeof value === "string" ? String(value) : "" }
  if (field.type === "external") return <>
    <Show when={safeFormLink(field.url)} fallback={<PhoneNotice error>There’s no safe link for this step.</PhoneNotice>}>{link => <a class="pd-link" href={link()} target="_blank" rel="noopener noreferrer">Open external step</a>}</Show>
    <SwitchRow title="I completed this step" disabled={!safeFormLink(field.url)} value={props.value === true} onChange={props.update}/>
  </>
  if (field.type === "boolean" || field.type === "string" && field.options?.length)
    return <FormFieldInput field={field} name={field.key} value={() => props.value} update={props.update}/>
  if (field.type === "integer" || field.type === "number") return <label class="phone__field">{field.title ?? field.key}<input type="number" step={field.type === "integer" ? 1 : "any"} min={field.minimum} max={field.maximum} value={text()} required={field.required} onInput={event => props.update(event.currentTarget.value ? event.currentTarget.valueAsNumber : undefined)}/></label>
  if (field.type === "multiselect") {
    const values = (): readonly string[] => Array.isArray(props.value) ? props.value : []
    const declared = (id: string) => field.options.some(item => item.value === id)
    return <>
      <For each={field.options}>{option => <SwitchRow title={option.label} value={values().includes(option.value)} onChange={add => props.update(add ? [...values(), option.value] : values().filter(value => value !== option.value))}/>}</For>
      <Show when={field.custom || !field.options.length}><label class="phone__field">Additional answers, one per line<textarea value={values().filter(value => !declared(value)).join("\n")} onInput={event => props.update([...values().filter(declared), ...event.currentTarget.value.split("\n")])}/></label></Show>
      <p class="pd-detail">{new Set(values().filter(Boolean)).size} selected{field.minItems !== undefined ? ` · minimum ${field.minItems}` : ""}{field.maxItems !== undefined ? ` · maximum ${field.maxItems}` : ""}</p>
    </>
  }
  return <label class="phone__field">{field.title ?? field.key}
    <input type={field.format === "email" ? "email" : field.format === "date" ? "date" : "text"} value={text()} placeholder={field.placeholder} minLength={field.minLength} maxLength={field.maxLength} pattern={field.pattern} onInput={event => props.update(event.currentTarget.value || undefined)}/>
  </label>
}

function answerReview(form: Extract<ReviewItemView, { kind: "question" }>, answer: FormAnswerView): ReviewDecision {
  return { kind: "question", answers: form.answers === "form" ? answer : questionAnswers(form.form.fields.length, answer) }
}

function Decision(props: { phone: PhoneProps; decision: DockedDecision; entries: () => readonly DockedDecision[] }) {
  const detail = useDetail(props.phone)
  const item = props.decision
  const store = detail.remote.store
  const source = detail.view()?.id ?? ""
  const from = requester(item, source)
  const review = item.source === "review" ? item.item : undefined
  const request = item.source === "live" && item.kind !== "subagent_question" ? item.request : undefined
  const child = item.source === "live" && item.kind === "subagent_question" ? item : undefined
  const form = request?.kind === "form" ? request.form : review?.kind === "question" ? review.form : undefined
  const question = child?.question.text ?? (review?.kind === "subagent_question" ? review.text : undefined)
  const permission = request?.kind === "permission" ? request : review?.kind === "permission" ? review : undefined
  const guard = request?.kind === "guardrail" ? request : review?.kind === "guardrail" ? review : undefined
  const display = permission && permissionDisplay(permission)
  const command = guard && guardrailCommand(guard)
  const context = request ? guardrailContextAvailable(request) : !guard || guard.resources.some(value => value.trim())
  const escalation = request?.projectEscalation ?? review?.projectEscalation
  const provenance = request && request.kind !== "form" ? request.escalation : review && { choice: review.choice, grades: review.grades, confidence: review.confidence }
  const owners = drafts.get(store) ?? new Map<string, Draft>()
  drafts.set(store, owners)
  const owner = detail.state().owner?.id
  const device = detail.state().activeDeviceID
  const epoch = detail.view()?.sourceEpoch
  const decisionID = JSON.stringify(["decision", owner, device, from, item.key, item.kind, item.created])
  const key = JSON.stringify([decisionID, source, item.source === "live" ? epoch : undefined, form?.fields, question])
  const hold = useActionHold(store, () => decisionID)
  const [draft, setDraft] = createSignal(owners.get(key)?.value ?? {})
  const [text, setText] = createSignal(owners.get(key)?.text ?? "")
  const [notice, setNotice] = createSignal("")
  const mutation = (state: RemoteStoreState) => state.mutations.findLast(entry => entry.sessionID === source && (review ? entry.id === `review_${review.itemID}` : request && entry.kind === request.kind && (entry.input.requestID === request.id || entry.input.formID === request.id)))
  const currentMutation = detail.remote.select(mutation)
  const valid = () => {
    if (!detail.current() || source !== detail.view()?.id || detail.view()?.incomplete || detail.state().owner?.id !== owner || detail.state().activeDeviceID !== device) return false
    const current = props.entries().find(entry => entry.key === item.key)
    if (!current || current.kind !== item.kind || current.source !== item.source || current.created !== item.created || requester(current, source) !== from) return false
    if (current.source === "review") return detail.view()?.review?.status === "ready" && JSON.stringify(current.item) === JSON.stringify(review)
    if (detail.view()?.sourceEpoch !== epoch) return false
    if (current.kind === "subagent_question") return !!child && !detail.state().team?.refreshing && detail.view()?.review?.status === "ready" && current.task.revision === child.task.revision && current.question.id === child.question.id && current.question.text === child.question.text && !childQuestionBlocked(detail.view(), source)
    if (!detail.view()?.requestReadiness?.[current.request.kind]) return false
    if (current.kind === "form" && current.request.form.sessionID !== source) return false
    return JSON.stringify(current.request) === JSON.stringify(request)
  }
  const working = () => hold.pending() || currentMutation()?.state === "sending"
  const held = () => !hold.pending() && hold.message() || currentMutation()?.state === "unknown" && currentMutation()?.detail
  const blocked = () => working() || currentMutation()?.state === "unknown" || !!hold.message() || !valid()
  let unknown: string | undefined
  const submit = async (run: () => Promise<unknown>) => {
    if (blocked()) return
    const finish = hold.begin()
    if (!finish) return
    setNotice("")
    const owns = detail.ticket()
    const ok = await run().catch(() => { unknown = "The outcome is unknown. Check the request before continuing."; return false })
    const result = mutation(store.state())
    finish(unknown ?? (result?.state === "unknown" ? result.detail || "Check this request on the machine before continuing." : undefined))
    if (ok !== false && !result && !unknown) owners.delete(key)
    if (owns() && ok === false && !result && !unknown && !notice()) setNotice("Decision not accepted. Check the latest requests.")
  }
  const choose = (reply: "reject" | "once" | "always") => {
    if (reply !== "reject" && !context || reply === "always" && !display?.always) return
    if (review?.kind === "permission" || review?.kind === "guardrail") {
      void submit(() => store.decideReview(review.itemID, { kind: review.kind, reply }))
      return
    }
    if (request?.kind === "permission") {
      void submit(() => store.replyPermission(request.id, reply))
      return
    }
    if (request?.kind === "guardrail") void submit(() => store.replyGuardrail(request.id, reply))
  }
  const inputs = createMemo(() => {
    if (!form) return undefined
    const values = { ...draft() }
    for (const field of form.fields) {
      const value = values[field.key]
      if (field.type === "multiselect" && Array.isArray(value)) values[field.key] = [...new Set(value.filter((item: string) => item.length > 0))]
    }
    return formInputState(form, values)
  })
  const respond = (target: FormView) => {
    const values = inputs()
    if (!values?.valid || form !== target) return
    if (review?.kind === "question") {
      void submit(() => store.decideReview(review.itemID, answerReview(review, values.answer)))
      return
    }
    if (request?.kind === "form") void submit(() => store.replyForm(request.id, values.answer))
  }
  const reply = () => {
    const words = text().trim()
    if (!words) return
    if (review?.kind === "subagent_question") {
      void submit(() => store.decideReview(review.itemID, { kind: "subagent_question", text: words }))
      return
    }
    if (child) void submit(async () => {
      const result = await store.answerSubagent(child.task.sessionID, child.question.id, words)
      if (result.status === "unknown") unknown = result.message || "Check this question on the machine before continuing."
      if (result.status !== "ok") setNotice(result.message)
      return result.status === "ok"
    })
  }
  const dismiss = () => {
    if (review?.kind === "question" || review?.kind === "subagent_question") {
      void submit(() => store.decideReview(review.itemID, { kind: review.kind, dismissed: true }))
      return
    }
    if (request?.kind === "form") void submit(() => store.cancelForm(request.id))
  }
  const remember = () => {
    owners.set(key, { value: draft(), text: text() })
    if (owners.size > 16) owners.delete(owners.keys().next().value!)
  }
  onCleanup(appUpdate.holdWhile(() => !!text() || Object.keys(draft()).length > 0))
  return <div class="pd-stack pd-embed" data-review-item={review?.itemID} onKeyDown={event => {
    if (event.key === "Enter" && (event.isComposing || event.repeat)) event.preventDefault()
  }}>
    <Show when={review?.kind === "recovery"}><h2>Restart recovery</h2></Show>
    <PhoneRow title={review ? attribution(review) : child?.task.description || detail.state().sessions.find(row => row.id === from)?.title || from} detail={from} icon="chat" value="Open" onClick={() => props.phone.openSession(from)}/>
    <p class="pd-detail">{review ? reasonLabel[review.reason] : "Live request"} · {dateLabel(item.created)}</p>
    <Show when={escalation}>{value => <ProjectEscalationNote escalation={value()}/>}</Show>
    <Show when={provenance}>{value => <DecisionProvenance provenance={value()}/>}</Show>
    <Show when={guard || permission}>
      <article class="pd-fact"><strong>{display?.action ?? guard?.action}</strong>
        {review?.kind === "guardrail" ? review.detail : request?.kind === "guardrail" ? request.reason : ""}
        <For each={guard?.ruleIDs}>{rule => <p class="pd-detail">Rule · {rule}</p>}</For>
        <For each={display?.details}>{line => <p>{line}</p>}</For>
        <For each={display?.resources ?? guard?.resources.map(escapeDisplayText)}>{path => <div><code>{path}</code></div>}</For>
        <Show when={display?.always}>{value => <p class="pd-prose">Session scope · {value()}</p>}</Show>
      </article>
      <Show when={command}>{value => <Code title="Inspect operation" text={escapeDisplayText(value())}/>}</Show>
      <Show when={!context}><PhoneNotice error>No target or command was reported. Keep this blocked or check the request again.</PhoneNotice></Show>
      <PhoneButton tone="secondary" disabled={blocked()} onClick={() => choose("reject")}>{guard ? "Keep blocked" : "Deny"}</PhoneButton>
      <PhoneButton disabled={blocked() || !context} onClick={() => choose("once")}>{guard ? "Approve once" : "Allow once"}</PhoneButton>
      <Show when={display?.always}><PhoneButton disabled={blocked()} onClick={() => choose("always")}>Allow this session</PhoneButton></Show>
      <Show when={request?.kind === "guardrail" && request}>{value => <div class="pd-actions">
        <PhoneButton tone="secondary" disabled={blocked()} onClick={() => void submit(() => store.cancelGuardrail(value().id))}>Cancel request</PhoneButton>
        <PhoneButton tone="secondary" disabled={blocked()} onClick={() => void submit(() => store.retryGuardrail(value().id))}>Request review again</PhoneButton>
      </div>}</Show>
    </Show>
    <Show when={form}>{record => <form class="pd-stack" noValidate onSubmit={event => { event.preventDefault(); respond(record()) }}>
      <strong>{record().title}</strong>
      <FormAssessment value={record().assessment} grades multipleKeys={record().fields.filter(field => field.type === "multiselect").map(field => field.key)}/>
      <For each={inputs()?.fields}>{field => <fieldset class="pd-question" disabled={blocked()}>
        <legend>{field.title ?? field.key}{field.type !== "external" && field.required ? " · required" : ""}</legend>
        <Show when={field.description}><p class="pd-prose">{field.description}</p></Show>
        <FormField field={field} value={Object.hasOwn(draft(), field.key) ? draft()[field.key] : inputs()?.answer[field.key]} update={value => { setDraft(previous => ({ ...previous, [field.key]: value })); remember() }}/>
      </fieldset>}</For>
      <Show when={!inputs()?.valid}><PhoneNotice>Complete all required fields and check the limits.</PhoneNotice></Show>
      <PhoneButton type="submit" disabled={blocked() || !inputs()?.valid}>Submit answer</PhoneButton>
      <PhoneButton tone="secondary" disabled={blocked()} onClick={dismiss}>{review ? "Dismiss" : "Cancel request"}</PhoneButton>
    </form>}</Show>
    <Show when={question}>{message => <>
      <label class="phone__field">{message()}<textarea aria-label="Answer subagent question" disabled={blocked()} value={text()} onInput={event => { setText(event.currentTarget.value); remember() }}/></label>
      <PhoneButton disabled={blocked() || !text().trim()} onClick={reply}>Submit answer</PhoneButton>
      <Show when={review}><PhoneButton tone="secondary" disabled={blocked()} onClick={dismiss}>Dismiss</PhoneButton></Show>
    </>}</Show>
    <Show when={review?.kind === "recovery" && review}>{record => <>
      <PhoneNotice>{recoveryExplanation}</PhoneNotice>
      <For each={record().tools}>{tool => <div class="pd-fact" data-recovery-tool><code>{tool.name}</code> · call <code>{tool.callID}</code></div>}</For>
      <div class="pd-actions">
        <PhoneButton disabled={blocked()} onClick={() => void submit(() => store.decideReview(record().itemID, { kind: "recovery", choice: "continue" }))}>Continue</PhoneButton>
        <PhoneButton tone="secondary" disabled={blocked()} onClick={() => void submit(() => store.decideReview(record().itemID, { kind: "recovery", choice: "stop" }))}>Stop</PhoneButton>
      </div>
    </>}</Show>
    <Show when={working()}><PhoneNotice>Sending your decision…</PhoneNotice></Show>
    <Show when={!valid() || held() || notice() || currentMutation()?.detail}>
      <PhoneNotice error>{held() || currentMutation()?.detail || notice() || "The target changed or another decision must be settled first. Check pending requests."}</PhoneNotice>
      <PhoneButton tone="secondary" disabled={!detail.online()} onClick={() => void store.reloadReview()}>Check requests</PhoneButton>
    </Show>
  </div>
}

function outcome(row: GuardrailDecisionView) {
  if (row.closed) return `${row.closed} · did not run`
  return row.reply === "reject" ? "Rejected" : row.reply === "once" ? "Approved once" : "Approved for Session family"
}

function History(props: PhoneProps) {
  const detail = useDetail(props)
  const [filter, change] = createSignal<DecisionHistoryFilter>("all")
  const all = createMemo(() => detail.view()?.guardrailDecisions?.filter(item => item.sessionID === detail.view()?.id))
  const rows = createMemo(() => filterDecisionHistory(all() ?? [], filter()))
  const selected = createMemo(() => all()?.find(row => row.requestID === props.target.itemID && row.sessionID === props.target.sessionID && String(row.created) === props.target.revision))
  return <Show when={props.id === "settled"} fallback={<>
    <Pick title="Decision maker" value={filter()} options={[{ id: "all", label: "All" }, { id: "automatic", label: "Automatic" }, { id: "manual", label: "Manual" }]} onChange={change}/>
    <For each={rows()} fallback={<PhoneNotice>{all() ? "No matching guardrail decisions." : "No guardrail history reported for this Session."}</PhoneNotice>}>{row => <PhoneRow title={row.ruleIDs?.join(", ") || "Guardrail decision"} detail={dateLabel(row.created)} value={outcome(row)} icon="shield" onClick={() => props.go("settled", { sessionID: row.sessionID, itemID: row.requestID, revision: String(row.created) })}/>}</For>
    <PhoneRow title="Pending decisions" icon="list" onClick={() => props.go("reviews")}/>
  </>}>
    <Show when={selected()} fallback={<PhoneNotice>Choose a recorded decision to read its receipt.</PhoneNotice>}>{row => <>
      <PhoneRow title="Scope" value={row().reply === "always" && !row().closed ? "Session family" : "This request"}/>
      <PhoneRow title="Status" value={outcome(row())} detail={dateLabel(row().created)}/>
      <PhoneRow title="Decision maker" value={row().decidedBy ?? "Not recorded"}/>
      <article class="pd-fact"><strong>Request</strong>{row().requestID}</article>
      <Show when={row().source}>{source => { const origin = source(); return origin.type === "tool"
        ? <PhoneRow title="Source" detail={origin.callID} icon="code" onClick={() => props.go("tool", { sessionID: row().sessionID, messageID: origin.messageID, callID: origin.callID })}/>
        : <article class="pd-fact"><strong>External invocation</strong>{origin.invocationID}</article> }}</Show>
      <DecisionProvenance provenance={row()}/>
    </>}</Show>
    <PhoneRow title="Back to decisions" icon="arrow-left" onClick={() => props.go("decisions")}/>
  </Show>
}

const categories = { permissions: "Permissions", guardrails: "Guardrails", answers: "Answers" } as const
function Autonomy(props: PhoneProps) {
  const detail = useDetail(props)
  const store = detail.remote.store
  const policy = () => detail.view()?.autonomy
  const mutation = () => detail.state().mutations.findLast(entry => entry.kind === "autonomy" && entry.sessionID === detail.session()?.id && entry.operation === "session.autonomy.set")
  const readOnly = () => !detail.current() || !!policy()?.effectivePending || !!detail.session()?.parentID || !policy()?.effective || mutation()?.state === "sending" || mutation()?.state === "unknown"
  const [change, setChange] = createSignal<{ revision: string; label: string; apply: () => Promise<boolean> }>()
  const revision = () => JSON.stringify([detail.scope(), policy()?.revision, policy()?.effective])
  const propose = (label: string, apply: () => Promise<boolean>) => { if (!readOnly()) setChange({ label, revision: revision(), apply }) }
  const mode = (key: AutonomyCategory, value: AutonomyMode) => propose(`${categories[key]}: ${approvalWord(value)}`, () => store.setAutonomous({ [key]: value }))
  const execute = (next: ExecutionMode) => propose(`Execution: ${executionModeWord(next)}`, () => store.setExecution(next))
  const apply = async () => {
    const selected = change()
    if (!selected || readOnly() || selected.revision !== revision()) return
    const owns = detail.ticket()
    setChange(undefined)
    const ok = await selected.apply()
    if (owns()) props.notify(ok ? "Session settings saved." : mutation()?.detail ?? "Settings not confirmed. Check the latest values.", !ok)
  }
  return <>
    <Show when={policy()} fallback={<PhoneNotice>Session policy has not been reported.</PhoneNotice>}>{value => <>
      <For each={autonomyCategories}>{key => <>
        <Pick title={categories[key]} disabled={readOnly()} value={value()[key]} options={autonomyModes.map(id => ({ id, label: approvalWord(id) }))} onChange={(next: AutonomyMode) => mode(key, next)}/>
        <Show when={value().effective}>{effective => <Show when={effective()[key] !== value()[key] || effective().inherited[key]}><p class="pd-detail">Effective: {approvalWord(effective()[key])} · {effective().inherited[key] ?? "Session"}</p></Show>}</Show>
      </>}</For>
      <Show when={value().effective}>{effective => <>
        <Pick title="Execution" value={effective().execution} disabled={readOnly()} options={executionModes.map(id => ({ id, label: executionModeWord(id) }))} onChange={execute}/>
        <SwitchRow title="Defer reviews" value={effective().deferred} disabled={readOnly()} onChange={next => propose(next ? "Defer new reviews" : "Stop deferring reviews", () => store.setDefer(next))}/>
        <Show when={!effective().guardrailsEnabled}><PhoneNotice>Guardrails are disabled on this machine.</PhoneNotice></Show>
      </>}</Show>
      <Show when={readOnly()}><PhoneNotice>{mutation()?.detail ?? (detail.session()?.parentID ? "These settings are inherited. Open the parent Session to make changes." : "Waiting for the current Session policy.")}</PhoneNotice></Show>
      <Show when={change()}>{candidate => <div class="pd-stack">
        <p class="pd-prose">{candidate().label} · {detail.session()?.title}. Other settings and configured denies stay unchanged.</p>
        <PhoneButton tone="secondary" onClick={() => setChange(undefined)}>Cancel</PhoneButton>
        <PhoneButton disabled={readOnly() || candidate().revision !== revision()} onClick={() => void apply()}>Apply to this Session</PhoneButton>
      </div>}</Show>
    </>}</Show>
    <PhoneRow title="Pending decisions" icon="shield" tone="warning" onClick={() => props.go("reviews")}/>
  </>
}

export function Decisions(props: PhoneProps) {
  const detail = useDetail(props)
  const entries = createMemo(() => phoneDecisions(detail.view(), detail.state().team))
  const selected = createMemo(() => {
    const target = props.target
    const owner = detail.view()?.id
    if (!owner || !target.itemID || target.sessionID !== owner) return undefined
    return entries().find(row => row.key === target.itemID && String(row.created) === target.revision && (!target.taskID || requester(row, owner) === target.taskID) && route(row) === props.id)
  })
  const filtered = createMemo(() => entries().filter(entry => props.id === "reviews" ? props.target.screen !== 93 || entry.kind === "recovery" : route(entry) === props.id))
  const failed = () => detail.view()?.requestsStatus === "error" || detail.view()?.review?.status === "error"
  return <Show when={detail.view()} fallback={<NeedChat phone={props} reason="Open the chat that owns the request to check its latest decisions."/>}>
    <Switch fallback={<>
      <Show when={props.target.itemID}><PhoneNotice>This request is no longer pending or its revision changed. Nothing else was selected.</PhoneNotice></Show>
      <Show when={props.id !== "reviews"}><PhoneSection title="Choose a request"/></Show>
      <Show when={!detail.current()}><PhoneNotice>Reconnecting. These decisions can’t be changed until the Session is current.</PhoneNotice></Show>
      <Show when={failed()}><PhoneNotice error>Could not refresh requests. Check the machine connection.</PhoneNotice></Show>
      <Show when={detail.view()?.review?.status === "unsupported"}><PhoneNotice>Update YCoding on this machine to view deferred reviews.</PhoneNotice></Show>
      <Show when={filtered().length} fallback={<PhoneNotice>{detail.view()?.requestsStatus === "ready" && detail.view()?.review?.status === "ready" ? "No matching decisions pending." : "No confirmed requests to display."}</PhoneNotice>}>
        <PendingRows phone={props} items={filtered()} sessionID={detail.view()!.id}/>
      </Show>
      <Show when={props.id !== "reviews"}><PhoneRow title="All pending decisions" icon="shield" onClick={() => props.go("reviews")}/></Show>
      <PhoneRow title="Decision history" icon="history" onClick={() => props.go("decisions")}/>
      <PhoneRow title="Refresh requests" icon="refresh" disabled={!detail.online()} onClick={() => void detail.remote.store.reloadReview()}/>
      <PhoneRow title="Skill conflicts" icon="list" onClick={() => props.go("sessionSkills", { sessionID: detail.session()?.id })}/>
    </>}>
      <Match when={props.id === "autonomy"}><Autonomy {...props}/></Match>
      <Match when={props.id === "decisions" || props.id === "settled"}><History {...props}/></Match>
      <Match when={selected()}>{entry => <Decision phone={props} decision={entry()} entries={entries}/>}</Match>
    </Switch>
  </Show>
}
