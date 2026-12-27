import { For, Show, createEffect, createMemo, createSignal, createUniqueId, on, onCleanup, untrack, type JSX } from "solid-js"
import type { RemoteStore } from "../store"
import { isServer } from "solid-js/web"
import { isRemoteSessionActionAuthorized } from "../../../../shared/src/remote/session-actions"
import { Icon, type IconName } from "../../ui/icon"
import { useRemote } from "../context"
import { formatElapsedClock, type MeetingRecentItem, type MeetingWorkspace } from "../meeting"
import type { ReadingRoom } from "./reading-room"
import { SessionDefaultSwitches } from "./session-defaults"
import { isActiveSubagent, shellOwnerLabel, type TeamPanelData } from "./team-model"
import { isDocumentCurrentlyVisible, machineNameOf, projectNameOf, resolveOpsProjectID, shouldPollOpsShells, startOpsShellRefreshLoop, type OpsMachineRef, type OpsProjectRef } from "./team-ops"
import type { TeamOpsDetailRef } from "./team-view"
import { missingCapabilityKeys } from "./shell-model"
import { createDocumentVisibility } from "./visibility"
import "./quick-dock.css"

export type DockScreen = 4 | 5 | 6 | 13 | 16 | 17 | 20
export const dockTitles = { 4: "Sessions", 5: "Activity", 6: "Settings", 13: "Running", 16: "Usage", 17: "Usage", 20: "Artifacts" }

export function QuickDock(props: {
  readonly screen: DockScreen
  readonly close?: () => void
  readonly flip?: () => void
  readonly side?: "left" | "right"
  readonly choose: (tab: "activity" | "running" | "changes" | "context") => void
  readonly children: JSX.Element
}) {
  const title = () => dockTitles[props.screen]
  const flipLabel = () => props.side === "left" ? "Move panel to right side" : props.side === "right" ? "Move panel to left side" : "Move panel to the other side"
  return <section class="companion quick-dock" data-screen={props.screen} data-ops-view={props.screen === 13 ? "running" : undefined} data-dock-side={props.side} aria-label={title()}>
    <Show when={props.close}><header><h2>{title()}</h2><div class="quick-dock__tools"><Show when={props.flip}><button type="button" class="rl-icon" aria-label={flipLabel()} data-tooltip={flipLabel()} aria-description={props.side ? `Currently docked ${props.side}.` : undefined} onClick={props.flip}><Icon name="panel-left-right-dashed" size={18} /></button></Show><button type="button" class="rl-icon" aria-label={`Close ${title()}`} onClick={props.close}><Icon name="close" size={18} /></button></div></header></Show>
    <Show when={props.flip && props.side}><span class="quick-dock__status" role="status" aria-live="polite">{`Panel side set to ${props.side}`}</span></Show>
    <Show when={props.screen !== 16 && props.screen !== 17}>
      <nav aria-label="Session panels"><For each={["activity", "running", "changes", "context"] as const}>{tab =>
        <button type="button" aria-current={props.screen === 5 && tab === "activity" || props.screen === 13 && tab === "running" ? "page" : undefined} onClick={() => props.choose(tab)}>{tab[0]!.toUpperCase() + tab.slice(1)}</button>
      }</For></nav>
    </Show>
    <div class="quick-dock__body">{props.children}</div>
  </section>
}

export function QuickAction(props: { readonly icon: IconName; readonly label: string; readonly run: () => void; readonly disabled?: boolean; readonly more?: boolean }) {
  return <button type="button" class="quick-dock__row" disabled={props.disabled} onClick={props.run}>
    <Icon name={props.icon} size={18} /><span>{props.label}</span><Show when={props.more}><Icon name="chevron-right" size={16} /></Show>
  </button>
}

export function macAccessStatusLabel(
  machine: string | undefined,
  capabilities: Readonly<Record<string, unknown>>,
): string {
  const prefix = machine && machine.trim().length > 0 ? machine.trim() : "Mac setup"
  const known = Object.values(capabilities).filter(
    (value): value is "granted" | "missing" | "unsupported" =>
      value === "granted" || value === "missing" || value === "unsupported",
  )
  if (known.length === 0) return `${prefix} · Status not checked`
  const missing = missingCapabilityKeys(capabilities).length
  if (missing > 0) return `${prefix} · ${missing} ${missing === 1 ? "missing permission" : "missing permissions"}`
  if (known.includes("granted")) return `${prefix} · Available`
  return `${prefix} · Unsupported`
}

export function QuickSettings(props: {
  readonly goalText?: string
  readonly goalLabel: string
  readonly agentLabel: string
  readonly reasoningLabel: string
  readonly macMachine?: string
  readonly macCapabilities: Readonly<Record<string, unknown>>
  readonly onOpenAgent: () => void
  readonly jump: (screen: number) => void
}) {
  return <>
    <QuickAction icon="settings" label="All settings" run={() => props.jump(49)} more />
    <h3>Workspace defaults</h3>
    <SessionDefaultSwitches />
    <QuickAction icon="target" label={props.goalText ?? `Goal · ${props.goalLabel}`} run={() => props.jump(76)} more />
    <QuickAction icon="user" label={props.agentLabel} run={props.onOpenAgent} more />
    <QuickAction icon="cpu" label={`Reasoning · ${props.reasoningLabel}`} run={() => props.jump(35)} more />
    <h3>Preferences</h3>
    <QuickAction icon="audio-lines" label="Voice & audio" run={() => props.jump(56)} more />
    <QuickAction icon="pointer" label="Live Control" run={() => props.jump(58)} more />
    <QuickAction icon="shield" label="Privacy & permissions" run={() => props.jump(61)} more />
    <h3>On this Mac</h3>
    <QuickAction icon="monitor" label={macAccessStatusLabel(props.macMachine, props.macCapabilities)} run={() => props.jump(115)} more />
  </>
}

type Removal = {
  readonly token: symbol
  readonly id: string
  readonly generation: number
  readonly phase: "removing" | "removed" | "restoring"
  readonly undo: boolean
}

const removals = new WeakMap<RemoteStore, ReturnType<typeof createRemovals>>()

function createRemovals(store: RemoteStore) {
  const [removal, setRemoval] = createSignal<Removal>()
  const [error, setError] = createSignal("")
  let account = store.container.state.owner?.id
  let device = store.container.state.activeDeviceID
  store.container.subscribe(() => {
    const nextAccount = store.container.state.owner?.id
    const nextDevice = store.container.state.activeDeviceID ?? device
    if (nextAccount === account && nextDevice === device) return
    account = nextAccount
    device = nextDevice
    setRemoval(undefined)
    setError("")
  })
  const busy = () => removal() !== undefined && removal()?.phase !== "removed"
  const restore = async (entry: Removal) => {
    setError("")
    setRemoval({ ...entry, phase: "restoring", undo: false })
    const result = await store.archiveSession(entry.id, false)
    if (removal()?.token !== entry.token) return
    if (result.status === "ok") {
      setRemoval(undefined)
      return
    }
    setError(result.message)
    setRemoval({ ...entry, phase: "removed", undo: false })
  }
  return {
    removal,
    error,
    busy,
    remove: async (id: string) => {
      if (busy()) return
      const previous = removal()
      const token = Symbol()
      setError("")
      setRemoval({ token, id, generation: store.container.state.generation, phase: "removing", undo: false })
      const result = await store.archiveSession(id, true, { removed: true })
      const current = removal()
      if (current?.token !== token) return
      if (result.status !== "ok") {
        setError(result.message)
        setRemoval(previous)
        return
      }
      if (current.undo) return restore(current)
      setRemoval({ ...current, phase: "removed" })
    },
    undo: async () => {
      const current = removal()
      if (!current || current.phase === "restoring") return
      if (current.phase === "removed") return restore(current)
      setRemoval({ ...current, undo: true })
    },
    forget: () => {
      if (!busy()) setRemoval(undefined)
    },
  }
}

export function quickRemovals(store: RemoteStore) {
  const known = removals.get(store)
  if (known) return known
  const created = createRemovals(store)
  removals.set(store, created)
  return created
}

export function QuickSessions(props: {
  readonly meetings: Pick<MeetingWorkspace, "listRecent" | "openRecent" | "recentError">
  readonly workspace?: string
  readonly create: () => void
  readonly library: () => void
  readonly open: (id: string) => void
  readonly recap: () => void
  readonly connected: boolean
}) {
  const remote = useRemote()
  const removals = quickRemovals(remote.store)
  const pendingRemoved = () => removals.removal()?.phase === "removing" ? [removals.removal()!.id] : []
  const undoTarget = () => removals.removal()?.id
  const pending = removals.busy
  const error = removals.error
  const [history, setHistory] = createSignal<readonly MeetingRecentItem[]>([])
  const listNotice = () => remote.state().sessionListNotice || (remote.state().sessionListStatus === "error" ? "Could not load Sessions." : "")
  const readOnly = () => !props.connected || remote.state().sessionRowsStale || remote.state().sessionListStatus === "error"
  const sessions = createMemo(() => remote.state().sessions.filter((row) => !row.archived && !row.removed && !row.parentID && !pendingRemoved().includes(row.id)))
  let active = true
  onCleanup(() => { active = false })
  const historyKey = createMemo(() => {
    const scope = remote.scope()
    return scope && props.workspace && props.connected ? `${scope.deviceID}\n${scope.generation}\n${props.workspace}` : ""
  })
  createEffect(on(historyKey, key => {
    setHistory([])
    const scope = remote.scope()
    const workspace = props.workspace
    if (!key || !scope || !workspace) return
    void props.meetings.listRecent(scope, workspace).then(items => { if (active && historyKey() === key) setHistory(items) })
  }))
  createEffect(() => {
    const removal = removals.removal()
    if (removal?.phase !== "removed") return
    const row = remote.state().sessions.find((entry) => entry.id === removal.id)
    if (row && !row.archived && !row.removed) {
      removals.forget()
      return
    }
    if (!row && remote.state().sessionListStatus === "ready" && removal.generation === remote.state().generation) {
      removals.forget()
    }
  })
  const reopen = async (item: MeetingRecentItem) => {
    const scope = remote.scope()
    const workspace = props.workspace
    if (!scope || !workspace || !props.connected) return
    const opened = await props.meetings.openRecent(scope, workspace, item)
    if (active && opened) props.recap()
  }
  const remove = (id: string) => {
    if (!props.connected || !isRemoteSessionActionAuthorized("archive")) return
    void removals.remove(id)
  }
  return <>
    <QuickAction icon="messages-square" label="Session library" run={props.library} more />
    <button type="button" class="button button--secondary" disabled={!props.connected} onClick={props.create}><Icon name="plus" />New session</button>
    <Show when={error()}>{message => <p role="alert">{message()}</p>}</Show>
    <Show when={listNotice()}>{notice => <p class="companion__note" role="status">{notice()} <button type="button" class="button button--secondary button--small" disabled={remote.state().transport.kind !== "open" || remote.state().sessionPageLoading} onClick={() => remote.store.refreshSessions()}>Retry</button></p>}</Show>
    <Show when={!listNotice() && sessions().length === 0 && !pendingRemoved().length && remote.state().sessionListStatus === "ready"}>
      <p class="companion__note" role="status">{remote.state().sessionQuery.trim() || remote.state().sessionFilter !== "all" ? "No matching sessions." : "No sessions yet."}</p>
    </Show>
    <Show when={sessions().length === 0 && remote.state().sessionListStatus === "loading"}><p class="companion__note" role="status">Gathering your Sessions…</p></Show>
    <For each={sessions()}>{row => <div class="quick-dock__session">
      <button type="button" class="quick-dock__row" disabled={readOnly()} aria-current={row.id === remote.state().activeSessionID ? "page" : undefined} onClick={() => props.open(row.id)}><Icon name="message-square" size={17} /><span>{row.title}</span></button>
      <button type="button" class="rl-icon" disabled={pending() || readOnly() || !isRemoteSessionActionAuthorized("archive")} aria-label={`Remove ${row.title} from Sessions`} onClick={() => remove(row.id)}><Icon name="trash" size={16} /></button>
    </div>}</For>
    <Show when={undoTarget()}><button type="button" class="button button--secondary quick-dock__undo" disabled={removals.removal()?.phase === "restoring" || !props.connected || !isRemoteSessionActionAuthorized("unarchive")} onClick={() => void removals.undo()}><Icon name="undo" size={18} />Undo removal</button></Show>
    <h3>Meetings</h3>
    <Show when={props.meetings.recentError()}>{message => <p role="alert">{message()}</p>}</Show>
    <For each={history()}>{entry => <QuickAction icon="file-text" label={entry.title} disabled={!props.connected} run={() => void reopen(entry)} />}</For>
  </>
}

type ActivityProps = {
  readonly runningOnly?: boolean
  readonly reader: ReadingRoom
  readonly jump: (screen: number) => void
  readonly inspect: (detail: TeamOpsDetailRef) => void
  readonly openOwner: (sessionID: string) => void
  readonly projects: readonly OpsProjectRef[]
  readonly machines: readonly OpsMachineRef[]
  readonly onRefreshShells?: () => Promise<void>
}

const activityTime = new Intl.DateTimeFormat("en-GB", { timeStyle: "short", hour12: false })

export function QuickActivity(props: ActivityProps) {
  const remote = useRemote()
  const team = remote.select(state => {
    const session = state.activeSessionID
    const parent = state.selectedSessionInfo?.id === session ? state.selectedSessionInfo?.parentID : undefined
    return state.team?.rootID === (parent ?? session) ? state.team : undefined
  })
  const live = remote.select(state => state.live?.sessionID === state.activeSessionID ? state.live : undefined)
  const recent = createMemo(() => props.runningOnly ? [] : props.reader.recent())
  const [selection, select] = createSignal<string>()
  const selected = () => recent().find(entry => entry.key === selection())?.node
  const popupID = createUniqueId()
  let popup!: HTMLDivElement
  let trigger: HTMLButtonElement | undefined
  const dismiss = () => {
    popup.hidePopover()
    select(undefined)
  }
  const show = (key: string, button: HTMLButtonElement) => {
    if (selection() === key && popup.matches(":popover-open")) return dismiss()
    trigger = button
    select(key)
    popup.showPopover()
    const box = button.getBoundingClientRect()
    const width = popup.offsetWidth
    const height = popup.offsetHeight
    popup.style.left = `${Math.max(9, Math.min(innerWidth - width - 9, box.right - width + Math.max(0, width - box.width) / 2))}px`
    popup.style.top = `${Math.max(8, Math.min(innerHeight - height - 9, box.bottom + height + 9 > innerHeight ? box.top - height - 7 : box.bottom + 8))}px`
    popup.querySelector("button")?.focus({ preventScroll: true })
  }
  createEffect(() => {
    if (!selection()) return
    if (!selected()) return dismiss()
    const close = () => dismiss()
    const body = popup.closest(".quick-dock__body")
    body?.addEventListener("scroll", close)
    window.addEventListener("resize", close)
    onCleanup(() => {
      body?.removeEventListener("scroll", close)
      window.removeEventListener("resize", close)
    })
  })
  const locate = () => {
    const node = selected()
    dismiss()
    if (!node) return
    props.jump(3)
    const reader = props.reader
    if (reader.changes()) reader.close("changes")
    if (reader.phone() && reader.sessions()) reader.close("sessions")
    reader.history.reset()
    reader.evidence.open(node.id, node.messageID)
    if (reader.phone()) reader.evidence.locate(true)
  }
  const notice = () => live()?.status === "unavailable" ? "Activity unavailable." : live()?.status === "recovering" ? "Reconnecting…" : live()?.status === "loading" ? "Loading activity…" : undefined
  return <>
    <Show when={!props.runningOnly}>
      <QuickAction icon="chat" label="Side chats" run={() => props.jump(74)} />
      <h3>Recent activity</h3>
      <Show when={notice()}>{text => <p class="companion__note" role="status">{text()}</p>}</Show>
      <For each={recent().map(entry => entry.key)} fallback={<Show when={!notice()}><p class="companion__note">No activity yet.</p></Show>}>{(key, index) => {
        const entry = () => recent()[index()]!
        const node = () => entry().node
        return <button class="quick-dock__event" type="button" data-message-id={node().messageID} aria-controls={popupID} aria-expanded={selection() === key}
          onClick={event => show(key, event.currentTarget)}>
          <Show when={entry().time} fallback={<small>Time unknown</small>}>{time => <time dateTime={time().toISOString()}>{activityTime.format(time())}</time>}</Show>
          <Show when={node().kind === "reply" && node().summary} fallback={<><strong>{node().label}</strong><small>{node().summary || node().state}</small></>}>
            <strong>{node().summary}</strong><small>{node().label}</small>
          </Show>
        </button>
      }}</For>
      <div ref={popup} id={popupID} popover="auto" class="quick-dock__fact" on:toggle={() => { if (!popup.matches(":popover-open")) select(undefined) }} on:keydown={event => {
        if (event.key !== "Escape" && event.key !== "Tab") return
        if (event.key === "Escape") event.preventDefault()
        event.stopPropagation()
        dismiss()
        trigger?.focus({ preventScroll: true })
      }}>
        <Show when={selected()}>{node => <p>{node().label}<br />{node().summary || node().state}</p>}</Show>
        <button type="button" onClick={locate}><Icon name="history" size={18} />Open Timeline</button>
      </div>
      <h3>Background tasks</h3>
    </Show>
    <Show when={team()} fallback={<p class="companion__note" role="status">Loading background tasks…</p>}>{data => <ActivityTasks {...props} data={data()} />}</Show>
    <QuickAction icon="team" label="View team" run={() => props.jump(8)} />
    <QuickAction icon="folder" label="View projects" run={() => props.jump(7)} />
  </>
}

const agentShapes = [
  "M5 1h2v2h3v2h1v5H9v1H3v-1H1V5h1V3h3zM5 8h2v1H5z",
  "M3 1h2v2h2V1h2v2h1v1h1v5H9v2H7V9H5v2H3V9H1V4h1V3h1z",
  "M1 1h2v2h6V1h2v4h1v4h-2v1H8v1H4v-1H2V9H0V5h1z",
]

function ActivityTasks(props: ActivityProps & { readonly data: TeamPanelData }) {
  const remote = useRemote()
  let disposed = false
  onCleanup(() => { disposed = true })
  const visible = createDocumentVisibility()
  const [now, setNow] = createSignal(Date.now())
  const rootID = createMemo(() => props.data.rootID)
  const panelActive = createMemo(() => props.reader.phone() || !props.reader.panel("companion").collapsed)
  const ticking = createMemo(() => visible() && panelActive() && (props.data.tasks.some(task => task.startedAt !== undefined && isActiveSubagent(task.state)) || props.data.shells.some(shell => shell.status === "running")))
  createEffect(() => {
    if (!ticking()) return
    setNow(Date.now())
    const timer = setInterval(() => setNow(Date.now()), 1000)
    onCleanup(() => clearInterval(timer))
  })
  const pollingShells = createMemo(() => !isServer && shouldPollOpsShells({
    connected: remote.state().transport.kind === "open",
    visible: visible(),
    active: panelActive() && props.data.status === "ready" && props.data.shellStatus !== "unsupported",
    hasRunningShells: props.data.shells.some(shell => shell.status === "running"),
    pollWhileIdle: props.runningOnly,
  }))
  createEffect(() => {
    if (!pollingShells()) return
    void rootID()
    void props.runningOnly
    const refresh = props.onRefreshShells ?? (() => remote.store.loadTeamControls("shells"))
    const stop = startOpsShellRefreshLoop({
      refresh,
      isVisible: () => !disposed && visible() && panelActive() && isDocumentCurrentlyVisible(),
      immediate: untrack(() => props.data.shellStatus !== "loading"),
    })
    onCleanup(stop)
  })
  const tasks = createMemo(() => props.runningOnly ? props.data.tasks.filter(task => isActiveSubagent(task.state)) : props.data.tasks)
  const shells = createMemo(() => props.runningOnly ? props.data.shells.filter(shell => shell.status === "running") : props.data.shells)
  const group = (agents: boolean) => {
    const title = agents ? "Subagents" : "Shells"
    const status = () => agents ? props.data.status : props.data.shellStatus
    const more = () => agents ? !!props.data.next || (props.data.total ?? 0) > props.data.tasks.length : !!(props.runningOnly ? props.data.shellRunningTruncated ?? props.data.shellTruncated : props.data.shellTruncated)
    const rows = createMemo(() => agents ? tasks() : shells())
    const keys = createMemo(() => rows().map(item => "sessionID" in item ? item.sessionID : item.id))
    return <section class="quick-dock__jobs" aria-label={title}>
      <Show when={status() !== "ready"}><p class="companion__note" role="status">{status() === "loading" ? `Loading ${title.toLowerCase()}…` : `${title} unavailable.`}</p></Show>
      <Show when={keys().length || more()}>
        <div class="team-ops__group-head">
          <button type="button" class="team-ops__group-link" onClick={() => props.jump(agents ? 9 : 10)}>{title}<small>{keys().length}{more() ? "+" : ""}</small><Icon name="arrow-up-right" size={14} /></button>
          <span>Elapsed</span>
        </div>
        <For each={keys()}>{(id, index) => {
          const row = () => rows()[index()]!
          const task = () => { const item = row(); return "sessionID" in item ? item : undefined }
          const shell = () => { const item = row(); return "ownerID" in item ? item : undefined }
          const name = () => task()?.description ?? shell()?.command
          const state = () => task()?.state ?? shell()!.status
          const running = () => task() ? isActiveSubagent(task()!.state) : shell()?.status === "running"
          const metadata = () => [projectNameOf(props.projects, resolveOpsProjectID(props.projects, props.data.rootID, row().projectID)), machineNameOf(props.machines, row().machineID ?? (!row().machineName && task()?.parentID === props.data.rootID ? remote.state().activeDeviceID : undefined), row().machineName), shell() && shellOwnerLabel(shell()!, props.data)].filter(Boolean).join(" / ")
          const inspect = () => {
            const owner = shell()?.ownerID
            if (owner && owner !== props.data.rootID && !props.data.tasks.some(item => item.sessionID === owner)) return props.openOwner(owner)
            props.inspect({ kind: agents ? "agent" : "shell", id })
          }
          return <div class="team-ops__row" data-task-id={task()?.sessionID} data-shell-id={shell()?.id}>
            <button class="team-ops__hit" type="button" onClick={inspect} aria-label={`Inspect ${name()}`} aria-description={[state(), metadata()].filter(Boolean).join(" · ")}>
              <span class="team-ops__avatar" data-kind={agents ? "agent" : "shell"} aria-hidden="true">
                <Show when={agents} fallback={<Icon name="terminal" size={21} />}>
                  <svg viewBox="0 0 12 12" width="23" height="23" shape-rendering="crispEdges"><path fill="currentColor" fill-rule="evenodd" d={`${agentShapes[index() % agentShapes.length]}M3 5h2v2H3zM7 5h2v2H7z`} /></svg>
                </Show>
                <i class="team-ops__avatar-dot" data-state={state()} data-running={running() ? "true" : undefined} />
              </span>
              <span class="team-ops__title">
                <span><strong>{agents ? task()?.agent ?? "Subagent" : name()}</strong><Show when={agents}><span class="team-ops__desc">{name()}</span></Show></span>
                <Show when={metadata()}>{line => <small>{line()}</small>}</Show>
              </span>
              <span class="team-ops__age">{running() ? row().startedAt === undefined ? "—" : formatElapsedClock(now() - row().startedAt!) : state()}<Icon name="chevron-right" size={15} /></span>
            </button>
          </div>
        }}</For>
      </Show>
    </section>
  }
  return <>
    {group(true)}{group(false)}
    <Show when={props.runningOnly && props.data.status === "ready" && props.data.shellStatus === "ready" && !tasks().length && !shells().length && !props.data.next && !(props.data.shellRunningTruncated ?? props.data.shellTruncated)}>
      <p class="companion__note" role="status">No running tasks.</p>
    </Show>
  </>
}
