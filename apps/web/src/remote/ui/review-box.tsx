import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import { useRemote } from "../context"
import type { FormAnswerView, ReviewItemView, ReviewReason, SessionView } from "../projection"
import { permissionDisplay, toolSummary } from "../projection"
import type { ReviewDecision } from "../store"
import { SkillConflict } from "./skill-conflict"
import { WaitingRequests } from "./pending-decisions"
import { FormRequest } from "./form-request"
import { DecisionActions } from "./decision-actions"
import { TeamAnswerForm } from "./subagent-bar"
import { onScreenEvent } from "./intelligent/screen-events"
import { parseScreenHash } from "./screen-index-model"
import { createDocumentVisibility } from "./visibility"
import { formatElapsed, readableSessionTitle } from "./team-model"
import { DecisionProvenance, GuardrailDecisionRows } from "./decision-grades"
import { escalationText, type GuardrailDecisionView } from "../decision-grades"
import { ProjectEscalationNote } from "./project-escalation"
import { guardrailCommand, guardrailHeader, permissionHeader, recoveryHeader, subagentQuestionHeader, uniqueStrings, withQueuePosition } from "../decision-dock"

type ReviewStatus = NonNullable<SessionView["review"]>["status"]
export type DecisionHistoryFilter = "all" | "automatic" | "manual"

export function filterDecisionHistory(
  decisions: readonly GuardrailDecisionView[],
  filter: DecisionHistoryFilter,
): readonly GuardrailDecisionView[] {
  if (filter === "automatic") return decisions.filter((entry) => entry.closed === undefined && entry.decidedBy === "decision-model")
  if (filter === "manual") return decisions.filter((entry) => entry.closed === undefined && entry.decidedBy === "manual")
  return decisions
}

export function reviewItemRevisionKey(item: { readonly itemID: string; readonly kind: string; readonly created: number }): string {
  return JSON.stringify([item.itemID, item.kind, item.created])
}

export function isReviewItemCurrent(
  items: readonly { readonly itemID: string; readonly kind: string; readonly created: number }[],
  expectedKey: string,
  reviewStatus?: ReviewStatus,
): boolean {
  if (reviewStatus !== undefined && reviewStatus !== "ready") return false
  return items.some((entry) => reviewItemRevisionKey(entry) === expectedKey)
}

const requestNames = ["agent question", "structured request", "guardrail decision", "access request", "restart recovery item"]

function reviewScreen(item: ReviewItemView) {
  if (item.kind === "subagent_question") return 89
  if (item.kind === "question") return item.form.metadata?.kind === "question" ? 89 : 90
  if (item.kind === "guardrail") return 91
  return item.kind === "permission" ? 92 : 93
}

export function reviewClock(active: () => boolean) {
  const visible = createDocumentVisibility()
  const [now, setNow] = createSignal(Date.now())
  createEffect(() => {
    if (!visible() || !active()) return
    setNow(Date.now())
    const timer = setInterval(() => setNow(Date.now()), 15_000)
    onCleanup(() => clearInterval(timer))
  })
  return now
}

export function ReviewBox(props: {
  readonly review: () => SessionView["review"]
  readonly onOpenSession: (sessionID: string) => void
}): JSX.Element {
  const remote = useRemote()
  const items = () => {
    return props.review()?.items ?? []
  }
  const failed = () => props.review()?.status === "error"
  const [selected, setSelected] = createSignal<string>()
  const [detail, setDetail] = createSignal(false)
  const [history, setHistory] = createSignal(false)
  const [jump, setJump] = createSignal<number>()
  const [missing, setMissing] = createSignal<string>()
  const now = reviewClock(() => !history() && items().length > 0)
  const outcomes = () => remote.state().view?.id === remote.state().activeSessionID ? remote.state().view?.guardrailDecisions : undefined
  let box: HTMLElement | undefined
  let list: HTMLUListElement | undefined
  let backButton: HTMLButtonElement | undefined
  const row = (id: string) => list?.querySelector<HTMLButtonElement>(`[data-review-row="${CSS.escape(id)}"]`)
  let selectedIndex = 0
  const scopeKey = () => `${remote.state().activeDeviceID}:${remote.state().generation}:${remote.state().activeSessionID}`
  let scope = ""
  createEffect(() => {
    const current = scopeKey()
    if (current === scope) return
    scope = current
    setSelected(undefined)
    setDetail(false)
    setHistory(false)
    setJump(undefined)
    setMissing(undefined)
  })
  const reveal = () => queueMicrotask(() => {
    if (!box?.isConnected || box.closest("[hidden], [inert]")) return
    const target = history() ? box.querySelector("h3") : detail() ? box.querySelector(".review-box__details [data-review-item]:not([hidden] *)")
      : box.querySelector(".skill-conflict [aria-expanded=true], [role=status], [data-review-row]")
    const destination = target ?? box
    destination.scrollIntoView({ block: "start" })
  })
  const navigate = (screen: number) => {
    if (screen < 88 || screen > 95) return
    setSelected(undefined)
    setDetail(false)
    setMissing(undefined)
    setHistory(screen === 94)
    setJump(screen >= 89 && screen <= 93 ? screen : undefined)
    if (!jump()) reveal()
  }
  onMount(() => {
    const screen = parseScreenHash(location.hash)
    if (screen) navigate(screen)
    onCleanup(onScreenEvent(navigate))
  })
  createEffect(() => {
    const screen = jump()
    if (!screen || props.review()?.status !== "ready") return
    const index = items().findIndex(item => reviewScreen(item) === screen)
    const target = items()[index]
    setJump(undefined)
    reveal()
    if (!target) {
      setMissing(`No pending ${requestNames[screen - 89]}.`)
      return
    }
    selectedIndex = index
    setSelected(target.itemID)
    setDetail(true)
  })
  createEffect(() => {
    if (selected() && !items().some((item) => item.itemID === selected())) {
      const next = items()[Math.min(selectedIndex, items().length - 1)]?.itemID
      const panel = document.getElementById("team-panel-review")
      const restore = panel !== null && !panel.hidden && (panel.contains(document.activeElement) || document.activeElement === document.body)
      setSelected(undefined)
      setDetail(false)
      if (restore) queueMicrotask(() => {
        const target = next ? row(next) : document.querySelector<HTMLButtonElement>('[data-tab="review"]')
        target?.focus()
      })
    }
  })
  const back = () => {
    const id = selected()
    setDetail(false)
    queueMicrotask(() => row(id ?? "")?.focus())
  }
  const handleListKeyDown = (event: KeyboardEvent, index: number) => {
    if (event.defaultPrevented || event.isComposing || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return
    const list = items()
    if (list.length === 0) return
    if (event.key === "Enter") {
      event.preventDefault()
      const target = list[index]
      if (!event.repeat && target) openRow(target.itemID, index)
      return
    }
    let nextIndex = -1
    if (event.key === "ArrowDown") nextIndex = Math.min(index + 1, list.length - 1)
    if (event.key === "ArrowUp") nextIndex = Math.max(index - 1, 0)
    if (event.key === "Home") nextIndex = 0
    if (event.key === "End") nextIndex = list.length - 1
    if (nextIndex < 0) return
    event.preventDefault()
    const target = list[nextIndex]
    if (target) row(target.itemID)?.focus()
  }
  const openRow = (id: string, index: number) => {
    setMissing(undefined)
    setJump(undefined)
    selectedIndex = index
    setSelected(id)
    setDetail(true)
    queueMicrotask(() => {
      if (backButton?.getClientRects().length) backButton.focus()
      else row(id)?.focus()
    })
  }
  const handleDetailKeyDown = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || event.key !== "Escape" || !detail()) return
    event.preventDefault()
    event.stopPropagation()
    back()
  }
  return (
    <section ref={box} class="requests review-box" aria-labelledby="review-box-title">
      <div class="focus-heading">
        <h2 id="review-box-title" class="review-box__title">Review<Show when={items().length > 0}> · {items().length} waiting</Show></h2>
        <button type="button" class="button button--ghost button--small" data-action="view-diff" onClick={() => window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "changes" }))}>View diff</button>
      </div>
      <div class="request__actions">
        <button type="button" class="button button--ghost button--small" aria-pressed={history()} onClick={() => setHistory(!history())}>{history() ? "All requests" : "Decision history"}</button>
        <div hidden={history()} inert={history()}><SkillConflict /></div>
      </div>
      <Show when={history()}>
        <h3>Decision history</h3>
        <p class="request__note">Guardrail decisions for this Session</p>
        <Show when={outcomes()?.length} fallback={<p>{outcomes() ? "No recorded guardrail decisions." : "Guardrail decisions have not been read yet."}</p>}>
          <GuardrailDecisionRows decisions={outcomes() ?? []} />
        </Show>
      </Show>
      <div hidden={history()} inert={history()}>
        <Show when={missing()}><p role="status">{missing()}</p></Show>
        <Show when={failed()}><p class="request__note" role="alert">Review items could not be loaded. <button type="button" class="button button--secondary button--small" onClick={() => void remote.store.reloadReview()}>Retry</button></p></Show>
        <Show when={props.review() === undefined}><p role="status">Gathering what needs you…</p></Show>
        <Show when={props.review()?.status === "unsupported"}><p role="status">Review is unavailable on this machine.</p></Show>
        <WaitingRequests reviews={items().length} reviewsReady={!failed() && props.review()?.status === "ready"} empty="" onOpenSession={props.onOpenSession} />
        <div class="review-box__layout" classList={{ "review-box__layout--detail": detail() }}>
          <ul ref={list} class="review-box__list"><For each={items().map((item) => item.itemID)}>{(id, index) => {
            const item = () => items().find((entry) => entry.itemID === id)
            return <Show when={item()}>{entry => <li>
              <button type="button" data-review-row={id} aria-pressed={selected() === id} onKeyDown={event => handleListKeyDown(event, index())} onClick={() => openRow(id, index())}>
                <Icon class="review-box__icon" name={kindIcon[entry().kind]} size={18} />
                <span class="visually-hidden">{kindLabel[entry().kind]}: </span>
                <strong>{reviewSummary(entry())}</strong>
                <span>{attribution(entry())} · {reviewAge(entry().created, now())}</span>
              </button>
            </li>}</Show>
          }}</For></ul>
          <div class="review-box__details" onKeyDown={handleDetailKeyDown}>
            <Show when={selected()}><button ref={backButton} type="button" class="button button--secondary button--small review-box__back" onClick={back}>Back to review list</button></Show>
            <For each={[scopeKey()]}>{() => <For each={items().map((item) => item.itemID)}>{(id) => {
              const entry = () => items().find((candidate) => candidate.itemID === id)
              return <Show when={entry()}>{(current) => <div hidden={selected() !== id} inert={selected() !== id}><ReviewItemCard item={current} liveItems={items} reviewStatus={() => props.review()?.status} onOpenSession={props.onOpenSession} /></div>}</Show>
            }}</For>}</For>
            <Show when={!selected() && items().length > 0}><p>Select an item to review.</p></Show>
          </div>
        </div>
      </div>
    </section>
  )
}

export function TeamReviewPage(props: {
  readonly review: () => SessionView["review"]
  readonly onOpenSession: (sessionID: string) => void
  readonly onOpenHistory: () => void
  readonly onViewDiff?: () => void
}): JSX.Element {
  const remote = useRemote()
  const hasSession = () => remote.state().activeSessionID !== undefined
  const items = () => props.review()?.items ?? []
  const failed = () => props.review()?.status === "error"
  const [selected, setSelected] = createSignal<string>()
  const [detail, setDetail] = createSignal(false)
  const now = reviewClock(() => items().length > 0)
  let list: HTMLUListElement | undefined
  let backButton: HTMLButtonElement | undefined
  const row = (id: string) => list?.querySelector<HTMLButtonElement>(`[data-review-row="${CSS.escape(id)}"]`)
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
      setSelected(undefined)
      setDetail(false)
      if (next) queueMicrotask(() => row(next)?.focus())
    }
  })
  const back = () => {
    const id = selected()
    setDetail(false)
    queueMicrotask(() => row(id ?? "")?.focus())
  }
  const openRow = (id: string, index: number) => {
    selectedIndex = index
    setSelected(id)
    setDetail(true)
    queueMicrotask(() => {
      if (backButton?.getClientRects().length) {
        backButton.focus()
        return
      }
      row(id)?.focus()
    })
  }
  const handleListKeyDown = (event: KeyboardEvent, index: number) => {
    if (event.defaultPrevented || event.isComposing || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return
    const entries = items()
    if (entries.length === 0) return
    if (event.key === "Enter") {
      event.preventDefault()
      const target = entries[index]
      if (!event.repeat && target) openRow(target.itemID, index)
      return
    }
    let nextIndex = -1
    if (event.key === "ArrowDown") nextIndex = Math.min(index + 1, entries.length - 1)
    if (event.key === "ArrowUp") nextIndex = Math.max(index - 1, 0)
    if (event.key === "Home") nextIndex = 0
    if (event.key === "End") nextIndex = entries.length - 1
    if (nextIndex < 0) return
    event.preventDefault()
    const target = entries[nextIndex]
    if (target) row(target.itemID)?.focus()
  }
  const handleDetailKeyDown = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || event.key !== "Escape" || !detail()) return
    event.preventDefault()
    event.stopPropagation()
    back()
  }
  return (
    <section class="requests review-box" data-suite-surface="team-review" aria-label="Team review">
      <div class="request__actions">
        <button type="button" class="button button--secondary button--small" onClick={props.onOpenHistory}>Decision history</button>
        <Show when={props.onViewDiff}>{(openDiff) => <button type="button" class="button button--ghost button--small" data-action="view-diff" onClick={openDiff()}>Changes</button>}</Show>
        <Show when={items().length > 0}><span class="request__note">{items().length} waiting</span></Show>
      </div>
      <Show when={hasSession()} fallback={<p role="status">Select a Session to inspect pending review items.</p>}>
        <Show when={failed()}><p class="request__note" role="alert">Review items could not be loaded. <button type="button" class="button button--secondary button--small" onClick={() => void remote.store.reloadReview()}>Retry</button></p></Show>
        <Show when={props.review() === undefined}><p role="status">Gathering what needs you…</p></Show>
        <Show when={props.review()?.status === "unsupported"}><p role="status">Review is unavailable on this machine.</p></Show>
        <WaitingRequests reviews={items().length} reviewsReady={!failed() && props.review()?.status === "ready"} empty="" onOpenSession={props.onOpenSession} />
        <div class="review-box__layout" classList={{ "review-box__layout--detail": detail() }}>
          <ul ref={list} class="review-box__list"><For each={items().map((item) => item.itemID)}>{(id, index) => {
            const item = () => items().find((entry) => entry.itemID === id)
            return <Show when={item()}>{entry => <li>
              <button type="button" data-review-row={id} aria-pressed={selected() === id} onKeyDown={event => handleListKeyDown(event, index())} onClick={() => openRow(id, index())}>
                <Icon class="review-box__icon" name={kindIcon[entry().kind]} size={18} />
                <span class="visually-hidden">{kindLabel[entry().kind]}: </span>
                <strong>{reviewSummary(entry())}</strong>
                <span>{attribution(entry())} · {reviewAge(entry().created, now())}</span>
              </button>
            </li>}</Show>
          }}</For></ul>
          <div class="review-box__details" onKeyDown={handleDetailKeyDown}>
            <Show when={selected()}><button ref={backButton} type="button" class="button button--secondary button--small review-box__back" onClick={back}>Back to review list</button></Show>
            <For each={[scopeKey()]}>{() => <For each={items().map((item) => item.itemID)}>{(id) => {
              const entry = () => items().find((candidate) => candidate.itemID === id)
              return <Show when={entry()}>{(current) => <div hidden={selected() !== id} inert={selected() !== id}><ReviewItemCard item={current} liveItems={items} reviewStatus={() => props.review()?.status} onOpenSession={props.onOpenSession} /></div>}</Show>
            }}</For>}</For>
            <Show when={!selected() && items().length > 0}><p>Select an item to review.</p></Show>
          </div>
        </div>
        <details class="preferences__more"><summary>More</summary><SkillConflict /></details>
      </Show>
    </section>
  )
}

export function DecisionHistoryPage(props: {
  readonly decisions?: () => readonly GuardrailDecisionView[] | undefined
  readonly onOpenReview: () => void
}): JSX.Element {
  const remote = useRemote()
  const [filter, setFilter] = createSignal<DecisionHistoryFilter>("all")
  const scopeKey = () => `${remote.state().activeDeviceID}:${remote.state().generation}:${remote.state().activeSessionID}`
  let scope = ""
  createEffect(() => {
    const current = scopeKey()
    if (current === scope) return
    scope = current
    setFilter("all")
  })
  const hasSession = () => remote.state().activeSessionID !== undefined
  const outcomes = () => props.decisions
    ? props.decisions()
    : remote.state().view?.id === remote.state().activeSessionID
      ? remote.state().view?.guardrailDecisions
      : undefined
  const messages = createMemo(() => {
    const view = remote.state().view
    return new Map(view?.id === remote.state().activeSessionID ? view?.messages.map(message => [message.id, message] as const) : [])
  })
  const sessionLabel = createMemo(() => {
    const state = remote.state()
    const title = state.sessions.find(session => session.id === state.activeSessionID)?.title
    return title ? readableSessionTitle(title) : "This Session"
  })
  const describeDecision = (decision: GuardrailDecisionView) => {
    const origin = decision.source
    const message = origin?.type === "tool" && decision.sessionID === remote.state().activeSessionID ? messages().get(origin.messageID) : undefined
    const tool = message?.kind === "assistant" && origin?.type === "tool"
      ? message.parts.find(part => part.kind === "tool" && part.callID === origin.callID)
      : undefined
    return {
      action: tool?.kind === "tool" ? toolSummary(tool) : origin?.type === "external" ? "External invocation" : undefined,
      source: sessionLabel(),
    }
  }
  const automaticCount = createMemo(() => filterDecisionHistory(outcomes() ?? [], "automatic").length)
  const manualCount = createMemo(() => filterDecisionHistory(outcomes() ?? [], "manual").length)
  const filtered = createMemo(() => filterDecisionHistory(outcomes() ?? [], filter()))
  return (
    <section class="requests review-box" data-suite-surface="decision-history" aria-label="Decision history">
      <Show when={hasSession()} fallback={<p role="status">Select a Session to inspect recorded guardrail decisions.</p>}>
        <p class="request__note">Guardrail decisions for this Session</p>
        <Show when={outcomes() !== undefined} fallback={<p role="status">Guardrail decisions have not been read yet.</p>}>
          <Show when={filtered().length > 0} fallback={<p>{outcomes()!.length === 0 ? "No recorded guardrail decisions." : `No ${filter()} guardrail decisions.`}</p>}>
            <GuardrailDecisionRows decisions={filtered()} list describe={describeDecision} />
          </Show>
        </Show>
      </Show>
      <details class="preferences__more"><summary>More</summary>
        <div class="request__actions">
          <button type="button" class="button button--secondary button--small" onClick={props.onOpenReview}>All requests</button>
          <button type="button" class="button button--ghost button--small" aria-pressed={filter() === "all"} onClick={() => setFilter("all")}>All ({outcomes()?.length ?? 0})</button>
          <button type="button" class="button button--ghost button--small" aria-pressed={filter() === "automatic"} onClick={() => setFilter("automatic")}>Automatic ({automaticCount()})</button>
          <button type="button" class="button button--ghost button--small" aria-pressed={filter() === "manual"} onClick={() => setFilter("manual")}>Manual ({manualCount()})</button>
        </div>
      </details>
    </section>
  )
}

export function reviewSummary(item: ReviewItemView) {
  if (item.kind === "guardrail") return `${item.action} · ${item.detail}`
  if (item.kind === "permission") {
    const target = permissionDisplay(item)
    return [target.action, ...target.resources].join(" · ")
  }
  if (item.kind === "subagent_question") return item.text
  if (item.kind === "question") return item.form.metadata?.kind === "question" ? item.form.fields[0]?.description || item.form.title : item.form.title
  return "Uncertain tool calls"
}

export function ReviewItemCard(props: {
  readonly item: () => ReviewItemView
  readonly onOpenSession: (sessionID: string) => void
  readonly position?: { readonly index: number; readonly total: number }
  readonly liveItems?: () => readonly ReviewItemView[]
  readonly reviewStatus?: () => ReviewStatus | undefined
}): JSX.Element {
  const remote = useRemote()
  const inFlight = new Set<string>()
  const mutation = () => remote.state().mutations.find((entry) => entry.id === `review_${props.item().itemID}`)
  const busy = () => {
    const status = props.reviewStatus?.()
    if (status !== undefined && status !== "ready") return true
    return mutation()?.state === "sending" || remote.state().connection.kind !== "connected"
  }
  const decide = (decision: ReviewDecision) => {
    const current = props.item()
    const revisionKey = reviewItemRevisionKey(current)
    if (busy() || inFlight.has(revisionKey)) return
    if (props.liveItems && !isReviewItemCurrent(props.liveItems(), revisionKey, props.reviewStatus?.())) return
    inFlight.add(revisionKey)
    void Promise.resolve(remote.store.decideReview(current.itemID, decision)).finally(() => {
      inFlight.delete(revisionKey)
    })
  }
  const guardrail = () => { const item = props.item(); return item.kind === "guardrail" ? item : undefined }
  const permission = () => { const item = props.item(); return item.kind === "permission" ? item : undefined }
  const permissionView = () => { const item = permission(); return item ? permissionDisplay(item) : undefined }
  const question = () => { const item = props.item(); return item.kind === "question" ? item : undefined }
  const subagent = () => { const item = props.item(); return item.kind === "subagent_question" ? item : undefined }
  const recovery = () => { const item = props.item(); return item.kind === "recovery" ? item : undefined }
  const command = () => { const item = guardrail(); return item ? guardrailCommand({ action: item.action, resources: item.resources }) : undefined }
  const rules = () => uniqueStrings(guardrail()?.ruleIDs ?? [])
  const resources = () => uniqueStrings(guardrail()?.resources ?? [])
  const titled = (base: string) => props.position === undefined ? base : withQueuePosition(base, props.position.index, props.position.total)
  const headerText = () => {
    const item = props.item()
    if (item.kind === "guardrail") return titled(guardrailHeader(item.ruleIDs, item.action))
    if (item.kind === "permission") return titled(permissionHeader(permissionView()?.action ?? item.action))
    if (item.kind === "subagent_question") return titled(subagentQuestionHeader())
    if (item.kind === "recovery") return titled(recoveryHeader())
    return titled(kindLabel[item.kind])
  }
  return <article onKeyDown={event => {
    if (event.repeat && event.key === "Enter" && event.target instanceof HTMLButtonElement) event.preventDefault()
  }} class="request request--review" data-review-item={props.item().itemID} aria-busy={mutation()?.state === "sending" ? "true" : undefined}>
    <Show when={props.item().kind !== "question"}>
      <header class="request__header">
        <Icon name={props.item().kind === "guardrail" ? "alert" : props.item().kind === "permission" ? "shield" : props.item().kind === "recovery" ? "refresh" : "chat"} size={16} />
        <span>{headerText()}</span>
      </header>
    </Show>
    <Show when={question()}>{(item) => <>
      <FormRequest form={() => item().form} position={props.position} review={{
        get busy() { return busy() },
        submit: (value) => decide({ kind: "question", answers: item().answers === "form" ? value : questionAnswers(item().form.fields.length, value) }),
        dismiss: () => decide({ kind: "question", dismissed: true }),
      }} />
      <dl class="request__fields">
        <dt>Session</dt><dd><button type="button" class="button button--ghost button--small" onClick={() => props.onOpenSession(props.item().sessionID)}>{attribution(props.item())}</button></dd>
        <dt>Reason</dt><dd>{reasonLabel[props.item().reason]}<Show when={props.item().choice !== undefined}> · model choice {props.item().choice}</Show><Show when={props.item().confidence !== undefined}> · confidence {String(props.item().confidence)}</Show></dd>
      </dl>
      <Show when={props.item().projectEscalation}>{(escalation) => <ProjectEscalationNote escalation={escalation()} />}</Show>
    </>}</Show>
    <Show when={subagent()}>{(item) => <>
      <dl class="request__fields">
        <dt>Session</dt><dd><button type="button" class="button button--ghost button--small" onClick={() => props.onOpenSession(props.item().sessionID)}>{attribution(props.item())}</button></dd>
        <dt>Reason</dt><dd>{reasonLabel[props.item().reason]}<Show when={props.item().choice !== undefined}> · model choice {props.item().choice}</Show><Show when={props.item().confidence !== undefined}> · confidence {String(props.item().confidence)}</Show></dd>
      </dl>
      <Show when={props.item().projectEscalation}>{(escalation) => <ProjectEscalationNote escalation={escalation()} />}</Show>
      <TeamAnswerForm question={{ id: item().itemID, text: item().text }} review={{
        get busy() { return busy() },
        submit: (text) => decide({ kind: "subagent_question", text }),
        dismiss: () => decide({ kind: "subagent_question", dismissed: true }),
      }} />
    </>}</Show>
    <Show when={guardrail()}>{(item) => <>
      <dl class="request__fields">
        <dt>Reason</dt><dd>{item().detail}</dd>
        <Show when={rules().length > 0}><dt>Rule</dt><dd><For each={rules()}>{(rule) => <code>{rule}</code>}</For></dd></Show>
        <dt>Operation</dt><dd>{item().action}</dd>
        <Show when={command()} fallback={<Show when={resources().length > 0}><dt>Resources</dt><dd><For each={resources()}>{(resource) => <code>{resource}</code>}</For></dd></Show>}>
          {(value) => <><dt>Command</dt><dd><code class="request__code">{value()}</code></dd></>}
        </Show>
        <dt>Session</dt><dd><button type="button" class="button button--ghost button--small" onClick={() => props.onOpenSession(props.item().sessionID)}>{attribution(props.item())}</button></dd>
      </dl>
      <p class="request__note">{reasonLabel[props.item().reason]}</p>
      <Show when={props.item().projectEscalation}>{(escalation) => <ProjectEscalationNote escalation={escalation()} />}</Show>
      <DecisionProvenance provenance={{ choice: item().choice, confidence: item().confidence, grades: item().grades }} />
      <div class="request__footer"><DecisionActions disabled={busy()} session decide={(reply) => decide({ kind: "guardrail", reply })} /></div>
    </>}</Show>
    <Show when={permission()}>
      <dl class="request__fields">
        <dt>Action</dt><dd>{permissionView()?.action}</dd>
        <Show when={permissionView()?.resources.length}><dt>Resources</dt><dd><For each={permissionView()?.resources}>{(resource) => <code>{resource}</code>}</For></dd></Show>
        <Show when={permissionView()?.always}>{(scope) => <><dt>Always</dt><dd><code>{scope()}</code></dd></>}</Show>
        <dt>Session</dt><dd><button type="button" class="button button--ghost button--small" onClick={() => props.onOpenSession(props.item().sessionID)}>{attribution(props.item())}</button></dd>
      </dl>
      <p class="request__note">{reasonLabel[props.item().reason]}<Show when={props.item().choice !== undefined}> · model choice {props.item().choice}</Show><Show when={props.item().confidence !== undefined}> · confidence {String(props.item().confidence)}</Show></p>
      <Show when={props.item().projectEscalation}>{(escalation) => <ProjectEscalationNote escalation={escalation()} />}</Show>
      <div class="request__footer"><DecisionActions disabled={busy()} session={permissionView()?.always !== undefined} decide={(reply) => decide({ kind: "permission", reply })} /></div>
    </Show>
    <Show when={recovery()}>{(item) => <>
      <dl class="request__fields">
        <dt>Session</dt><dd><button type="button" class="button button--ghost button--small" onClick={() => props.onOpenSession(props.item().sessionID)}>{attribution(props.item())}</button></dd>
        <dt>Reason</dt><dd>{reasonLabel[props.item().reason]}</dd>
        <Show when={item().tools.length > 0}><dt>Tools</dt><dd><For each={item().tools}>{(tool) => <p class="request__tool-line" data-recovery-tool><code>{tool.name}</code><span data-detail> · call <code>{tool.callID}</code></span></p>}</For></dd></Show>
      </dl>
      <p class="request__note">{recoveryExplanation}</p>
      <div class="request__footer"><div class="request__actions">
        <button type="button" class="button button--primary button--small" disabled={busy()} onClick={() => decide({ kind: "recovery", choice: "continue" })}>Continue</button>
        <button type="button" class="button button--secondary button--small" disabled={busy()} onClick={() => decide({ kind: "recovery", choice: "stop" })}>Stop</button>
      </div></div>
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

const kindIcon: Readonly<Record<ReviewItemView["kind"], IconName>> = {
  question: "help",
  subagent_question: "help",
  guardrail: "shield",
  permission: "folder",
  recovery: "reset",
}

export const recoveryExplanation = "This subagent was working when the service restarted. These tool calls may or may not have finished, so their results are unknown. Continue resumes it; Stop leaves it stopped, and you can still Continue it later from Team."

export const reasonLabel: Readonly<Record<ReviewReason, string>> = {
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

export function reviewAge(created: number, now: number) {
  return created > 0 ? `Waiting ${formatElapsed(created, now)}` : "Age: Not reported"
}

export function attribution(item: ReviewItemView) {
  return item.child === undefined ? item.sessionTitle : `child · ${item.child.agent} · ${item.child.description}`
}

export function questionAnswers(count: number, answer: FormAnswerView): readonly (readonly string[])[] {
  return Array.from({ length: count }, (_, index) => {
    const value = answer[`q${index}`]
    if (Array.isArray(value)) return value
    return typeof value === "string" && value !== "" ? [value] : []
  })
}
