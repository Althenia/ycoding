import { For, Show, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import type { PendingRequestView, ReviewItemView, SessionView } from "../projection"
import { RequestCard } from "./conversation"
import { ReviewItemCard, reviewClock } from "./review-box"
import { formatElapsed } from "./team-model"

export type RequestPageScreen = 89 | 90 | 91 | 92 | 93

const question = (request: PendingRequestView) => request.kind === "form" && request.form.metadata?.kind === "question"

const pages: Readonly<Record<RequestPageScreen, {
  readonly live: (request: PendingRequestView) => boolean
  readonly deferred: readonly ReviewItemView["kind"][]
  readonly empty: string
}>> = {
  89: { live: question, deferred: ["question", "subagent_question"], empty: "No agent question is waiting." },
  90: { live: (request) => request.kind === "form" && !question(request), deferred: [], empty: "No structured request is waiting." },
  91: { live: (request) => request.kind === "guardrail", deferred: ["guardrail"], empty: "No guardrail decision is waiting." },
  92: { live: (request) => request.kind === "permission", deferred: ["permission"], empty: "No access request is waiting." },
  93: { live: () => false, deferred: ["recovery"], empty: "No interrupted run is waiting for recovery." },
}

export function RequestPage(props: {
  readonly screen: RequestPageScreen
  readonly view: () => SessionView | undefined
  readonly onOpenReview: () => void
  readonly onOpenHistory: () => void
  readonly onOpenSession: (sessionID: string) => void
}): JSX.Element {
  const remote = useRemote()
  const page = () => pages[props.screen]
  const sessionID = () => remote.state().activeSessionID
  const live = () => props.view()?.requests.filter(page().live) ?? []
  const items = () => props.view()?.review?.items ?? []
  const deferred = () => items().filter((item) => page().deferred.includes(item.kind))
  const now = reviewClock(() => deferred().length > 0)
  return (
    <section class="requests review-box" data-suite-surface="request-page" data-request-screen={props.screen}>
      <Show when={sessionID() !== undefined} fallback={<p role="status">Select a Session to inspect its requests.</p>}>
        <For each={live()}>{(request) => <RequestCard request={() => request} activeSessionID={sessionID()} />}</For>
        <For each={deferred().map((item) => item.itemID)}>{(id) => (
          <Show when={deferred().find((item) => item.itemID === id)}>{(item) => <>
            <p class="request__note"><Icon name="history" size={16} /> {item().child?.description ?? item().sessionTitle} · Waiting {formatElapsed(item().created, now())}</p>
            <ReviewItemCard item={item} liveItems={items} reviewStatus={() => props.view()?.review?.status} onOpenSession={props.onOpenSession} />
          </>}</Show>
        )}</For>
        <Show when={live().length === 0 && deferred().length === 0}><p role="status">{page().empty}</p></Show>
      </Show>
      <div class="request__actions">
        <button type="button" class="button button--secondary button--small" onClick={props.onOpenReview}>All requests</button>
        <button type="button" class="button button--secondary button--small" onClick={props.onOpenHistory}>Decision history</button>
      </div>
    </section>
  )
}
