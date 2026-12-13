import { For, Show, createEffect, createMemo, createSignal, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { reviewItemsInScope } from "../projection"
import { FocusActivity } from "./focus-activity"
import { FocusChanges } from "./focus-changes"
import { FocusContext } from "./focus-context"
import { FocusReview } from "./focus-review"
import type { ReadingRoom } from "./reading-room"
import { processingGlowActive } from "./status-footer-model"
import "./focus-inspector.css"

const labels = ["Activity", "Review", "Running", "Changes", "Context"] as const
type Tab = typeof labels[number]

export function FocusInspector(props: { readonly room: ReadingRoom }): JSX.Element {
  const remote = useRemote()
  const state = remote.state
  const [selected, select] = createSignal<Tab>("Changes")
  const [output, showOutput] = createSignal<string>()
  const running = createMemo(() => processingGlowActive(state().view) || state().team?.tasks.some(task => task.state === "running") || state().team?.shells.some(shell => shell.status === "running"))
  const tabs = createMemo(() => labels.filter(label => label !== "Running" || running()))
  const count = createMemo(() => {
    const view = state().view
    return view?.review?.status === "ready" ? reviewItemsInScope(view).length : undefined
  })
  const openSession = (sessionID: string) => window.dispatchEvent(new CustomEvent("ycoding:open-session", { detail: { sessionID, deviceID: state().activeDeviceID } }))
  const live = () => state().live
  const notice = () => {
    if (live()?.status === "unavailable") return live()?.cause?.message ?? "Session unavailable."
    if (live()?.status === "recovering" || live()?.verified && state().connection.kind !== "connected") return ["Reconnecting · Last confirmed", live()?.cause?.message].filter(Boolean).join(" · ")
    if (state().history?.status === "error" || state().history?.status === "stale") return state().history?.error ?? "History unavailable."
    return undefined
  }
  let root: HTMLDivElement | undefined
  const activate = (tab: Tab) => {
    select(tab)
    root?.querySelector<HTMLButtonElement>(`[role="tab"][aria-label="${tab}"]`)?.focus({ preventScroll: true })
  }
  createEffect(() => {
    if (selected() !== "Running" || running()) return
    const focused = document.activeElement
    if (focused === document.body || root?.querySelector("#focus-panel-Running")?.contains(focused) || focused?.id === "focus-tab-Running") return activate("Activity")
    select("Activity")
  })
  const keydown: JSX.EventHandler<HTMLButtonElement, KeyboardEvent> = event => {
    const items = tabs()
    const step = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0
    const next = event.key === "Home" ? items[0] : event.key === "End" ? items.at(-1) : step ? items[(items.indexOf(selected()) + step + items.length) % items.length] : undefined
    if (!next) return
    event.preventDefault()
    activate(next)
  }
  const panel = (tab: Tab) => {
    if (tab === "Changes") return <FocusChanges room={props.room} />
    if (tab === "Review") return <FocusReview onOpenSession={openSession} />
    if (tab === "Context") return <FocusContext />
    return <FocusActivity onOpenSession={openSession} room={props.room} running={tab === "Running"} output={output()} onOutput={id => {
      showOutput(id)
      if (tab === "Running") activate("Activity")
    }} />
  }
  return <div ref={root} class="focus-inspector">
    <div class="focus-inspector__header">
      <div role="tablist" aria-label="Focus inspector">
        <For each={tabs()}>{tab => <button type="button" role="tab" id={`focus-tab-${tab}`} aria-label={tab}
          aria-description={tab === "Review" && count() ? `${count()} waiting` : undefined} aria-selected={selected() === tab} aria-controls={`focus-panel-${tab}`} tabindex={selected() === tab ? 0 : -1}
          onClick={() => select(tab)} onKeyDown={keydown}>{tab === "Review" && count() ? `Review ${count()}` : tab}</button>}</For>
      </div>
      <Show when={!props.room.phone()}><button type="button" class="reader-panel__collapse" aria-label="Collapse Changes" onClick={() => props.room.close("changes")}><Icon name="close" size={14} /></button></Show>
    </div>
    <For each={tabs()}>{tab => {
      const visible = () => selected() === tab
      const mounted = createMemo<boolean>(previous => previous || visible(), false)
      return <div class="focus-inspector__page" role="tabpanel" id={`focus-panel-${tab}`} aria-labelledby={`focus-tab-${tab}`} hidden={!visible()} tabindex="0">
        <Show when={mounted()}>{panel(tab)}</Show>
      </div>
    }}</For>
    <p class="focus-note" role="status">{notice()}</p>
  </div>
}
