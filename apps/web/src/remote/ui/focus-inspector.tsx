import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { reviewItemsInScope } from "../projection"
import { FocusActivity } from "./focus-activity"
import { FocusChanges } from "./focus-changes"
import { FocusContext } from "./focus-context"
import { parseScreenNumber } from "./focus-context-model"
import { FocusReview } from "./focus-review"
import type { ReadingRoom } from "./reading-room"
import { processingGlowActive } from "./status-footer-model"
import "./focus-inspector.css"

const labels = ["Activity", "Review", "Running", "Changes", "Context"] as const
type Tab = typeof labels[number]

export function FocusInspector(props: { readonly room: ReadingRoom }): JSX.Element {
  const remote = useRemote()
  const state = remote.state
  const restored = labels.find(label => label === props.room.tab("changes"))
  const [selected, setSelected] = createSignal<Tab>(restored ?? "Changes")
  const select = (tab: Tab) => {
    setSelected(tab)
    props.room.setTab("changes", tab)
  }
  const [space, setSpace] = createSignal({ room: Number.POSITIVE_INFINITY, gap: 0, more: 0 })
  const [more, setMore] = createSignal(false)
  const widths = new Map<Tab, number>()
  const [output, showOutput] = createSignal<string>()
  const [pendingContextScreen, setPendingContextScreen] = createSignal<number>()
  const running = createMemo(() => processingGlowActive(state().view) || state().team?.tasks.some(task => task.state === "running") || state().team?.shells.some(shell => shell.status === "running"))
  const tabs = createMemo(() => labels.filter(label => label !== "Running" || running()))
  const count = createMemo(() => {
    const view = state().view
    return view?.review?.status === "ready" ? reviewItemsInScope(view).length : undefined
  })
  const shown = createMemo(() => {
    const items = tabs()
    const { room, gap, more } = space()
    const span = (list: readonly Tab[]) => list.reduce((sum, tab, index) => sum + (widths.get(tab) ?? 72) + (index ? gap : 0), 0)
    if (span(items) <= room) return items
    const fits = items.filter((_, index) => span(items.slice(0, index + 1)) <= room - more - gap)
    if (fits.includes(selected())) return fits
    return [...fits.slice(0, Math.max(0, fits.length - 1)), selected()]
  })
  const overflow = createMemo(() => tabs().filter(tab => !shown().includes(tab)))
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
    if (tab === "Context") return <FocusContext initialScreen={pendingContextScreen()} />
    return <FocusActivity onOpenSession={openSession} room={props.room} running={tab === "Running"} output={output()} onOutput={id => {
      showOutput(id)
      if (tab === "Running") activate("Activity")
    }} />
  }
  onMount(() => {
    if (typeof window === "undefined" || typeof window.addEventListener !== "function") return
    const onScreen = (event: Event) => {
      const detail = event instanceof CustomEvent ? event.detail : Reflect.get(event, "detail")
      const screen = parseScreenNumber(detail)
      if (screen === 14 || screen === 15 || screen === 40 || screen === 41) {
        setPendingContextScreen(screen)
        select("Context")
      }
    }
    window.addEventListener("ycoding-screen", onScreen)
    onCleanup(() => window.removeEventListener("ycoding-screen", onScreen))
  })
  return <div ref={root} class="focus-inspector">
    <div class="focus-inspector__header">
      <div role="tablist" aria-label="Focus inspector" ref={list => {
        const observer = new ResizeObserver(() => {
          list.querySelectorAll<HTMLElement>('[role="tab"]').forEach(button => {
            const tab = labels.find(label => label === button.getAttribute("aria-label"))
            if (tab) widths.set(tab, button.offsetWidth)
          })
          const style = getComputedStyle(list)
          const more = list.parentElement?.querySelector<HTMLElement>(".focus-inspector__more")?.offsetWidth ?? 88
          setSpace({ room: list.clientWidth - parseFloat(style.paddingInlineStart), gap: parseFloat(style.columnGap) || 0, more })
        })
        onMount(() => observer.observe(list))
        onCleanup(() => observer.disconnect())
      }}>
        <For each={shown()}>{tab => <button type="button" role="tab" id={`focus-tab-${tab}`} aria-label={tab}
          aria-description={tab === "Review" && count() ? `${count()} waiting` : undefined} aria-selected={selected() === tab} aria-controls={`focus-panel-${tab}`} tabindex={selected() === tab ? 0 : -1}
          onClick={() => select(tab)} onKeyDown={keydown}>{tab === "Review" && count() ? `Review ${count()}` : tab}</button>}</For>
      </div>
      <Show when={overflow().length}>
        <div class="focus-inspector__more" onKeyDown={event => {
          if (event.key !== "Escape" || !more()) return
          event.preventDefault()
          event.stopPropagation()
          setMore(false)
          event.currentTarget.querySelector<HTMLButtonElement>("button")?.focus()
        }}>
          <button type="button" aria-label="More inspector tabs" aria-haspopup="menu" aria-expanded={more()} onClick={() => setMore(!more())}>More<Icon name="chevron-down" size={14} /></button>
          <Show when={more()}><div role="menu" aria-label="More inspector tabs"><For each={overflow()}>{tab =>
            <button type="button" role="menuitem" onClick={() => { setMore(false); activate(tab) }}>{tab === "Review" && count() ? `Review ${count()}` : tab}</button>}</For></div></Show>
        </div>
      </Show>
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
