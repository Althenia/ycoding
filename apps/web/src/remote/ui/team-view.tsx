import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, untrack, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { TeamAnswerForm } from "./subagent-bar"
import { LoadingPlaceholder } from "./loading"
import { TeamConversation } from "./team-conversation"
import { TeamChildren } from "./team-children"
import { claimSessionToolJump, onSessionToolScreen } from "./session-tool-nav"
import { SwarmHierarchy } from "./swarm-board"
import { SwarmPane } from "./swarm-pane"
import { latestBranch } from "./agent-branch"
import { AgentDetailView, OpsShellRow, OpsTaskRow, OpsFilterBar, OpsUndoBar, ShellOutputView, ShellsOpsView, SubagentsOpsView, TeamTreeOpsView } from "./team-ops-views"
import { isServer } from "solid-js/web"
import { createDocumentVisibility } from "./visibility"
import {
  clearOpsFilters,
  collectOpsMachines,
  collectOpsProjects,
  stopOwnedWork,
  createEmptyArchiveState,
  defaultOpsFilters,
  isElementCurrentlyVisible,
  machineNameOf,
  isShellRunning,
  isTaskRunning,
  nextShellDetailAfterRestart,
  projectNameOf,
  removeOpsGroup,
  resolveOpsProjectID,
  restoreLastRemovedGroup,
  sameOpsScope,
  shellPidMatches,
  shouldPollOpsShells,
  shouldPollTeamShellOutput,
  startOpsShellRefreshLoop,
  validateOpsRemoveShell,
  validateOpsRemoveTask,
  validateOpsRestoreGroup,
  type OpsMachineRef,
  type OpsProjectRef,
  type OpsView,
} from "./team-ops"
import type { ReviewItemView } from "../projection"
import { createTeamShellReader, shellExecution, taskExecution, canAnswerSubagent, canCancelSubagent, canContinueRecovery, formatElapsed, isActiveSubagent, pinAction, isDeferredQuestion, shellOwnerLabel, readableSessionTitle, shellSessionName, taskStateLabel, teamActivityLabel, teamSwarmMembers, emptySwarmExecution, teamShellCommand, shellRows, taskRows, usageSlots, runningExecution, type SwarmExecutionView, type TeamActionOutcome, type TeamPanelData, type TeamShell, type TeamShellOutput, type TeamSubagent } from "./team-model"
import "./team-view.css"

type Tab = "subagents" | "review" | "shell" | "side-chats" | "swarm"
const baseTabs: readonly Tab[] = ["subagents", "review", "shell", "side-chats"]
const tabMeta: Readonly<Record<Tab, { readonly label: string; readonly icon: IconName }>> = {
  subagents: { label: "Subagents", icon: "team" },
  review: { label: "Review", icon: "alert" },
  shell: { label: "Shell", icon: "terminal" },
  "side-chats": { label: "Side chats", icon: "chat" },
  swarm: { label: "Swarm", icon: "team" },
}

function StateMark(props: { readonly state: TeamSubagent["state"] }): JSX.Element {
  const icon = (): IconName | undefined => props.state === "completed" ? "check" : props.state === "failed" || props.state === "lost" ? "alert" : props.state === "cancelled" ? "minus" : undefined
  return <span class={`team-view__mark team-view__mark--${props.state}`} aria-hidden="true">
    <Show when={icon()} fallback={<span class="status-dot" />}>{(name) => <Icon name={name()} size={16} />}</Show>
  </span>
}

const shellMark: Readonly<Record<TeamPanelData["shells"][number]["status"], TeamSubagent["state"]>> = { running: "running", exited: "completed", timeout: "failed", "memory-limit": "failed", killed: "cancelled" }
export const shellStatusLabel = (shell: TeamShell, killRequested: boolean) =>
  killRequested && shell.status === "running" ? "kill requested · exit not confirmed" : shell.status

export const recordKillOutcome = (requested: Readonly<Record<string, true>>, shellID: string, outcome: TeamActionOutcome): Readonly<Record<string, true>> =>
  outcome.status === "ok" ? { ...requested, [shellID]: true } : requested

const usageKeys = ["tokens", "cost", "context", "cache"] as const

function TaskUsage(props: { readonly task: () => TeamSubagent; readonly loading: () => boolean; readonly accountingUnsupported: () => boolean }): JSX.Element {
  const slots = createMemo(() => usageSlots(props.task(), { loading: props.loading(), accountingUnsupported: props.accountingUnsupported() }))
  const empty = () => slots().every((slot) => slot.state === "unreported")
  return <div class="team-view__usage-well" data-empty={empty() ? "true" : undefined}><dl class="team-view__usage" aria-busy={props.loading()}>
    <For each={usageKeys}>{(key) => {
      const slot = () => slots().find((entry) => entry.key === key)!
      return <div class="team-view__usage-cell" data-slot={key} data-state={slot().state}>
        <dt data-tooltip={slot().label}>{slot().label}</dt>
        <dd><Show when={slot().state === "loading"} fallback={slot().value}><span class="team-view__skeleton" aria-hidden="true" /><span class="visually-hidden">Fetching…</span></Show>
          <Show when={slot().meter !== undefined}><span class="team-view__meter" role="img" aria-label={`${Math.round((slot().meter ?? 0) * 100)}% of context used`}><span style={{ "inline-size": `${Math.round((slot().meter ?? 0) * 100)}%` }} /></span></Show></dd>
      </div>
    }}</For>
  </dl><Show when={empty()}><p class="team-view__usage-none">Usage not received yet</p></Show></div>
}

export function TeamHeading(props: { readonly data: () => TeamPanelData }): JSX.Element {
  return <div class="team-view__heading"><h2>Team</h2><span>{teamActivityLabel(props.data())}</span></div>
}

function useTeamTime(data: () => TeamPanelData, now: () => number) {
  const visible = createDocumentVisibility()
  const [time, setTime] = createSignal(now())
  const running = createMemo(() => visible() && (data().tasks.some(task => isActiveSubagent(task.state)) || data().shells.some(isShellRunning)))
  createEffect(() => {
    if (!running()) return
    setTime(now())
    const timer = setInterval(() => setTime(now()), 1000)
    onCleanup(() => clearInterval(timer))
  })
  return time
}

function useShellReader(props: {
  readonly data: () => TeamPanelData
  readonly connected?: boolean
  readonly onViewShell: (ownerID: string, shellID: string, cursor?: number) => Promise<TeamShellOutput>
}, active: (id: string) => boolean) {
  const visible = createDocumentVisibility()
  const reader = createTeamShellReader(props.onViewShell)
  const current = () => props.data().shells.find(item => item.id === reader.state()?.shell.id)
  const enabled = createMemo(() => props.connected !== false && visible() && active(reader.state()?.shell.id ?? "") && props.data().shellStatus === "ready")
  const pending = createMemo(() => enabled() && reader.pending())
  createEffect(() => {
    if (!pending()) return
    const page = reader.state()?.page
    const timer = setInterval(() => void reader.refresh(current()), page && page.cursor < page.size ? 100 : 1000)
    onCleanup(() => clearInterval(timer))
  })
  onCleanup(reader.close)
  return { ...reader, enabled, retry: () => enabled() && reader.retry(current()) }
}

export function RunningExecution(props: {
  readonly data: () => TeamPanelData
  readonly onOpen: (id: string) => void
  readonly onInspect?: (detail: TeamOpsDetailRef) => void
  readonly projects?: readonly OpsProjectRef[]
  readonly now?: () => number
  readonly onNavigate?: (screen: number) => void
}): JSX.Element {
  const running = createMemo(() => runningExecution(props.data()))
  const now = useTeamTime(props.data, props.now ?? Date.now)
  const taskIDs = createMemo(() => running().tasks.map(task => task.sessionID))
  const shellIDs = createMemo(() => running().shells.map(shell => shell.id))
  const task = (id: string) => running().tasks.find(task => task.sessionID === id)!
  const shell = (id: string) => running().shells.find(shell => shell.id === id)!
  const navigate = (screen: number) => props.onNavigate ? props.onNavigate(screen) : window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: screen }))
  const heading = (title: string, count: number, screen: number, partial: boolean) => <div class="team-ops__group-head">
    <button type="button" class="team-ops__group-link" onClick={() => navigate(screen)}>{title}<small>{count}{partial ? "+" : ""}</small><Icon name="arrow-up-right" size={14} /></button>
    <span>Elapsed</span>
  </div>
  return <div class="team-view running-ops" data-ops-view="running">
    <h3>Running<Show when={!running().taskNotice && !running().shellNotice}><small> · {taskIDs().length + shellIDs().length} active tasks</small></Show></h3>
    <section aria-label="Running subagents">
      <Show when={running().taskNotice}>{notice => <p role="status">{notice()}</p>}</Show>
      <Show when={taskIDs().length} fallback={<Show when={!running().taskNotice}><p>No subagents at work right now.</p></Show>}>
        {heading("Subagents", taskIDs().length, 9, !!props.data().next)}
        <For each={taskIDs()}>{id => <OpsTaskRow task={task(id)} compact projects={props.projects ?? []} now={now} action={props.onInspect ? "Inspect" : "Open"}
          onSelect={() => props.onInspect ? props.onInspect({ kind: "agent", id }) : props.onOpen(id)} />}</For>
      </Show>
    </section>
    <section aria-label="Running shells">
      <Show when={running().shellNotice}>{notice => <p role="status">{notice()}</p>}</Show>
      <Show when={shellIDs().length} fallback={<Show when={!running().shellNotice}><p>No shells running right now.</p></Show>}>
        {heading("Shells", shellIDs().length, 10, !!(props.data().shellRunningTruncated ?? props.data().shellTruncated))}
        <For each={shellIDs()}>{id => <OpsShellRow shell={shell(id)} ownerLabel={shellOwnerLabel(shell(id), props.data())} compact projects={props.projects ?? []} now={now}
          onSelect={() => props.onInspect ? props.onInspect({ kind: "shell", id }) : props.onOpen(shell(id).ownerID)} />}</For>
      </Show>
    </section>
    <div class="team-ops__dock-links">
      <button type="button" onClick={() => navigate(8)}><Icon name="team" size={18} />View team</button>
      <button type="button" onClick={() => navigate(7)}><Icon name="folder" size={18} />View projects</button>
    </div>
  </div>
}

export function TeamView(props: {
  readonly data: () => TeamPanelData
  readonly sessionSummary?: () => { readonly contextLabel?: string; readonly contextTokens?: string; readonly contextFraction?: number; readonly autonomyLabel?: string; readonly goalText?: string; readonly goalIteration?: number } | undefined
  readonly onOpenAutonomy?: () => void
  readonly currentSessionID: string
  readonly now: () => number
  readonly sheet: boolean
  readonly onClose: () => void
  readonly onOpen: (sessionID: string) => void
  readonly onReadBranch?: (sessionID: string, signal: AbortSignal) => Promise<string | undefined>
  readonly onReadDirectory?: (sessionID: string, signal: AbortSignal) => Promise<string | undefined>
  readonly onCancel: (childID: string) => Promise<TeamActionOutcome>
  readonly connectionKey?: string
  readonly connected?: boolean
  readonly answerBlocked?: boolean
  readonly onAnswer: (childID: string, questionID: string, text: string) => Promise<TeamActionOutcome>
  readonly onPin: (childID: string, pinned: boolean) => Promise<TeamActionOutcome>
  readonly onContinueRecovery: (childID: string) => Promise<TeamActionOutcome>
  readonly onLoadOlder: () => Promise<void>
  readonly onViewShell: (ownerID: string, shellID: string, cursor?: number) => Promise<TeamShellOutput>
  readonly onKillShell: (shellID: string, expectedPid?: number) => Promise<TeamActionOutcome>
  readonly onRefreshShells?: () => Promise<void>
  readonly onOpenSideChat: (sessionID: string) => void
  readonly onCreateSideChat: () => Promise<{ readonly status: "ok"; readonly sessionID: string } | Exclude<TeamActionOutcome, { readonly status: "ok" }>>
  readonly onLoadOlderSideChats: () => Promise<void>
  readonly swarm?: () => SwarmExecutionView | undefined
  readonly swarmReadStatus?: () => "loading" | "unavailable" | undefined
  readonly reviewCount?: () => number
  readonly reviewContent?: JSX.Element
  readonly reviewEnabled?: boolean
  readonly reviewRequest?: number
  readonly reviewItems?: readonly ReviewItemView[]
  readonly onDecideRecovery?: (itemID: string, choice: "continue" | "stop") => Promise<boolean> | void
  readonly projects?: readonly OpsProjectRef[]
  readonly machines?: readonly OpsMachineRef[]
  readonly activeMachineID?: string
  readonly opsView?: Exclude<OpsView, "projects">
  readonly openMachineMenu?: number
  readonly onOpenProject?: (projectID: string) => void
  readonly onMessageSubagent?: (childID: string, text: string, delivery?: "steer" | "queue") => Promise<TeamActionOutcome>
  readonly onResumeSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRemoveSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRestoreSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRemoveShell?: (shellID: string) => Promise<TeamActionOutcome>
  readonly onRestoreShell?: (shellID: string) => Promise<TeamActionOutcome>
  readonly onRestartShell?: (shellID: string, expectedPid?: number) => Promise<TeamActionOutcome>
}): JSX.Element {
  const [tab, setTab] = createSignal<Tab>("subagents")
  const [opsMode, setOpsMode] = createSignal<Exclude<OpsView, "projects"> | undefined>(props.opsView)
  const [opsDetail, setOpsDetail] = createSignal<TeamOpsDetailRef>()
  const workspaceMode = () => {
    const mode = opsMode()
    return !mode || mode === "running" ? "team" : mode
  }
  createEffect(on(() => props.opsView, mode => { setOpsMode(mode); setOpsDetail(undefined) }, { defer: true }))
  createEffect(() => {
    const stop = onSessionToolScreen(74, (event) => {
      if (!claimSessionToolJump(event)) return
      setOpsMode(undefined)
      setOpsDetail(undefined)
      setTab("side-chats")
      queueMicrotask(() => {
        const button = section?.querySelector<HTMLButtonElement>('[data-action="new-side-chat"]')
          ?? section?.querySelector<HTMLButtonElement>('[role="tab"][data-tab="side-chats"]')
        button?.focus({ preventScroll: true })
      })
    })
    onCleanup(stop)
  })
  createEffect(() => { if ((props.reviewRequest ?? 0) > 0) setTab("review") })
  const tabbed = () => !props.sheet || props.reviewEnabled === true
  const tabs = (): readonly Tab[] => [...baseTabs.filter((value) => value !== "review" || props.reviewEnabled === true), ...(props.swarm?.() === undefined ? [] : ["swarm" as const])]
  const [expanded, setExpanded] = createSignal<HTMLButtonElement>()
  const [selectedChild, setSelectedChild] = createSignal<string>()
  const [descendants, setDescendants] = createSignal<readonly TeamSubagent[]>([])
  const [childCursors, setChildCursors] = createSignal<Readonly<Record<string, string | undefined>>>({})
  const directTask = () => props.data().tasks.find((task) => task.sessionID === selectedChild())
  const selectedTask = () => directTask() === undefined ? undefined : descendants().at(-1) ?? directTask()
  createEffect(() => { selectedChild(); setDescendants([]); setChildCursors({}) })
  let childTrigger: HTMLButtonElement | undefined
  let childScroll: HTMLElement | null = null
  let childTop = 0
  const backToChildren = () => {
    setSelectedChild(undefined)
    setDescendants([])
    queueMicrotask(() => { if (childScroll) childScroll.scrollTop = childTop; childTrigger?.focus({ preventScroll: true }) })
  }
  const [confirm, setConfirm] = createSignal<{ readonly kind: "cancel" | "kill"; readonly id: string; readonly execution: string; readonly label: string; readonly trigger: HTMLButtonElement }>()
  const [working, setWorking] = createSignal<string>()
  const [requestedKills, setRequestedKills] = createSignal<Readonly<Record<string, true>>>({})
  const [error, setError] = createSignal<string>()
  const [answerID, setAnswerID] = createSignal<string>()
  const [continuing, setContinuing] = createSignal<string>()
  const reader = useShellReader(props, shellID => shouldPollTeamShellOutput({ sheet: !tabbed(), tab: tab(), opsMode: opsMode(), opsDetail: undefined, shellID }))
  const output = reader.state
  const familyKey = () => `${props.connectionKey ?? ""}:${props.data().rootID}`
  let familyID = familyKey()
  createEffect(() => {
    const current = familyKey()
    if (current === familyID) return
    familyID = current
    setExpanded(undefined)
    setSelectedChild(undefined)
    setTab("subagents")
    setConfirm(undefined)
    setWorking(undefined)
    setRequestedKills({})
    setAnswerID(undefined)
    reader.close()
    setError(undefined)
    setOpsDetail(undefined)
  })
  let section: HTMLElement | undefined
  const rows = createMemo(() => taskRows(props.data().tasks))
  const shells = createMemo(() => shellRows(props.data().shells))
  const task = (id: string) => props.data().tasks.find((entry) => entry.sessionID === id)!
  const pin = (id: string) => pinAction(task(id))
  const shell = (id: string) => props.data().shells.find((entry) => entry.id === id)!
  const sideChat = (id: string) => props.data().sideChats.find((entry) => entry.id === id)!
  const ownerLabel = (id: string) => {
    const item = props.data().shells.find((entry) => entry.ownerID === id)
    if (!item) return "Subagent"
    return shellOwnerLabel(item, { rootID: props.data().rootID, tasks: props.data().tasks, sideChats: props.data().sideChats })
  }
  const controlsAvailable = () => props.data().shellStatus === "ready" || props.data().sideChatStatus === "ready" || props.data().tasks.some((entry) => entry.tokens !== undefined)
  const canConfirm = () => {
    const item = confirm()
    if (!item || props.connected === false || !controlsAvailable() || props.data().status !== "ready") return false
    return item.kind === "cancel" ? props.data().tasks.some((task) => task.sessionID === item.id && taskExecution(task) === item.execution && canCancelSubagent(task.state))
      : props.data().shellStatus === "ready" && props.data().shells.some((shell) => shell.id === item.id && shellExecution(shell) === item.execution && shell.status === "running")
  }
  const selectTab = (value: Tab) => {
    setTab(value)
    section?.querySelector<HTMLButtonElement>(`[role="tab"][data-tab="${value}"]`)?.focus()
  }
  const moveTab = (event: KeyboardEvent, index: number) => {
    const next = event.key === "ArrowRight" ? (index + 1) % tabs().length : event.key === "ArrowLeft" ? (index + tabs().length - 1) % tabs().length
      : event.key === "Home" ? 0 : event.key === "End" ? tabs().length - 1 : undefined
    if (next === undefined) return
    event.preventDefault()
    selectTab(tabs()[next]!)
  }
  const runAction = (item: { readonly kind: "cancel" | "kill"; readonly id: string; readonly execution: string }, action: () => Promise<TeamActionOutcome>, dismiss: () => void) => {
    if (working() !== undefined) return
    const family = familyKey()
    setWorking(item.id)
    setError(undefined)
    void action().then((result) => {
      if (family !== familyKey()) return
      if (result.status !== "ok") setError(result.message)
      else if (item.kind === "kill") setRequestedKills((current) => recordKillOutcome(current, item.execution, result))
    },
      (cause: unknown) => { if (family === familyKey()) setError(cause instanceof Error ? cause.message : "The action could not be completed.") }).finally(() => {
      if (family !== familyKey()) return
      setWorking(undefined)
      if (confirm()?.id === item.id && confirm()?.kind === item.kind) dismiss()
    })
  }
  const runRead = (action: () => Promise<void>) => {
    const family = familyKey()
    setError(undefined)
    void action().catch((cause: unknown) => { if (family === familyKey()) setError(cause instanceof Error ? cause.message : "The page could not be loaded.") })
  }
  const firstLoad = () => props.data().status === "loading" && props.data().tasks.length === 0
  const hasRows = () => props.data().tasks.length > 0 && props.data().status !== "unsupported"
  const controlsUnsupported = () => !controlsAvailable() && props.data().shellStatus === "unsupported" && props.data().sideChatStatus === "unsupported"
  const controlsChecking = () => !controlsAvailable() && (props.data().shellStatus === "loading" || props.data().sideChatStatus === "loading")
  const canControl = () => controlsAvailable() && props.data().status === "ready"
  const sectionCount = (id: string) => props.data().tasks.filter((entry) => isActiveSubagent(entry.state) === (id === "section:active")).length
  const loadedCount = (ready: boolean, count: number, partial?: boolean) => !ready || partial && !count ? undefined : partial ? `${count}+` : count
  const tabCount = (value: Tab) => {
    const data = props.data()
    if (value === "subagents") return loadedCount(data.status === "ready", data.total ?? data.tasks.length, data.total === undefined && !!data.next)
    if (value === "shell") return loadedCount(data.shellStatus === "ready", data.shells.length, data.shellTruncated)
    return value === "review" ? props.reviewCount?.() ?? 0 : value === "swarm" ? props.swarm?.()?.members.length ?? 0 : data.sideChats.length
  }
  const remaining = () => (props.data().total ?? 0) - props.data().tasks.length
  const subagentsPanel = <section id="team-panel-subagents" role={tabbed() ? "tabpanel" : "region"} aria-label={tabbed() ? "Subagents" : undefined} aria-labelledby={tabbed() ? undefined : "team-heading-subagents"} aria-busy={props.data().status === "loading" || props.data().refreshing === true || controlsChecking()} hidden={tabbed() && tab() !== "subagents"} inert={tabbed() && tab() !== "subagents"}>
        <Show when={props.sheet}><div class="team-view__group-heading"><h3 id="team-heading-subagents">Subagent tasks</h3><span class="team-view__count">{tabCount("subagents")}</span></div></Show>
        <Show when={!firstLoad()} fallback={<LoadingPlaceholder kind="team" label="Loading subagents…" />}>
          <Show when={props.data().status === "unsupported" || props.data().status === "error"}><p class="team-view__note" role="status">{props.data().status === "unsupported" ? "Update YCoding on this machine to view subagents." : "Subagents could not be loaded."}</p></Show>
          <Show when={props.data().status === "ready" && controlsUnsupported()}><p class="team-view__note" role="status">Update YCoding on this machine to manage subagents.</p></Show>
          <Show when={props.data().status === "ready" && !controlsAvailable() && !controlsChecking() && !controlsUnsupported()}><p class="team-view__note" role="status">Team controls could not be checked.</p></Show>
          <Show when={tabCount("subagents") === 0 && !props.data().next}><p class="team-view__note" role="status">No subagents have been launched.</p></Show>
          <Show when={hasRows()}>
          <ul class="team-view__list"><For each={rows()}>{(id) => id.startsWith("section:")
            ? <li class="team-view__section"><h3>{id === "section:pinned" ? "Pinned" : id === "section:active" ? "ACTIVE" : "INACTIVE"}</h3><span class="team-view__count">{id === "section:pinned" ? props.data().tasks.filter((entry) => entry.pinnedAt !== undefined).length : sectionCount(id)}{props.data().next ? " loaded" : ""}</span></li>
            : <li class="team-view__task" data-session-id={id} data-state={task(id).state} data-attached={id === props.currentSessionID ? "true" : undefined}>
              <div class="team-view__row">
                <span class="team-view__state"><StateMark state={task(id).state} /><span>{working() === id ? "cancelling…" : taskStateLabel(task(id))}</span></span>
                <strong class="team-view__title" data-tooltip={`${task(id).agent ?? "Agent not recorded"} · ${task(id).description}`}>{task(id).agent ?? "Agent not recorded"} · {task(id).description}</strong>
                <div class="team-view__actions">
                  <button type="button" class="team-view__icon" data-action="open" aria-label={`Open ${task(id).description}`} data-tooltip="Open" onClick={() => props.onOpen(id)}><Icon name="external" size={16} /></button>
                  <button type="button" class="team-view__icon team-view__pin" data-action={pin(id).action} aria-label={pin(id).label} data-tooltip={pin(id).title} disabled={props.data().status !== "ready" || working() !== undefined} onClick={() => {
                    if (working() !== undefined) return
                    const family = familyKey()
                    setWorking(id)
                    setError(undefined)
                    void props.onPin(id, !pin(id).pinned).then((result) => { if (family === familyKey() && result.status !== "ok") setError(result.message) },
                      (cause: unknown) => { if (family === familyKey()) setError(cause instanceof Error ? cause.message : "Pin state could not be changed.") }).finally(() => { if (family === familyKey()) setWorking(undefined) })
                  }}><Icon name="pin" size={16} /></button>
                  <Show when={!controlsUnsupported() && canCancelSubagent(task(id).state)}><button type="button" class="team-view__icon team-view__icon--danger" data-action="cancel" aria-label={`Cancel ${task(id).description}`} data-tooltip={controlsChecking() ? "Checking Team controls…" : "Cancel"}
                    disabled={!canControl() || working() !== undefined} onClick={(event) => setConfirm({ kind: "cancel", id, execution: taskExecution(task(id)), label: task(id).description, trigger: event.currentTarget })}><Icon name="stop" size={16} /></button></Show>
                  <Show when={!controlsUnsupported() && canContinueRecovery(task(id))}><button type="button" class="team-view__answer" data-action="continue-recovery" disabled={!canControl() || working() !== undefined || continuing() === id} onClick={() => {
                    const family = familyKey()
                    setContinuing(id)
                    setError(undefined)
                    void props.onContinueRecovery(id).then((result) => { if (family === familyKey() && result.status !== "ok") setError(result.message) },
                      (cause: unknown) => { if (family === familyKey()) setError(cause instanceof Error ? cause.message : "The subagent could not be continued.") }).finally(() => { if (family === familyKey()) setContinuing(undefined) })
                  }}><Icon name="arrow-right" size={16} /><span>{continuing() === id ? "Continuing…" : "Continue"}</span></button></Show>
                  <Show when={!controlsUnsupported() && canAnswerSubagent(task(id), props.reviewItems)}><button type="button" class="team-view__answer" data-action="answer" aria-expanded={answerID() === id} disabled={!canControl()} onClick={() => setAnswerID(answerID() === id ? undefined : id)}><Icon name="chat" size={16} /><span>Answer</span></button></Show>
                </div>
              </div>
              <Show when={[task(id).modelLabel, id === props.currentSessionID ? "attached" : undefined, task(id).startedAt === undefined ? undefined : formatElapsed(task(id).startedAt, isActiveSubagent(task(id).state) ? props.now() : task(id).updatedAt)].filter((item) => item !== undefined).join(" · ")}>{(meta) => <p class="team-view__meta">{meta()}</p>}</Show>
              <TaskUsage task={() => task(id)} loading={() => props.data().economicsLoading === true} accountingUnsupported={() => props.data().accountingUnsupported === true} />
              <Show when={!controlsUnsupported() && isDeferredQuestion(task(id), props.reviewItems)}><p class="team-view__note" role="status" data-deferred-question={task(id).question?.id}>This question is waiting in Review.</p></Show>
              <Show when={!controlsUnsupported() && canAnswerSubagent(task(id), props.reviewItems) && answerID() === id ? task(id).question?.id : undefined} keyed><TeamAnswerForm question={task(id).question!} blocked={props.answerBlocked} onAnswer={(questionID, text) => props.onAnswer(id, questionID, text)} /></Show>
            </li>}</For></ul>
          </Show>
          <Show when={props.data().next}><button type="button" class="team-view__more" disabled={props.data().pageLoading} onClick={() => runRead(props.onLoadOlder)}>
            {props.data().pageLoading ? "Reaching further back…" : remaining() > 0 ? `+${remaining()} more · Load older` : "Load older"}
          </button></Show>
        </Show>
    </section>
  const shellPanel = <section id="team-panel-shell" role={tabbed() ? "tabpanel" : "region"} aria-label={tabbed() ? "Shell" : undefined} aria-labelledby={tabbed() ? undefined : "team-heading-shell"} hidden={tabbed() && tab() !== "shell"} inert={tabbed() && tab() !== "shell"}>
        <Show when={props.sheet}><div class="team-view__group-heading"><h3 id="team-heading-shell">Shell processes</h3><span class="team-view__count">{tabCount("shell")}</span></div></Show>
        <Show when={props.data().shellStatus !== "unsupported" && (props.data().shellStatus === "ready" || props.data().shells.length > 0)} fallback={props.data().shellStatus === "loading" ? <LoadingPlaceholder kind="team" label="Loading shells…" /> : <p role="status">{props.data().shellStatus === "unsupported" ? "Update YCoding on this machine to manage shells." : "Shells could not be loaded."}</p>}>
          <ul class="team-view__list"><For each={shells()}>{(id) => id.startsWith("owner:")
            ? <li class="team-view__owner"><h3>{ownerLabel(id.slice(6))}</h3></li>
            : <li class="team-view__shell" data-shell-id={id}>
            <div class="team-view__row"><span class="team-view__state"><StateMark state={shellMark[shell(id).status]} /><span>{working() === id ? "killing…" : shellStatusLabel(shell(id), requestedKills()[shellExecution(shell(id))] === true)}</span></span><strong class="team-view__title team-view__title--code" data-tooltip={shell(id).command}>{shell(id).command}</strong></div>
            <p class="team-view__meta">{formatElapsed(shell(id).startedAt, shell(id).completedAt ?? props.now())}</p>
            <div class="team-view__actions"><button type="button" class="team-view__button" data-action="output" disabled={!reader.enabled() || output()?.loading && output()?.shell.id === id} onClick={() => void reader.open(shell(id))}>View output</button>
              <Show when={shell(id).status === "running" && requestedKills()[shellExecution(shell(id))] === undefined}><button type="button" class="team-view__button team-view__button--danger" data-action="kill" disabled={props.connected === false || props.data().shellStatus !== "ready" || working() !== undefined} onClick={(event) => setConfirm({ kind: "kill", id, execution: shellExecution(shell(id)), label: shell(id).command, trigger: event.currentTarget })}>Kill</button></Show></div>
          </li>}</For></ul>
          <Show when={props.data().shellTruncated}><p role="status">Showing a limited family shell list. More shells are available on this machine.</p></Show>
          <Show when={output()}>{(current) => <section class="team-view__output" aria-label="Shell output"><h3>Output</h3><p class="team-view__command"><span>Command</span><code>{teamShellCommand(current().shell, current().page)}</code></p><Show when={current().page?.text} fallback={current().loading ? <LoadingPlaceholder kind="output" label="Loading output…" /> : <Show when={!current().error}><pre tabindex="0">No output reported.</pre></Show>}>{(text) => <pre tabindex="0">{text()}</pre>}</Show>
            <Show when={current().page && current().loading}><LoadingPlaceholder kind="history" label="Loading more output…" /></Show>
            <Show when={current().error}>{(error) => <><p role="status">{error()}</p><button type="button" class="team-view__button" data-action="retry-output" disabled={!reader.enabled()} onClick={() => void reader.retry()}>Retry output</button></>}</Show>
            <Show when={current().page && current().page!.cursor < current().page!.size}><button type="button" class="team-view__button" disabled={current().loading || !reader.enabled()} onClick={() => void reader.retry()}>Load more output</button></Show>
            <Show when={current().page?.truncated}><p>Only the retained output tail is shown.</p></Show></section>}</Show>
        </Show>
    </section>
  const sideChatsPanel = <section id="team-panel-side-chats" role={tabbed() ? "tabpanel" : "region"} aria-label={tabbed() ? "Side chats" : undefined} aria-labelledby={tabbed() ? undefined : "team-heading-side-chats"} hidden={tabbed() && tab() !== "side-chats"} inert={tabbed() && tab() !== "side-chats"}>
        <Show when={props.sheet}><div class="team-view__group-heading"><h3 id="team-heading-side-chats">Side chats</h3><span class="team-view__count">{tabCount("side-chats")}</span></div></Show>
        <Show when={props.data().sideChatStatus !== "unsupported" && (props.data().sideChatStatus === "ready" || props.data().sideChats.length > 0)} fallback={props.data().sideChatStatus === "loading" ? <LoadingPlaceholder kind="team" label="Loading side chats…" /> : <p role="status">{props.data().sideChatStatus === "unsupported" ? "Update YCoding on this machine to use side chats." : "Side chats could not be loaded."}</p>}>
          <button type="button" class="team-view__button team-view__button--primary" data-action="new-side-chat" disabled={working() !== undefined} onClick={() => {
            if (working() !== undefined) return
            const family = familyKey()
            setWorking("new-side-chat")
            setError(undefined)
            void props.onCreateSideChat().then((result) => { if (family !== familyKey()) return; if (result.status === "ok") props.onOpenSideChat(result.sessionID); else setError(result.message) },
              (cause: unknown) => { if (family === familyKey()) setError(cause instanceof Error ? cause.message : "Side chat could not be created.") }).finally(() => { if (family === familyKey()) setWorking(undefined) })
          }}>{working() === "new-side-chat" ? "Creating…" : "New side chat"}</button>
          <ul class="team-view__list"><For each={props.data().sideChats.map((item) => item.id)}>{(id) => <li class="team-view__side-chat" data-session-id={id}>
            <div class="team-view__row"><strong class="team-view__title">{sideChat(id).title}</strong><span class="team-view__time">{new Date(sideChat(id).updatedAt).toLocaleString()}</span>
            <div class="team-view__actions"><button type="button" class="team-view__icon" data-action="open" aria-label={`Open ${sideChat(id).title}`} data-tooltip="Open" onClick={() => props.onOpenSideChat(id)}><Icon name="external" size={16} /></button></div></div>
          </li>}</For></ul>
          <Show when={props.data().sideChatNext}><button type="button" class="team-view__more" data-action="older-side-chats" disabled={props.data().sideChatLoading} onClick={() => runRead(props.onLoadOlderSideChats)}>{props.data().sideChatLoading ? "Reaching further back…" : "Load older side chats"}</button></Show>
          <Show when={props.data().sideChatLoading}><LoadingPlaceholder kind="team" label="Loading older side chats…" /></Show>
        </Show>
    </section>
  const swarmPanel = <Show when={props.swarm?.()}><section id="team-panel-swarm" role={tabbed() ? "tabpanel" : "region"} aria-label="Swarm" hidden={tabbed() && tab() !== "swarm"} inert={tabbed() && tab() !== "swarm"}>
        <SwarmPane execution={() => props.swarm?.() ?? emptySwarmExecution} onOpenSession={props.onOpen} onOpenEvent={() => {}} />
    </section></Show>
  const panel = <section class="team-view" classList={{ "team-view--sheet": props.sheet }} ref={section} aria-label="Team">
    <Show when={props.sheet}><button type="button" class="team-view__button" aria-label="Expand Team" onClick={(event) => setExpanded(event.currentTarget)}>Team overview <Icon name="external" size={16} /></button></Show>
    <Show when={!props.sheet}><div class="team-view__header"><TeamHeading data={props.data} /><div class="team-view__actions"><button type="button" class="team-view__icon" aria-label="Expand Team" data-tooltip="Expand Team" onClick={(event) => setExpanded(event.currentTarget)}><Icon name="external" size={16} /></button><button type="button" class="team-view__close" aria-label="Close Team" onClick={props.onClose}><Icon name="close" size={20} /></button></div></div></Show>
    <Show when={!props.sheet && props.sessionSummary?.()}>{(summary) => <section class="team-view__session-summary" aria-label="Session context and autonomy">
      <Show when={summary().contextLabel}><strong>Context window</strong><span>{summary().contextLabel} · {summary().contextTokens}</span><span class="team-view__meter" role="img" aria-label={summary().contextLabel}><span style={{ "inline-size": `${Math.min(100, (summary().contextFraction ?? 0) * 100)}%` }} /></span></Show>
      <Show when={summary().autonomyLabel}><button type="button" class="team-view__button" onClick={props.onOpenAutonomy}>{summary().autonomyLabel}</button></Show>
      <Show when={summary().goalText}><span>Goal active · {summary().goalText}</span></Show>
    </section>}</Show>
    <Show when={tabbed()}><div class="team-view__tabs" role="tablist" aria-label="Team sections">
      <For each={tabs()}>{(value, index) => <button type="button" role="tab" data-tab={value} aria-selected={tab() === value} aria-controls={`team-panel-${value}`}
        tabIndex={tab() === value ? 0 : -1} onClick={() => selectTab(value)} onKeyDown={(event) => moveTab(event, index())}>
        <Icon name={tabMeta[value].icon} size={16} /><span class="team-view__tab-label">{tabMeta[value].label}</span>{" "}<span class="team-view__count">{tabCount(value)}</span>
      </button>}</For>
    </div></Show>
    <Show when={error()}>{(message) => <p class="team-view__error" role="alert">{message()}</p>}</Show>
    <Show when={props.swarmReadStatus?.()}>{(status) => <p class="team-view__note" role="status">{status() === "loading" ? "Loading Swarm Board…" : "Swarm Board unavailable."}</p>}</Show>
    <Show when={tabbed()} fallback={<>{shellPanel}{subagentsPanel}{sideChatsPanel}{swarmPanel}</>}>
      {subagentsPanel}<Show when={props.reviewEnabled}><section id="team-panel-review" role="tabpanel" aria-label="Review" hidden={tab() !== "review"} inert={tab() !== "review"}>
        <header class="team-view__review-head"><span>Review queue</span><Show when={props.reviewCount?.() !== undefined}><span>{props.reviewCount?.()} pending</span></Show></header>
        {props.reviewContent}</section></Show>{shellPanel}{sideChatsPanel}{swarmPanel}
    </Show>
  </section>
  return <>
    <Show when={opsMode()} fallback={panel}>{mode => <section class="team-view" aria-label="Team">
      <Show when={mode() === "running" && !opsDetail()} fallback={
        <TeamOpsWorkspace {...props} embedded mode={workspaceMode()} initialDetail={opsDetail()}
          onBackToWorkspace={() => { setOpsMode(undefined); setOpsDetail(undefined) }} />
      }>
        <RunningExecution data={props.data} now={props.now} projects={props.projects} onOpen={props.onOpen}
          onInspect={detail => { setOpsDetail(detail); setOpsMode(detail.kind === "agent" ? "subagents" : "shells") }} />
      </Show>
    </section>}</Show>
    <Show when={expanded()}>{(trigger) => <Modal class="overlay--team-overview" label="Team overview" returnFocus={trigger()} onClose={() => setExpanded(undefined)} header={<div class="team-overview__heading"><h2>Team</h2><span>{teamActivityLabel(props.data())}</span></div>}>
      <div class="team-overview" classList={{ "team-overview--inspecting": selectedTask() !== undefined }}>
        <section class="team-overview__master" aria-label="Master session"><h3>Master session</h3><code>{props.data().rootID}</code>
          <Show when={props.sessionSummary?.()}>{(summary) => <><Show when={summary().contextLabel}><p>{summary().contextLabel} · {summary().contextTokens}</p></Show><Show when={summary().autonomyLabel}><p>{summary().autonomyLabel}</p></Show><Show when={summary().goalText}><p>{summary().goalText}</p></Show></>}</Show>
          <p class="team-view__note">Select a child to inspect its reported work. The master conversation stays attached.</p>
        </section>
        <section class="team-overview__children" aria-label="Direct children"><div class="team-overview__section-heading"><h3>Direct children</h3><span>{tabCount("subagents")}</span></div>
          <Show when={error()}>{(message) => <p class="team-view__error" role="alert">{message()}</p>}</Show>
          <Show when={props.data().status === "loading"}><LoadingPlaceholder kind="team" label="Loading direct children…" /></Show>
          <Show when={props.data().status === "error" || props.data().status === "unsupported"}><p role="status">{props.data().status === "unsupported" ? "Update YCoding on this machine to view subagents." : "Direct children could not be loaded."}</p></Show>
          <Show when={tabCount("subagents") === 0 && !props.data().next}><p role="status">No subagents have been launched.</p></Show>
          <ul class="team-overview__list"><For each={props.data().tasks.map((task) => task.sessionID)}>{(id) => <li class="team-overview__child" data-state={task(id).state} data-selected={selectedChild() === id}>
            <button type="button" data-action="inspect-child" aria-pressed={selectedChild() === id} onClick={(event) => { childTrigger = event.currentTarget; childScroll = event.currentTarget.closest<HTMLElement>(".overlay__body"); childTop = childScroll?.scrollTop ?? 0; setSelectedChild(id); if (window.matchMedia("(max-width: 767px), (max-height: 599px) and (pointer: coarse)").matches) queueMicrotask(() => { if (childScroll) { childScroll.scrollTop = 0; childScroll.querySelector<HTMLButtonElement>('.team-overview__back')?.focus({ preventScroll: true }) } }) }}><span class="team-view__state"><StateMark state={task(id).state} />{taskStateLabel(task(id))}</span><strong>{task(id).agent ?? "Agent not recorded"}</strong><span>{task(id).description}</span><small>{task(id).modelLabel}</small></button>
            <TaskUsage task={() => task(id)} loading={() => props.data().economicsLoading === true} accountingUnsupported={() => props.data().accountingUnsupported === true} />
          </li>}</For></ul>
          <Show when={props.data().next}><button type="button" class="team-view__button" disabled={props.data().pageLoading} onClick={() => runRead(props.onLoadOlder)}>{props.data().pageLoading ? "Reaching further back…" : "Load older children"}</button></Show>
        </section>
        <section class="team-overview__blockers" aria-label="Blockers and escalations"><h3>Blockers and escalations</h3>
          <Show when={props.data().tasks.some((task) => task.state === "waiting" || task.state === "failed" || task.state === "lost" || task.stoppedRecovery !== undefined)} fallback={<p class="team-view__note">No reported blockers.</p>}>
            <For each={props.data().tasks.filter((task) => task.state === "waiting" || task.state === "failed" || task.state === "lost" || task.stoppedRecovery !== undefined).map((task) => task.sessionID)}>{(id) => <article class="team-overview__blocker" data-state={task(id).state}><header><StateMark state={task(id).state} /><strong>{task(id).agent ?? "Agent not recorded"} · {task(id).description}</strong><span>{taskStateLabel(task(id))}</span></header>
              <Show when={props.reviewItems?.find((item) => item.kind === "recovery" && item.sessionID === id)} fallback={<Show when={task(id).question}>{(question) => <Show when={!isDeferredQuestion(task(id), props.reviewItems)} fallback={<p class="team-view__note">This question is waiting in Review.</p>}><TeamAnswerForm question={question()} blocked={props.answerBlocked} onAnswer={(questionID, text) => props.onAnswer(id, questionID, text)} /></Show>}</Show>}>{(recovery) => <div class="team-view__recovery">
                <p class="team-view__note">Restart recovery · Continue resumes this subagent; Stop leaves it stopped.</p>
                <Show when={props.onDecideRecovery}>{(decide) => <div class="team-view__actions">
                  <button type="button" class="team-view__button" data-action="recovery-continue" onClick={() => void decide()(recovery().itemID, "continue")}>Continue</button>
                  <button type="button" class="team-view__button" data-action="recovery-stop" onClick={() => void decide()(recovery().itemID, "stop")}>Stop</button>
                </div>}</Show>
              </div>}</Show>
              <button type="button" class="team-view__button" onClick={() => { setExpanded(undefined); props.onOpen(id) }}>Open child Session <Icon name="external" size={16} /></button>
            </article>}</For>
          </Show>
        </section>
        <section class="team-overview__swarm team-swarm" aria-label="Swarm execution">
          <Show when={props.swarm?.()} fallback={<><h3>Swarm execution</h3><Show when={props.swarmReadStatus?.()} fallback={<div class="swarm-board"><SwarmHierarchy members={() => teamSwarmMembers(props.data())} onOpenSession={(id) => { setExpanded(undefined); props.onOpen(id) }} /></div>}>{(status) => <p class="team-view__note" role="status">{status() === "loading" ? "Loading Swarm Board…" : "Swarm Board unavailable."}</p>}</Show></>}>
            <SwarmPane execution={() => props.swarm?.() ?? emptySwarmExecution} onOpenSession={(id) => { setExpanded(undefined); props.onOpen(id) }} onOpenEvent={() => {}} />
          </Show>
        </section>
        <Show when={selectedTask()}>{(task) => <aside class="team-overview__inspector" aria-label="Selected child"><div class="team-overview__section-heading"><span class="team-overview__eyebrow">Selected child</span><button type="button" class="team-view__icon team-overview__close" aria-label="Close child inspector" onClick={backToChildren}><Icon name="close" size={16} /></button></div><button type="button" class="button button--ghost team-overview__back" onClick={backToChildren}><Icon name="arrow-left" size={16} />Back to children</button>
          <Show when={descendants().length > 0}><button type="button" class="team-view__button" aria-label={`Back to ${descendants().at(-2)?.description ?? directTask()?.description}`} onClick={() => { const id = task().sessionID; setDescendants(path => path.slice(0, -1)); queueMicrotask(() => document.querySelector<HTMLButtonElement>(`[data-child-id="${CSS.escape(id)}"]`)?.focus({ preventScroll: true })) }}><Icon name="arrow-left" size={16} />Back to parent</button></Show>
          <h3>{task().agent ?? "Agent not recorded"}</h3><p>{task().description}</p><span class="team-view__state"><StateMark state={task().state} />{taskStateLabel(task())}</span><code>{task().modelLabel}</code>
          <TaskUsage task={task} loading={() => props.data().economicsLoading === true} accountingUnsupported={() => props.data().accountingUnsupported === true} />
          <button type="button" class="team-view__button" onClick={() => { const id = task().sessionID; setExpanded(undefined); props.onOpen(id) }}>Open child Session <Icon name="external" size={16} /></button>
          <Show when={task().sessionID} keyed>{_sessionID => <TeamChildren familyID={props.data().rootID} task={task} cursor={() => childCursors()[task().sessionID]} onCursor={cursor => setChildCursors(current => ({ ...current, [task().sessionID]: cursor }))} ancestors={() => [props.data().rootID, selectedChild()!, ...descendants().map(task => task.sessionID)]} onInspect={child => setDescendants(path => [...path, child])} />}</Show>
          <TeamConversation task={task} onOpen={() => { const id = task().sessionID; setExpanded(undefined); props.onOpen(id) }} />
        </aside>}</Show>
      </div>
    </Modal>}</Show>
    <Show when={confirm()} keyed>{(item) => {
      let close: (() => void) | undefined
      return <Modal class="overlay--dialog" label={item.kind === "cancel" ? "Cancel subagent" : "Kill shell"} returnFocus={item.trigger} onClose={() => { if (confirm()?.id === item.id && confirm()?.kind === item.kind) setConfirm(undefined) }}
        requestClose={(handoff) => { close = handoff }}>
      <div class="team-view__confirmation"><p>{item.kind === "cancel" ? `Cancel ${item.label}?` : `Kill ${item.label}?`}</p>
        <div><button class="button button--secondary button--small" type="button" data-action="keep" onClick={() => close?.()}>Keep running</button>
          <button class="button button--secondary button--small" type="button" data-action="confirm" disabled={working() !== undefined || !canConfirm()} onClick={() => { if (canConfirm()) runAction(item, () => item.kind === "cancel" ? props.onCancel(item.id) : props.onKillShell(item.id), () => close?.()) }}>
            {item.kind === "cancel" ? "Cancel subagent" : "Kill shell"}
          </button></div>
      </div>
    </Modal>
    }}</Show>
  </>
}
export type TeamOpsMode = Exclude<OpsView, "projects" | "running">
export type TeamOpsDetailRef = { readonly kind: "agent" | "shell"; readonly id: string }

const opsModeTitle: Readonly<Record<TeamOpsMode, string>> = {
  team: "Team",
  subagents: "Subagents",
  shells: "Shells",
}

type WorkspaceProps = {
  readonly mode: TeamOpsMode
  readonly embedded?: boolean
  readonly leadName?: string
  readonly onLoadOlder?: () => Promise<void>
  readonly initialDetail?: TeamOpsDetailRef
  readonly initialProjectID?: string
  readonly workspaceLabel?: string
  readonly onBackToWorkspace: () => void
  readonly data: () => TeamPanelData
  readonly currentSessionID: string
  readonly now: () => number
  readonly connected?: boolean
  readonly connectionKey?: string
  readonly projects?: readonly OpsProjectRef[]
  readonly machines?: readonly OpsMachineRef[]
  readonly activeMachineID?: string
  readonly openMachineMenu?: number
  readonly onOpen: (sessionID: string) => void
  readonly onOpenProject?: (projectID: string) => void
  readonly onCancel: (sessionID: string) => Promise<TeamActionOutcome>
  readonly onViewShell: (ownerID: string, shellID: string, cursor?: number) => Promise<TeamShellOutput>
  readonly onKillShell: (shellID: string, expectedPid?: number) => Promise<TeamActionOutcome>
  readonly onRefreshShells?: () => Promise<void>
  readonly onMessageSubagent?: (childID: string, text: string, delivery?: "steer" | "queue") => Promise<TeamActionOutcome>
  readonly onResumeSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRemoveSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRestoreSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRemoveShell?: (shellID: string) => Promise<TeamActionOutcome>
  readonly onRestoreShell?: (shellID: string) => Promise<TeamActionOutcome>
  readonly onRestartShell?: (shellID: string, expectedPid?: number) => Promise<TeamActionOutcome>
  readonly onReadBranch?: (sessionID: string, signal: AbortSignal) => Promise<string | undefined>
  readonly onReadDirectory?: (sessionID: string, signal: AbortSignal) => Promise<string | undefined>
}

export function TeamOpsWorkspace(props: WorkspaceProps): JSX.Element {
  const inventory = createMemo(() => {
    const data = props.data()
    const tasks = data.tasks.map(task => {
      if (task.machineName) return task
      const machineID = task.machineID ?? (task.parentID === data.rootID ? props.activeMachineID : undefined)
      if (!machineID) return task
      return { ...task, machineID, machineName: machineNameOf(props.machines ?? [], machineID) }
    })
    return { ...data, tasks }
  })
  const family = createMemo(() => {
    const data = inventory()
    const current = props.currentSessionID
    return current === data.rootID || data.tasks.some(item => item.sessionID === current) || data.sideChats.some(item => item.id === current)
  })
  return <Show when={family()} fallback={<section class="op-page" data-ops-workspace={props.mode}>
    <p role="status">Waiting for the selected session’s team.</p>
    <button type="button" class="op-page__back" onClick={props.onBackToWorkspace}>{props.workspaceLabel ?? "Back to workspace"}</button>
  </section>}>
    <FamilyWorkspace {...props} data={inventory} />
  </Show>
}

function FamilyWorkspace(props: WorkspaceProps): JSX.Element {
  let disposed = false
  let host: HTMLElement | undefined
  onCleanup(() => { disposed = true })
  const [childCursor, setChildCursor] = createSignal<string>()
  const visible = createDocumentVisibility()
  const group = createMemo(() => props.projects?.find(item => item.roots?.includes(props.data().rootID)))
  const initialFilters = () => ({ ...defaultOpsFilters, projectID: props.initialProjectID })
  const [filters, setFilters] = createSignal(initialFilters())
  const displayData = createMemo(() => {
    const current = props.data()
    const projectID = resolveOpsProjectID(props.projects ?? [], current.rootID, undefined)
    if (!projectID) return current
    return { ...current, tasks: current.tasks.map(task => ({ ...task, projectID })), shells: current.shells.map(shell => ({ ...shell, projectID })) }
  })
  const [archive, setArchive] = createSignal(createEmptyArchiveState())
  const [machineMenu, setMachineMenu] = createSignal((props.openMachineMenu ?? 0) > 0)
  const [error, setError] = createSignal<string>()
  const [pending, setPending] = createSignal<string>()
  const now = useTeamTime(props.data, props.now)
  const connected = () => props.connected !== false
  const scope = createMemo(() => JSON.stringify([props.connectionKey, props.activeMachineID, props.data().rootID]))
  const projects = createMemo(() => collectOpsProjects(props.projects ?? [], displayData().tasks, displayData().shells))
  const machines = createMemo(() => collectOpsMachines(props.machines ?? [], props.data().tasks, props.data().shells))
  const task = (id: string) => displayData().tasks.find(item => item.sessionID === id)
  const shell = (id: string) => displayData().shells.find(item => item.id === id)
  const bind = (item?: TeamOpsDetailRef) => {
    if (!item) return undefined
    const target = item.kind === "shell" ? shell(item.id) : task(item.id)
    return { ...item, target, scope: scope() }
  }
  const [detail, setDetail] = createSignal(bind(props.initialDetail))
  const select = (item?: TeamOpsDetailRef) => {
    setChildCursor(undefined)
    setError(undefined)
    setDetail(bind(item))
  }
  const selectShell = (id: string) => select({ kind: "shell", id })
  const selectTask = (id: string) => select({ kind: "agent", id })
  const openOwner = (id: string) => task(id) ? selectTask(id) : props.onOpen(id)
  const inspectedTask = createMemo(() => {
    const item = detail()
    if (item?.kind !== "agent" || item.scope !== scope()) return undefined
    const current = task(item.id)
    if (!current || !item.target || !("sessionID" in item.target) || taskExecution(current) !== taskExecution(item.target)) return undefined
    return current
  })
  const inspectedShell = createMemo<TeamShell | undefined>(last => {
    const item = detail()
    if (item?.kind !== "shell" || item.scope !== scope() || !item.target || !("ownerID" in item.target)) return undefined
    const current = shell(item.id)
    if (current && shellExecution(current) !== shellExecution(item.target)) return undefined
    if (current) return current
    return last && shellExecution(last) === shellExecution(item.target) ? last : item.target
  })
  const reader = useShellReader(props, id => !!inspectedShell() && (!id || inspectedShell()?.id === id))
  const output = reader.state
  const execution = createMemo(() => {
    const current = inspectedShell()
    return current && shellExecution(current)
  })
  createEffect(on(execution, () => reader.close()))
  createEffect(() => {
    if (!execution() || !reader.enabled() || output()) return
    const current = inspectedShell()
    if (current) void reader.open(current)
  })
  createEffect(on(() => props.openMachineMenu, count => { if (count) setMachineMenu(true) }, { defer: true }))
  createEffect(on([() => props.mode, () => props.initialDetail], () => select(props.initialDetail), { defer: true }))
  createEffect(() => {
    const item = detail()
    if (!item || item.target || item.scope !== scope()) return
    const row = item.kind === "agent" ? props.data().tasks[0]?.sessionID : props.data().shells[0]?.id
    const next = bind({ kind: item.kind, id: item.id || row || "" })
    if (next?.target) setDetail(next)
  })
  createEffect(on(() => props.initialProjectID, () => {
    select()
    setFilters(initialFilters())
  }, { defer: true }))
  createEffect(on(scope, () => {
    select()
    setPending(undefined)
    setArchive(createEmptyArchiveState())
    setFilters(initialFilters())
    setMachineMenu(false)
  }, { defer: true }))
  const undo = () => {
    const item = archive().undoStack.at(-1)
    return sameOpsScope(item, props.activeMachineID, props.data().rootID) ? item : undefined
  }
  const unavailable = (): TeamActionOutcome => ({ status: "failed", message: "The selected execution changed or is unavailable. Select it again." })
  const run = async (subject: string, send: () => Promise<TeamActionOutcome>): Promise<TeamActionOutcome> => {
    if (disposed || !connected() || pending()) return unavailable()
    const source = scope()
    const selection = detail()
    setPending(subject)
    setError(undefined)
    const result = await send().catch((cause: unknown): TeamActionOutcome => ({ status: "unknown", message: cause instanceof Error ? cause.message : "No receipt received." }))
    if (disposed || source !== scope()) return unavailable()
    setPending(undefined)
    if (result.status !== "ok") setError(selection?.id !== subject || selection !== detail() ? `${subject}: ${result.message}` : result.message)
    return result
  }
  const ownsTask = (row: TeamSubagent) => {
    const current = task(row.sessionID)
    return current && props.data().status === "ready" && taskExecution(current) === taskExecution(row) && current.revision === row.revision
  }
  const ownsShell = (row: TeamShell) => {
    const current = shell(row.id)
    return current && props.data().shellStatus === "ready" && shellExecution(current) === shellExecution(row) && current.status === row.status
  }
  const pollingShells = createMemo(() => !isServer && !!props.onRefreshShells && shouldPollOpsShells({
    connected: connected(),
    visible: visible(),
    active: (props.mode === "shells" || props.mode === "team") && props.data().shellStatus !== "unsupported",
    hasRunningShells: props.data().shells.some(isShellRunning),
    pollWhileIdle: props.mode === "shells",
  }))
  createEffect(() => {
    const refresh = props.onRefreshShells
    if (!pollingShells() || !refresh) return
    void scope()
    void props.mode
    const stop = startOpsShellRefreshLoop({
      refresh,
      isVisible: () => !disposed && visible() && isElementCurrentlyVisible(host),
      immediate: untrack(() => props.data().shellStatus !== "loading"),
    })
    onCleanup(stop)
  })
  const stop = (row: TeamSubagent) => stopOwnedWork(row, props.data(), child => props.onCancel(child.sessionID), process => props.onKillShell(process.id, process.pid))
  const [starting, setStarting] = createSignal<TeamSubagent>()
  const toggleTask = (row: TeamSubagent, running: boolean) => run(row.sessionID, async () => {
    if (!ownsTask(row) || running !== isTaskRunning(row) || running && !canCancelSubagent(row.state)) return unavailable()
    if (running) return stop(row)
    if (!props.onResumeSubagent) return unavailable()
    setStarting(row)
    return props.onResumeSubagent(row.sessionID).finally(() => setStarting(undefined))
  })
  const toggleShell = (row: TeamShell, running: boolean) => run(row.id, async () => {
    if (!ownsShell(row) || running !== isShellRunning(row)) return unavailable()
    if (running) return props.onKillShell(row.id, row.pid)
    const result = await (props.onRestartShell?.(row.id, row.pid) ?? Promise.resolve(unavailable()))
    const nextID = nextShellDetailAfterRestart(detail(), row.id, result)
    if (nextID && !disposed) selectShell(nextID)
    return result
  })
  const remove = (row: TeamSubagent | TeamShell) => {
    const agent = "sessionID" in row
    const key = agent ? taskExecution(row) : shellExecution(row)
    const selection = detail()
    const source = scope()
    void run(agent ? row.sessionID : row.id, async () => {
      const allowed = agent ? validateOpsRemoveTask(!!props.onRemoveSubagent) : validateOpsRemoveShell(row.status, !!props.onRemoveShell)
      if (allowed.status !== "ok") return allowed
      if (agent ? !ownsTask(row) : !ownsShell(row)) return unavailable()
      if (agent && isActiveSubagent(row.state)) {
        const stopped = await stop(row)
        if (stopped.status !== "ok") return stopped
        const current = task(row.sessionID)
        if (disposed || !current || scope() !== source || taskExecution(current) !== key || !connected()) return unavailable()
        if (isActiveSubagent(current.state)) return { status: "failed", message: "Stop requested. Remove after the task has stopped." }
      }
      if (agent && (props.data().shellStatus !== "ready" || (props.data().shellRunningTruncated ?? props.data().shellTruncated) || props.data().shells.some(shell => shell.ownerID === row.sessionID && isShellRunning(shell)))) {
        return { status: "failed", message: "Confirm that all linked shells have stopped before removing this subagent." }
      }
      const result = agent ? await props.onRemoveSubagent!(row.sessionID) : await props.onRemoveShell!(row.id)
      if (!disposed && result.status === "ok" && source === scope()) {
        setArchive(current => removeOpsGroup(current, { executions: [key], label: agent ? row.description : row.command, taskIDs: agent ? [row.sessionID] : [],
          shellIDs: agent ? [] : [row.id], deviceID: props.activeMachineID, rootID: props.data().rootID }))
        if (selection === detail()) select()
      }
      return result
    })
  }
  const restore = () => void run("restore", async () => {
    const previous = archive()
    const next = restoreLastRemovedGroup(previous, { deviceID: props.activeMachineID, rootID: props.data().rootID })
    const group = next.restored
    if (!group) return unavailable()
    const record = group.taskIDs.length ? task(group.taskIDs[0]!) : shell(group.shellIDs[0]!)
    if (record && ("sessionID" in record ? isTaskRunning(record) || !group.executions?.includes(taskExecution(record))
      : isShellRunning(record) || !group.executions?.includes(shellExecution(record)))) return unavailable()
    const allowed = validateOpsRestoreGroup(group, { hasTaskRestore: !!props.onRestoreSubagent, hasShellRestore: !!props.onRestoreShell })
    if (allowed.status !== "ok") return allowed
    const outcome = group.taskIDs.length ? await props.onRestoreSubagent!(group.taskIDs[0]!) : await props.onRestoreShell!(group.shellIDs[0]!)
    if (outcome.status === "ok" && previous === archive()) setArchive(next.state)
    return outcome
  })
  const onToggleTask = (id: string, running: boolean) => {
    const row = task(id)
    if (row) void toggleTask(row, running)
  }
  const onToggleShell = (id: string, running: boolean) => {
    const row = shell(id)
    if (row) void toggleShell(row, running)
  }
  const clear = () => setFilters(clearOpsFilters())
  const loadOlder = () => {
    if (disposed || !connected() || props.data().pageLoading || !props.data().next) return
    const source = scope()
    void props.onLoadOlder?.().catch((cause: unknown) => {
      if (!disposed && scope() === source) setError(cause instanceof Error ? cause.message : "The page could not be loaded.")
    })
  }
  const selectedID = () => inspectedTask()?.sessionID ?? inspectedShell()?.id
  const inspecting = () => !!detail()
  const canControl = () => connected() && !pending()
  const agentKey = createMemo(() => {
    const row = inspectedTask()
    return row && taskExecution(row)
  })
  let returnFocus: HTMLElement | undefined
  let backButton: HTMLButtonElement | undefined
  let panel: HTMLElement | undefined
  const back = () => {
    select()
    const target = returnFocus?.isConnected && returnFocus !== document.body ? returnFocus : backButton
    target?.focus({ preventScroll: true })
  }
  createEffect(on(detail, item => {
    if (!item) return
    if (document.activeElement instanceof HTMLElement && document.activeElement !== document.body && !panel?.contains(document.activeElement)) returnFocus = document.activeElement
    queueMicrotask(() => {
      if (!panel?.isConnected) return
      panel.scrollTop = 0
      panel.focus({ preventScroll: true })
    })
  }))
  return <section ref={element => { host = element }} class="op-page" classList={{ "op-page--with-detail": inspecting(), "op-page--embedded": props.embedded }} data-ops-workspace={props.mode} aria-label={opsModeTitle[props.mode]}>
    <div class="op-page__body">
      <div class="op-page__main" onKeyDown={event => {
        if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !(event.target instanceof HTMLButtonElement) || !event.target.matches(".team-ops__hit")) return
        if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return
        const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".team-ops__hit:not(:disabled)")]
        const index = rows.findIndex(row => row === event.target)
        if (index < 0) return
        const next = event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1 : index + (event.key === "ArrowDown" ? 1 : -1)
        event.preventDefault()
        event.stopPropagation()
        rows[next]?.focus()
      }}>
        <header class="op-page__head">
          <h1>{opsModeTitle[props.mode]}</h1>
          <button ref={backButton} type="button" class="op-page__back" onClick={props.onBackToWorkspace}><Icon name="arrow-left" size={16} />{props.workspaceLabel ?? "Back to workspace"}</button>
        </header>
        <Show when={!connected()}><p role="status">Reconnect the machine to control these tasks.</p></Show>
        <Show when={!inspecting() && starting()}>{task => <p class="team-view__note" role="status">Starting {task().description}…</p>}</Show>
        <Show when={!inspecting() && error()}>{message => <p class="team-view__error" role="alert">{message()}</p>}</Show>
        <Show when={undo()}>{item => <OpsUndoBar label={item().label} disabled={!canControl()} onUndo={restore} />}</Show>
        <Show when={props.data().status !== "ready" && props.mode !== "shells"}><p role="status">{props.data().status === "loading" ? "Loading subagents…" : "Subagents unavailable."}</p></Show>
        <Show when={props.data().shellStatus !== "ready" && props.mode !== "subagents"}><p role="status">{props.data().shellStatus === "loading" ? "Loading shells…" : props.data().shellStatus === "unsupported" ? "Shells unavailable on this machine." : "Shells unavailable."}<Show when={props.data().shellStatus === "error" && props.onRefreshShells}>{refresh => <> <button type="button" class="button button--secondary button--small" disabled={!connected()} onClick={() => void refresh()()}>Try again</button></>}</Show></p></Show>
        <Show when={props.mode === "team"} fallback={
          <div class="team-ops">
            <OpsFilterBar projects={projects()} machines={machines()} filters={filters()} showState machineMenuOpen={machineMenu()} onFilterChange={setFilters} onMachineMenuOpenChange={setMachineMenu} />
            <Show when={props.mode === "subagents"} fallback={
              <ShellsOpsView disabled={!canControl() || props.data().shellStatus !== "ready"} data={displayData} projects={projects()} filters={filters()} archive={archive()} selectedID={selectedID()} now={now}
                onSelectShell={selectShell} onToggleShell={onToggleShell} onClearFilters={clear} />
            }>
              <SubagentsOpsView status={props.data().status} disabled={!canControl() || props.data().status !== "ready"} tasks={displayData().tasks} shells={displayData().shells} projects={projects()} filters={filters()} archive={archive()} selectedID={selectedID()} now={now}
                onSelectTask={selectTask} onToggleTask={onToggleTask} onClearFilters={clear} />
            </Show>
          </div>
        }>
          <TeamTreeOpsView onOpenLead={props.onOpen} disabled={!canControl() || props.data().status !== "ready" || props.data().shellStatus !== "ready"} data={displayData} leadName={props.leadName} projects={projects()} machines={machines()} filters={filters()} archive={archive()}
            selectedID={selectedID()} now={now} machineMenuOpen={machineMenu()} onFilterChange={setFilters} onMachineMenuOpenChange={setMachineMenu}
            onClearFilters={clear} onSelectTask={selectTask} onSelectShell={selectShell} onToggleTask={onToggleTask} onToggleShell={onToggleShell} />
        </Show>
        <Show when={props.data().next && props.mode !== "shells" && props.onLoadOlder}>
          <button type="button" class="team-view__button" disabled={!connected() || props.data().pageLoading} onClick={loadOlder}>{props.data().pageLoading ? "Loading older tasks…" : "Load older"}</button>
        </Show>
        <Show when={props.data().shellTruncated && props.mode !== "subagents"}><p role="status">Only part of the family shell list is available.</p></Show>
      </div>
      <Show when={inspecting()}>
        <aside ref={panel} class="op-page__detail" tabindex="-1" aria-label={detail()?.kind === "shell" ? "Shell output" : "Agent detail"} onKeyDown={event => {
          if (event.key !== "Escape" || event.defaultPrevented) return
          event.preventDefault()
          event.stopPropagation()
          back()
        }}>
          <header class="op-page__detail-bar"><h2>{detail()?.kind === "shell" ? "Shell" : "Subagent"}</h2>
            <button type="button" class="team-view__icon" aria-label="Close detail" onClick={back}><Icon name="close" size={18} /></button>
          </header>
          <Show when={!connected()}><p class="team-view__note" role="status">Reconnect the machine to update this execution.</p></Show>
          <Show when={error()}>{message => <p class="team-view__error" role="alert">{message()}</p>}</Show>
          <Show when={!agentKey() && !execution()}><p class="team-ops__empty" role="status">{detail()?.target ? "The execution changed. Select it again." : detail()?.kind === "shell" ? "No shell selected" : "No subagent selected"}</p></Show>
          <Show when={agentKey()} keyed>{key => {
            const row = () => inspectedTask()!
            const local = () => !!props.activeMachineID && row().machineID === props.activeMachineID
            const selected = createMemo(() => connected() && local() ? row().sessionID : undefined)
            const [agentBranch, setAgentBranch] = createSignal<string>()
            const openBranch = latestBranch((sessionID, signal) => props.onReadBranch?.(sessionID, signal) ?? Promise.resolve(undefined), setAgentBranch)
            createEffect(on(selected, openBranch))
            const [agentDirectory, setAgentDirectory] = createSignal<string>()
            const openDirectory = latestBranch((sessionID, signal) => props.onReadDirectory?.(sessionID, signal) ?? Promise.resolve(undefined), setAgentDirectory)
            createEffect(on(createMemo(() => row().directory === undefined ? selected() : undefined), openDirectory))
            onCleanup(() => openDirectory(undefined))
            onCleanup(() => openBranch(undefined))
            const available = () => !disposed && canControl() && agentKey() === key && !!ownsTask(row())
            return <AgentDetailView task={row()} branch={agentBranch()} directory={agentDirectory()} rootID={props.data().rootID} parentName={row().parentID === props.data().rootID ? props.leadName : task(row().parentID)?.agent} linkedShells={displayData().shells.filter(item => item.ownerID === row().sessionID && item.machineID === row().machineID)}
              projects={projects()} machines={machines()} now={now} canMessage={!!props.onMessageSubagent} canResume={!!props.onResumeSubagent} restarting={starting()?.sessionID === row().sessionID}
              disabled={!available()} onBack={back} onOpenSession={props.onOpen} onOpenProject={props.onOpenProject} onSelectShell={selectShell} onOpenParent={openOwner}
              onSteer={props.onMessageSubagent ? text => run(row().sessionID, async () => agentKey() === key && ownsTask(row()) && canCancelSubagent(row().state) ? props.onMessageSubagent!(row().sessionID, text, "steer") : unavailable()) : undefined}
              onStop={() => available() ? toggleTask(row(), true) : Promise.resolve(unavailable())} onRestart={props.onResumeSubagent ? () => available() ? toggleTask(row(), false) : Promise.resolve(unavailable()) : undefined}
              onRemove={() => { if (available()) remove(row()) }}>
              <Show when={!isServer && props.connectionKey && local()}>
                <TeamConversation task={row} live onOpen={() => props.onOpen(row().sessionID)} />
                <TeamChildren familyID={props.data().rootID} task={row} cursor={childCursor} onCursor={setChildCursor}
                  ancestors={() => [props.data().rootID, row().sessionID]} onInspect={child => openOwner(child.sessionID)} />
              </Show>
            </AgentDetailView>
          }}</Show>
          <Show when={execution()} keyed>{key => {
            const row = () => inspectedShell()!
            const owner = () => task(row().ownerID)
            const branch = () => {
              const session = owner()
              const shell = row()
              return shell.cwd && shell.machineID && session?.machineID === shell.machineID && session.directory === shell.cwd ? session.branch : undefined
            }
            const loaded = () => {
              const current = output()
              return current && shellExecution(current.shell) === key ? current : undefined
            }
            const page = () => loaded()?.page
            const available = () => !disposed && canControl() && execution() === key && !!ownsShell(row())
            return <ShellOutputView shell={row()} ownerLabel={shellOwnerLabel(row(), props.data())} sessionName={shellSessionName(row(), props.data())} assignment={owner()?.description ?? (row().ownerTitle ? readableSessionTitle(row().ownerTitle) : undefined)} branch={branch()} projectName={group()?.name ?? projectNameOf(projects(), row().projectID)}
              machineName={machineNameOf(machines(), row().machineID, row().machineName)} machineLocation={machines().find(item => item.id === row().machineID)?.location}
              output={{ loading: !!loaded()?.loading, hasLoaded: !!page(), text: page()?.text ?? "", error: loaded()?.error, truncated: !!page()?.truncated,
                command: page()?.command, status: page()?.status, evictedLines: loaded()?.evictedLines, hasMore: !!page() && page()!.cursor < page()!.size }}
              now={now} onBack={back} onOpenOwner={() => openOwner(row().ownerID)} onOpenSession={props.onOpen}
              onOpenProject={props.onOpenProject && (group() || row().projectID) ? () => props.onOpenProject?.(group()?.id ?? row().projectID!) : undefined}
              outputDisabled={!reader.enabled()} onLoadMore={() => void reader.retry()} onRetry={() => void reader.retry()} disabled={!available()} missing={!shell(row().id)}
              onStop={() => { if (available()) void toggleShell(row(), true) }}
              onRestart={props.onRestartShell ? pid => { if (available() && shellPidMatches(pid, row().pid)) void toggleShell(row(), false) } : undefined}
              onRemove={() => { if (available()) remove(row()) }} />
          }}</Show>
        </aside>
      </Show>
    </div>
  </section>
}
