import { For, Show, createEffect, createSignal, onCleanup, onMount } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { approvalModeWord, approvalWord, autonomyLabels, executionModeWord, nextApprovalMode, nextExecutionMode } from "../autonomy"
import { goalAcceptedLabel, goalProgressLabel, reviewItemsInScope } from "../projection"
import { createRemoteQuery } from "../query"
import { DotTrail } from "./dot-trail"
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

export function ComposerStatus(props: { readonly onCycleApproval: () => void }) {
  const remote = useRemote()
  const [open, setOpen] = createSignal<"goal">()
  const [phone, setPhone] = createSignal(false)
  const [goalSheet, setGoalSheet] = createSignal(false)
  const [leaving, setLeaving] = createSignal(false)
  const [draft, setDraft] = createSignal<string>()
  const [navNotice, setNavNotice] = createSignal<string>()
  const [position, setPosition] = createSignal({ left: 8, top: 8, width: 320 })
  let goalTrigger: HTMLButtonElement | undefined
  let popover: HTMLDivElement | undefined
  let closeGoalSheet: (() => void) | undefined
  const view = () => remote.state().view
  const autonomy = () => view()?.autonomy
  const goal = () => autonomy()?.goal
  const goalActive = () => goal()?.status === "active"
  const objective = () => goalActive() ? goal()?.text ?? "" : ""
  const proposed = () => draft() ?? objective()
  const requestStatus = () => autonomy()?.goalRequest?.status
  const generating = () => requestStatus() === "accepted" || requestStatus() === "generating"
  const goalSetting = () => remote.state().mutations.some((mutation) => {
    if (mutation.sessionID !== view()?.id || mutation.kind !== "goal" || typeof mutation.input.goal !== "string" || mutation.state !== "sending") return false
    const reported = autonomy()?.goalRequest
    return !(reported?.status === "active" && reported.generation === mutation.input.generation && reported.text === mutation.input.goal)
  })
  const reachable = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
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
  const goalSource = remote.select(state => JSON.stringify([state.activeDeviceID, state.view?.id, state.view?.sourceEpoch]))
  let sessionID = goalSource()
  createEffect(() => {
    const next = view()
    if (sessionID === goalSource() && next?.autonomy) return
    sessionID = goalSource()
    close()
    setGoalSheet(false)
    setDraft(undefined)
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
  const requestLabel = () => goalSetting() ? "Setting goal" : requestStatus() === "failed"
    ? `Goal failed · ${autonomy()?.goalRequest?.failure ?? "unknown"}` : generating() ? `Goal ${requestStatus()}` : undefined
  const acceptedLabel = () => goalAcceptedLabel(goal()?.accepted, goalSetting() || generating())
  const terminalLabel = () => sessionGoalTerminalLabel(goal())
  const canSubmitGoal = () => !!proposed().trim() && proposed().trim() !== objective().trim() && reachable() && !goalSetting() && !generating() && !!view()?.id && view()?.id === remote.state().activeSessionID
  const goalPanel = () => <>
    <Show when={requestLabel()}>{(label) =>
      <p role="status">{label()} · {autonomy()?.goalRequest?.text}</p>
    }</Show>
    <Show when={acceptedLabel()}>{(accepted) => <span class="session-status__goal-accepted" role="status">{accepted()}</span>}</Show>
    <Show when={terminalLabel()}>{(terminal) => <p class="session-status__goal-terminal" role="status">{terminal()}</p>}</Show>
    <Show when={goalActive()}>
      <p>{goal()?.text}</p>
      <Show when={goal()}>{(current) => <span>{goalProgressLabel(current())}</span>}</Show>
      <button type="button" onClick={() => { dismissGoal(); void remote.store.stopGoal() }}>Stop goal</button>
    </Show>
    <form onSubmit={(event) => {
      event.preventDefault()
      const text = proposed().trim()
      const owner = goalSource()
      if (!canSubmitGoal()) return
      void remote.store.setGoal(text).then(accepted => {
        if (!accepted || goalSource() !== owner || proposed().trim() !== text) return
        setDraft(undefined)
        dismissGoal()
      })
    }}>
      <label for="session-status-goal">Goal</label>
      <input id="session-status-goal" type="text" aria-label="Goal" placeholder="Describe the objective"
        autofocus value={proposed()} onInput={(event) => setDraft(event.currentTarget.value)} />
      <button type="submit" disabled={!canSubmitGoal()}>{goalActive() ? "Update goal" : "Set goal"}</button>
    </form>
    <Show when={generating() && !goalActive()}>
      <button type="button" onClick={() => void remote.store.stopGoal()}>Cancel goal request</button>
    </Show>
  </>
  return <div class="session-status" role="group" aria-label="Session status and autonomy" data-tooltip-group>
    <Show when={view()}>
    <button type="button" class="session-status__autonomous-trigger" aria-busy={approvalPending() || undefined} aria-label={details()} aria-description={approvalPending() ? "Updating approval…" : switchTo()} data-tooltip={`${details()} · ${switchTo()}`} disabled={!autonomy() || !reachable()} onClick={() => props.onCycleApproval()}><span class="session-status__autonomous-icon"><Icon name="shield" size={16} /></span><span class="session-status__autonomous-label">{approval()}</span><Show when={approvalPending()}><span aria-hidden="true">…</span></Show></button>
    </Show>
    <Show when={autonomy()}>
    <button type="button" class="session-status__execution-trigger" classList={{ "session-status__execution-trigger--full": execution() === "full_access" }} aria-busy={executionPending() || undefined} aria-label={`Execution: ${executionLabel()}`} aria-description={executionPending() ? "Updating execution…" : executionSwitchTo()} data-tooltip={`Execution: ${executionLabel()} · ${executionSwitchTo()}`} disabled={!reachable()} onClick={() => void remote.store.setExecution(nextExecutionMode(execution()))}><span class="session-status__execution-label">{executionLabel()}</span><Show when={executionPending()}><span aria-hidden="true">…</span></Show></button>
    <button ref={goalTrigger} type="button" class="session-status__goal-trigger" classList={{ "session-status__goal-trigger--active": goalActive() || goalSetting() }} data-goal-progress={requestLabel() ? "" : undefined} aria-label={requestLabel() ?? (goalActive() ? "Goal active" : "Goal off")} aria-busy={goalSetting() || generating() ? "true" : undefined} aria-haspopup="dialog" aria-expanded={goalControlExpanded({ popover: open() === "goal", leaving: leaving(), sheet: goalSheet() })} onClick={toggle}>
      <span class="session-status__goal-label">Goal</span>{" "}
      <Show when={goalActive()} fallback={<span>off</span>}><span class="session-status__goal-count" aria-hidden="true">{goal()?.iteration}</span></Show>
      <Show when={requestLabel()}>
        <span class="session-status__goal-progress" aria-hidden="true">
          <span>{goalSetting() || generating() ? "Goal…" : "Failed"}</span>
          <Show when={generating() || goalSetting()}><DotTrail /></Show>
        </span>
      </Show>
    </button>
    <Show when={open()}><Portal><div ref={popover} class="session-status__popover" classList={{ "session-status__goal-popover": open() === "goal", "session-status__popover--leaving": leaving() }} role="dialog" aria-label="Goal details" aria-hidden={leaving() ? "true" : undefined} inert={leaving()} style={{ left: `${position().left}px`, top: `${position().top}px`, width: `${position().width}px` }} onAnimationEnd={finish} onAnimationCancel={finish} onKeyDown={(event) => { if (event.key === "Escape" && !leaving()) { event.preventDefault(); close(true) } }}>
      <Show when={open() === "goal"}>{goalPanel()}</Show>
    </div></Portal></Show>
    <Show when={goalSheet()}><Portal><Modal class="overlay--confirm" label="Goal" returnFocus={goalTrigger!} onClose={() => setGoalSheet(false)} requestClose={(handoff) => { closeGoalSheet = handoff }}><div class="session-status__goal-sheet">{goalPanel()}</div></Modal></Portal></Show>
    </Show>
    <span class="visually-hidden session-status__announce" role="status">{goalSetting() ? "Setting goal…" : requestLabel() ?? navNotice() ?? ""}</span>
  </div>
}
