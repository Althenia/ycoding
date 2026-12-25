import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show, type JSX } from "solid-js"
import { useRemote } from "../context"
import type { SkillPair } from "../projection"
import type { SkillScope } from "../store"
import { parseScreenHash } from "./screen-index-model"
import {
  catalogSkillsForActiveSession,
  ownsSkillResolution,
  resolveSkillConflictScope,
  resolveSkillSourceLabel,
  sameSkillScope,
  settleSkillConflictResolution,
  skillConflictEmptyMessage,
  type SkillResolutionAttempt,
} from "./skill-conflict-model"
import "./skill-conflict.css"

function SkillConflictPanel(props: {
  readonly active: () => boolean
  readonly scoped?: () => boolean
  readonly standalone?: boolean
  readonly refreshSignal?: () => number
  readonly onPendingChange?: (pending: boolean) => void
  readonly onScopeChange?: (ready: boolean) => void
}): JSX.Element {
  const remote = useRemote()
  const [pairs, setPairs] = createSignal<readonly SkillPair[]>()
  const [statusMessage, setStatusMessage] = createSignal("")
  const [errorMessage, setErrorMessage] = createSignal("")
  const [activeResolution, setActiveResolution] = createSignal<SkillResolutionAttempt>()
  const [localRefresh, setLocalRefresh] = createSignal(0)
  const pending = () => activeResolution() !== undefined
  let disposed = false
  onCleanup(() => {
    disposed = true
    setActiveResolution(undefined)
  })
  const scope = createMemo((): SkillScope | undefined => {
    const state = remote.state()
    return resolveSkillConflictScope({
      active: props.active(),
      scoped: props.scoped ? props.scoped() : true,
      connected: state.connection.kind === "connected",
      deviceID: state.activeDeviceID,
      sessionID: state.activeSessionID,
      viewSessionID: state.view?.id,
      generation: state.generation,
    })
  }, undefined, { equals: sameSkillScope })

  const catalogSkills = createMemo(() => {
    if (!scope()) return undefined
    return catalogSkillsForActiveSession(remote.state())
  })

  const emptyMessage = () => {
    const state = remote.state()
    return skillConflictEmptyMessage({
      hasSession: state.activeSessionID !== undefined,
      connected: state.connection.kind === "connected",
      scoped: props.scoped ? props.scoped() : true,
    })
  }

  createEffect(() => {
    props.onScopeChange?.(scope() !== undefined)
  })

  createEffect(() => {
    props.onPendingChange?.(pending())
  })

  createEffect(() => {
    scope()
    setStatusMessage("")
    setErrorMessage("")
    setActiveResolution(undefined)
  })

  createEffect(() => {
    if ((props.refreshSignal?.() ?? 0) > 0) setStatusMessage("")
  })

  createEffect(() => {
    const owner = scope()
    localRefresh()
    props.refreshSignal?.()
    setPairs(undefined)
    setErrorMessage("")
    if (!owner) return
    const read = new AbortController()
    onCleanup(() => read.abort())
    void remote.store.readSkillConflicts(owner, read.signal).then((value) => {
      if (!read.signal.aborted) setPairs(value)
    }, (error: unknown) => {
      if (!read.signal.aborted) setErrorMessage(error instanceof Error ? error.message : "Could not read Session skills.")
    })
  })

  const triggerRefresh = () => {
    setStatusMessage("")
    setErrorMessage("")
    setLocalRefresh((value) => value + 1)
  }

  const choose = (pair: SkillPair, index: 0 | 1) => {
    const owner = scope()
    if (!owner || activeResolution() !== undefined || !pairs()?.includes(pair)) return
    const attempt: SkillResolutionAttempt = { owner }
    setActiveResolution(attempt)
    setErrorMessage("")
    setStatusMessage("Saving choice…")
    void remote.store.resolveSkillConflict(owner, pair[index].id, pair[index === 0 ? 1 : 0].id).then((result) => {
      if (!ownsSkillResolution(attempt, activeResolution(), scope(), disposed)) return
      setActiveResolution(undefined)
      const settled = settleSkillConflictResolution(result)
      setStatusMessage(settled.statusMessage)
      setErrorMessage(settled.errorMessage)
      if (settled.refresh) setLocalRefresh((value) => value + 1)
    }, (error: unknown) => {
      if (!ownsSkillResolution(attempt, activeResolution(), scope(), disposed)) return
      setActiveResolution(undefined)
      setStatusMessage("")
      setErrorMessage(error instanceof Error ? error.message : "Could not update the active skill.")
    })
  }

  return (
    <Show when={scope()} fallback={<p role="status">{emptyMessage()}</p>}>
      <Show when={errorMessage()}><p class="skill-conflict__alert" role="alert">{errorMessage()}</p></Show>
      <Show when={statusMessage()}><p role="status">{statusMessage()}</p></Show>
      <Show when={pairs()} fallback={<Show when={!errorMessage()}><p role="status">Reading Session skills…</p></Show>}>{(items) =>
        <For each={items()} fallback={<p>No active skills conflict in this Session.</p>}>{(pair) => <article>
          <h3>Choose which skill to keep</h3>
          <div class="skill-conflict__options">
            <For each={[0, 1] as const}>{(index) => {
              const entry = () => pair[index]
              const source = () => resolveSkillSourceLabel(entry(), catalogSkills())
              return <div class="skill-conflict__option" data-skill-id={entry().id}>
                <div class="skill-conflict__option-head">
                  <strong>{entry().name}</strong>
                  <span class="skill-conflict__source" data-skill-source={source().kind}>{source().label}</span>
                </div>
                <code>{entry().id}</code>
                <details open={props.standalone}><summary>Compare instructions</summary><pre>{skillInstructions(entry().content)}</pre></details>
                <button type="button" class="button" disabled={pending()} onClick={() => choose(pair, index)}>Keep {entry().id}</button>
              </div>
            }}</For>
          </div>
        </article>}</For>
      }</Show>
      <Show when={!props.standalone}>
        <button type="button" class="button button--secondary" disabled={pending()} onClick={triggerRefresh}>Refresh skills</button>
      </Show>
    </Show>
  )
}

export function SkillConflict(): JSX.Element {
  const [open, setOpen] = createSignal(false)
  onMount(() => {
    const jump = (event: Event) => {
      if (event instanceof CustomEvent) setOpen(event.detail === 95)
    }
    setOpen(parseScreenHash(location.hash) === 95)
    window.addEventListener("ycoding-screen", jump)
    onCleanup(() => window.removeEventListener("ycoding-screen", jump))
  })
  return <section class="skill-conflict">
    <button type="button" class="button button--secondary" aria-expanded={open()} onClick={() => setOpen(!open())}>Skill conflict</button>
    <Show when={open()}>
      <SkillConflictPanel active={open} />
    </Show>
  </section>
}

export function SkillConflictPage(props: {
  readonly scoped?: () => boolean
  readonly onOpenReview: () => void
  readonly onOpenHistory: () => void
}): JSX.Element {
  const [pending, setPending] = createSignal(false)
  const [scopeReady, setScopeReady] = createSignal(false)
  const [refreshTick, setRefreshTick] = createSignal(0)
  return (
    <section class="requests review-box skill-conflict skill-conflict--standalone" data-suite-surface="skill-conflict" aria-label="Skill conflict">
      <div class="request__actions skill-conflict__actions">
        <button type="button" class="button button--secondary button--small" onClick={props.onOpenReview}>All requests</button>
        <button type="button" class="button button--ghost button--small" onClick={props.onOpenHistory}>Decision history</button>
        <button type="button" class="button button--ghost button--small" disabled={pending() || !scopeReady()} onClick={() => setRefreshTick((value) => value + 1)}>Refresh skills</button>
      </div>
      <SkillConflictPanel
        active={() => true}
        scoped={props.scoped}
        standalone
        refreshSignal={refreshTick}
        onPendingChange={setPending}
        onScopeChange={setScopeReady}
      />
    </section>
  )
}

function skillInstructions(content: string) {
  const wrapped = content.match(/^<skill_content\b[^>]*>\r?\n(?:# Skill: [^\n]*\n)?([\s\S]*?)<\/skill_content>\s*$/)
  if (!wrapped) return content
  const body = wrapped[1]!
  const footer = body.lastIndexOf("\nBase directory for this skill:")
  return (footer < 0 ? body : body.slice(0, footer)).trim()
}
