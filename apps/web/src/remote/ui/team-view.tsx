import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { TeamAnswerForm } from "./subagent-bar"
import { LoadingPlaceholder } from "./loading"
import { TeamConversation } from "./team-conversation"
import { TeamChildren } from "./team-children"
import { claimSessionToolJump, onSessionToolScreen } from "./session-tool-nav"
import { SwarmHierarchy } from "./swarm-board"
import { SwarmPane } from "./swarm-pane"
import { AgentDetailView, OpsFilterBar, OpsUndoBar, ShellOutputView, ShellsOpsView, SubagentsOpsView, TeamTreeOpsView } from "./team-ops-views"
import { RunningOpsDock } from "./running-sessions"
import {
  clearOpsFilters,
  collectOpsMachines,
  collectOpsProjects,
  collectOwnedSubtree,
  createEmptyArchiveState,
  createOpsScreenListener,
  defaultOpsFilters,
  machineNameOf,
  opsActivityCounts,
  projectNameOf,
  removeOpsGroup,
  resolveOpsScreenSelection,
  restoreLastRemovedGroup,
  sameOpsScope,
  shellPidMatches,
  shouldPollTeamShellOutput,
  summarizeBatchOutcomes,
  validateOpsRemoveShell,
  validateOpsRemoveTask,
  validateOpsRestoreGroup,
  type OpsArchiveState,
  type OpsFilters,
  type OpsMachineRef,
  type OpsProjectRef,
  type OpsView,
} from "./team-ops"
import type { ReviewItemView } from "../projection"
import { appendTeamShellOutput, canAnswerSubagent, canCancelSubagent, canContinueRecovery, formatElapsed, isActiveSubagent, pinAction, isDeferredQuestion, shellOwnerLabel, taskStateLabel, teamActivityLabel, teamSwarmMembers, emptySwarmExecution, teamShellCommand, shellRows, taskRows, usageSlots, runningExecution, type SwarmExecutionView, type TeamActionOutcome, type TeamPanelData, type TeamShell, type TeamShellOutput, type TeamSubagent } from "./team-model"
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

export function RunningExecution(props: { readonly data: () => TeamPanelData; readonly onOpen: (id: string) => void }): JSX.Element {
  const running = createMemo(() => runningExecution(props.data()))
  const taskIDs = createMemo(() => running().tasks.map((task) => task.sessionID))
  const shellIDs = createMemo(() => running().shells.map((shell) => shell.id))
  const task = (id: string) => running().tasks.find((task) => task.sessionID === id)!
  const shell = (id: string) => running().shells.find((shell) => shell.id === id)!
  return <div class="team-view">
    <section aria-label="Running subagents"><h3>Running subagents</h3>
      <Show when={running().taskNotice}>{(notice) => <p role="status">{notice()}</p>}</Show>
      <Show when={running().tasks.length > 0} fallback={<Show when={!running().taskNotice}><p>No subagents at work right now.</p></Show>}>
        <ul class="team-view__list"><For each={taskIDs()}>{(id) => <li class="team-view__task" data-session-id={id}><div class="team-view__row"><strong class="team-view__title">{task(id).agent ?? "Agent not recorded"} · {task(id).description}</strong><button type="button" class="team-view__button" aria-label={`Open ${task(id).description}`} onClick={() => props.onOpen(id)}>Open</button></div><p class="team-view__meta">{task(id).modelLabel}</p></li>}</For></ul>
      </Show>
    </section>
    <section aria-label="Running shells"><h3>Running shells</h3>
      <Show when={running().shellNotice}>{(notice) => <p role="status">{notice()}</p>}</Show>
      <Show when={running().shells.length > 0} fallback={<Show when={!running().shellNotice}><p>No shells running right now.</p></Show>}>
        <ul class="team-view__list"><For each={shellIDs()}>{(id) => <li class="team-view__shell" data-shell-id={id}><code class="team-view__title team-view__title--code">{shell(id).command}</code><p class="team-view__meta">{shellOwnerLabel(shell(id), props.data())}</p></li>}</For></ul>
      </Show>
    </section>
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
  readonly onCancel: (childID: string) => Promise<TeamActionOutcome>
  readonly connectionKey?: string
  readonly connected?: boolean
  readonly answerBlocked?: boolean
  readonly onAnswer: (childID: string, questionID: string, text: string) => Promise<TeamActionOutcome>
  readonly onPin: (childID: string, pinned: boolean) => Promise<TeamActionOutcome>
  readonly onContinueRecovery: (childID: string) => Promise<TeamActionOutcome>
  readonly onLoadOlder: () => Promise<void>
  readonly onViewShell: (ownerID: string, shellID: string, cursor?: number) => Promise<TeamShellOutput>
  readonly onKillShell: (shellID: string) => Promise<TeamActionOutcome>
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
  const [opsFilters, setOpsFilters] = createSignal<OpsFilters>({ ...defaultOpsFilters, machineID: props.activeMachineID })
  const [opsArchive, setOpsArchive] = createSignal<OpsArchiveState>(createEmptyArchiveState())
  const [opsMachineMenu, setOpsMachineMenu] = createSignal((props.openMachineMenu ?? 0) > 0)
  const [opsDetail, setOpsDetail] = createSignal<{ readonly kind: "agent" | "shell"; readonly id: string }>()
  createEffect(() => {
    if (props.opsView !== undefined) setOpsMode(props.opsView)
  })
  createEffect(() => {
    if ((props.openMachineMenu ?? 0) > 0) setOpsMachineMenu(true)
  })
  createEffect(() => {
    if (props.activeMachineID !== undefined) {
      setOpsFilters((current) => ({ ...current, machineID: props.activeMachineID }))
    }
  })
  createEffect(() => {
    const stop = createOpsScreenListener((target) => {
      if (target.opsView === "projects") return
      const selection = resolveOpsScreenSelection(
        target.detailKind === "agent" ? 11 : target.detailKind === "shell" ? 12 : target.machineMenuOpen ? 39 : undefined,
        props.data().tasks,
        props.data().shells,
      )
      setOpsMode(target.opsView)
      setOpsMachineMenu(target.machineMenuOpen)
      if (target.detailKind === "agent") {
        setOpsDetail({ kind: "agent", id: selection?.selectedTaskID ?? "" })
      } else if (target.detailKind === "shell") {
        setOpsDetail({ kind: "shell", id: selection?.selectedShellID ?? "" })
      } else {
        setOpsDetail(undefined)
      }
    })
    onCleanup(stop)
  })
  createEffect(() => {
    const stop = onSessionToolScreen(74, (event) => {
      if (!claimSessionToolJump(event)) return
      setOpsMode(undefined)
      setOpsDetail(undefined)
      setOpsMachineMenu(false)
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
  const [confirm, setConfirm] = createSignal<{ readonly kind: "cancel" | "kill"; readonly id: string; readonly label: string; readonly trigger: HTMLButtonElement }>()
  const [working, setWorking] = createSignal<string>()
  const [requestedKills, setRequestedKills] = createSignal<Readonly<Record<string, true>>>({})
  const [error, setError] = createSignal<string>()
  const [answerID, setAnswerID] = createSignal<string>()
  const [continuing, setContinuing] = createSignal<string>()
  const [output, setOutput] = createSignal<{ readonly ownerID: string; readonly shellID: string; readonly page?: TeamShellOutput; readonly loading: boolean; readonly readWhileLive?: boolean; readonly error?: string }>()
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
    setOutput(undefined)
    setError(undefined)
    setOpsDetail(undefined)
    setOpsArchive(createEmptyArchiveState())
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
    if (!item || !controlsAvailable() || props.data().status !== "ready") return false
    return item.kind === "cancel" ? props.data().tasks.some((task) => task.sessionID === item.id && canCancelSubagent(task.state))
      : props.data().shells.some((shell) => shell.id === item.id && shell.status === "running")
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
  const runAction = (item: { readonly kind: "cancel" | "kill"; readonly id: string }, action: () => Promise<TeamActionOutcome>, dismiss: () => void) => {
    if (working() !== undefined) return
    const family = familyKey()
    setWorking(item.id)
    setError(undefined)
    void action().then((result) => {
      if (family !== familyKey()) return
      if (result.status !== "ok") setError(result.message)
      else if (item.kind === "kill") setRequestedKills((current) => recordKillOutcome(current, item.id, result))
    },
      (cause: unknown) => { if (family === familyKey()) setError(cause instanceof Error ? cause.message : "The action could not be completed.") }).finally(() => {
      if (family !== familyKey()) return
      setWorking(undefined)
      if (confirm()?.id === item.id && confirm()?.kind === item.kind) dismiss()
    })
  }
  const readOutput = (ownerID: string, shellID: string, cursor?: number) => {
    if (output()?.loading) return
    const family = familyKey()
    const previous = output()?.shellID === shellID ? output()?.page : undefined
    const readWhileLive = props.data().shells.some((item) => item.id === shellID && item.ownerID === ownerID && item.status === "running")
    setOutput({ ownerID, shellID, page: previous, loading: true })
    setError(undefined)
    void props.onViewShell(ownerID, shellID, cursor).then((page) => {
      if (family !== familyKey() || output()?.shellID !== shellID) return
      setOutput({ ownerID, shellID, readWhileLive, page: previous && cursor !== undefined
        ? { ...page, text: appendTeamShellOutput(previous.text, page.text) } : { ...page, text: appendTeamShellOutput("", page.text) }, loading: false })
    }, (cause: unknown) => {
      if (family !== familyKey() || output()?.shellID !== shellID) return
      setOutput({ ownerID, shellID, page: previous, loading: false, error: cause instanceof Error ? cause.message : "Shell output is unavailable." })
    })
  }
  const connected = createMemo(() => props.connected !== false)
  const outputLive = createMemo(() => {
    const current = output()
    return current !== undefined && props.data().shells.some((item) => item.id === current.shellID && item.ownerID === current.ownerID && item.status === "running")
  })
  createEffect(() => {
    const current = output()
    if (!current || current.loading || current.error || !connected()) return
    if (!shouldPollTeamShellOutput({ sheet: props.sheet, tab: tab(), opsMode: opsMode(), opsDetail: opsDetail(), shellID: current.shellID })) return
    const live = outputLive() && (current.page?.status ?? "running") === "running"
    const more = current.page !== undefined && current.page.cursor < current.page.size
    if (!live && !more && !(current.readWhileLive && !outputLive())) return
    const interval = setInterval(() => {
      const open = output()
      if (open) readOutput(open.ownerID, open.shellID, open.page?.cursor)
    }, 1_000)
    onCleanup(() => clearInterval(interval))
  })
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
                    disabled={!canControl() || working() !== undefined} onClick={(event) => setConfirm({ kind: "cancel", id, label: task(id).description, trigger: event.currentTarget })}><Icon name="stop" size={16} /></button></Show>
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
            <div class="team-view__row"><span class="team-view__state"><StateMark state={shellMark[shell(id).status]} /><span>{working() === id ? "killing…" : shellStatusLabel(shell(id), requestedKills()[id] === true)}</span></span><strong class="team-view__title team-view__title--code" data-tooltip={shell(id).command}>{shell(id).command}</strong></div>
            <p class="team-view__meta">{formatElapsed(shell(id).startedAt, shell(id).completedAt ?? props.now())}</p>
            <div class="team-view__actions"><button type="button" class="team-view__button" data-action="output" onClick={() => readOutput(shell(id).ownerID, id)}>View output</button>
              <Show when={shell(id).status === "running" && requestedKills()[id] === undefined}><button type="button" class="team-view__button team-view__button--danger" data-action="kill" disabled={working() !== undefined} onClick={(event) => setConfirm({ kind: "kill", id, label: shell(id).command, trigger: event.currentTarget })}>Kill</button></Show></div>
          </li>}</For></ul>
          <Show when={props.data().shellTruncated}><p role="status">Showing a limited family shell list. More shells are available on this machine.</p></Show>
          <Show when={output()}>{(current) => <section class="team-view__output" aria-label="Shell output"><h3>Output</h3><p class="team-view__command"><span>Command</span><code>{teamShellCommand({ command: props.data().shells.find((entry) => entry.id === current().shellID)?.command ?? "" }, current().page)}</code></p><Show when={current().page?.text} fallback={current().loading ? <LoadingPlaceholder kind="output" label="Loading output…" /> : <pre tabindex="0">No output reported.</pre>}>{(text) => <pre tabindex="0">{text()}</pre>}</Show>
            <Show when={current().page && current().loading}><LoadingPlaceholder kind="history" label="Loading more output…" /></Show>
            <Show when={current().error}>{(error) => <><p role="status">{error()}</p><button type="button" class="team-view__button" data-action="retry-output" onClick={() => readOutput(current().ownerID, current().shellID, current().page?.cursor)}>Retry output</button></>}</Show>
            <Show when={current().page && current().page!.cursor < current().page!.size}><button type="button" class="team-view__button" disabled={current().loading} onClick={() => readOutput(current().ownerID, current().shellID, current().page?.cursor)}>Load more output</button></Show>
            <Show when={current().page?.truncated}><p>Output was truncated on the device.</p></Show></section>}</Show>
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
  const opsProjects = createMemo(() => collectOpsProjects(props.projects ?? [], props.data().tasks, props.data().shells))
  const opsMachines = createMemo(() => collectOpsMachines(props.machines ?? [], props.data().tasks, props.data().shells))
  const opsStopSubtree = async (taskID: string): Promise<TeamActionOutcome> => {
    const rootTask = props.data().tasks.find((item) => item.sessionID === taskID)
    if (!rootTask) return { status: "ok" }
    const subtree = collectOwnedSubtree(taskID, props.data().tasks, props.data().shells)
    const results: { readonly id: string; readonly outcome: TeamActionOutcome }[] = []
    for (const shellID of subtree.shellIDs) {
      const sh = props.data().shells.find((item) => item.id === shellID)
      if (rootTask.projectID !== undefined && sh?.projectID !== undefined && sh.projectID !== rootTask.projectID) continue
      if (sh?.status === "running") results.push({ id: shellID, outcome: await props.onKillShell(shellID) })
    }
    for (const childID of [...subtree.taskIDs].reverse()) {
      const t = props.data().tasks.find((item) => item.sessionID === childID)
      if (rootTask.projectID !== undefined && t?.projectID !== undefined && t.projectID !== rootTask.projectID) continue
      if (t && canCancelSubagent(t.state)) results.push({ id: childID, outcome: await props.onCancel(childID) })
    }
    if (results.length === 0) return { status: "ok" }
    const summary = summarizeBatchOutcomes("Stop subtree", results)
    if (summary.status !== "ok") setError(summary.message)
    return summary
  }
  const opsRemoveTask = async (taskID: string) => {
    const target = props.data().tasks.find((item) => item.sessionID === taskID)
    if (!target) return
    const allowed = validateOpsRemoveTask(props.onRemoveSubagent !== undefined)
    if (allowed.status !== "ok") { setError(allowed.message); return }
    if (isActiveSubagent(target.state)) {
      const stopped = await opsStopSubtree(taskID)
      if (stopped.status !== "ok") return
    }
    const outcome = await props.onRemoveSubagent!(taskID)
    if (outcome.status !== "ok") { setError(outcome.message); return }
    setOpsArchive((state) => removeOpsGroup(state, {
      label: target.description,
      taskIDs: [taskID],
      shellIDs: [],
      deviceID: props.activeMachineID,
      rootID: props.data().rootID,
    }))
    setOpsDetail(undefined)
  }
  const opsRemoveShell = async (shellID: string) => {
    const target = props.data().shells.find((item) => item.id === shellID)
    if (!target) return
    const allowed = validateOpsRemoveShell(target.status, props.onRemoveShell !== undefined)
    if (allowed.status !== "ok") { setError(allowed.message); return }
    const outcome = await props.onRemoveShell!(shellID)
    if (outcome.status !== "ok") { setError(outcome.message); return }
    setOpsArchive((state) => removeOpsGroup(state, {
      label: target.command,
      taskIDs: [],
      shellIDs: [shellID],
      deviceID: props.activeMachineID,
      rootID: props.data().rootID,
    }))
    setOpsDetail(undefined)
  }
  const opsUndo = async () => {
    const restored = restoreLastRemovedGroup(opsArchive(), {
      deviceID: props.activeMachineID,
      rootID: props.data().rootID,
    })
    if (!restored.restored) return
    const allowed = validateOpsRestoreGroup(restored.restored, {
      hasTaskRestore: props.onRestoreSubagent !== undefined,
      hasShellRestore: props.onRestoreShell !== undefined,
    })
    if (allowed.status !== "ok") { setError(allowed.message); return }
    const results: { readonly id: string; readonly outcome: TeamActionOutcome }[] = []
    for (const id of restored.restored.taskIDs) {
      if (props.onRestoreSubagent) results.push({ id, outcome: await props.onRestoreSubagent(id) })
    }
    for (const id of restored.restored.shellIDs) {
      if (props.onRestoreShell) results.push({ id, outcome: await props.onRestoreShell(id) })
    }
    const summary = summarizeBatchOutcomes("Restore", results)
    if (summary.status !== "ok") { setError(summary.message); return }
    setOpsArchive(restored.state)
  }
  const opsSurface = () => {
    const mode = opsMode()
    if (!mode) return undefined
    const detail = opsDetail()
    const latestUndo = opsArchive().undoStack.at(-1)
    const undo = sameOpsScope(latestUndo, props.activeMachineID, props.data().rootID) ? latestUndo : undefined
    const inspectedTask = detail?.kind === "agent" ? props.data().tasks.find((t) => t.sessionID === detail.id) : undefined
    const inspectedShell = detail?.kind === "shell" ? props.data().shells.find((s) => s.id === detail.id) : undefined
    const currentOutput = output()
    return <section class="team-view" classList={{ "team-view--sheet": props.sheet }} ref={section} aria-label="Team">
      <Show when={error()}>{(message) => <p class="team-view__error" role="alert">{message()}</p>}</Show>
      <Show when={undo}>{(item) => <OpsUndoBar label={item().label} onUndo={() => void opsUndo()} />}</Show>
      <Show when={detail?.kind === "agent" && !inspectedTask}>
        <div class="team-ops__empty" data-detail="agent" role="status">
          <span>No subagent selected</span>
          <button type="button" class="team-view__button" onClick={() => setOpsDetail(undefined)}>Back</button>
        </div>
      </Show>
      <Show when={detail?.kind === "shell" && !inspectedShell}>
        <div class="team-ops__empty" data-detail="shell" role="status">
          <span>No shell selected</span>
          <button type="button" class="team-view__button" onClick={() => setOpsDetail(undefined)}>Back</button>
        </div>
      </Show>
      <Show when={inspectedTask}>{(task) => <AgentDetailView
        task={task()}
        rootID={props.data().rootID}
        linkedShells={props.data().shells.filter((shell) => shell.ownerID === task().sessionID)}
        projects={opsProjects()}
        machines={opsMachines()}
        now={props.now}
        canMessage={props.onMessageSubagent !== undefined}
        canResume={props.onResumeSubagent !== undefined}
        onBack={() => setOpsDetail(undefined)}
        onOpenSession={props.onOpen}
        onOpenProject={props.onOpenProject}
        onSelectShell={(id) => {
          setOpsDetail({ kind: "shell", id })
          const target = props.data().shells.find((item) => item.id === id)
          if (target) readOutput(target.ownerID, target.id)
        }}
        onSteer={props.onMessageSubagent ? (text) => props.onMessageSubagent!(task().sessionID, text, "steer") : undefined}
        onStop={() => opsStopSubtree(task().sessionID)}
        onRestart={props.onResumeSubagent ? () => props.onResumeSubagent!(task().sessionID) : undefined}
        onRemove={() => void opsRemoveTask(task().sessionID)}
      />}</Show>
      <Show when={inspectedShell}>{(shell) => {
        const loaded = () => currentOutput && currentOutput.shellID === shell().id ? currentOutput : undefined
        return <ShellOutputView
          shell={shell()}
          ownerLabel={shellOwnerLabel(shell(), props.data())}
          projectName={projectNameOf(opsProjects(), shell().projectID)}
          machineName={machineNameOf(opsMachines(), shell().machineID, shell().machineName)}
          machineLocation={opsMachines().find((machine) => machine.id === shell().machineID)?.location}
          output={{
            loading: loaded()?.loading === true,
            hasLoaded: loaded()?.page !== undefined,
            text: loaded()?.page?.text ?? "",
            error: loaded()?.error,
            truncated: loaded()?.page?.truncated === true,
            hasMore: loaded()?.page !== undefined && loaded()!.page!.cursor < loaded()!.page!.size,
          }}
          now={props.now}
          onBack={() => setOpsDetail(undefined)}
          onOpenOwner={() => {
            if (shell().ownerID === props.data().rootID) props.onOpen(shell().ownerID)
            else setOpsDetail({ kind: "agent", id: shell().ownerID })
          }}
          onOpenProject={shell().projectID && props.onOpenProject ? () => props.onOpenProject?.(shell().projectID!) : undefined}
          onLoadMore={() => readOutput(shell().ownerID, shell().id, loaded()?.page?.cursor)}
          onRetry={() => readOutput(shell().ownerID, shell().id, loaded()?.page?.cursor)}
          onStop={() => void props.onKillShell(shell().id).then((res) => { if (res.status !== "ok") setError(res.message) })}
          onRestart={props.onRestartShell ? (expectedPid) => {
            if (!shellPidMatches(shell().pid, expectedPid)) { setError("Shell PID changed; refresh before restarting."); return }
            void props.onRestartShell!(shell().id, expectedPid).then((res) => { if (res.status !== "ok") setError(res.message) })
          } : undefined}
          onRemove={() => void opsRemoveShell(shell().id)}
        />
      }}</Show>
      <Show when={!inspectedTask && !inspectedShell}>
        <Show when={mode === "team"}>
          <TeamTreeOpsView
            data={props.data}
            projects={opsProjects()}
            machines={opsMachines()}
            filters={opsFilters()}
            archive={opsArchive()}
            now={props.now}
            machineMenuOpen={opsMachineMenu()}
            onFilterChange={setOpsFilters}
            onMachineMenuOpenChange={setOpsMachineMenu}
            onClearFilters={() => setOpsFilters(clearOpsFilters())}
            onSelectTask={(id) => setOpsDetail({ kind: "agent", id })}
            onSelectShell={(id) => {
              setOpsDetail({ kind: "shell", id })
              const target = props.data().shells.find((item) => item.id === id)
              if (target) readOutput(target.ownerID, target.id)
            }}
            onToggleTask={(id, running) => {
              if (running) void opsStopSubtree(id)
              else if (props.onResumeSubagent) void props.onResumeSubagent(id).then((res) => { if (res.status !== "ok") setError(res.message) })
            }}
            onToggleShell={(id, running) => {
              if (running) void props.onKillShell(id).then((res) => { if (res.status !== "ok") setError(res.message) })
              else if (props.onRestartShell) {
                const target = props.data().shells.find((item) => item.id === id)
                void props.onRestartShell(id, target?.pid).then((res) => { if (res.status !== "ok") setError(res.message) })
              }
            }}
          />
        </Show>
        <Show when={mode === "subagents"}>
          <div class="team-ops">
            <OpsFilterBar projects={opsProjects()} machines={opsMachines()} filters={opsFilters()} showState machineMenuOpen={opsMachineMenu()} onFilterChange={setOpsFilters} onMachineMenuOpenChange={setOpsMachineMenu} />
            <SubagentsOpsView
              tasks={props.data().tasks}
              shells={props.data().shells}
              projects={opsProjects()}
              filters={opsFilters()}
              archive={opsArchive()}
              now={props.now}
              onSelectTask={(id) => setOpsDetail({ kind: "agent", id })}
              onToggleTask={(id, running) => {
                if (running) void opsStopSubtree(id)
                else if (props.onResumeSubagent) void props.onResumeSubagent(id).then((res) => { if (res.status !== "ok") setError(res.message) })
              }}
              onClearFilters={() => setOpsFilters(clearOpsFilters())}
            />
          </div>
        </Show>
        <Show when={mode === "shells"}>
          <div class="team-ops">
            <OpsFilterBar projects={opsProjects()} machines={opsMachines()} filters={opsFilters()} showState machineMenuOpen={opsMachineMenu()} onFilterChange={setOpsFilters} onMachineMenuOpenChange={setOpsMachineMenu} />
            <ShellsOpsView
              data={props.data}
              projects={opsProjects()}
              filters={opsFilters()}
              archive={opsArchive()}
              now={props.now}
              onSelectShell={(id) => {
                setOpsDetail({ kind: "shell", id })
                const target = props.data().shells.find((item) => item.id === id)
                if (target) readOutput(target.ownerID, target.id)
              }}
              onToggleShell={(id, running) => {
                if (running) void props.onKillShell(id).then((res) => { if (res.status !== "ok") setError(res.message) })
                else if (props.onRestartShell) {
                  const target = props.data().shells.find((item) => item.id === id)
                  void props.onRestartShell(id, target?.pid).then((res) => { if (res.status !== "ok") setError(res.message) })
                }
              }}
              onClearFilters={() => setOpsFilters(clearOpsFilters())}
            />
          </div>
        </Show>
        <Show when={mode === "running"}>
          <RunningOpsDock
            data={props.data}
            projects={opsProjects()}
            archive={opsArchive()}
            now={props.now}
            onSelectTask={(id) => { setOpsMode("subagents"); setOpsDetail({ kind: "agent", id }) }}
            onSelectShell={(id) => {
              setOpsMode("shells")
              setOpsDetail({ kind: "shell", id })
              const target = props.data().shells.find((item) => item.id === id)
              if (target) readOutput(target.ownerID, target.id)
            }}
            onOpenTeam={() => { setOpsMode("team"); setOpsDetail(undefined) }}
            onOpenProjects={() => props.onOpenProject?.(props.projects?.[0]?.id ?? "")}
          />
        </Show>
      </Show>
    </section>
  }
  return <>
    <Show when={opsMode()} fallback={panel}>{opsSurface()}</Show>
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
        <div><button type="button" data-action="keep" onClick={() => close?.()}>Keep running</button>
          <button type="button" data-action="confirm" disabled={working() !== undefined || !canConfirm()} onClick={() => { if (canConfirm()) runAction(item, () => item.kind === "cancel" ? props.onCancel(item.id) : props.onKillShell(item.id), () => close?.()) }}>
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

export function TeamOpsWorkspace(props: {
  readonly mode: TeamOpsMode
  readonly initialDetail?: TeamOpsDetailRef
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
  readonly onKillShell: (shellID: string) => Promise<TeamActionOutcome>
  readonly onMessageSubagent?: (childID: string, text: string, delivery?: "steer" | "queue") => Promise<TeamActionOutcome>
  readonly onResumeSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRemoveSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRestoreSubagent?: (childID: string) => Promise<TeamActionOutcome>
  readonly onRemoveShell?: (shellID: string) => Promise<TeamActionOutcome>
  readonly onRestoreShell?: (shellID: string) => Promise<TeamActionOutcome>
  readonly onRestartShell?: (shellID: string, expectedPid?: number) => Promise<TeamActionOutcome>
}): JSX.Element {
  const [opsFilters, setOpsFilters] = createSignal<OpsFilters>({ ...defaultOpsFilters, machineID: props.activeMachineID })
  const [opsArchive, setOpsArchive] = createSignal<OpsArchiveState>(createEmptyArchiveState())
  const [opsMachineMenu, setOpsMachineMenu] = createSignal((props.openMachineMenu ?? 0) > 0)
  const [opsDetail, setOpsDetail] = createSignal<TeamOpsDetailRef | undefined>(props.initialDetail)
  const [error, setError] = createSignal<string>()
  const [output, setOutput] = createSignal<{ readonly ownerID: string; readonly shellID: string; readonly page?: TeamShellOutput; readonly loading: boolean; readonly error?: string }>()
  const connected = () => props.connected !== false
  const opsProjects = createMemo(() => collectOpsProjects(props.projects ?? [], props.data().tasks, props.data().shells))
  const opsMachines = createMemo(() => collectOpsMachines(props.machines ?? [], props.data().tasks, props.data().shells))
  const counts = createMemo(() => opsActivityCounts(props.data().tasks, props.data().shells, opsFilters(), opsArchive()))
  const latestUndo = () => opsArchive().undoStack.at(-1)
  const undo = () => {
    const item = latestUndo()
    return sameOpsScope(item, props.activeMachineID, props.data().rootID) ? item : undefined
  }
  createEffect(() => {
    if ((props.openMachineMenu ?? 0) > 0) setOpsMachineMenu(true)
  })
  createEffect(() => {
    if (props.initialDetail !== undefined) setOpsDetail(props.initialDetail)
  })
  createEffect(() => {
    if (props.activeMachineID !== undefined) {
      setOpsFilters((current) => ({ ...current, machineID: props.activeMachineID }))
    }
  })
  createEffect(() => {
    const stop = createOpsScreenListener((target) => {
      if (target.opsView === "projects" || target.opsView === "running") return
      const selection = resolveOpsScreenSelection(
        target.detailKind === "agent" ? 11 : target.detailKind === "shell" ? 12 : target.machineMenuOpen ? 39 : undefined,
        props.data().tasks,
        props.data().shells,
      )
      setOpsMachineMenu(target.machineMenuOpen)
      if (target.detailKind === "agent") {
        setOpsDetail({ kind: "agent", id: selection?.selectedTaskID ?? "" })
      } else if (target.detailKind === "shell") {
        setOpsDetail({ kind: "shell", id: selection?.selectedShellID ?? "" })
      }
    })
    onCleanup(stop)
  })
  let familyID = `${props.connectionKey ?? ""}:${props.data().rootID}`
  createEffect(() => {
    const current = `${props.connectionKey ?? ""}:${props.data().rootID}`
    if (current === familyID) return
    familyID = current
    setOpsDetail(undefined)
    setOutput(undefined)
    setError(undefined)
    setOpsArchive(createEmptyArchiveState())
  })
  const readOutput = (ownerID: string, shellID: string, cursor = 0) => {
    if (!connected()) return
    const family = familyID
    const current = output()
    const previous = current?.shellID === shellID ? current.page : undefined
    setOutput({ ownerID, shellID, page: previous, loading: true })
    void props.onViewShell(ownerID, shellID, cursor).then(
      (next) => {
        if (family !== familyID || output()?.shellID !== shellID) return
        const page: TeamShellOutput = previous && cursor > 0
          ? { ...next, text: appendTeamShellOutput(previous.text, next.text) }
          : { ...next, text: appendTeamShellOutput("", next.text) }
        setOutput({ ownerID, shellID, page, loading: false })
      },
      (cause) => {
        if (family !== familyID || output()?.shellID !== shellID) return
        const message = cause instanceof Error ? cause.message : "Shell output is unavailable."
        setOutput({ ownerID, shellID, page: previous, loading: false, error: message })
      },
    )
  }
  const opsStopSubtree = async (taskID: string): Promise<TeamActionOutcome> => {
    const subtree = collectOwnedSubtree(taskID, props.data().tasks, props.data().shells)
    const results = await Promise.all([
      ...subtree.shellIDs.map(async (id) => ({ id, outcome: await props.onKillShell(id) })),
      ...subtree.taskIDs.map(async (id) => ({ id, outcome: await props.onCancel(id) })),
    ])
    const summary = summarizeBatchOutcomes("Stop subtree", results)
    if (summary.status !== "ok") setError(summary.message)
    return summary
  }
  const opsRemoveTask = async (taskID: string) => {
    const target = props.data().tasks.find((item) => item.sessionID === taskID)
    if (!target) return
    const allowed = validateOpsRemoveTask(props.onRemoveSubagent !== undefined)
    if (allowed.status !== "ok") { setError(allowed.message); return }
    if (isActiveSubagent(target.state)) {
      const stopped = await opsStopSubtree(taskID)
      if (stopped.status !== "ok") return
    }
    const outcome = await props.onRemoveSubagent!(taskID)
    if (outcome.status !== "ok") { setError(outcome.message); return }
    const subtree = collectOwnedSubtree(taskID, props.data().tasks, props.data().shells)
    setOpsArchive((current) => removeOpsGroup(current, { label: target.description, taskIDs: subtree.taskIDs, shellIDs: subtree.shellIDs, deviceID: props.activeMachineID, rootID: props.data().rootID }))
    setOpsDetail(undefined)
  }
  const opsRemoveShell = async (shellID: string) => {
    const target = props.data().shells.find((item) => item.id === shellID)
    if (!target) return
    const allowed = validateOpsRemoveShell(target.status, props.onRemoveShell !== undefined)
    if (allowed.status !== "ok") { setError(allowed.message); return }
    const outcome = await props.onRemoveShell!(shellID)
    if (outcome.status !== "ok") { setError(outcome.message); return }
    setOpsArchive((current) => removeOpsGroup(current, { label: target.command, taskIDs: [], shellIDs: [shellID], deviceID: props.activeMachineID, rootID: props.data().rootID }))
    setOpsDetail(undefined)
  }
  const opsUndo = async () => {
    const restored = restoreLastRemovedGroup(opsArchive(), { deviceID: props.activeMachineID, rootID: props.data().rootID })
    if (!restored.restored) return
    const allowed = validateOpsRestoreGroup(restored.restored, {
      hasTaskRestore: props.onRestoreSubagent !== undefined,
      hasShellRestore: props.onRestoreShell !== undefined,
    })
    if (allowed.status !== "ok") { setError(allowed.message); return }
    const results: { readonly id: string; readonly outcome: TeamActionOutcome }[] = []
    for (const id of restored.restored.taskIDs) {
      if (props.onRestoreSubagent) results.push({ id, outcome: await props.onRestoreSubagent(id) })
    }
    for (const id of restored.restored.shellIDs) {
      if (props.onRestoreShell) results.push({ id, outcome: await props.onRestoreShell(id) })
    }
    const summary = summarizeBatchOutcomes("Restore", results)
    if (summary.status !== "ok") { setError(summary.message); return }
    setOpsArchive(restored.state)
  }
  const inspectedTask = () => {
    const detail = opsDetail()
    return detail?.kind === "agent" ? props.data().tasks.find((t) => t.sessionID === detail.id) : undefined
  }
  const inspectedShell = () => {
    const detail = opsDetail()
    return detail?.kind === "shell" ? props.data().shells.find((s) => s.id === detail.id) : undefined
  }
  const selectedID = () => opsDetail()?.id
  const detailOpen = () => opsDetail() !== undefined
  const selectShell = (id: string) => {
    setOpsDetail({ kind: "shell", id })
    const target = props.data().shells.find((item) => item.id === id)
    if (target) readOutput(target.ownerID, target.id)
  }
  const currentOutput = () => output()
  return <section class="op-page" classList={{ "op-page--with-detail": detailOpen() }} data-ops-workspace={props.mode} aria-label={opsModeTitle[props.mode]}>
    <header class="op-page__head">
      <div class="op-page__head-copy">
        <h1>{opsModeTitle[props.mode]}</h1>
        <span class="op-page__subtitle">{counts().activeTasks} active subagent{counts().activeTasks === 1 ? "" : "s"} · {counts().runningShells} running shell{counts().runningShells === 1 ? "" : "s"}</span>
      </div>
      <button type="button" class="op-page__back" onClick={props.onBackToWorkspace}>
        <Icon name="arrow-left" size={14} />
        <span>{props.workspaceLabel ?? "Back to workspace"}</span>
      </button>
    </header>
    <Show when={error()}>{(message) => <p class="team-view__error" role="alert">{message()}</p>}</Show>
    <Show when={undo()}>{(item) => <OpsUndoBar label={item().label} onUndo={() => void opsUndo()} />}</Show>
    <div class="op-page__body">
      <div class="op-page__main">
        <Show when={props.mode === "team"}>
          <TeamTreeOpsView
            data={props.data}
            projects={opsProjects()}
            machines={opsMachines()}
            filters={opsFilters()}
            archive={opsArchive()}
            selectedID={selectedID()}
            now={props.now}
            machineMenuOpen={opsMachineMenu()}
            onFilterChange={setOpsFilters}
            onMachineMenuOpenChange={setOpsMachineMenu}
            onClearFilters={() => setOpsFilters(clearOpsFilters())}
            onSelectTask={(id) => setOpsDetail({ kind: "agent", id })}
            onSelectShell={selectShell}
            onToggleTask={(id, running) => {
              if (running) void opsStopSubtree(id)
              else if (props.onResumeSubagent) void props.onResumeSubagent(id).then((res) => { if (res.status !== "ok") setError(res.message) })
            }}
            onToggleShell={(id, running) => {
              if (running) void props.onKillShell(id).then((res) => { if (res.status !== "ok") setError(res.message) })
              else if (props.onRestartShell) {
                const target = props.data().shells.find((item) => item.id === id)
                void props.onRestartShell(id, target?.pid).then((res) => { if (res.status !== "ok") setError(res.message) })
              }
            }}
          />
        </Show>
        <Show when={props.mode === "subagents"}>
          <div class="team-ops">
            <OpsFilterBar projects={opsProjects()} machines={opsMachines()} filters={opsFilters()} showState machineMenuOpen={opsMachineMenu()} onFilterChange={setOpsFilters} onMachineMenuOpenChange={setOpsMachineMenu} />
            <SubagentsOpsView
              tasks={props.data().tasks}
              shells={props.data().shells}
              projects={opsProjects()}
              filters={opsFilters()}
              archive={opsArchive()}
              selectedID={selectedID()}
              now={props.now}
              onSelectTask={(id) => setOpsDetail({ kind: "agent", id })}
              onToggleTask={(id, running) => {
                if (running) void opsStopSubtree(id)
                else if (props.onResumeSubagent) void props.onResumeSubagent(id).then((res) => { if (res.status !== "ok") setError(res.message) })
              }}
              onClearFilters={() => setOpsFilters(clearOpsFilters())}
            />
          </div>
        </Show>
        <Show when={props.mode === "shells"}>
          <div class="team-ops">
            <OpsFilterBar projects={opsProjects()} machines={opsMachines()} filters={opsFilters()} showState machineMenuOpen={opsMachineMenu()} onFilterChange={setOpsFilters} onMachineMenuOpenChange={setOpsMachineMenu} />
            <ShellsOpsView
              data={props.data}
              projects={opsProjects()}
              filters={opsFilters()}
              archive={opsArchive()}
              selectedID={selectedID()}
              now={props.now}
              onSelectShell={selectShell}
              onToggleShell={(id, running) => {
                if (running) void props.onKillShell(id).then((res) => { if (res.status !== "ok") setError(res.message) })
                else if (props.onRestartShell) {
                  const target = props.data().shells.find((item) => item.id === id)
                  void props.onRestartShell(id, target?.pid).then((res) => { if (res.status !== "ok") setError(res.message) })
                }
              }}
              onClearFilters={() => setOpsFilters(clearOpsFilters())}
            />
          </div>
        </Show>
      </div>
      <Show when={detailOpen()}>
        <aside class="op-page__detail" aria-label={opsDetail()?.kind === "shell" ? "Shell output" : "Agent detail"}>
          <Show when={opsDetail()?.kind === "agent" && !inspectedTask()}>
            <div class="team-ops__empty" data-detail="agent" role="status">
              <span>No subagent selected</span>
              <button type="button" class="team-view__button" onClick={() => setOpsDetail(undefined)}>Back</button>
            </div>
          </Show>
          <Show when={opsDetail()?.kind === "shell" && !inspectedShell()}>
            <div class="team-ops__empty" data-detail="shell" role="status">
              <span>No shell selected</span>
              <button type="button" class="team-view__button" onClick={() => setOpsDetail(undefined)}>Back</button>
            </div>
          </Show>
          <Show when={inspectedTask()}>{(task) => <AgentDetailView
            task={task()}
            rootID={props.data().rootID}
            linkedShells={props.data().shells.filter((shell) => shell.ownerID === task().sessionID)}
            projects={opsProjects()}
            machines={opsMachines()}
            now={props.now}
            canMessage={props.onMessageSubagent !== undefined}
            canResume={props.onResumeSubagent !== undefined}
            onBack={() => setOpsDetail(undefined)}
            onOpenSession={props.onOpen}
            onOpenProject={props.onOpenProject}
            onSelectShell={selectShell}
            onSteer={props.onMessageSubagent ? (text) => props.onMessageSubagent!(task().sessionID, text, "steer") : undefined}
            onStop={() => opsStopSubtree(task().sessionID)}
            onRestart={props.onResumeSubagent ? () => props.onResumeSubagent!(task().sessionID) : undefined}
            onRemove={() => void opsRemoveTask(task().sessionID)}
          />}</Show>
          <Show when={inspectedShell()}>{(shell) => {
            const loaded = () => currentOutput() && currentOutput()!.shellID === shell().id ? currentOutput() : undefined
            return <ShellOutputView
              shell={shell()}
              ownerLabel={shellOwnerLabel(shell(), props.data())}
              projectName={projectNameOf(opsProjects(), shell().projectID)}
              machineName={machineNameOf(opsMachines(), shell().machineID, shell().machineName)}
              machineLocation={opsMachines().find((machine) => machine.id === shell().machineID)?.location}
              output={{
                loading: loaded()?.loading === true,
                hasLoaded: loaded()?.page !== undefined,
                text: loaded()?.page?.text ?? "",
                error: loaded()?.error,
                truncated: loaded()?.page?.truncated === true,
                hasMore: loaded()?.page !== undefined && loaded()!.page!.cursor < loaded()!.page!.size,
              }}
              now={props.now}
              onBack={() => setOpsDetail(undefined)}
              onOpenOwner={() => {
                if (shell().ownerID === props.data().rootID) props.onOpen(shell().ownerID)
                else setOpsDetail({ kind: "agent", id: shell().ownerID })
              }}
              onOpenProject={shell().projectID && props.onOpenProject ? () => props.onOpenProject?.(shell().projectID!) : undefined}
              onLoadMore={() => readOutput(shell().ownerID, shell().id, loaded()?.page?.cursor)}
              onRetry={() => readOutput(shell().ownerID, shell().id, loaded()?.page?.cursor)}
              onStop={() => void props.onKillShell(shell().id).then((res) => { if (res.status !== "ok") setError(res.message) })}
              onRestart={props.onRestartShell ? (expectedPid) => {
                if (!shellPidMatches(shell().pid, expectedPid)) { setError("Shell PID changed; refresh before restarting."); return }
                void props.onRestartShell!(shell().id, expectedPid).then((res) => { if (res.status !== "ok") setError(res.message) })
              } : undefined}
              onRemove={() => void opsRemoveShell(shell().id)}
            />
          }}</Show>
        </aside>
      </Show>
    </div>
  </section>
}
