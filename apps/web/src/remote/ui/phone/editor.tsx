import { createEffect, createMemo, createSignal, onCleanup, onMount, Show, type JSX } from "solid-js"
import { useRemote } from "../../context"
import { dotSteerDisplay, generationSpeedDisplay, reviewItemsInScope, type SessionView } from "../../projection"
import { childQuestionBlocked, promptReceipt } from "../../view-model"
import { activityDescription } from "../status-footer-model"
import { SubagentBar } from "../subagent-bar"
import { canAnswerSubagent, readableSessionTitle, siblingTargets } from "../team-model"
import type { PhoneDesk } from "./desk"
import { activityRail } from "./details/display"
import { PhoneIcon } from "./controls"
import type { PhoneNavigation, PhonePage } from "./navigation"

export type PhoneComposerOptions = {
  readonly nav: PhoneNavigation
  readonly sessionID?: string
  readonly run?: string
  readonly disconnected?: boolean
  readonly retry?: string
  readonly interruptible?: boolean
  readonly disabledReason?: string
}

export function PhoneSubagentBar(props: { readonly desk: PhoneDesk }) {
  const desk = props.desk
  const parent = () => desk.session()?.parentID
  const team = createMemo(() => {
    const data = desk.state().team
    return data?.rootID === parent() ? data : undefined
  })
  const siblings = createMemo(() => team()?.tasks.filter(row => desk.visible(row.sessionID)) ?? [])
  const task = createMemo(() => siblings().find(item => item.sessionID === desk.session()?.id))
  const adjacent = createMemo(() => siblingTargets(siblings(), desk.session()?.id ?? ""))
  const question = createMemo(() => {
    const row = task()
    return row && canAnswerSubagent(row, desk.view()?.review?.items) ? row.question : undefined
  })
  const open = (id?: string) => { if (id) desk.nav.openSession(id) }
  createEffect(() => {
    if (desk.online() && team()?.status === "ready" && task() && task()?.tokens === undefined) void desk.store.loadSelectedSubagentEconomics()
  })
  return <SubagentBar sessionID={desk.session()?.id ?? ""} parentTitle={desk.row(parent()) ? readableSessionTitle(desk.row(parent())?.title) : "Main session"}
    agent={desk.session()?.agent ?? task()?.agent} description={readableSessionTitle(task()?.description ?? desk.session()?.title)}
    status={task()?.state} modelLabel={desk.session()?.modelLabel ?? task()?.modelLabel}
    economics={{ speed: generationSpeedDisplay(desk.view(), desk.view()?.model), accounting: task()?.accounting, accountingUnavailable: task()?.accountingUnavailable,
      accountingUnsupported: team()?.accountingUnsupported, cacheHitRatio: task()?.cacheHitRatio, cacheRead: task()?.cacheRead, cacheWrite: task()?.cacheWrite,
      contextTotal: task()?.contextTotal, contextLimit: task()?.contextLimit }}
    previousID={adjacent().previous} nextID={adjacent().next} onMain={() => open(parent())} onPrevious={() => open(adjacent().previous)} onNext={() => open(adjacent().next)}
    question={question()} answerBlocked={!desk.verified() || childQuestionBlocked(desk.view(), desk.session()?.id)}
    onAnswer={(id, text) => desk.store.answerSubagent(desk.session()?.id ?? "", id, text)}/>
}

type PromptSpace = { readonly key: string; activity?: number; run?: number }
const promptSpace = new WeakMap<PhonePage, PromptSpace>()

export function PromptSlot(props: { readonly nav: PhoneNavigation; readonly view?: SessionView; readonly kind: "activity" | "run"; readonly children: JSX.Element }) {
  const prompt = createMemo(() => {
    const view = props.view
    if (!view) return undefined
    const latest = view.messages.findLast(item => item.kind === "user" ? item.state !== "pending" : item.kind === "synthetic" && !item.pending && dotSteerDisplay(item) !== undefined)
    return latest && `${view.id}\0${latest.id}`
  })
  const [height, setHeight] = createSignal<number>()
  let slot: HTMLDivElement | undefined
  createEffect(() => {
    const page = props.nav.page()
    const key = prompt()
    const element = slot
    if (!element || page.id !== "focus" || !key) {
      setHeight(undefined)
      return
    }
    const previous = promptSpace.get(page)
    const space: PromptSpace = previous?.key === key ? previous : { key }
    promptSpace.set(page, space)
    const kind = props.kind
    setHeight(space[kind])
    const observer = new ResizeObserver(([entry]) => {
      const size = entry?.contentRect.height
      if (!size || size <= (space[kind] ?? 0) || !element.querySelector(kind === "run" ? ".phone-compose__run" : ".transcript-activity__live")) return
      space[kind] = size
      setHeight(size)
    })
    observer.observe(element)
    onCleanup(() => observer.disconnect())
  })
  return <div ref={slot} class={`phone-${props.kind}-slot`} data-reserved={height() ? "" : undefined} style={{ "min-block-size": height() ? `${height()}px` : undefined }}>{props.children}</div>
}

export function PhoneEditor(props: {
  readonly options: PhoneComposerOptions
  readonly tray: JSX.Element
  readonly field: JSX.Element
  readonly feedback: JSX.Element
  readonly bind: (node: HTMLDivElement) => void
  readonly filled: boolean
  readonly blocked: boolean
  readonly pending: boolean
  readonly disabled?: boolean
  readonly submit: () => void
  readonly delivery: "queue" | "steer"
  readonly adjust: () => void
}) {
  const nav = props.options.nav
  const remote = useRemote()
  const target = () => ({ sessionID: props.options.sessionID })
  const view = createMemo(() => {
    const selected = remote.state().view
    return selected?.id === props.options.sessionID ? selected : undefined
  })
  const inspectingRun = () => nav.sheet()?.id === "run" && nav.opener()?.matches(".phone-compose__run")
  const activity = createMemo(() => {
    const team = remote.state().team
    return activityDescription(team?.rootID === props.options.sessionID ? team : undefined)
  })
  const reviews = createMemo(() => {
    const selected = view()
    return selected ? reviewItemsInScope(selected).length : 0
  })
  const retry = createMemo(() => remote.state().mutations.find(item => item.id === props.options.retry && item.sessionID === props.options.sessionID && item.state !== "sending" && (item.kind === "prompt" || item.kind === "command")))
  const [editing, setEditing] = createSignal(false)
  const [composing, setComposing] = createSignal(false)
  const sending = () => props.filled || editing()
  let form: HTMLFormElement | undefined
  let restoring: number | undefined
  onMount(() => {
    const node = form?.querySelector<HTMLTextAreaElement>("textarea.composer__input")
    if (!node) return
    const editing = () => setEditing(true)
    const start = () => setComposing(true)
    const end = () => setComposing(false)
    const blur = () => {
      end()
      restoring = requestAnimationFrame(() => {
        restoring = undefined
        setEditing(document.activeElement === node)
      })
    }
    node.addEventListener("focus", editing)
    node.addEventListener("blur", blur)
    node.addEventListener("compositionstart", start)
    node.addEventListener("compositionend", end)
    onCleanup(() => {
      if (restoring !== undefined) cancelAnimationFrame(restoring)
      node.removeEventListener("focus", editing)
      node.removeEventListener("blur", blur)
      node.removeEventListener("compositionstart", start)
      node.removeEventListener("compositionend", end)
    })
  })
  const send = () => {
    if (composing() || props.disabled || props.pending || props.blocked || !props.filled) return
    props.submit()
  }
  return <form ref={form} class="phone-compose" aria-label="Chat composer" onSubmit={event => { event.preventDefault(); send() }}>
    <Show when={activityRail.value() && !editing()}>
      <PromptSlot nav={nav} view={view()} kind="run">
        <Show when={props.options.run || inspectingRun()}>
          <button type="button" class="phone-compose__run" aria-label="Run details" aria-description={activity()} aria-haspopup="dialog" onClick={() => nav.showSheet("run", target())}>
            <span>{props.options.run ?? (view()?.status === "idle" ? "Idle" : "Activity")}</span><strong>Run details</strong><PhoneIcon name="chevron-right" size={14}/>
          </button>
        </Show>
      </PromptSlot>
    </Show>
    <div class="phone-compose__notes">
      <Show when={reviews() > 0}><button type="button" aria-label="Review pending decisions" aria-description={String(reviews())} data-tone="warning" onClick={() => nav.go("reviews", target())}>Review {reviews()}</button></Show>
      {props.tray}
      {props.feedback}
      <Show when={props.options.disabledReason}><p role="status">{props.options.disabledReason}</p></Show>
      <Show when={retry()}>{item => <button type="button" aria-label="Review unsent prompt" aria-description={item().detail} onClick={() => nav.go("retry", { ...target(), itemID: item().id })}>
        <span role="status">{promptReceipt(undefined, undefined, item()).label} · Review unsent prompt</span>
      </button>}</Show>
      <Show when={props.delivery === "queue"}><button type="button" onClick={props.adjust}>Queue mode · Switch to Steer</button></Show>
    </div>
    <div class="phone-compose__row" ref={props.bind}>
      <button type="button" aria-label="Attach" aria-haspopup="dialog" disabled={props.disabled} onClick={() => nav.showSheet("attach", target())}><PhoneIcon name="plus" size={23}/></button>
      {props.field}
      <Show when={sending()} fallback={
        <button type="button" aria-label="Voice" onClick={() => nav.go("voice", target())}><span><PhoneIcon name="audio-lines"/></span></button>
      }>
        <button type="button" aria-label="Send" aria-busy={props.pending} disabled={props.disabled || props.blocked || !props.filled || props.pending || composing()} onPointerDown={event => event.preventDefault()} onClick={send}><span><PhoneIcon name="send"/></span></button>
      </Show>
    </div>
  </form>
}
