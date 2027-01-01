import { validSessionForkMessageID } from "@ycoding-ai/remote"
import { createEffect, createMemo, createSignal, For, onCleanup, Show, type JSX, type Signal } from "solid-js"
import { appUpdate } from "../../../pwa/update"
import { messagePart } from "../../history-window"
import { describeOutcome } from "../../outcome"
import { readProjectedMessage, readSnapshot, type RemoteMessageView, type ReplyRating } from "../../projection"
import type { RemoteStore } from "../../store"
import type { RemoteRequestOutcome } from "../../transport"
import { boundPlacement, recordedPrompt } from "../../view-model"
import { SentContext } from "../conversation"
import { ratingAfter, showsReactions } from "../reply-reactions"
import { SharedCopyButton } from "../shared-workspace"
import { isManagedSubagent, readableSessionTitle } from "../team-model"
import { PhoneIcon, PhoneNotice, PhoneRow } from "./controls"
import type { PanelProps, PhoneDesk } from "./desk"
import { undoPromptID } from "./details/changes"
import { Confirm, dateLabel } from "./details/shared"
import { visibleMessageText } from "./sessions"
import "./message-actions.css"

type Prompt = Extract<RemoteMessageView, { kind: "user" }>
type Review = { kind: "delete" | "regenerate"; prompt: Prompt; title: string; revision: string; paths: readonly string[] }
type Action = { kind: "rate"; rating?: ReplyRating } | { kind: "delete" } | { kind: "regenerate"; promptID: string }
type Report = { action: Action; state: "sending" | "reported" | "unknown" | "failed" | "refused" | "checking" | "checked"; text: string }
const reports = new WeakMap<RemoteStore, Signal<ReadonlyMap<string, Report>>>()
const names = { delete: "Delete message", regenerate: "Regenerate reply", rate: "Rate reply" }
const changed = "The conversation changed. Close this sheet and review the message again."
const queued = "Finish or withdraw pending prompts before regenerating."
const reportLimit = 128
const record = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)

function admitted(value: unknown, sessionID: string, promptID: string) {
  const receipt = record(value) && value.data
  return record(receipt) && receipt.sessionID === sessionID && receipt.type === "user" && receipt.delivery === "steer" &&
    typeof receipt.admittedSeq === "number" && Number.isSafeInteger(receipt.admittedSeq) && receipt.admittedSeq >= 0 &&
    typeof receipt.timeCreated === "number" && Number.isFinite(receipt.timeCreated) &&
    typeof receipt.id === "string" && receipt.id !== promptID && validSessionForkMessageID(receipt.id)
}

const unsettled = (item: Report) => item.state === "sending" || item.state === "checking" || item.state === "unknown" || item.state === "reported"
const awaitingResult = (item: Report) => item.state !== "reported" && unsettled(item)

function useMessage(desk: PhoneDesk, messageID: string, currentSheet?: () => boolean) {
  const store = desk.store
  let reading: AbortController | undefined
  onCleanup(() => reading?.abort())
  const ledger = reports.get(store) ?? createSignal<ReadonlyMap<string, Report>>(new Map())
  reports.set(store, ledger)
  const [read, write] = ledger
  const key = createMemo(() => JSON.stringify([desk.account(), desk.device(), desk.owner(), messageID]))
  const report = createMemo(() => read().get(key()))
  const held = () => { const item = report(); return !!item && unsettled(item) }
  const full = () => !report() && read().size >= reportLimit && [...read().values()].every(awaitingResult)
  const pending = () => report()?.state === "sending" || report()?.state === "checking"
  const view = desk.view
  const history = () => desk.state().history
  const row = createMemo(() => view()?.messages.find(item => item.id === messageID))
  const available = () => {
    const session = desk.session()
    const current = view()
    return (!currentSheet || currentSheet()) && !!desk.account() && !!desk.device() && desk.verified() && !!session && !session.archived && !session.removed &&
      !desk.state().deletedSessionIDs?.includes(session.id) && !!current && !current.archived && !current.removed && !current.incomplete &&
      boundPlacement(session.scope, current.scope) && history()?.status !== "stale" && !!current.sourceEpoch && validSessionForkMessageID(messageID)
  }
  const running = () => {
    const current = view()
    if (!current || current.status === "running") return true
    const last = current.messages.findLast(item => item.kind === "assistant")
    if (last?.kind === "assistant" && (last.completed === undefined || last.retry || last.parts.some(part => part.live))) return true
    return current.executionObserved !== "settled" && (desk.state().sessionStatus?.running.has(current.id) ?? desk.session()?.running === true)
  }
  const reply = createMemo(() => {
    const item = row()
    const current = view()
    if (!current || item?.kind !== "assistant" || item.shortened || item.completed === undefined || item.retry || item.parts.some(part => part.live)) return undefined
    const messages = current.messages.filter(entry => entry.kind !== "user" || entry.state !== "pending")
    const gap = history()?.gap?.after
    for (let index = messages.indexOf(item); index >= 0 && index < messages.length; index++) {
      if (messages[index]!.id === gap || messages[index + 1]?.kind === "oversized") return undefined
      if (messages[index + 1]?.kind === "user") break
    }
    return showsReactions(messages, messageID, running()) ? item : undefined
  })
  const latest = () => !!reply() && !isManagedSubagent(desk.session()) && view()?.messages.findLast(item => item.kind === "assistant")?.id === messageID
  const original = () => {
    const current = view()
    if (!current) return undefined
    const id = undoPromptID(current, messageID, history()?.gap?.after)
    const prompt = current.messages.find(item => item.id === id)
    return prompt?.kind === "user" ? prompt : undefined
  }
  const reason = () => {
    if (!available()) return "Reconnect to verify this conversation."
    if (!latest()) return "Only the latest settled reply can be regenerated."
    if (running()) return "Wait for this chat to finish before regenerating."
    if (view()?.revert) return "Review the current undo before regenerating."
    if (history()?.status === "loading") return "Checking the conversation…"
    if (view()?.messages.some(item => item.kind === "user" && item.state === "pending" || item.kind === "synthetic" && item.pending) ||
      desk.state().mutations.some(item => item.sessionID === desk.owner() && (item.kind === "prompt" || item.kind === "command")) ||
      desk.memory.submitting().has(desk.key())) return queued
    const current = view()
    const prompt = original()
    if (!current || !prompt || current.watermark === undefined) return "Load the original prompt in Focus before regenerating."
    const later = current.messages.slice(current.messages.indexOf(prompt) + 1)
    if (later.some(item => item.kind === "user")) return "A newer prompt follows this reply."
    if (later.some(item => item.id === history()?.gap?.after || item.kind === "oversized" || item.kind === "assistant" && item.shortened && !item.snapshotFiles))
      return "Load the rest of this turn in Focus before regenerating."
    return undefined
  }
  const update = (subject: string, result?: Report) => write(previous => {
    const next = new Map(previous)
    next.delete(subject)
    if (result) next.set(subject, result)
    if (next.size > reportLimit) {
      const old = [...next].find(([, entry]) => !awaitingResult(entry))
      if (old) next.delete(old[0])
    }
    return next
  })
  createEffect(() => {
    const item = report()
    if (item?.state !== "reported" || !available()) return
    const current = row()
    if (!current || item.action.kind === "rate" && current.kind === "assistant" && current.rating === item.action.rating) update(key())
  })
  const send = async (action: Action, valid: () => boolean) => {
    const scope = desk.remote.scope()
    const sessionID = desk.owner()
    if (!sessionID || !scope || !available() || held() || full() || !valid() || document.hidden) return
    const subject = key()
    const ticket = desk.ticket()
    const fence = store.selectionFence()
    const epoch = view()?.sourceEpoch
    const owns = () => ticket() && subject === key() && fence === store.selectionFence() && view()?.sourceEpoch === epoch
    const pending: Report = { action, state: "sending", text: action.kind === "rate" ? "Saving rating…" : action.kind === "delete" ? "Deleting message…" : "Checking the conversation…" }
    update(subject, pending)
    const release = appUpdate.holdWhile(() => true)
    const dispatch = async (): Promise<RemoteRequestOutcome | undefined> => {
      if (action.kind === "regenerate") {
        reading = new AbortController()
        const request = { sessionID, timeoutMs: 10_000, signal: reading.signal }
        const [queue, head] = await Promise.all([
          store.link.request(scope, "session.pending.list", request).catch(() => undefined),
          store.link.request(scope, "session.snapshot", { ...request, hydrateLive: false,
            input: { around: action.promptID, limit: 1, maxBytes: 4 * 1024 * 1024 } }).catch(() => undefined),
        ])
        if (request.signal.aborted || !owns()) { update(subject); return undefined }
        const prompts = queue?.status === "ok" && record(queue.value) && Array.isArray(queue.value.data) ? queue.value.data : undefined
        const snapshot = head?.status === "ok" && record(head.value) ? readSnapshot(head.value.data) : undefined
        const prompt = snapshot?.messages[0]
        const problem = !queue || !head ? "Could not verify the conversation. Check the connection and try again."
          : queue.status !== "ok" ? describeOutcome(queue, "Pending prompts")
          : head.status !== "ok" ? describeOutcome(head, "Conversation check")
          : !prompts ? "The machine did not return the pending prompts."
          : prompts.length ? queued
          : !snapshot || snapshot.sessionID !== sessionID || snapshot.watermarkSessionID !== sessionID || snapshot.sourceEpoch !== epoch ||
            snapshot.watermark !== view()?.watermark || snapshot.title !== desk.session()?.title || snapshot.archived || snapshot.removed ||
            snapshot.scope !== "bound" || snapshot.revert || snapshot.parentID !== desk.session()?.parentID || prompt?.kind !== "user" ||
            prompt.id !== action.promptID || prompt.text !== original()?.text ||
            !available() || !valid() || document.hidden ? changed : undefined
        if (problem) { update(subject, { action, state: "failed", text: problem }); return undefined }
        return store.link.request(scope, "session.regenerate", { sessionID, input: { messageID }, timeoutMs: 60_000 })
      }
      if (action.kind === "delete") return store.link.request(scope, "session.message.delete", { sessionID, input: { messageID } })
      return store.link.request(scope, "session.message.rate", { sessionID, input: action.rating ? { messageID, rating: action.rating } : { messageID } })
    }
    const outcome = await dispatch().catch(() => undefined).finally(release)
    if (read().get(subject) !== pending) return
    const state = store.state()
    const current = state.view
    const sameSubject = current?.id === sessionID && current.sourceEpoch === epoch &&
      subject === JSON.stringify([state.owner?.id, state.activeDeviceID, state.activeSessionID, messageID])
    if (!sameSubject || scope.generation !== state.generation || store.selectionFence() !== fence) {
      update(subject, { action, state: "unknown", text: "The connection or conversation changed. Check this message before trying again." })
      return
    }
    if (outcome?.status === "failed" && outcome.error.code !== "outcome_unknown" || outcome?.status === "unavailable" && outcome.reason !== "cancelled" && outcome.reason !== "connection-changed") {
      const text = outcome.status === "failed" ? outcome.error.message : describeOutcome(outcome, names[action.kind])
      const denied = action.kind === "delete" && outcome.status === "failed" && ["message_read", "message_not_owned", "not_found"].includes(outcome.error.code)
      update(subject, { action, state: denied ? "refused" : "failed", text })
    } else if (outcome?.status !== "ok" || action.kind === "regenerate" && !admitted(outcome.value, sessionID, action.promptID)) {
      const reason = outcome && outcome.status !== "ok" ? describeOutcome(outcome, names[action.kind]) : `${names[action.kind]} was not confirmed.`
      update(subject, { action, state: "unknown", text: `${reason} Check the message before trying again.` })
    } else {
      const target = current.messages.find(item => item.id === messageID)
      const confirmed = !target || action.kind === "rate" && target.kind === "assistant" && target.rating === action.rating
      update(subject, confirmed ? undefined : { action, state: "reported", text: "Accepted. Waiting for the conversation to update…" })
    }
    if (!owns() || action.kind === "rate") return
    const result = read().get(subject)
    if (result?.state === "unknown" && !view()?.messages.some(item => item.id === messageID)) desk.nav.notify(result.text, true)
    if (desk.nav.sheet()?.id === "message" && desk.nav.sheet()?.target.messageID === messageID) desk.nav.back()
  }
  const check = async () => {
    const intent = report()
    const scope = desk.remote.scope()
    const sessionID = desk.owner()
    if (!intent || !held() || pending() || !sessionID || !scope || !available() || document.hidden) return undefined
    const subject = key()
    const fence = store.selectionFence()
    const epoch = view()?.sourceEpoch
    const checking: Report = { ...intent, state: "checking", text: "Checking the message…" }
    update(subject, checking)
    reading = new AbortController()
    const signal = reading.signal
    const current = () => !signal.aborted && subject === key() && scope.generation === desk.generation() && fence === store.selectionFence() && epoch === view()?.sourceEpoch && available()
    const result = await store.link.request(scope, "session.message", { sessionID, signal, timeoutMs: 10_000, input: { messageID, maxBytes: 4 * 1024 * 1024, limit: messagePart }, httpBulk: { deviceID: scope.deviceID } }).catch(() => undefined)
    if (!current()) return update(subject, intent)
    const missing = result?.status === "failed" && result.error.code === "not_found"
    const found = result?.status === "ok" && record(result.value) && !result.value.slice ? readProjectedMessage(result.value.data) : undefined
    if (!missing && (!found || found.id !== messageID || found.kind !== row()?.kind)) {
      const text = result && result.status !== "ok" ? describeOutcome(result, "Message check") : "The machine did not return this message. Check again."
      return update(subject, { ...intent, state: "unknown", text })
    }
    const loaded = await store.reloadMessages().then(() => true, () => false)
    if (missing && loaded && store.state().view?.id === sessionID && fence === store.selectionFence() &&
      epoch === store.state().view?.sourceEpoch && !store.state().view?.messages.some(item => item.id === messageID)) return update(subject)
    if (!current()) return update(subject, intent)
    const cause = desk.state().live?.cause
    if (!loaded || cause) return update(subject, { ...intent, state: "unknown", text: cause?.message ?? "Could not reload the conversation. Check again." })
    const latest = view()?.messages.find(item => item.id === messageID)
    if (found?.kind === "assistant" && latest?.kind === "assistant" && !found.shortened && !latest.shortened && found.rating === latest.rating && found.completed !== undefined && latest.completed !== undefined && !found.retry && !latest.retry)
      return update(subject, { ...intent, state: "checked", text: intent.action.kind === "rate" ? "Showing the current rating." : "This reply is still in the conversation. Review it before regenerating." })
    if (found?.kind === "user" && latest?.kind === "user" && found.state === latest.state && found.owned === latest.owned && found.text === latest.text)
      return update(subject, { ...intent, state: "checked", text: "The message is still in the conversation." })
    return update(subject, { ...intent, state: "unknown", text: "The conversation changed during the check. Check again." })
  }
  return { row, report, pending, held, full, available, reply, latest, reason, original, send, check }
}

type Message = ReturnType<typeof useMessage>

function Result(props: { message: Message }) {
  const action = props.message
  return <Show when={action.report()}>{report => <div class="phone-message__result" data-copy-skip>
    <PhoneNotice error={report().state === "failed" || report().state === "unknown" || report().state === "refused"}>{report().text}</PhoneNotice>
    <Show when={action.held() && !action.pending()}><PhoneRow title="Check message" icon="refresh" disabled={!action.available()} onClick={() => void action.check()}/></Show>
  </div>}</Show>
}

export function PromptResult(props: { desk: PhoneDesk; messageID: string }) {
  return <Result message={useMessage(props.desk, props.messageID)}/>
}

function Reactions(props: { message: Message; sheet?: boolean; onReview: (button: EventTarget | null) => void }) {
  const message = props.message
  const disabled = () => !message.available() || message.held() || message.full()
  const rate = (rating: ReplyRating) => {
    const reply = message.reply()
    if (!reply || disabled()) return
    void message.send({ kind: "rate", rating: ratingAfter(reply.rating, rating) }, () => message.reply() === reply)
  }
  const thumb = (rating: ReplyRating, label: string) => {
    const pressed = () => message.reply()?.rating === rating
    const icon = rating === "up" ? "thumbs-up" : "thumbs-down"
    return props.sheet ? <PhoneRow title={label} icon={icon} pressed={pressed()} value={pressed() ? "Selected" : undefined} valueTone="accent" disabled={disabled()} onClick={() => rate(rating)}/>
      : <button type="button" class="reply-reactions__button" aria-label={label} aria-pressed={pressed()} disabled={disabled()} onClick={() => rate(rating)}><PhoneIcon name={icon} size={16}/></button>
  }
  const buttons = () => <>
    {thumb("up", "Good reply")}{thumb("down", "Bad reply")}
    <Show when={message.latest()}>
      <Show when={props.sheet} fallback={<button type="button" class="reply-reactions__button" aria-label="Regenerate reply" aria-haspopup="dialog" aria-description={message.reason()} disabled={disabled() || !!message.reason()} onClick={event => props.onReview(event.currentTarget)}><PhoneIcon name="refresh" size={16}/></button>}>
        <PhoneRow title="Regenerate reply" value="Review" icon="refresh" disabled={disabled() || !!message.reason()} onClick={event => props.onReview(event.currentTarget)}/>
        <Show when={message.reason()}>{reason => <PhoneNotice>{reason()}</PhoneNotice>}</Show>
      </Show>
    </Show>
  </>
  return <Show when={message.reply()}>{reply => props.sheet ? buttons() : <div class="phone-reply__actions" data-copy-skip>
    <div class="reply-reactions" role="group" aria-label="Reply reactions" aria-busy={message.pending()}>{buttons()}</div>
    <Show when={visibleMessageText(reply()) || reply().error?.trim()}>{text => <SharedCopyButton text={text()}/>}</Show>
  </div>}</Show>
}

export function ReplyFooter(props: { desk: PhoneDesk; messageID: string }) {
  const desk = props.desk
  const action = useMessage(desk, props.messageID)
  return <>
    <Reactions message={action} onReview={() => {
      if (!action.reason() && !action.held()) desk.nav.showSheet("message", { sessionID: desk.owner(), messageID: props.messageID, revision: desk.view()?.sourceEpoch, itemID: "regenerate" })
    }}/>
    <Result message={action}/>
  </>
}

export function MessageChoices(props: { phone: PanelProps; messageID: string; children: JSX.Element }) {
  const phone = props.phone
  const desk = phone.desk
  const id = props.messageID
  const direct = phone.target.itemID === "regenerate"
  const opened = desk.ticket()
  const fence = desk.store.selectionFence()
  const epoch = desk.view()?.sourceEpoch
  const message = useMessage(desk, id, () => opened() && fence === desk.store.selectionFence() && epoch === desk.view()?.sourceEpoch && phone.target.messageID === id)
  const initial = message.row()
  const deletable = () => {
    const row = message.row()
    return initial?.kind === "user" && initial.owned && initial.state === "promoted" && row?.kind === "user" && row.owned &&
      row.state !== "pending" && row.created === initial.created && row.text === initial.text && !isManagedSubagent(desk.session()) &&
      message.report()?.state !== "refused" && !desk.state().mutations.some(item => item.id === id && item.sessionID === desk.owner())
  }
  const proposal = (kind: Review["kind"]): Review | undefined => {
    const view = desk.view()
    const session = desk.session()
    if (!view || !session || !message.available() || view.revert) return undefined
    const regenerate = kind === "regenerate"
    if (regenerate ? message.reason() : !deletable()) return undefined
    const prompt = regenerate ? message.original() : message.row()
    if (prompt?.kind !== "user") return undefined
    const later = regenerate ? view.messages.slice(view.messages.indexOf(prompt) + 1) : []
    const paths = [...new Set(later.flatMap(item => item.kind === "assistant" ? item.snapshotFiles ?? [] : []))]
    const title = readableSessionTitle(session.title)
    const revision = JSON.stringify([desk.scope(), session.scope, session.directory, session.workspaceID, session.projectID, session.parentID, session.title,
      id, prompt.id, prompt.created, prompt.editRevision, prompt.attachments, regenerate && [view.watermark, view.model, view.agent, paths]])
    return { kind, title, prompt, revision, paths }
  }
  const [review, select] = createSignal(direct ? proposal("regenerate") : undefined)
  const [missing, setMissing] = createSignal(direct && !review())
  const [stale, invalidate] = createSignal(false)
  let opener: HTMLElement | undefined
  const start = (kind: Review["kind"], button: EventTarget | null) => {
    if (message.held() || message.full() || !(button instanceof HTMLElement)) return
    opener = button
    const item = proposal(kind)
    invalidate(false)
    setMissing(!item)
    select(item)
  }
  const current = (item: Review) => {
    if (stale()) return false
    const next = proposal(item.kind)
    return next?.revision === item.revision && next.prompt.text === item.prompt.text
  }
  createEffect(() => {
    const item = review()
    if (item && !current(item)) invalidate(true)
  })
  const cancel = () => {
    if (direct) return phone.back()
    select(undefined)
    queueMicrotask(() => {
      if (!opened() || review()) return
      opener?.focus({ preventScroll: true })
      opener?.scrollIntoView({ block: "nearest", behavior: "instant" })
    })
  }
  const submit = (item: Review) => {
    if (!current(item) || message.held() || message.full()) return
    const action = item.kind === "delete" ? { kind: "delete" as const } : { kind: "regenerate" as const, promptID: item.prompt.id }
    void message.send(action, () => item === review() && current(item))
  }
  return <>
    <div class="phone-message__choices" hidden={!!review()} inert={!!review()}>
      {props.children}
      <Reactions message={message} sheet onReview={button => start("regenerate", button)}/>
      <Show when={deletable()}>
        <PhoneRow title="Delete" value="Review" icon="trash" tone="danger" disabled={!message.available() || message.held() || message.full() || !!desk.view()?.revert} onClick={event => start("delete", event.currentTarget)}/>
        <Show when={desk.view()?.revert}><PhoneNotice>Review the current undo before deleting a message.</PhoneNotice></Show>
      </Show>
      <Show when={missing()}><PhoneNotice error>{changed}</PhoneNotice></Show>
    </div>
    <Show when={review()}>{item => <Confirm title={`${item().kind === "delete" ? "Delete message" : "Regenerate reply"} · ${item().title}`}
      submit={item().kind === "delete" ? "Delete message" : "Regenerate"} disabled={!current(item()) || message.held() || message.full()} busy={message.pending()}
      onCancel={cancel} onConfirm={() => submit(item())}>
      <div class="phone-message__review">
        <Show when={recordedPrompt(item().prompt.text)}>{prompt => <><p>{prompt().text}</p><SentContext references={prompt().references}/></>}</Show>
        <For each={item().prompt.attachments}>{file => <p>{file.name}</p>}</For>
        <p class="pd-detail">{dateLabel(item().prompt.created)} · {item().prompt.id}</p>
        <Show when={item().kind === "regenerate"} fallback={<p>This permanently removes only this message if YCoding has not read it.</p>}>
          <p>This replaces the prompt and all later messages. Running the prompt again may use your provider quota.</p>
          <p>YCoding tries to restore files to their state before this prompt. If no snapshot is available, only the conversation changes.</p>
          <For each={item().paths}>{path => <p>{path}</p>}</For>
        </Show>
      </div>
      <Show when={!message.pending() && !current(item())}><PhoneNotice error>{changed}</PhoneNotice></Show>
    </Confirm>}</Show>
    <Show when={message.full()}><PhoneNotice error>Check the outstanding message actions before sending another.</PhoneNotice></Show>
    <Result message={message}/>
  </>
}
