import { For, Show, createEffect, createMemo, createSignal, createUniqueId, onCleanup, type JSX } from "solid-js"
import { WaitingRequests } from "./pending-decisions"
import { Collapsible } from "../../ui/collapsible"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { reviewItemsInScope } from "../projection"
import { onScreenEvent } from "./intelligent/screen-events"
import { formatElapsed } from "./team-model"
import { ReviewItemCard, reviewClock, reviewSummary } from "./review-box"

const kinds = { permission: "Permission", question: "Question", guardrail: "Guardrail", subagent_question: "Subagent question", recovery: "Recovery" }

export function FocusReview(props: { readonly onOpenSession: (sessionID: string) => void; readonly defaultSelected?: string }): JSX.Element {
  const remote = useRemote()
  const review = () => remote.state().view?.review
  const items = () => {
    const view = remote.state().view
    return view ? reviewItemsInScope(view) : []
  }
  const now = reviewClock(() => items().length > 0)
  const scope = createMemo(() => JSON.stringify([remote.state().activeDeviceID, remote.state().activeSessionID, remote.state().generation]))
  const [selected, select] = createSignal<string | undefined>(props.defaultSelected)
  let list: HTMLDivElement | undefined
  let priorScope = scope()
  createEffect(() => {
    const next = scope()
    if (next === priorScope) return
    priorScope = next
    select(undefined)
  })
  onCleanup(onScreenEvent(screen => {
    if (screen !== 22) return
    const first = items()[0]
    if (first) select(first.itemID)
  }))
  createEffect(() => {
    const id = selected()
    if (!id || items().some(item => item.itemID === id)) return
    select(undefined)
    if (list?.closest("[hidden]") || document.activeElement !== document.body && !list?.contains(document.activeElement)) return
    queueMicrotask(() => (list?.querySelector<HTMLElement>("[data-review-row]") ?? document.getElementById("focus-tab-Review"))?.focus())
  })
  return <div ref={list} class="focus-review">
    <div class="focus-heading focus-row">
      <h3>Decision queue</h3>
      <button class="button button--secondary button--small" type="button" data-action="view-diff" onClick={() => window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "changes" }))}>View diff</button>
    </div>
    <Show when={!review()}><p class="focus-row" role="status">Reading reviews…</p></Show>
    <Show when={review()?.status === "error"}><p class="focus-row" role="alert">Review items could not be loaded. <button class="button button--secondary button--small" type="button" onClick={() => void remote.store.reloadReview()}>Retry</button></p></Show>
    <Show when={review()?.status === "unsupported"}><p class="focus-row">Review is unavailable on this machine.</p></Show>
    <WaitingRequests reviews={items().length} reviewsReady={review()?.status === "ready"} empty="focus-row" onOpenSession={props.onOpenSession} />
    <For each={[scope()]}>{() => <For each={items().map(item => item.itemID)}>{id => {
      const item = () => items().find(entry => entry.itemID === id)!
      const open = () => selected() === id
      const body = createUniqueId()
      const mutation = () => remote.state().mutations.find(entry => entry.id === `review_${id}`)?.state
      const status = () => mutation() === "unknown" ? "Unconfirmed · Awaiting result" : mutation() === "sending" ? "Sending decision…" : mutation() === "failed" ? "Not sent" : `Waiting ${formatElapsed(item().created, now())}`
      return <section class="focus-row">
        <button type="button" data-review-row={id} aria-expanded={open()} aria-controls={body} onClick={() => select(open() ? undefined : id)}>
          <Icon name={open() ? "chevron-down" : "chevron-right"} size={14} />
          <span>{kinds[item().kind]} · {item().sessionTitle}</span>
          <span>{reviewSummary(item())}</span>
          <span class="focus-status" data-state={mutation() ?? "waiting"} role="status">{status()}</span>
        </button>
        <Collapsible id={body} open={open()}>
          <fieldset disabled={review()?.status !== "ready" || mutation() === "sending" || mutation() === "unknown" || remote.state().live?.status === "recovering" || remote.state().live?.status === "unavailable"}>
            <ReviewItemCard item={item} liveItems={items} reviewStatus={() => review()?.status} onOpenSession={props.onOpenSession} />
          </fieldset>
        </Collapsible>
      </section>
    }}</For>}</For>
  </div>
}
