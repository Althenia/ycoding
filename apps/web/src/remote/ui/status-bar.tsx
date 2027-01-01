import { For, Show, createEffect, createSignal, onCleanup, onMount } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { approvalModeWord, approvalWord, autonomyLabels, executionModeWord, nextApprovalMode, nextExecutionMode } from "../autonomy"
import { goalAcceptedLabel, goalProgressLabel, reviewItemsInScope, type SessionView } from "../projection"
import { createRemoteQuery } from "../query"
import { DotTrail } from "./dot-trail"
import { FocusScenery } from "./workspace-overview"
import { claimSessionToolJump, onSessionToolScreen, sessionGoalTerminalLabel, sessionToolPrerequisite } from "./session-tool-nav"
import "./status-bar.css"

export function goalControlExpanded(state: { readonly popover: boolean; readonly leaving: boolean; readonly sheet: boolean }) {
  return state.sheet || state.popover && !state.leaving
}

export function SessionStatusDetails() {
  const remote = useRemote()
  const view = () => remote.state().view
  const deferred = () => view()?.autonomy?.effective?.deferred ?? view()?.autonomy?.defer !== undefined
  const reachable = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const keepAwake = createRemoteQuery(remote.store.queryClient, () => remote.queries.keepAwake(remote.scope(), deferred() && reachable()))
  const machineMaySleep = () => {
    const read = keepAwake().data
    return read?.read === "ready" && read.status !== undefined && read.status.state !== "on"
  }
  const review = () => { const selected = view(); return selected === undefined ? 0 : reviewItemsInScope(selected).length }
  const statusModes = () => [
    ...(deferred() ? [machineMaySleep() ? { key: "defer", label: "deferred · machine may sleep", tone: "attention" } : { key: "defer", label: "deferred", tone: "on" }] : []),
    ...(review() > 0 ? [{ key: "review", label: `review ${review()}`, tone: "attention" }] : []),
  ]
  return <div class="session-status session-status--metadata" role="group" aria-label="Session status details">
    <Show when={statusModes().length > 0}><span class="session-status__modes"><For each={statusModes()}>{(mode) => <span class={`session-status__mode session-status__mode--${mode.tone}`} data-mode={mode.key} data-tooltip={mode.label}><span class="session-status__mode-full">{mode.label}</span></span>}</For></span></Show>
    <Show when={view()?.autonomy?.goal?.status === "active"}><span class="session-status__active-goal" role="status" data-tooltip={view()?.autonomy?.goal?.text}>Goal active · {view()?.autonomy?.goal?.text}</span></Show>
  </div>
}

export function useGoalStatus(view: () => SessionView | undefined) {
  const remote = useRemote()
  const autonomy = () => view()?.autonomy
  const goal = () => autonomy()?.goal
  const goalActive = () => goal()?.status === "active"
  const requestStatus = () => autonomy()?.goalRequest?.status
  const generating = () => requestStatus() === "accepted" || requestStatus() === "generating"
  const setting = () => remote.state().mutations.find((mutation) => {
    if (mutation.sessionID !== view()?.id || mutation.kind !== "goal" || typeof mutation.input.goal !== "string" || mutation.state !== "sending") return false
    const reported = autonomy()?.goalRequest
    return !(reported?.status === "active" && reported.generation === mutation.input.generation && reported.text === mutation.input.goal)
  })
  const goalSetting = () => !!setting()
  const busy = () => goalSetting() || generating()
  const requestLabel = () => goalSetting() ? "Setting goal" : requestStatus() === "failed"
    ? `Goal failed · ${autonomy()?.goalRequest?.failure ?? "unknown"}` : generating() ? `Goal ${requestStatus()}` : undefined
  const requestText = () => {
    const text = setting()?.input.goal
    return typeof text === "string" ? text : autonomy()?.goalRequest?.text
  }
  const acceptedLabel = () => goalAcceptedLabel(goal()?.accepted, busy())
  const terminalLabel = () => sessionGoalTerminalLabel(goal())
  const announce = () => goalSetting() ? "Setting goal…" : requestLabel()
  return { goal, goalActive, goalSetting, generating, busy, requestLabel, requestText, acceptedLabel, terminalLabel, announce }
}

export function GoalProgress(props: { readonly label?: string; readonly busy: boolean }) {
  const requestLabel = () => props.label
  return <Show when={requestLabel()}>
    <span class="session-status__goal-progress" aria-hidden="true">
      <span>{props.busy ? "Goal…" : "Failed"}</span>
      <Show when={props.busy}><DotTrail /></Show>
    </span>
  </Show>
}

export function useAutonomyControls(view: () => SessionView | undefined) {
  const remote = useRemote()
  const autonomy = () => view()?.autonomy
  const modes = () => autonomy()?.effective ?? autonomy()
  const execution = () => autonomy()?.effective?.execution ?? autonomy()?.execution ?? "sandboxed"
  const executionLabel = () => executionModeWord(execution())
  const executionSwitchTo = () => `Switch to ${executionModeWord(nextExecutionMode(execution()))}`
  const executionPending = () => remote.state().mutations.some(item => item.sessionID === view()?.id && item.kind === "autonomy" && item.state === "sending" && item.input.execution !== undefined)
  const approvalPending = () => remote.state().mutations.some(item => item.sessionID === view()?.id && item.kind === "autonomy" && item.state === "sending" && item.input.permissions !== undefined)
  const approval = () => approvalModeWord(modes())
  const details = () => {
    const current = modes()
    const label = approvalModeWord(current)
    return current && label === "Mixed" ? `Approval: ${label} · ${autonomyLabels(current).join(", ")}` : `Approval: ${label}`
  }
  const switchTo = () => `Switch to ${approvalWord(nextApprovalMode(modes()))}`
  return { modes, execution, executionLabel, executionSwitchTo, executionPending, approvalPending, approval, details, switchTo }
}

function createGoalEditor() {
  const remote = useRemote()
  const view = () => remote.state().view
  const source = remote.select(state => JSON.stringify([state.activeDeviceID, state.view?.id, state.view?.sourceEpoch]))
  const status = useGoalStatus(view)
  const [draft, setDraft] = createSignal<string>()
  const objective = () => status.goalActive() ? status.goal()?.text ?? "" : ""
  const proposed = () => draft() ?? objective()
  const stopping = () => remote.state().mutations.some(item => item.kind === "goal" && item.state === "sending" && item.sessionID === view()?.id && item.input.goal === null)
  const available = () => !!view()?.autonomy && view()?.id === remote.state().activeSessionID && remote.state().transport.kind === "open" && remote.state().connection.kind === "connected" && !stopping()
  const canSubmit = () => !!proposed().trim() && proposed().trim() !== objective().trim() && available() && !status.busy()
  const submit = (event: SubmitEvent, dismiss?: () => void) => {
    event.preventDefault()
    const text = proposed().trim()
    const owner = source()
    if (!canSubmit()) return
    void remote.store.setGoal(text).then(accepted => {
      if (!accepted || source() !== owner || proposed().trim() !== text) return
      if (!dismiss) return
      setDraft(undefined)
      dismiss()
    })
  }
  const stop = (dismiss?: () => void) => {
    if (!available()) return
    dismiss?.()
    void remote.store.stopGoal()
  }
  return { ...status, source, setDraft, proposed, available, canSubmit, submit, stop }
}

function GoalPanel(props: { readonly editor: ReturnType<typeof createGoalEditor>; readonly dismiss?: () => void }) {
  const editor = props.editor
  const page = !props.dismiss
  const field = page ? "session-page-goal" : "session-status-goal"
  const stop = () => <button type="button" class={page ? "button button--secondary" : undefined} disabled={!editor.available()} onClick={() => editor.stop(props.dismiss)}>Stop goal</button>
  return <>
    <Show when={page}>
      <div class="focus-scenery"><FocusScenery /><div class="focus-scenery__copy">
        <span class="access-kicker">{editor.goalActive() ? "In progress" : "Session goal"}</span>
        <p class="access-banner__title">{editor.goalActive() ? editor.goal()?.text : editor.terminalLabel() ?? "No active goal"}</p>
      </div></div>
    </Show>
    <Show when={editor.requestLabel()}>{(label) => <p role="status">{label()} · {editor.requestText()}</p>}</Show>
    <Show when={editor.acceptedLabel()}>{(accepted) => <span class="session-status__goal-accepted" role="status">{accepted()}</span>}</Show>
    <Show when={!page && editor.terminalLabel()}>{(terminal) => <p class="session-status__goal-terminal" role="status">{terminal()}</p>}</Show>
    <Show when={editor.goalActive()}>
      <Show when={!page}><p>{editor.goal()?.text}</p></Show>
      <Show when={editor.goal()}>{(current) => <span>{goalProgressLabel(current())}</span>}</Show>
      <Show when={!page}>{stop()}</Show>
    </Show>
    <form class={page ? "session-tool-page__reply" : undefined} onSubmit={event => editor.submit(event, props.dismiss)}>
      <label for={field}>Goal</label>
      <input id={field} class={page ? "input" : undefined} type="text" aria-label="Goal" placeholder="Describe the objective"
        autofocus={!page} value={editor.proposed()} onInput={(event) => editor.setDraft(event.currentTarget.value)} />
      <div class={page ? "session-tool-page__actions" : undefined}>
        <button type="submit" class={page ? "button button--primary" : undefined} disabled={!editor.canSubmit()}>{editor.goalActive() ? "Update goal" : "Set goal"}</button>
        <Show when={page && editor.goalActive()}>{stop()}</Show>
      </div>
    </form>
    <Show when={editor.generating() && !editor.goalActive()}>
      <button type="button" class={page ? "button button--secondary" : undefined} disabled={!editor.available()} onClick={() => editor.stop()}>Cancel goal request</button>
    </Show>
  </>
}

export function SessionGoalPage(props: { readonly sessionID?: string }) {
  const remote = useRemote()
  const editor = createGoalEditor()
  createEffect(() => {
    editor.source()
    editor.setDraft(undefined)
  })
  createEffect(() => {
    if (editor.goalActive() && editor.proposed().trim() === editor.goal()?.text) editor.setDraft(undefined)
  })
  return <section class="session-tool-page" data-suite-surface="session-goal">
    <Show when={props.sessionID && remote.state().view?.autonomy && remote.state().view?.id === props.sessionID} fallback={<p role="status">{sessionToolPrerequisite(76)}</p>}>
      <GoalPanel editor={editor} />
    </Show>
  </section>
}

export function ComposerStatus(props: { readonly onCycleApproval: () => void }) {
  const remote = useRemote()
  const [open, setOpen] = createSignal<"goal">()
  const [phone, setPhone] = createSignal(false)
  const [goalSheet, setGoalSheet] = createSignal(false)
  const [leaving, setLeaving] = createSignal(false)
  const [navNotice, setNavNotice] = createSignal<string>()
  const [position, setPosition] = createSignal({ left: 8, top: 8, width: 320 })
  let goalTrigger: HTMLButtonElement | undefined
  let popover: HTMLDivElement | undefined
  let closeGoalSheet: (() => void) | undefined
  const view = () => remote.state().view
  const autonomy = () => view()?.autonomy
  const reachable = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const editor = createGoalEditor()
  const { goal, goalActive, goalSetting, generating, busy, requestLabel, announce } = editor
  const { execution, executionLabel, executionSwitchTo, executionPending, approvalPending, approval, details, switchTo } = useAutonomyControls(view)
  const close = (focus = false) => {
    if (!open() || leaving()) return
    const trigger = goalTrigger
    if (focus || popover?.contains(document.activeElement)) trigger?.focus()
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) setOpen(undefined)
    else setLeaving(true)
  }
  const finish = (event: AnimationEvent) => {
    if (event.target !== event.currentTarget || event.animationName !== "session-status-out" || !leaving()) return
    setOpen(undefined)
    setLeaving(false)
  }
  const goalSource = editor.source
  let sessionID = goalSource()
  createEffect(() => {
    const next = view()
    if (sessionID === goalSource() && next?.autonomy) return
    sessionID = goalSource()
    close()
    setGoalSheet(false)
    editor.setDraft(undefined)
  })
  const reposition = () => {
    const trigger = goalTrigger
    if (!trigger || !popover) return
    const rect = trigger.getBoundingClientRect()
    const width = Math.min(320, window.innerWidth - 16)
    const height = popover.offsetHeight
    setPosition({ left: Math.min(Math.max(8, rect.left), window.innerWidth - width - 8), top: rect.top - height >= 8 ? rect.top - height - 8 : Math.min(rect.bottom + 8, window.innerHeight - height - 8), width })
  }
  const dismissGoal = (focus = true) => { if (phone()) closeGoalSheet?.(); else close(focus) }
  const openGoal = () => {
    setNavNotice(undefined)
    if (phone()) { setGoalSheet(true); return }
    setLeaving(false)
    setOpen("goal")
    queueMicrotask(() => {
      reposition()
      const input = popover?.querySelector<HTMLInputElement>("input")
      if (input) input.focus()
      else popover?.querySelector<HTMLButtonElement>("button")?.focus()
    })
  }
  const toggle = () => {
    if (!phone() && open() === "goal" && !leaving()) { close(true); return }
    openGoal()
  }
  onMount(() => {
    const stop = onSessionToolScreen(76, (event) => {
      if (goalTrigger?.closest("[inert]") || document.querySelector('[data-suite-surface="session-goal"]')) return
      if (!claimSessionToolJump(event)) return
      if (!autonomy()) {
        setNavNotice(sessionToolPrerequisite(76))
        return
      }
      openGoal()
    })
    onCleanup(stop)
  })
  onMount(() => {
    const media = window.matchMedia("(max-width: 767px)")
    const follow = () => {
      setPhone(media.matches)
      if (media.matches) close()
      else setGoalSheet(false)
    }
    setPhone(media.matches)
    media.addEventListener("change", follow)
    onCleanup(() => media.removeEventListener("change", follow))
  })
  onMount(() => {
    const outside = (event: PointerEvent) => {
      if (open() && !leaving() && event.target instanceof Node && !popover?.contains(event.target) && !goalTrigger?.contains(event.target)) close()
    }
    document.addEventListener("pointerdown", outside)
    window.addEventListener("resize", reposition)
    window.addEventListener("scroll", reposition, true)
    onCleanup(() => {
      document.removeEventListener("pointerdown", outside)
      window.removeEventListener("resize", reposition)
      window.removeEventListener("scroll", reposition, true)
    })
  })
  const goalPanel = () => <GoalPanel editor={editor} dismiss={dismissGoal} />
  return <div class="session-status" role="group" aria-label="Session status and autonomy" data-tooltip-group>
    <Show when={view()}>
    <button type="button" class="session-status__autonomous-trigger" aria-busy={approvalPending() || undefined} aria-label={details()} aria-description={approvalPending() ? "Updating approval…" : switchTo()} data-tooltip={`${details()} · ${switchTo()}`} disabled={!autonomy() || !reachable()} onClick={() => props.onCycleApproval()}><span class="session-status__autonomous-icon"><Icon name="shield" size={16} /></span><span class="session-status__autonomous-label">{approval()}</span><Show when={approvalPending()}><span aria-hidden="true">…</span></Show></button>
    </Show>
    <Show when={autonomy()}>
    <button type="button" class="session-status__execution-trigger" classList={{ "session-status__execution-trigger--full": execution() === "full_access" }} aria-busy={executionPending() || undefined} aria-label={`Execution: ${executionLabel()}`} aria-description={executionPending() ? "Updating execution…" : executionSwitchTo()} data-tooltip={`Execution: ${executionLabel()} · ${executionSwitchTo()}`} disabled={!reachable()} onClick={() => void remote.store.setExecution(nextExecutionMode(execution()))}><span class="session-status__execution-label">{executionLabel()}</span><Show when={executionPending()}><span aria-hidden="true">…</span></Show></button>
    <button ref={goalTrigger} type="button" class="session-status__goal-trigger" classList={{ "session-status__goal-trigger--active": goalActive() || goalSetting() }} data-goal-progress={requestLabel() ? "" : undefined} aria-label={requestLabel() ?? (goalActive() ? "Goal active" : "Goal off")} aria-busy={goalSetting() || generating() ? "true" : undefined} aria-haspopup="dialog" aria-expanded={goalControlExpanded({ popover: open() === "goal", leaving: leaving(), sheet: goalSheet() })} onClick={toggle}>
      <span class="session-status__goal-label">Goal</span>{" "}
      <Show when={goalActive()} fallback={<span>off</span>}><span class="session-status__goal-count" aria-hidden="true">{goal()?.iteration}</span></Show>
      <GoalProgress label={requestLabel()} busy={busy()}/>
    </button>
    <Show when={open()}><Portal><div ref={popover} class="session-status__popover" classList={{ "session-status__goal-popover": open() === "goal", "session-status__popover--leaving": leaving() }} role="dialog" aria-label="Goal details" aria-hidden={leaving() ? "true" : undefined} inert={leaving()} style={{ left: `${position().left}px`, top: `${position().top}px`, width: `${position().width}px` }} onAnimationEnd={finish} onAnimationCancel={finish} onKeyDown={(event) => { if (event.key === "Escape" && !leaving()) { event.preventDefault(); close(true) } }}>
      <Show when={open() === "goal"}>{goalPanel()}</Show>
    </div></Portal></Show>
    <Show when={goalSheet()}><Portal><Modal class="overlay--confirm" label="Goal" returnFocus={goalTrigger!} onClose={() => setGoalSheet(false)} requestClose={(handoff) => { closeGoalSheet = handoff }}><div class="session-status__goal-sheet">{goalPanel()}</div></Modal></Portal></Show>
    </Show>
    <span class="visually-hidden session-status__announce" role="status" aria-live="polite">{announce() ?? navNotice() ?? ""}</span>
  </div>
}
