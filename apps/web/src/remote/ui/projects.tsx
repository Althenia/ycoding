import { isServer } from "solid-js/web"
import { ProjectRecipientsPanel } from "./project-recipients"
import { isSessionDirectoryPath, type RemoteWorkspaceInfo } from "@ycoding-ai/remote"
import { For, Show, createEffect, createMemo, createSignal, createUniqueId, on, onCleanup, onMount, type JSX, type Signal } from "solid-js"
import { appUpdate } from "../../pwa/update"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { CustomSelect } from "../../ui/custom-select"
import { Collapsible } from "../../ui/collapsible"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { ProjectReadError } from "../project-continuity"
import {
  activityBuckets, addMemberInput, ageLabel, centralPolicyNote, changeMasterInput, concurrencyMeter, createProjectInput,
  parseProjectOutcome,
  delegatedCategories, delegationDraftIssue, effectiveDelegation, expiryAt, expiryChoices, externalKinds,
  filterLabel, freshnessLabel, liveCounts, liveLabel, maxMembers, memberCounts, parseConcurrency, parseList, parseProjectName,
  projectOf, pushFilterWire, readFilter, writeProjectMembers, removeMemberInput, renameInput, sessionsLabel, sessionTitle, setScope, settingsInput, statusLabel, summaryLine, toggleCategory, toggleMaster,
  type DelegatedCategory, type ExpiryChoice, type ExternalKind, type ParticipantView, type ProjectDetail, type SessionCandidate,
} from "../coordination"
import { createPushHttp } from "../http"
import { pushCategoriesFor, readNotificationPreferences } from "../preferences"
import { browserPushPlatform, savePushCategories } from "../push"
import { browserStorage } from "../../lib/storage"
import type { CoordinationChange, CoordinationOperation, QueryScope } from "../queries"
import { moveRadio } from "./settings"
import { DotTrail } from "./dot-trail"
import { middlePath } from "./middle-path"
import { RemotePathPicker, type PathSelection } from "./path-picker"
import {
  createEmptyArchiveState,
  isShellRunning,
  isTaskRunning,
  removeProjectFromList,
  restoreProjectToList,
  type ProjectScreenTarget,
} from "./team-ops"
import type { TeamActionOutcome, TeamPanelData } from "./team-model"
import { OpsShellRow, OpsTaskRow } from "./team-ops-views"
import { shellOwnerLabel } from "./team-model"
import { SwarmBoard, swarmBoardView } from "./swarm-board"
import { ProjectConversationAction, ProjectHome } from "./project-home"
import "./projects.css"

type Notice = { readonly tone: "danger" | "attention" | "success"; readonly text: string; readonly stopAndRemove?: () => void }
type ProjectDialog = { readonly kind: "add" | "new" | "master" | "delete-session" | "delete-project"; readonly project: ProjectDetail; readonly session?: ParticipantView; readonly trigger: HTMLElement }

export function shouldOfferDetachUndo(input: {
  readonly reached: boolean
  readonly unconfirmed: boolean
  readonly groups: readonly { readonly detail: Pick<ProjectDetail, "id" | "members"> }[]
  readonly projectID: string
  readonly sessionID: string
}): boolean {
  if (input.reached) return true
  if (!input.unconfirmed) return false
  const group = input.groups.find((item) => item.detail.id === input.projectID)
  return group !== undefined && !group.detail.members.some((member) => member.sessionID === input.sessionID)
}

const sameScope = (a: QueryScope | undefined, b: QueryScope | undefined) =>
  a !== undefined && b !== undefined && a.deviceID === b.deviceID && a.generation === b.generation

export function stopAndRemoveInput(operation: CoordinationOperation, input: Readonly<Record<string, unknown>>, result: CoordinationChange) {
  if (result.reached || operation !== "coordination.detach" || input.stop === true || !result.message.includes("Stop and remove")) return undefined
  return { ...input, stop: true }
}

type ProjectIdentity = Pick<ProjectDetail, "id" | "created" | "revision"> & { readonly master: { readonly sessionID: string } }
export const sameProject = (start: ProjectIdentity, next: ProjectDetail) => start.id === next.id && start.created === next.created && start.revision === next.revision && start.master.sessionID === next.master.sessionID

export type FormDraft = {
  source: "existing" | "new"
  name: string
  outcome: string
  title: string
  path: string
  workspace: string
  query: string
  candidate?: SessionCandidate
  requested?: string
  created?: string
  confirmedDirectory?: string
  uncertain?: string
}

export type SettingsDraft = {
  base: ProjectIdentity & Pick<ProjectDetail, "name" | "settings">
  name: string
  limit: string
  narrow: boolean
  categories: readonly DelegatedCategory[]
  actions: string
  resources: string
  expiry: ExpiryChoice | "keep"
  unknown?: boolean
}

type ProjectDrafts = { readonly owner: string; readonly forms: Map<string, Signal<FormDraft>>; readonly settings: Map<string, Signal<SettingsDraft>> }
const drafts = new WeakMap<ReturnType<typeof useRemote>, ProjectDrafts>()
export const projectDraftKey = (kind: string, project?: Pick<ProjectDetail, "id" | "created">) => JSON.stringify([kind, project?.id, project?.created])

export function projectDrafts(remote: ReturnType<typeof useRemote>) {
  const state = remote.state()
  const owner = JSON.stringify([state.owner?.id, state.activeDeviceID])
  const current = drafts.get(remote)
  if (current?.owner === owner) return current
  const next: ProjectDrafts = { owner, forms: new Map(), settings: new Map() }
  drafts.set(remote, next)
  return next
}

export function createProjectsData(enabled: () => boolean, open: (sessionID: string) => void) {
  const remote = useRemote()
  const connected = remote.select((state) => state.transport.kind === "open" && state.connection.kind === "connected")
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.coordination(remote.scope(), connected() && enabled()))
  const ready = () => {
    const result = query()
    return result.error instanceof ProjectReadError && result.error.clearsPublication ? undefined : result.data
  }
  const hidden = remote.select(state => state.hiddenSessionIDs)
  const groups = createMemo(() => {
    const listed = ready()?.groups ?? []
    const ids = hidden()
    if (!ids?.length) return listed
    const excluded = new Set(ids)
    return listed.flatMap(group => {
      if (excluded.has(group.detail.master.sessionID)) return []
      const members = group.detail.members.filter(member => !excluded.has(member.sessionID))
      if (members.length === group.detail.members.length) return [group]
      return [{ summary: { ...group.summary, memberCount: members.length }, detail: { ...group.detail, members } }]
    })
  })
  const [now, setNow] = createSignal(Date.now())
  const timer = setInterval(() => setNow(Date.now()), 5_000)
  onCleanup(() => clearInterval(timer))
  const [creating, setCreating] = createSignal(false)
  const [mutating, setPending] = createSignal(false)
  const pending = () => mutating() || !connected() || query().isError
  const account = remote.select(state => state.owner?.id)
  const machine = remote.select(state => state.activeDeviceID)
  createEffect(on([account, machine, ready], ([, , result]) => {
    const cache = projectDrafts(remote)
    if (!result || query().isError || !connected() || !cache.forms.size && !cache.settings.size) return
    const current = new Set([projectDraftKey("newproject"), ...result.groups.flatMap(group => ["projectAdd", "projectNew", "settings"].map(kind => projectDraftKey(kind, group.detail)))])
    for (const key of cache.forms.keys()) if (!current.has(key)) cache.forms.delete(key)
    for (const key of cache.settings.keys()) if (!current.has(key)) cache.settings.delete(key)
  }))
  onCleanup(appUpdate.holdWhile(() => {
    const cache = projectDrafts(remote)
    return mutating() || cache.settings.size > 0 || [...cache.forms.values()].some(([read]) => {
      const draft = read()
      return !!(draft.name || draft.outcome || draft.title || draft.path || draft.candidate || draft.created || draft.uncertain)
    })
  }))
  const [notice, setNotice] = createSignal<Notice>()
  const [dialog, setDialog] = createSignal<ProjectDialog>()
  const [closedOverviews, setClosedOverviews] = createSignal<ReadonlySet<string>>(new Set())
  const overviewOpen = (id: string) => !closedOverviews().has(id)
  const toggleOverview = (id: string) => setClosedOverviews((closed) => {
    const next = new Set(closed)
    if (!next.delete(id)) next.add(id)
    return next
  })
  let previousScope = ""
  createEffect(() => {
    const scope = remote.scope()
    const key = `${scope?.deviceID}:${scope?.generation}`
    if (previousScope && key !== previousScope) { setDialog(undefined); setCreating(false); setNotice(undefined); setClosedOverviews(new Set<string>()) }
    previousScope = key
  })
  const report = (result: CoordinationChange, success: string) => {
    setNotice(result.reached ? { tone: "success", text: success } : { tone: result.unconfirmed ? "attention" : "danger", text: result.message })
    return result.reached
  }
  const run = async (operation: CoordinationOperation, input: Readonly<Record<string, unknown>>, success: string): Promise<boolean> => {
    const scope = remote.scope()
    if (!scope || pending()) return false
    setPending(true)
    setNotice(undefined)
    try {
      const result = await remote.queries.changeCoordination(scope, operation, input, () => sameScope(remote.scope(), scope))
      if (!sameScope(remote.scope(), scope)) return false
      const reached = report(result, success)
      const stopping = stopAndRemoveInput(operation, input, result)
      if (stopping && !result.reached) setNotice({ tone: "danger", text: result.message, stopAndRemove: () => void run(operation, stopping, success) })
      return reached
    } finally { setPending(false) }
  }
  const refresh = () => { const scope = remote.scope(); if (scope) void remote.queries.refreshCoordination(scope) }
  const currentSessionID = remote.select(state => state.activeSessionID)
  const membership = () => projectOf(groups(), currentSessionID() ?? "")
  const freshness = () => ({ ...freshnessLabel({ updatedAt: query().dataUpdatedAt, failedAt: query().isError ? query().errorUpdatedAt : undefined }, now()), cause: query().isError ? query().error?.message : undefined, lastGood: freshnessLabel({ updatedAt: query().dataUpdatedAt, failedAt: undefined }, now()).text })
  const overviewReturn: { current?: { readonly id: string; readonly top: number; readonly leaving?: boolean } } = {}
  return { overviewReturn, remote, query, connected, ready, groups, now, creating, setCreating, pending, setPending, notice, setNotice, dialog, setDialog, overviewOpen, toggleOverview, run, report, refresh, currentSessionID, membership, freshness, open }
}
export type ProjectsData = ReturnType<typeof createProjectsData>

function Feedback(props: { readonly data: ProjectsData }) {
  return <Show when={props.data.notice()}>{(notice) => <>
    <p class="projects__notice" data-tone={notice().tone} role={notice().tone === "danger" ? "alert" : "status"}>{notice().text}</p>
    <Show when={notice().stopAndRemove}>{(stop) => <button type="button" class="button button--danger button--small" disabled={props.data.pending()} onClick={() => stop()()}>Stop and remove</button>}</Show>
  </>}</Show>
}

function ProjectState(props: { readonly data: ProjectsData; readonly children: JSX.Element }) {
  const data = props.data
  return <Show when={data.ready()} fallback={<Show when={data.connected()} fallback={<p class="projects__empty" role="status">Connect a machine in Settings to open Projects.</p>}>
    <Show when={data.query().isError} fallback={<div class="project-skeleton" role="status" aria-busy="true"><span /><span /><span /><p>Loading projects…</p></div>}>
      <div role="alert"><p>{data.query().error?.message}</p><button class="button button--secondary" onClick={data.refresh}>Retry</button></div>
    </Show>
  </Show>}>{props.children}</Show>
}

export function ProjectStatus(props: { readonly project: Pick<ProjectDetail, "active" | "pausedReason">; readonly data: Pick<ProjectsData, "freshness"> }) {
  const freshness = () => props.data.freshness()
  const [open, setOpen] = createSignal(false)
  const id = createUniqueId()
  let details: HTMLSpanElement | undefined
  let trigger: HTMLButtonElement | undefined
  createEffect(() => {
    if (!open()) return
    const dismiss = (event: Event) => { if (!(event.target instanceof Node && details?.contains(event.target))) setOpen(false) }
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      event.preventDefault()
      event.stopPropagation()
      setOpen(false)
      trigger?.focus()
    }
    document.addEventListener("pointerdown", dismiss, true)
    document.addEventListener("keydown", onKey, true)
    onCleanup(() => {
      document.removeEventListener("pointerdown", dismiss, true)
      document.removeEventListener("keydown", onKey, true)
    })
  })
  createEffect(() => { if (!freshness().stale) setOpen(false) })
  return <span class="project-status" data-active={props.project.active} data-stale={freshness().stale}><Show when={freshness().stale} fallback={<span aria-hidden="true">{props.project.active ? "●" : "Ⅱ"}</span>}>
    <span ref={details} class="project-status__details" data-open={open()}><button ref={trigger} type="button" aria-label="Project data may be stale" aria-describedby={id} aria-expanded={open()} onClick={() => setOpen((value) => !value)}>{props.project.active ? "●" : "Ⅱ"}</button><span id={id} class="project-status__explanation">{freshness().text}. {freshness().lastGood}. <Show when={freshness().cause}>{(cause) => <>{cause()}. </>}</Show>Refresh to try again.</span></span>
  </Show>{statusLabel(props.project.active, props.project.pausedReason)}</span>
}

export function ProjectFreshness(props: { readonly data: Pick<ProjectsData, "freshness"> }) {
  return <span class="project-freshness" data-stale={props.data.freshness().stale} role="status"><Show when={props.data.freshness().stale} fallback={props.data.freshness().text}><span class="visually-hidden">{props.data.freshness().text}</span></Show></span>
}

export function Meter(props: { readonly project: ProjectDetail }) {
  const meter = createMemo(() => concurrencyMeter(props.project.settings.concurrency, memberCounts(props.project.members).running))
  const cells = createMemo(() => { const value = meter(); return value.kind === "limit" ? value.cells : [false, false, false] })
  return <div class="project-meter"><div class="project-meter__label"><span>{props.project.settings.concurrency === null ? "Members running" : "Member concurrency limit"}</span><strong>{meter().text}</strong></div>
    <div class="project-meter__track" role={meter().kind === "limit" ? "meter" : undefined} aria-label="Running members against the concurrency limit" aria-valuemin={0} aria-valuemax={props.project.settings.concurrency ?? undefined} aria-valuenow={meter().running} aria-valuetext={meter().text}>
      <For each={cells()}>{(on) => <span data-on={on} data-unlimited={props.project.settings.concurrency === null} />}</For>
    </div></div>
}

export function Sparkline(props: { readonly project: ProjectDetail; readonly now: number }) {
  const buckets = createMemo(() => activityBuckets(props.project.members, props.now))
  const max = createMemo(() => Math.max(1, ...buckets()))
  return <span class="project-sparkwrap"><span class="project-spark" role="img" aria-label={`Members last active per 5 minutes over the last hour: ${buckets().join(", ")}`}><For each={buckets()}>{(value) => <i data-zero={value === 0} style={{ "block-size": `${Math.max(2, Math.round(value / max() * 24))}px` }} />}</For></span>member activity · 1 h</span>
}

const projectTabs = ["home", "sessions", "execution", "settings"] as const
type ProjectDetailTab = (typeof projectTabs)[number]

export type ProjectScreenTransition =
  | { readonly creating: true }
  | {
      readonly creating: false
      readonly selectProjectID?: string
      readonly selection?: { readonly id: string; readonly tab: ProjectDetailTab }
      readonly pendingTab?: ProjectDetailTab
    }

export type ProjectScreenEventResolution =
  | { readonly kind: "overview" }
  | { readonly kind: "create" }
  | { readonly kind: "empty"; readonly pendingTab: ProjectDetailTab }
  | { readonly kind: "detail"; readonly selectProjectID?: string; readonly selection: { readonly id: string; readonly tab: ProjectDetailTab } }

const projectViewCopy: Readonly<Record<"overview" | ProjectDetailTab, {
  readonly eyebrow: string
  readonly title: string
  readonly description: string
  readonly emptyTitle: string
  readonly emptyNote: string
}>> = {
  overview: {
    eyebrow: "Coordination · Projects",
    title: "Projects",
    description: "Follow outcomes and work in the Master conversation.",
    emptyTitle: "No projects",
    emptyNote: "Group a master Session with worker Sessions across repositories to coordinate progress and approvals.",
  },
  home: {
    eyebrow: "Coordination · Project Home",
    title: "Project Home",
    description: "Review outcomes, next step, priorities, inbox, responsibilities, and decisions.",
    emptyTitle: "No project yet",
    emptyNote: "Create a project to inspect its outcome, next step, priorities, inbox, and recorded decisions.",
  },
  sessions: {
    eyebrow: "Coordination · Project members",
    title: "Project members",
    description: "Open, attach, start, or detach member Sessions while keeping their histories.",
    emptyTitle: "No project yet",
    emptyNote: "Create a project to attach existing Sessions, start new members, or manage the Master.",
  },
  settings: {
    eyebrow: "Coordination · Project settings",
    title: "Project settings",
    description: "Manage concurrency limits, delegated decisions, and notification scope.",
    emptyTitle: "No project yet",
    emptyNote: "Create a project to configure concurrency, delegation rules, and notification recipients.",
  },
  execution: {
    eyebrow: "Coordination · Swarm board",
    title: "Swarm board",
    description: "Inspect assigned, active, blocked, and finished work with owner links.",
    emptyTitle: "No project yet",
    emptyNote: "Create a project to inspect Swarm board lanes, owners, handoffs, and pending requests.",
  },
}

export function resolveProjectScreenEvent(
  detail: unknown,
  openProjectID: string | undefined,
  firstAvailableID: string | undefined,
): ProjectScreenEventResolution | undefined {
  if (detail === 7) return { kind: "overview" }
  if (detail === 82) return { kind: "create" }
  const tab: ProjectDetailTab | undefined =
    detail === 83 ? "home"
      : detail === 84 ? "sessions"
        : detail === 85 ? "settings"
          : detail === 86 ? "execution"
            : undefined
  if (tab === undefined) return undefined
  if (openProjectID !== undefined) {
    return { kind: "detail", selection: { id: openProjectID, tab } }
  }
  if (firstAvailableID !== undefined) {
    return { kind: "detail", selectProjectID: firstAvailableID, selection: { id: firstAvailableID, tab } }
  }
  return { kind: "empty", pendingTab: tab }
}

export function applyProjectScreenTarget(
  target: Extract<ProjectScreenTarget, { readonly surface: "projects" }>,
  selectedID: string | undefined,
  firstAvailableID: string | undefined,
): ProjectScreenTransition {
  if (target.creating) return { creating: true }
  if (selectedID !== undefined) {
    return { creating: false, selection: { id: selectedID, tab: target.tab } }
  }
  if (firstAvailableID !== undefined) {
    return {
      creating: false,
      selectProjectID: firstAvailableID,
      selection: { id: firstAvailableID, tab: target.tab },
    }
  }
  return { creating: false, pendingTab: target.tab }
}

export function resolveProjectSelectionID(input: {
  readonly propProjectID: string | undefined
  readonly activeSelectionID: string | undefined
  readonly closingInspectionID: string | undefined
  readonly createdProjectID: string | undefined
  readonly dataReady: boolean
  readonly isPhone: boolean
  readonly groups: ReadonlyMap<string, ProjectDetail>
}): string | undefined {
  if (input.propProjectID !== undefined && input.propProjectID === input.closingInspectionID) return undefined
  const isValidID = (id: string) => input.groups.has(id) || input.createdProjectID === id
  if (input.propProjectID !== undefined) {
    if (!input.dataReady || isValidID(input.propProjectID)) return input.propProjectID
    if (input.activeSelectionID !== undefined && isValidID(input.activeSelectionID)) return input.activeSelectionID
    return input.propProjectID
  }
  if (input.activeSelectionID !== undefined) return input.activeSelectionID
  return input.isPhone ? undefined : input.groups.keys().next().value
}

export function editConcurrencyLimit(
  input: { readonly value: string },
  draft: { readonly capped: (value: boolean) => void; readonly limit: (value: string) => void; readonly dirty: (value: boolean) => void },
) {
  const value = input.value
  draft.limit(value)
  draft.capped(value !== "")
  draft.dirty(true)
}

export function reconcileProjectSettingsDraft(input: {
  readonly sameScope: boolean
  readonly nameDirty: boolean
  readonly concurrencyDirty: boolean
  readonly currentName: string
  readonly currentCapped: boolean
  readonly currentLimit: string
  readonly nextName: string
  readonly nextConcurrency: number | null
}): {
  readonly name: string
  readonly capped: boolean
  readonly limit: string
  readonly nameDirty: boolean
  readonly concurrencyDirty: boolean
} {
  if (!input.sameScope) {
    return {
      name: input.nextName,
      capped: input.nextConcurrency !== null,
      limit: String(input.nextConcurrency ?? 1),
      nameDirty: false,
      concurrencyDirty: false,
    }
  }
  return {
    name: input.nameDirty ? input.currentName : input.nextName,
    capped: input.concurrencyDirty ? input.currentCapped : input.nextConcurrency !== null,
    limit: input.concurrencyDirty ? input.currentLimit : String(input.nextConcurrency ?? 1),
    nameDirty: input.nameDirty,
    concurrencyDirty: input.concurrencyDirty,
  }
}

export function resolveCommandScopeSelection(input: {
  readonly current: { readonly id: string; readonly tab: ProjectDetailTab } | undefined
  readonly propProjectID: string | undefined
  readonly initialTab: ProjectDetailTab | undefined
}): { readonly id: string; readonly tab: ProjectDetailTab } | undefined {
  if (input.propProjectID === undefined) return undefined
  if (input.current?.id === input.propProjectID) return input.current
  if (input.initialTab !== undefined) return { id: input.propProjectID, tab: input.initialTab }
  return undefined
}

export function resolveCreatedProjectTarget(
  groups: ReturnType<ProjectsData["groups"]>,
  masterSessionID: string,
  created?: Pick<ProjectDetail, "id" | "master">,
): { readonly kind: "project-home"; readonly groupID: string } | undefined {
  if (created !== undefined && created.id.length > 0 && created.master.sessionID === masterSessionID) {
    return { kind: "project-home", groupID: created.id }
  }
  const match = groups.find(group => group.detail.master.sessionID === masterSessionID)
  if (match !== undefined) return { kind: "project-home", groupID: match.detail.id }
  return undefined
}

export type CreateProjectDraft = {
  readonly name: string
  readonly outcome: string
  readonly source: "existing" | "new"
  readonly masterSessionID: string
  readonly path: string
  readonly workspace: string
  readonly title: string
  readonly createdSessionID?: string
  readonly requestedSessionID?: string
}

export type CreateProjectResult =
  | { readonly status: "created"; readonly project: ProjectDetail; readonly masterSessionID: string }
  | { readonly status: "invalid"; readonly error: string }
  | { readonly status: "failed"; readonly unconfirmed: boolean; readonly createdSessionID?: string }
  | { readonly status: "ignored" }

export async function submitProjectCreate(
  data: ProjectsData,
  draft: CreateProjectDraft,
  callbacks: {
    readonly onCreatedSession?: (sessionID: string) => void
    readonly onCreated: (project: ProjectDetail) => void
    readonly isActive?: () => boolean
  },
): Promise<CreateProjectResult> {
  const parsed = parseProjectName(draft.name)
  if ("error" in parsed) return { status: "invalid", error: parsed.error ?? "Project name is required" }
  const parsedOutcome = parseProjectOutcome(draft.outcome)
  if ("error" in parsedOutcome) return { status: "invalid", error: parsedOutcome.error }
  if (draft.source === "existing" && !draft.masterSessionID) return { status: "invalid", error: "Choose a master Session" }
  const directory = draft.source === "new" && !draft.createdSessionID ? projectDirectoryTarget(draft.path, draft.workspace) : undefined
  if (directory && "error" in directory) return { status: "invalid", error: directory.error }
  const sessionName = sessionTitle(draft.title, parsed.value)
  if ("error" in sessionName) return { status: "invalid", error: sessionName.error }
  const scope = data.remote.scope()
  if (!scope || data.pending()) return { status: "ignored" }
  const startWorkspace = data.remote.state().selectedWorkspaceID
  const isCurrent = () => {
    if (!sameScope(data.remote.scope(), scope)) return false
    if (callbacks.isActive !== undefined && !callbacks.isActive()) return false
    if (startWorkspace !== undefined && data.remote.state().selectedWorkspaceID !== startWorkspace) return false
    return true
  }
  data.setPending(true)
  data.setNotice(undefined)
  try {
    let masterID = draft.source === "existing" ? draft.masterSessionID : draft.createdSessionID
    if (!masterID && directory && "target" in directory) {
      const sessionResult = await data.remote.queries.createProjectSession(scope, directory.target, draft.requestedSessionID, sessionName.value)
      if (!isCurrent()) return { status: "ignored" }
      if (!sessionResult.reached) {
        data.report(sessionResult, "")
        return { status: "failed", unconfirmed: sessionResult.unconfirmed === true }
      }
      masterID = sessionResult.sessionID
      callbacks.onCreatedSession?.(masterID)
    }
    if (!masterID || !isCurrent()) return { status: "ignored" }
    const createResult = await data.remote.queries.changeCoordination(
      scope,
      "coordination.create",
      createProjectInput(parsed.value, masterID, parsedOutcome.value),
      isCurrent,
    )
    if (!isCurrent()) return { status: "ignored" }
    if (!createResult.reached) {
      data.report(createResult, "")
      return { status: "failed", unconfirmed: createResult.unconfirmed === true, createdSessionID: masterID }
    }
    const createdProject = createResult.project
    if (createdProject === undefined || createdProject.master.sessionID !== masterID || resolveCreatedProjectTarget(data.groups(), masterID, createdProject) === undefined) {
      data.report({ reached: false, message: "The device returned an unreadable or mismatched Project. Check Projects before trying again." }, "")
      return { status: "failed", unconfirmed: false, createdSessionID: masterID }
    }
    data.report(createResult, "Project created.")
    data.setCreating(false)
    callbacks.onCreated(createdProject)
    return { status: "created", project: createdProject, masterSessionID: masterID }
  } finally {
    data.setPending(false)
  }
}

function workspaceKey(location: Pick<ParticipantView, "directory" | "workspaceID">) {
  return JSON.stringify([location.directory, location.workspaceID])
}

export function ProjectsPage(props: {
  readonly data: ProjectsData
  readonly workspaces?: readonly RemoteWorkspaceInfo[]
  readonly phoneLayout?: boolean
  readonly active?: boolean
  readonly projectID?: string
  readonly initialTab?: ProjectDetailTab
  readonly onSelectProject?: (groupID: string | undefined, replace?: boolean) => void
  readonly onFocus?: () => void
  readonly work?: (project: () => ProjectDetail) => () => {
    readonly families?: readonly Pick<TeamPanelData, "rootID" | "tasks" | "shells">[]
    readonly machineName?: string
    readonly error?: string
    readonly restartable?: boolean
  }
  readonly onOpenTeam?: (projectID: string, rootID?: string) => void
  readonly onRemoveProject?: (projectID: string) => Promise<TeamActionOutcome>
  readonly onStopProjectTasks?: (projectID: string) => Promise<TeamActionOutcome>
  readonly onRestartProjectTasks?: (projectID: string) => Promise<TeamActionOutcome>
}) {
  const data = props.data
  const isPhone = () => props.phoneLayout === true
  const groups = createMemo(() => new Map(data.groups().map((group) => [group.detail.id, group.detail])))
  const branches = createMemo(() => {
    const byWorkspace = new Map<string, string | undefined>()
    if (!data.connected() || data.query().isError) return byWorkspace
    for (const workspace of props.workspaces ?? []) {
      const key = workspaceKey(workspace)
      const branch = workspace.branch?.trim() || undefined
      byWorkspace.set(key, byWorkspace.has(key) && byWorkspace.get(key) !== branch ? undefined : branch)
    }
    return byWorkspace
  })
  const [filterOpen, setFilterOpen] = createSignal(false)
  const [filter, setFilter] = createSignal("")
  const [activeSelection, setActiveSelection] = createSignal(
    props.projectID !== undefined && props.initialTab !== undefined ? { id: props.projectID, tab: props.initialTab } : undefined,
  )
  const [pendingTab, setPendingTab] = createSignal<ProjectDetailTab | undefined>(
    props.projectID === undefined ? props.initialTab : undefined,
  )
  const [closingInspectionID, setClosingInspectionID] = createSignal<string>()
  const [createdProject, setCreatedProject] = createSignal<ProjectDetail>()
  const [archive, setArchive] = createSignal(createEmptyArchiveState())
  const [overviewError, setOverviewError] = createSignal<string>()
  const [commands, setCommands] = createSignal<ReadonlyMap<string, string>>(new Map())
  const commandScope = () => {
    const scope = data.remote.scope()
    return JSON.stringify([scope?.deviceID, scope?.generation])
  }
  createEffect(on(commandScope, () => {
    setArchive(createEmptyArchiveState())
    setCommands(new Map())
    setOverviewError(undefined)
    setClosingInspectionID(undefined)
    setActiveSelection((current) => resolveCommandScopeSelection({
      current,
      propProjectID: props.projectID,
      initialTab: props.initialTab,
    }))
    setCreatedProject(undefined)
  }, { defer: true }))
  const creationScope = () => {
    const scope = data.remote.scope()
    return JSON.stringify([scope?.deviceID, scope?.generation, data.remote.state().selectedWorkspaceID])
  }
  createEffect(on(creationScope, () => setCreatedProject(undefined), { defer: true }))
  createEffect(() => {
    const pending = createdProject()
    if (pending !== undefined && groups().has(pending.id)) setCreatedProject(undefined)
  })
  const projectTriggers = new Map<string, HTMLButtonElement>()
  let filterField: HTMLInputElement | undefined
  let searchToggle: HTMLButtonElement | undefined

  const filteredIDs = createMemo(() => {
    const needle = filter().trim().toLowerCase()
    return [...groups().values()].filter((group) => {
      if (!needle) return true
      const participants = [group.master, ...group.members]
        .map((entry) => `${entry.title} ${entry.directory}`)
        .join(" ")
      return `${group.name} ${participants}`.toLowerCase().includes(needle)
    }).map((group) => group.id)
  })
  const selectedID = createMemo(() => resolveProjectSelectionID({
    propProjectID: props.projectID,
    activeSelectionID: activeSelection()?.id,
    closingInspectionID: closingInspectionID(),
    createdProjectID: createdProject()?.id,
    dataReady: data.ready() !== undefined,
    isPhone: isPhone(),
    groups: groups(),
  }))
  const selectedProject = () => {
    const id = selectedID()
    if (id === undefined) return undefined
    const listed = groups().get(id)
    if (listed !== undefined) return listed
    const fallback = createdProject()
    return data.ready() !== undefined && fallback?.id === id ? fallback : undefined
  }
  const inspectingDetail = () => (props.projectID !== undefined || activeSelection() !== undefined) && closingInspectionID() !== selectedID() && selectedProject() !== undefined
  const landingMissing = () => props.projectID !== undefined && closingInspectionID() === undefined && !selectedProject() && data.ready() !== undefined && !data.query().isFetching
  const visibleOverviewIDs = createMemo(() => filteredIDs().filter((id) => !archive().archivedProjectIDs.has(id)))
  const archivedProjects = createMemo(() => [...archive().archivedProjectIDs].map((id) => groups().get(id)).filter((item): item is ProjectDetail => item !== undefined))
  const runOverviewAction = async (project: ProjectDetail, action: "remove" | "stop" | "restart") => {
    const handler = action === "remove" ? props.onRemoveProject : action === "stop" ? props.onStopProjectTasks : props.onRestartProjectTasks
    if (!handler) return
    const label = action === "remove" ? "Removing…" : action === "stop" ? "Stopping…" : "Restarting…"
    if (commands().has(project.id) || data.pending()) return
    const scope = commandScope()
    setOverviewError(undefined)
    setCommands(current => new Map(current).set(project.id, label))
    const outcome = await handler(project.id).catch((cause: unknown): TeamActionOutcome => ({ status: "unknown", message: cause instanceof Error ? cause.message : "No receipt received. Check this project before retrying." }))
    if (scope !== commandScope()) return
    setCommands(current => { const next = new Map(current); next.delete(project.id); return next })
    if (groups().get(project.id)?.revision !== project.revision) return
    if (outcome.status !== "ok") {
      setOverviewError(outcome.message)
      return
    }
    if (action === "remove") setArchive(current => removeProjectFromList(current, project.id))
  }
  const activeTab = () => activeSelection()?.id === selectedID() ? activeSelection()?.tab ?? "home" : "home"
  const setActiveTab = (tab: ProjectDetailTab) => { const id = selectedID(); if (id !== undefined) setActiveSelection({ id, tab }) }
  const currentViewMeta = () => {
    if (inspectingDetail()) return projectViewCopy[activeTab()]
    const queued = pendingTab()
    return queued !== undefined ? projectViewCopy[queued] : projectViewCopy.overview
  }
  let returnProjectID: string | undefined
  createEffect(() => {
    const id = inspectingDetail() ? selectedID() : undefined
    if (id !== undefined) {
      returnProjectID = id
      return
    }
    const previous = returnProjectID
    if (previous === undefined || !overview()) return
    returnProjectID = undefined
    if (!isPhone() || props.active === false || typeof window === "undefined") return
    requestAnimationFrame(() => document.querySelector<HTMLElement>(`.project-box[data-project-id="${CSS.escape(previous)}"] .project-box__link--accent`)?.focus())
  })
  createEffect(on(() => props.projectID, (id, previous) => {
    setClosingInspectionID(undefined)
    if (previous !== undefined && id === undefined) setActiveSelection(undefined)
  }, { defer: true }))
  createEffect(on(() => props.active, (active, previous) => {
    if (previous === true && active === false && props.projectID === undefined) {
      setPendingTab(undefined)
      setActiveSelection(undefined)
    }
  }, { defer: true }))
  createEffect(() => {
    if (typeof window === "undefined") return
    const handler = (event: Event) => {
      if (!(event instanceof CustomEvent)) return
      const validOpenID = props.projectID !== undefined && (data.ready() === undefined || groups().has(props.projectID)) ? props.projectID : undefined
      const resolved = resolveProjectScreenEvent(event.detail, validOpenID, groups().keys().next().value)
      if (!resolved) return
      if (resolved.kind === "overview") {
        setPendingTab(undefined)
        setActiveSelection(undefined)
        setClosingInspectionID(undefined)
        data.setCreating(false)
        props.onSelectProject?.(undefined, true)
        return
      }
      if (resolved.kind === "create") {
        setPendingTab(undefined)
        data.setCreating(true)
        return
      }
      data.setCreating(false)
      setClosingInspectionID(undefined)
      if (resolved.kind === "empty") {
        setPendingTab(resolved.pendingTab)
        return
      }
      setPendingTab(undefined)
      setActiveSelection(resolved.selection)
    }
    window.addEventListener("ycoding-screen", handler)
    onCleanup(() => window.removeEventListener("ycoding-screen", handler))
  })
  createEffect(() => {
    const queued = pendingTab()
    if (queued === undefined) return
    const targetID = props.projectID ?? groups().keys().next().value
    if (targetID === undefined) return
    setPendingTab(undefined)
    setActiveSelection({ id: targetID, tab: queued })
  })
  const activeCount = createMemo(() => data.groups().filter((group) => group.detail.active && !archive().archivedProjectIDs.has(group.detail.id)).length)
  const closeInspection = () => {
    if (data.overviewReturn.current) data.overviewReturn.current = { ...data.overviewReturn.current, leaving: true }
    setPendingTab(undefined)
    setActiveSelection(undefined)
    setCreatedProject(undefined)
    if (isPhone()) setClosingInspectionID(props.projectID)
    props.onSelectProject?.(undefined, true)
  }
  let page: HTMLDivElement | undefined
  const openInspection = (id: string) => {
    data.overviewReturn.current = { id, top: page?.closest(".workspace__scroll")?.scrollTop ?? 0 }
    setPendingTab(undefined)
    setActiveSelection(undefined)
    props.onSelectProject?.(id)
  }
  const openCreatedProject = (created: ProjectDetail) => {
    const target = resolveCreatedProjectTarget(data.groups(), created.master.sessionID, created)
    if (target === undefined) return
    setCreatedProject(created)
    setPendingTab(undefined)
    setClosingInspectionID(undefined)
    setActiveSelection({ id: target.groupID, tab: "home" })
    props.onSelectProject?.(target.groupID, false)
  }

  const overview = () => !inspectingDetail() && !data.creating() && pendingTab() === undefined && data.groups().length > 0
  const focused = () => inspectingDetail() && !data.creating()
  createEffect(on(overview, (shown) => {
    const back = data.overviewReturn.current
    if (!shown || !back?.leaving) return
    requestAnimationFrame(() => {
      data.overviewReturn.current = undefined
      const scroller = page?.closest(".workspace__scroll")
      if (scroller) scroller.scrollTop = back.top
      page?.querySelector<HTMLElement>(`[data-project-id="${CSS.escape(back.id)}"] .project-box__link--accent`)?.focus({ preventScroll: true })
    })
  }, { defer: true }))
  const searchButton = () => <button ref={searchToggle} type="button" class="button button--ghost button--icon" aria-label="Search projects" aria-expanded={filterOpen()} onClick={() => { setFilterOpen(!filterOpen()); if (!filterOpen()) setFilter(""); if (filterOpen()) filterField?.focus() }}><Icon name="search" size={16} /></button>
  const refreshButton = () => <button class="button button--ghost button--icon" aria-label="Refresh" data-tooltip="Refresh" disabled={!data.connected() || data.query().isFetching} onClick={data.refresh}><Icon name="refresh" size={16} /></button>
  const newButton = () => <button type="button" class={overview() ? "button button--ghost button--icon" : "button button--primary button--small"} disabled={!data.ready() || data.pending()} aria-label="New project" data-tooltip="New project" onClick={() => data.setCreating(true)}><Icon name="plus" size={16} /><Show when={!overview()}>New project</Show></button>
  return <div ref={page} class="projects" classList={{ "projects--overview": overview(), "projects--focused": focused() }}><Show when={!data.creating()} fallback={<CreateProject data={data} active={() => props.active !== false} onCreated={openCreatedProject} />}>
    <header class="project-pagehead">
      <div class="project-pagehead__copy">
        <Show when={!overview()}><span class="project-pagehead__eyebrow">{currentViewMeta().eyebrow}</span></Show>
        <h1>{currentViewMeta().title}</h1>
        <Show when={!overview() && !focused()}><p>{currentViewMeta().description}</p></Show>
      </div>
      <div class="project-actions">
        <Show when={(!overview() && !focused()) || data.freshness().stale}><ProjectFreshness data={data} /></Show>
        <Show when={!overview()}>{refreshButton()}<Show when={!focused()}>{newButton()}</Show></Show>
        <Show when={overview() && props.onFocus}>{focus => <button type="button" class="button button--ghost project-pagehead__focus" onClick={() => focus()()}><Icon name="arrow-left" size={16} />Focus</button>}</Show>
      </div>
    </header>
    <Feedback data={data} />
    <ProjectState data={data}>
      <Show when={landingMissing()}><div class="project-empty" role="status"><h2>Project unavailable</h2><p>This Project is not in the machine’s reported roster.</p><button type="button" class="button button--secondary" onClick={closeInspection}>Back to Projects</button></div></Show>
      <Show when={data.groups().length > 0 || inspectingDetail()} fallback={<div class="project-empty" data-view={pendingTab() ?? "overview"}><h2>{currentViewMeta().emptyTitle}</h2><p class="project-empty-note">{currentViewMeta().emptyNote}</p><Show when={pendingTab() !== undefined}><button type="button" class="button button--secondary button--small" onClick={closeInspection}><Icon name="arrow-left" size={14} />Back to Projects</button></Show></div>}>
      <Show when={inspectingDetail()} fallback={
        <div class="project-overview">
          <Show when={overviewError()}>{(message) => <p class="projects__notice" data-tone="danger" role="alert">{message()}</p>}</Show>
          <Show when={filterOpen()}><div class="project-overview__bar">
            <div class="projects-rail__meta">
              <span>PROJECTS ({visibleOverviewIDs().length})</span>
              <span>{activeCount()} ACTIVE</span>
            </div>
            <label class="projects-rail__search">
              <Icon name="search" size={14} />
              <input
                ref={filterField}
                type="search"
                aria-label="Filter projects"
                placeholder="Filter projects"
                value={filter()}
                onInput={(event) => setFilter(event.currentTarget.value)}
                onKeyDown={(event) => {
                  if (event.key !== "Escape") return
                  event.preventDefault()
                  setFilter("")
                  setFilterOpen(false)
                  searchToggle?.focus()
                }}
              />
            </label>
          </div></Show>
          <Show when={visibleOverviewIDs().length > 0} fallback={<p class="projects-rail__empty" role="status">No projects match that filter.</p>}>
            <div class="project-grid" data-view="project-grid">
              <For each={visibleOverviewIDs()}>{(id) => {
                const group = () => groups().get(id)!
                const projectSessions = () => [group().master, ...group().members]
                const work = props.work?.(group)
                const scopedTeam = createMemo(() => {
                  const result = work?.()
                  const families = result?.families ?? []
                  const tasks = families.flatMap(family => family.tasks)
                  const shells = families.flatMap(family => family.shells)
                  const runningCount = tasks.filter(isTaskRunning).length + shells.filter(isShellRunning).length
                  const machineName = result?.machineName
                  const branch = branches().get(workspaceKey(group().master))
                  return { families, tasks, shells, runningCount, machineName, branch, ready: !!result?.families, error: result?.error, restartable: result?.restartable }
                })
                const pathLabel = () => scopedTeam().branch ? `${group().master.directory} · ${scopedTeam().branch}` : group().master.directory
                const projectRefs = () => [{ id: group().id, name: group().name, directory: group().master.directory, branch: scopedTeam().branch }]
                return <section class="project-box" data-project-id={group().id} aria-label={`Project ${group().name}`}>
                  <header class="project-box__head">
                    <div class="project-box__title">
                      <Icon name="git-branch" size={24} />
                      <h2>{group().name}</h2>
                    </div>
                    <div class="project-box__head-end">
                      <Show when={group().pausedReason}><ProjectStatus project={group()} data={data} /></Show>
                      <button
                        type="button"
                        class="button button--ghost button--icon"
                        aria-label={`Remove ${group().name} from list`}
                        data-tooltip={`Remove ${group().name} from list`}
                        disabled={data.pending() || !props.onRemoveProject || commands().has(id)}
                        onClick={() => void runOverviewAction(group(), "remove")}
                      >
                        <Icon name="archive" size={15} />
                      </button>
                    </div>
                  </header>
                  <div class="project-box__path" role="group" title={pathLabel()} aria-label={pathLabel()}>
                    <span>{middlePath(group().master.directory)}</span><Show when={scopedTeam().branch}>{branch => <span> · {branch()}</span>}</Show>
                  </div>
                  <div class="project-box__status">
                    <span>{scopedTeam().machineName ? `${scopedTeam().machineName} · ${projectSessions().length} session${projectSessions().length === 1 ? "" : "s"}` : `${projectSessions().length} session${projectSessions().length === 1 ? "" : "s"}`}</span>
                    <span class="project-box__running" role="status">{commands().get(id) ?? (scopedTeam().error ? "Count unknown" : scopedTeam().ready ? `${scopedTeam().runningCount} running` : "Checking…")}</span>
                  </div>
                  <button
                    type="button"
                    class="project-box__link project-box__link--accent"
                    onClick={() => { setActiveSelection({ id: group().id, tab: "home" }); openInspection(group().id) }}
                  >
                    <Icon name="sessions" size={14} />
                    <span class="project-box__link-label">Project Home</span>
                    <Icon name="arrow-right" size={14} />
                  </button>
                  <h3 class="project-box__eyebrow">Sessions</h3>
                  <ul class="project-box__list">
                    <For each={projectSessions()}>{(entry) => <li>
                      <button type="button" class="project-box__link" disabled={!data.connected() || data.query().isError} aria-label={entry.sessionID === group().master.sessionID ? `Open Master conversation for ${group().name}` : `Open session ${entry.title}`} onClick={() => data.open(entry.sessionID)}>
                        <Icon name="chat" size={14} />
                        <span class="project-box__link-label">{entry.title}</span>
                        <Icon name="arrow-up-right" size={14} />
                      </button>
                    </li>}</For>
                  </ul>
                  <h3 class="project-box__eyebrow">Team &amp; processes</h3>
                  <Show when={scopedTeam().tasks.length > 0 || scopedTeam().shells.length > 0} fallback={<p class="project-box__empty">{scopedTeam().error ?? (scopedTeam().ready ? "No processes" : "Loading processes…")}</p>}>
                    <div class="project-box__list">
                      <For each={scopedTeam().families}>{family => <>
                        <For each={family.tasks}>{task => <OpsTaskRow task={{ ...task, projectID: group().id, machineName: task.machineName ?? scopedTeam().machineName }} compact projects={projectRefs()} now={data.now} onSelect={() => props.onOpenTeam?.(group().id, family.rootID)} />}</For>
                        <For each={family.shells}>{shell => <OpsShellRow shell={{ ...shell, projectID: group().id, machineName: shell.machineName ?? scopedTeam().machineName }} ownerLabel={projectSessions().find(entry => entry.sessionID === shell.ownerID)?.title ?? shellOwnerLabel(shell, { ...family, sideChats: [] })} compact projects={projectRefs()} now={data.now} onSelect={() => props.onOpenTeam?.(group().id, family.rootID)} />}</For>
                      </>}</For>
                    </div>
                  </Show>
                  <footer class="project-box__actions">
                    <Show when={props.onOpenTeam}>{(openTeam) => <button type="button" class="button button--secondary button--small" aria-label="View team" onClick={() => openTeam()(group().id)}><Icon name="team" size={16} />Team</button>}</Show>
                    <div class="project-actions">
                      <Show when={!scopedTeam().restartable && props.onStopProjectTasks}><button type="button" class="button button--danger button--small" disabled={data.pending() || commands().has(id)} onClick={() => void runOverviewAction(group(), "stop")}>Stop tasks</button></Show>
                      <Show when={scopedTeam().restartable && props.onRestartProjectTasks}><button type="button" class="button button--secondary button--small" disabled={data.pending() || commands().has(id)} onClick={() => void runOverviewAction(group(), "restart")}>Restart tasks</button></Show>
                    </div>
                  </footer>
                </section>
              }}</For>
            </div>
          </Show>
          <div class="project-box__restore project-overview__actions">
              {searchButton()}{refreshButton()}{newButton()}
              <For each={archivedProjects()}>{(project) => <button type="button" class="button button--ghost button--small" onClick={() => setArchive((current) => restoreProjectToList(current, project.id))}><Icon name="undo" size={14} />Restore {project.name}</button>}</For>
          </div>
        </div>
      }>
      <div class="projects-shell">
        <Show when={!focused()}><aside class="projects-rail" aria-label="Projects register">
          <div class="projects-rail__bar">
            <div class="projects-rail__meta">
              <span>PROJECTS ({data.groups().length})</span>
              <span>{activeCount()} ACTIVE</span>
            </div>
            <label class="projects-rail__search">
              <Icon name="search" size={14} />
              <input
                ref={filterField}
                type="search"
                aria-label="Filter projects"
                placeholder="Filter projects"
                value={filter()}
                onInput={(event) => setFilter(event.currentTarget.value)}
              />
            </label>
          </div>
          <Show when={filteredIDs().length > 0} fallback={<p class="projects-rail__empty" role="status">No projects match that filter.</p>}>
            <ul class="project-list"><For each={filteredIDs()}>{(id) => {
              const group = () => groups().get(id)!
              const isSelected = () => selectedID() === id
              return <li class="project-card" data-selected={isSelected()}>
                <div class="project-card__head">
                  <h2>
                    <Show
                      when={isPhone()}
                      fallback={
                        <button
                          type="button"
                          class="project-card__select"
                          aria-current={isSelected() ? "true" : undefined}
                          onClick={() => openInspection(id)}
                        >
                          <span class="project-card__name">{group().name}</span>
                        </button>
                      }
                    >
                      <button
                        type="button"
                        ref={(button) => { projectTriggers.set(id, button); onCleanup(() => projectTriggers.delete(id)) }}
                        class="project-card__inspect"
                        aria-haspopup="dialog"
                        aria-label={`View project ${group().name}`}
                        onClick={() => openInspection(id)}
                      >
                        {group().name}
                        <Icon name="chevron-right" size={16} />
                      </button>
                    </Show>
                  </h2>
                  <ProjectStatus project={group()} data={data} />
                </div>
                <div class="project-actions project-card__master"><span class="project-badge project-badge--master">◆ Master</span><span>{group().master.title}</span></div>
                <p class="project-meta">{summaryLine(liveCounts(group()))} · {sessionsLabel(group())}</p>
                <div class="project-actions">
                  <button type="button" class="button button--ghost button--small" onClick={() => { setPendingTab(undefined); setActiveSelection({ id, tab: "home" }); props.onSelectProject?.(id) }}>Project Home</button>
                  <Show when={props.onOpenTeam}>{(openTeam) => <button type="button" class="button button--ghost button--small" onClick={() => openTeam()(id)}>Team</button>}</Show>
                </div>
              </li>
            }}</For></ul>
          </Show>
        </aside></Show>
        <For each={selectedProject() ? [selectedProject()!.id] : []}>{(id) => {
          const project = () => groups().get(id) ?? createdProject()!
          const renderDetail = (inSheet: boolean, onManage?: () => HTMLElement) => <ProjectDetails focused={focused()} data={data} project={project()} inSheet={inSheet} active={props.active !== false} activeTab={activeTab()} onTabChange={setActiveTab} onBack={closeInspection} onManage={onManage} work={props.work} onOpenTeam={props.onOpenTeam} onStopProjectTasks={props.onStopProjectTasks} onRestartProjectTasks={props.onRestartProjectTasks} />
          return <Show when={isPhone() && !focused()} fallback={renderDetail(false)}>
            <Modal class="overlay--sheet project-sheet project-sheet--home" label={project().name} returnFocus={projectTriggers.get(id) ?? filterField!} onClose={closeInspection}>
              <div class="project-sheet__handle" aria-hidden="true" />
              {renderDetail(true, () => { closeInspection(); return projectTriggers.get(id) ?? filterField! })}
            </Modal>
          </Show>
        }}</For>
      </div>
      </Show>
      </Show>
    </ProjectState>
  </Show></div>
}

function ProjectDetails(props: {
  readonly data: ProjectsData
  readonly project: ProjectDetail
  readonly inSheet: boolean
  readonly active: boolean
  readonly activeTab: ProjectDetailTab
  readonly onTabChange: (tab: ProjectDetailTab) => void
  readonly onBack?: () => void
  readonly onManage?: () => HTMLElement
  readonly work?: (project: () => ProjectDetail) => () => {
    readonly families?: readonly Pick<TeamPanelData, "rootID" | "tasks" | "shells">[]
    readonly machineName?: string
    readonly error?: string
    readonly restartable?: boolean
  }
  readonly onOpenTeam?: (projectID: string, rootID?: string) => void
  readonly onStopProjectTasks?: (projectID: string) => Promise<TeamActionOutcome>
  readonly onRestartProjectTasks?: (projectID: string) => Promise<TeamActionOutcome>
  readonly focused?: boolean
}) {
  const data = props.data
  const project = () => props.project
  const activeTab = () => props.activeTab
  const setActiveTab = props.onTabChange
  const tabID = createUniqueId()
  const tabs = new Map<ProjectDetailTab, HTMLButtonElement>()
  const [removed, setRemoved] = createSignal<ParticipantView>()
  const [selectedCoordMember, setSelectedCoordMember] = createSignal<string>()
  const [taskActionError, setTaskActionError] = createSignal<string>()
  const [taskCommand, setTaskCommand] = createSignal<string>()
  const counts = createMemo(() => liveCounts(project()))
  const detailWork = props.work?.(project)
  const restartable = () => detailWork?.().restartable === true
  const participants = createMemo(() => new Map([project().master, ...project().members].map((entry) => [entry.sessionID, entry])))
  const inspectedMember = () => participants().get(selectedCoordMember() ?? "")
  const label = (tab: ProjectDetailTab) => tab === "sessions" ? `Sessions (${project().members.length + 1})` : tab === "home" ? "Home" : tab === "execution" ? "Execution" : "Settings"
  const openDialog = (kind: ProjectDialog["kind"], trigger: HTMLElement, session?: ParticipantView) => {
    data.setDialog({ kind, project: project(), trigger: props.onManage?.() ?? trigger, session })
  }
  const removeFromDetail = async (project: ProjectDetail, entry: ParticipantView) => {
    const reached = await data.run("coordination.detach", removeMemberInput(project, entry.sessionID), `${entry.title} removed. The Session keeps its history. Removal does not wake it.`)
    if (shouldOfferDetachUndo({
      reached,
      unconfirmed: data.notice()?.tone === "attention",
      groups: data.groups(),
      projectID: project.id,
      sessionID: entry.sessionID,
    })) setRemoved(entry)
  }
  const runProjectTaskAction = async (label: string, handler: (projectID: string) => Promise<TeamActionOutcome>) => {
    if (taskCommand() !== undefined || data.pending()) return
    setTaskActionError(undefined)
    setTaskCommand(label)
    try {
      const outcome = await handler(project().id)
      if (outcome.status !== "ok") setTaskActionError(outcome.message)
    } finally {
      setTaskCommand(undefined)
    }
  }
  const focusActions = () => <>
        <span class="project-meta">{project().name}</span><ProjectStatus project={project()} data={data} />
        <div class="project-actions">
          <Show when={props.onBack}>{(back) => <button type="button" class="button button--ghost button--small" onClick={back()}>All projects</button>}</Show>
          <button type="button" class="button button--ghost button--small" onClick={() => setActiveTab("execution")}>Execution</button>
          <Show when={props.onOpenTeam}>{(openTeam) => <button type="button" class="button button--ghost button--small" onClick={() => openTeam()(project().id)}>View team</button>}</Show>
          <Show when={!restartable() && props.onStopProjectTasks}>{(stop) => <button type="button" class="button button--danger button--small" disabled={data.pending() || taskCommand() !== undefined} onClick={() => void runProjectTaskAction("Stopping…", stop())}>{taskCommand() ?? "Stop tasks"}</button>}</Show>
          <Show when={restartable() && props.onRestartProjectTasks}>{(restart) => <button type="button" class="button button--secondary button--small" disabled={data.pending() || taskCommand() !== undefined} onClick={() => void runProjectTaskAction("Restarting…", restart())}>{taskCommand() ?? "Restart tasks"}</button>}</Show>
        </div>
  </>
  const ExecutionDetails = () => <>
        <ProjectRecipients data={data} groupID={project().id} />
        <div class="projects-detail__pane">
          <div class="projects-metrics">
            <For each={["running", "waiting", "idle", "failed"] as const}>{(state) => (
              <div class="projects-metric" data-state={state}>
                <span class="projects-metric__label">{state}</span>
                <strong class="projects-metric__value">{counts()[state]}</strong>
              </div>
            )}</For>
          </div>
          <section class="projects-section">
            <h3 class="projects-section__title">Capacity & activity</h3>
            <div class="projects-capacity">
              <Meter project={project()} />
              <Sparkline project={project()} now={data.now()} />
            </div>
          </section>
          <section class="projects-section" aria-label="Project pending requests">
            <h3 class="projects-section__title">Pending requests</h3>
            <Show when={[...participants().values()].some((entry) => entry.pending.length > 0)} fallback={<p class="field__hint">No pending requests reported.</p>}>
              <For each={[...participants().keys()]}>{(id) => (
                <For each={participants().get(id)!.pending}>{(request) => (
                  <article class="project-coordination__request">
                    <header><Icon name="shield" size={16} /><strong>{participants().get(id)!.title}</strong><span class="project-meta">{request.kind}</span></header>
                    <p>{request.summary}</p>
                    <button type="button" class="button button--secondary button--small" onClick={() => data.open(id)}>Open session to review<Icon name="external" size={16} /></button>
                  </article>
                )}</For>
              )}</For>
            </Show>
          </section>
          <section class="projects-section" aria-label="Member topology">
            <h3 class="projects-section__title">Member topology</h3>
            <ul class="project-coordination__list">
              <For each={[...participants().keys()]}>{(id) => {
                const entry = () => participants().get(id)!
                return <li data-selected={selectedCoordMember() === id}>
                  <button type="button" aria-pressed={selectedCoordMember() === id} onClick={() => setSelectedCoordMember((cur) => cur === id ? undefined : id)}>
                    <RosterIdentity entry={entry()} master={id === project().master.sessionID} data={data} />
                    <code>{entry().directory}</code>
                  </button>
                </li>
              }}</For>
            </ul>
            <Show when={inspectedMember()}>{(entry) => (
              <div class="projects-detail__member-bar">
                <div>
                  <strong>{entry().title}</strong>
                  <p class="project-meta">{entry().directory}</p>
                  <Show when={entry().drivenBy}>{(driver) => <p class="project-meta">Driven by {driver().title} · master subagent</p>}</Show>
                </div>
                <button type="button" class="button button--primary button--small" onClick={() => data.open(entry().sessionID)}>Open session<Icon name="external" size={14} /></button>
              </div>
            )}</Show>
          </section>
        </div>
  </>
  return <article class="projects-detail" aria-label={`Project ${project().name}`}>
    <Show when={!props.focused}><header class="projects-detail__header">
      <div class="projects-detail__identity">
        <div class="projects-detail__title-row"><Show when={!props.inSheet}><h2>{project().name}</h2></Show><ProjectStatus project={project()} data={data} /></div>
        <div class="project-actions"><span class="project-badge project-badge--master">◆ Master</span><strong>{project().master.title}</strong></div>
      </div>
      <div class="project-actions">
        <Show when={props.onBack}>{(back) => <button type="button" class="button button--ghost button--small" onClick={back()}><Icon name="arrow-left" size={14} />All projects</button>}</Show>
        <Show when={activeTab() !== "home"}><button type="button" class="button button--secondary button--small" onClick={() => setActiveTab("home")}>Project Home</button></Show>
        <Show when={props.onOpenTeam}>{(openTeam) => <button type="button" class="button button--secondary button--small" onClick={() => openTeam()(project().id)}>View team</button>}</Show>
        <Show when={!restartable() && props.onStopProjectTasks}>{(stop) => <button type="button" class="button button--danger button--small" disabled={data.pending() || taskCommand() !== undefined} onClick={() => void runProjectTaskAction("Stopping…", stop())}>{taskCommand() ?? "Stop tasks"}</button>}</Show>
        <Show when={restartable() && props.onRestartProjectTasks}>{(restart) => <button type="button" class="button button--secondary button--small" disabled={data.pending() || taskCommand() !== undefined} onClick={() => void runProjectTaskAction("Restarting…", restart())}>{taskCommand() ?? "Restart tasks"}</button>}</Show>
        <Show when={activeTab() !== "home"}><ProjectConversationAction data={data} project={project()} /></Show>
      </div>
    </header></Show>
    <Show when={taskActionError()}>{(message) => <p class="projects__notice" data-tone="danger" role="alert">{message()}</p>}</Show>
    <Show when={!props.focused}><div class="projects-detail__tabs" role="tablist" aria-label="Project sections">
      <For each={projectTabs}>{(tab, index) => <button ref={(button) => tabs.set(tab, button)} type="button" role="tab" class="projects-detail__tab" id={`${tabID}-${tab}`} aria-controls={`${tabID}-pane`} aria-selected={activeTab() === tab} tabIndex={activeTab() === tab ? 0 : -1} onClick={() => setActiveTab(tab)} onKeyDown={(event) => {
        const count = projectTabs.length
        const next = event.key === "ArrowRight" ? (index() + 1) % count : event.key === "ArrowLeft" ? (index() - 1 + count) % count : event.key === "Home" ? 0 : event.key === "End" ? count - 1 : undefined
        if (next === undefined) return
        event.preventDefault()
        tabs.get(projectTabs[next]!)?.focus()
      }}>{label(tab)}</button>}</For>
    </div></Show>
    <div role={props.focused ? undefined : "tabpanel"} id={`${tabID}-pane`} aria-labelledby={props.focused ? undefined : `${tabID}-${activeTab()}`} tabIndex={props.focused ? undefined : 0}>
      <Show when={activeTab() === "home"}><ProjectHome data={data} project={project()} active={props.active} onNavigateSection={(tab) => { setActiveTab(tab); tabs.get(tab)?.focus() }} /></Show>
      <Show when={activeTab() === "sessions"}>
        <div class="projects-detail__pane">
          <Show when={!props.focused}><div class="projects-section__head">
            <span class="project-meta">{sessionsLabel(project())} · {counts().waiting} waiting</span>
            <div class="project-actions">
              <button class="button button--primary button--small" disabled={data.pending() || project().members.length >= maxMembers} onClick={(event) => openDialog("new", event.currentTarget)}>
                <Icon name="plus" size={16} />New session…
              </button>
              <button class="button button--secondary button--small" disabled={data.pending() || project().members.length >= maxMembers} onClick={(event) => openDialog("add", event.currentTarget)}>
                <Icon name="plus" size={16} />Add session…
              </button>
            </div>
          </div></Show>
          <Show when={removed()}>{(entry) => (
            <button class="button button--ghost button--small" disabled={data.pending()} onClick={async () => {
              if (await data.run("coordination.attach", addMemberInput(project(), entry().sessionID), "Session restored to the Project.")) setRemoved(undefined)
            }}>Undo removal of {entry().title}</button>
          )}</Show>
          <ul class="project-members" aria-label={`Sessions in ${project().name}`}>
            <For each={[...participants().keys()]}>{(id) => {
              const entry = () => participants().get(id)!
              return <ProjectMember
                focused={props.focused}
                entry={entry()}
                master={id === project().master.sessionID}
                data={data}
                onOpen={() => data.open(id)}
                onRemove={() => void removeFromDetail(project(), entry())}
                onDelete={(trigger) => openDialog("delete-session", trigger, entry())}
              />
            }}</For>
          </ul>
          <Show when={props.focused}><div class="project-actions">
            <button type="button" class="button button--primary button--small" disabled={data.pending() || project().members.length >= maxMembers} onClick={(event) => openDialog("add", event.currentTarget)}><Icon name="plus" size={16} />Add existing</button>
            <button type="button" class="button button--secondary button--small" disabled={data.pending() || project().members.length >= maxMembers} onClick={(event) => openDialog("new", event.currentTarget)}>New member</button>
            <button type="button" class="button button--secondary button--small" onClick={() => setActiveTab("home")}>Project Home</button>
          </div></Show>
        </div>
      </Show>

      <Show when={activeTab() === "execution"}>
        <Show when={props.focused} fallback={<>
          <section class="projects-section" aria-label="Swarm Board">
            <Show when={!props.focused}><h3 class="projects-section__title">Swarm Board</h3></Show>
            <ProjectBoard data={data} project={project()} onOpenSession={(id) => data.open(id)} />
          </section>
          <ExecutionDetails />
        </>}>
          <section class="projects-section" aria-label="Swarm Board">
            <Show when={!props.focused}><h3 class="projects-section__title">Swarm Board</h3></Show>
            <ProjectBoard data={data} project={project()} onOpenSession={(id) => data.open(id)} />
          </section>
          <details class="preferences__more project-execution__more"><summary>More</summary>
            <ExecutionDetails />
          </details>
        </Show>
      </Show>

      <Show when={activeTab() === "settings"}>
        <div class="projects-detail__pane">
          <ProjectSettings focused={props.focused} onHome={() => setActiveTab("home")}
            data={data}
            project={project()}
            onMaster={(trigger) => openDialog("master", trigger)}
            onMembers={() => { setActiveTab("sessions"); tabs.get("sessions")?.focus() }}
            onDone={() => { setActiveTab("home"); tabs.get("home")?.focus() }}
            more={props.focused ? () => <>{focusActions()}<section class="projects-section project-settings-delete"><h3>Delete project</h3><p class="field__hint">Sessions keep running and keep their histories.</p><button class="button button--danger button--small" disabled={data.pending()} aria-label={`Delete project ${project().name}`} onClick={(event) => openDialog("delete-project", event.currentTarget)}>Delete…</button></section></> : undefined}
          />
          <Show when={!props.focused}>
            <section class="projects-section project-settings-delete"><h3>Delete project</h3><p class="field__hint">Sessions keep running and keep their histories.</p><button class="button button--danger button--small" disabled={data.pending()} aria-label={`Delete project ${project().name}`} onClick={(event) => openDialog("delete-project", event.currentTarget)}>Delete…</button></section>
          </Show>
        </div>
      </Show>
    </div>
  <Show when={props.focused && activeTab() !== "settings"}>
      <details class="project-focus__more"><summary>More</summary>
        {focusActions()}
      </details>
    </Show>
  </article>
}

export function Segmented<Value extends string>(props: { readonly label: string; readonly value: Value; readonly options: readonly { readonly id: Value; readonly label: string }[]; readonly onChange: (value: Value) => void; readonly disabled?: boolean }) {
  return <span class="filters filters--inline project-segmented" role="radiogroup" aria-label={props.label}><For each={props.options}>{(option, index) => <button type="button" role="radio" disabled={props.disabled} aria-checked={props.value === option.id} tabIndex={props.value === option.id ? 0 : -1} class={`filters__option${props.value === option.id ? " filters__option--active" : ""}`} onClick={() => props.onChange(option.id)} onKeyDown={(event) => moveRadio(event, index(), props.options.length, (next) => { const selected = props.options[next]; if (selected) props.onChange(selected.id) })}>{option.label}</button>}</For></span>
}

function SessionPicker(props: { readonly data: ProjectsData; readonly selected?: string; readonly allowProject?: string; readonly onChoose: (id: string) => void; readonly label: string }) {
  const [search, setSearch] = createSignal("")
  const remote = props.data.remote
  const listed = createRemoteQuery(remote.store.queryClient, () => remote.queries.projectCandidates(remote.scope(), props.data.connected(), search()))
  const entries = createMemo(() => {
    const hidden = new Set(remote.state().hiddenSessionIDs)
    const local = props.data.groups().flatMap((group) => [group.detail.master, ...group.detail.members]).map((entry) => ({ id: entry.sessionID, title: entry.title, directory: entry.directory, active: entry.lastActivity }))
    return [...new Map([...(listed().data ?? []), ...local].map((entry) => [entry.id, entry])).values()].filter((entry) => !hidden.has(entry.id) && `${entry.title} ${entry.directory}`.toLowerCase().includes(search().toLowerCase()))
  })
  return <div class="project-picker"><label class="field"><span class="field__label">Search Sessions</span><input class="input" type="search" value={search()} placeholder="Title or directory" onInput={(event) => setSearch(event.currentTarget.value)} /></label>
    <Show when={listed().isError}><p class="projects__notice" data-tone="danger" role="alert">{listed().error?.message}</p></Show>
    <Show when={entries().length} fallback={<p class="project-empty-note" role="status">{listed().isFetching ? "Gathering Sessions…" : "Nothing matches that filter."}</p>}><ul class="project-members"><For each={entries()}>{(entry) => {
      const owner = () => projectOf(props.data.groups(), entry.id)
      const unavailable = () => owner() !== undefined && owner()?.detail.id !== props.allowProject
      return <li class="project-pick" data-selected={props.selected === entry.id}><div><strong>{entry.title}</strong><p class="project-meta">{entry.directory}</p><Show when={unavailable()}><p class="project-meta">In {owner()?.detail.name}</p></Show></div><button class="button button--secondary button--small" disabled={unavailable() || props.data.pending() || props.selected === entry.id} aria-label={`${props.label} ${entry.title}`} onClick={() => props.onChoose(entry.id)}>{props.selected === entry.id ? "Selected" : props.label}</button></li>
    }}</For></ul></Show>
  </div>
}

export function projectDirectoryTarget(path: string, workspace: string): { readonly target: { readonly workspace: string } | { readonly directory: string } } | { readonly error: string } {
  if (workspace) return { target: { workspace } }
  const directory = path.trim()
  if (!directory) return { error: "Choose a directory" }
  if (isSessionDirectoryPath(directory)) return { target: { directory } }
  return { error: "Enter an absolute path (such as /srv/app, C:\\Work or \\\\server\\share\\dir), or one starting with ~" }
}

function DirectoryPicker(props: { readonly data: ProjectsData; readonly path: string; readonly workspace: string; readonly onChange: (path: string, workspace: string) => void }) {
  const remote = props.data.remote
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.workspaces(remote.scope(), props.data.connected()))
  const known = () => query().data ?? []
  createEffect(() => {
    if (!props.workspace || props.path.trim().length > 0) return
    const match = known().find((entry) => entry.id === props.workspace)
    if (match) props.onChange(match.directory, props.workspace)
  })
  const [pickerOpen, setPickerOpen] = createSignal(false)
  let pickerTrigger: HTMLButtonElement | undefined
  return <div class="field">
    <label class="field__label" for="project-directory-path">Directory</label>
    <div class="project-directory-row">
      <input id="project-directory-path" class="input" autocomplete="off" spellcheck={false} placeholder="/path/to/folder or ~/folder" value={props.path} onInput={(event) => props.onChange(event.currentTarget.value, "")} />
      <button ref={pickerTrigger} type="button" class="button button--secondary button--small" disabled={!props.data.connected()} onClick={() => setPickerOpen(true)}>
        <Icon name="folder" size={16} />
        Browse folder…
      </button>
    </div>
    <Show when={known().length > 0}><CustomSelect label="Known directory" placeholder="Or choose a known directory" value={props.workspace} options={known().map((entry) => ({ value: entry.id, label: entry.directory }))} onChange={(value) => props.onChange(known().find((entry) => entry.id === value)?.directory ?? "", value)} /></Show>
    <Show when={query().isError}><p role="alert">{query().error?.message}</p></Show>
    <p class="field__hint">Browse or type an absolute path on the connected machine (such as /srv/app, C:\Work or \\server\share\dir), or start with ~. A missing folder is created there.</p>
    <RemotePathPicker
      open={pickerOpen()}
      mode="directory"
      initialDirectory={props.path || undefined}
      registerWorkspace
      confirmLabel="Use folder"
      returnFocus={pickerTrigger}
      onClose={() => setPickerOpen(false)}
      onSelect={(selection: PathSelection) => {
        setPickerOpen(false)
        props.onChange(selection.path, selection.workspaceID ?? "")
      }}
    />
  </div>
}

function TitleField(props: { readonly value: string; readonly onChange: (value: string) => void; readonly placeholder: string; readonly hint: string }) {
  return <label class="field"><span class="field__label">Session title</span><input class="input" value={props.value} placeholder={props.placeholder} onInput={(event) => props.onChange(event.currentTarget.value)} /><span class="field__hint">{props.hint}</span></label>
}

function CreateProject(props: { readonly data: ProjectsData; readonly active: () => boolean; readonly onCreated: (project: ProjectDetail) => void }) {
  const data = props.data
  const [name, setName] = createSignal("")
  const [outcome, setOutcome] = createSignal("")
  const [source, setSource] = createSignal<"existing" | "new">("existing")
  const [master, setMaster] = createSignal("")
  const [workspace, setWorkspace] = createSignal(data.remote.state().selectedWorkspaceID ?? "")
  const [path, setPath] = createSignal("")
  const [title, setTitle] = createSignal("")
  const [created, setCreated] = createSignal<string>()
  const [unconfirmed, setUnconfirmed] = createSignal(false)
  const [error, setError] = createSignal("")
  const workspacesQuery = createRemoteQuery(data.remote.store.queryClient, () => data.remote.queries.workspaces(data.remote.scope(), data.connected()))
  const workspaceSummary = () => {
    if (source() !== "new") return "From Master session"
    const typed = path().trim()
    if (typed.length > 0) return typed
    const selected = workspace()
    if (selected.length === 0) return "Choose a directory"
    return (workspacesQuery().data ?? []).find((entry) => entry.id === selected)?.directory ?? "Known directory selected"
  }
  const masterSummary = () => {
    if (source() === "new") return title().trim() || "New session"
    return master() ? "Existing session selected" : "Existing session"
  }
  const resizeOutcome = (element: HTMLTextAreaElement) => {
    element.style.height = "auto"
    element.style.height = `${element.scrollHeight}px`
  }
  let mounted = true
  onCleanup(() => { mounted = false })
  let requestID = 0
  const save = async (event: SubmitEvent) => {
    event.preventDefault()
    const currentRequest = ++requestID
    const isFormCurrent = () => mounted && currentRequest === requestID && data.creating() && props.active()
    const result = await submitProjectCreate(data, {
      name: name(),
      outcome: outcome(),
      source: source(),
      masterSessionID: master(),
      path: path(),
      workspace: workspace(),
      title: title(),
      createdSessionID: created(),
    }, {
      onCreatedSession: (sessionID) => { if (isFormCurrent()) setCreated(sessionID) },
      onCreated: props.onCreated,
      isActive: isFormCurrent,
    })
    if (!isFormCurrent()) return
    if (result.status === "invalid") { setError(result.error); return }
    if (result.status === "failed" && result.unconfirmed) setUnconfirmed(true)
  }
  return <form class="project-create" onSubmit={(event) => void save(event)} onKeyDown={(event) => {
    if (event.key !== "Escape" || data.pending()) return
    if (document.querySelector("dialog[open]")) return
    event.preventDefault()
    data.setCreating(false)
  }}><header class="project-pagehead"><div class="project-pagehead__copy"><span class="project-pagehead__eyebrow">Project coordination</span><h1>New project</h1></div></header><Feedback data={data} />
    <div class="project-create__fields">
      <section class="project-field"><label class="field"><span class="field__label">Name</span><input autofocus class="input" maxLength={120} placeholder="Project name" value={name()} onInput={(event) => { setName(event.currentTarget.value); if (error()) setError("") }} /></label></section>
      <section class="project-field"><label class="field"><span class="field__label">Outcome</span><textarea class="textarea project-create__outcome" rows={1} maxLength={2000} placeholder="What should the team deliver?" value={outcome()} onInput={(event) => { setOutcome(event.currentTarget.value); resizeOutcome(event.currentTarget); if (error()) setError("") }} /></label></section>
      <details class="project-field project-field--disclosure"><summary class="project-field__summary"><span>Workspace</span><span class="project-field__value">{workspaceSummary()}</span><span class="project-field__chevron" aria-hidden="true"><Icon name="chevron-right" size={14} /></span></summary><div class="project-field__body"><Show when={source() === "new"} fallback={<p class="field__hint">Uses the directory of the existing Master Session below. Switch Master source to “Create a new Session” to pick a workspace or folder.</p>}><DirectoryPicker data={data} path={path()} workspace={workspace()} onChange={(next, id) => { setPath(next); setWorkspace(id); if (error()) setError("") }} /></Show></div></details>
      <details class="project-field project-field--disclosure"><summary class="project-field__summary"><span>Master session</span><span class="project-field__value">{masterSummary()}</span><span class="project-field__chevron" aria-hidden="true"><Icon name="chevron-right" size={14} /></span></summary><div class="project-field__body"><Segmented label="Master source" value={source()} options={[{ id: "existing", label: "Use an existing Session" }, { id: "new", label: "Create a new Session" }]} onChange={(next) => { setSource(next); if (error()) setError("") }} /><Show when={source() === "existing"} fallback={<TitleField value={title()} onChange={(next) => { setTitle(next); if (error()) setError("") }} placeholder="Defaults to the Project name" hint="Optional. The Project name titles the new Master when this is blank." />}><SessionPicker data={data} selected={master()} onChoose={(id) => { setMaster(id); if (error()) setError("") }} label="Use as master" /></Show></div></details>
    </div>
    <Show when={error()}><p class="projects__notice" data-tone="danger" role="alert">{error()}</p></Show><div class="project-actions project-create__actions"><button type="submit" class="button button--primary" disabled={data.pending() || unconfirmed()}>{data.pending() ? "Creating…" : "Create project"}</button><button type="button" class="button button--ghost" onClick={() => data.setCreating(false)}>{unconfirmed() ? "Back to Projects" : "Cancel"}</button></div>
  </form>
}

function LiveState(props: { readonly participant: ParticipantView }) {
  return <span class="project-live" data-state={props.participant.state}><Show when={props.participant.state === "running"} fallback={<span aria-hidden="true">{props.participant.state === "waiting" ? "△" : props.participant.state === "failed" ? "×" : "○"}</span>}><DotTrail /></Show>{liveLabel(props.participant)}</span>
}

function RosterIdentity(props: { readonly entry: ParticipantView; readonly master: boolean; readonly data: ProjectsData }) {
  return <span class="project-member__head" aria-current={props.entry.sessionID === props.data.currentSessionID() ? "true" : undefined}>
    <span class="project-member__meta">
      <span class="project-badge" classList={{ "project-badge--master": props.master }}>{props.master ? "Master" : "Member"}</span>
      <LiveState participant={props.entry} />
      <span class="project-meta">{ageLabel(props.entry, props.data.now())}</span>
      <Show when={props.entry.sessionID === props.data.currentSessionID()}><span class="project-meta">Current session</span></Show>
    </span>
    <strong class="project-member__title">{props.entry.title}</strong>
  </span>
}

function ProjectMember(props: { readonly entry: ParticipantView; readonly master: boolean; readonly data: ProjectsData; readonly onOpen: () => void; readonly onRemove: () => void; readonly onDelete: (trigger: HTMLElement) => void; readonly focused?: boolean }) {
  const [expanded, setExpanded] = createSignal(false)
  const id = createUniqueId()
  return <li class="project-member" data-master={props.master} data-state={props.entry.state}>
    <Show when={props.focused}><Icon class="project-member__icon" name={props.master ? "user" : "messages-square"} size={18} /></Show>
    <Show when={props.focused} fallback={<RosterIdentity entry={props.entry} master={props.master} data={props.data} />}>
      <span class="project-member__head" aria-current={props.entry.sessionID === props.data.currentSessionID() ? "true" : undefined}><strong class="project-member__title">{props.entry.title}</strong><span class="project-member__role">{props.master ? "Master" : "Member"}</span></span>
    </Show>
    <For each={props.entry.pending}>{(request) => <p class="project-member__ask">{request.summary}</p>}</For>
    <div class="project-actions"><button class={`button button--${props.entry.state === "waiting" ? "primary" : "secondary"} button--small`} aria-label={`Open session ${props.entry.title}`} onClick={props.onOpen}>{props.focused ? "Open" : "Open session"}<Show when={!props.focused}><Icon name="chevron-right" size={16} /></Show></button><Show when={props.focused && !props.master}><button type="button" class="button button--secondary button--small" disabled={props.data.pending()} aria-label={`Detach ${props.entry.title}`} onClick={props.onRemove}>Detach</button></Show><button type="button" class="button button--ghost button--small" aria-label={`Details for ${props.entry.title}`} aria-expanded={expanded()} aria-controls={id} onClick={() => setExpanded((value) => !value)}><Show when={props.focused} fallback={<>Details<Icon name={expanded() ? "chevron-up" : "chevron-down"} size={16} /></>}><Icon name="more" size={16} /></Show></button></div>
    <Collapsible id={id} open={expanded()}><div class="project-member__details"><p class="project-meta">{props.entry.directory}</p><Show when={props.entry.drivenBy}>{(driver) => <p class="project-meta">driven by <b>{driver().title}</b> · master subagent</p>}</Show><Show when={!props.master}><div class="project-member__actions"><button class="button button--ghost button--small" disabled={props.data.pending()} aria-label={`Remove ${props.entry.title} from project`} onClick={props.onRemove}>Remove</button><button class="button button--danger button--small" disabled={props.data.pending()} aria-label={`Delete session ${props.entry.title}`} onClick={(event) => props.onDelete(event.currentTarget)}>Delete…</button></div></Show></div></Collapsible>
  </li>
}

export function ProjectPanel(props: { readonly data: ProjectsData; readonly project: ProjectDetail; readonly onManage?: () => HTMLElement | undefined }) {
  const data = props.data
  const overviewOpen = () => data.overviewOpen(props.project.id)
  const [sessionsOpen, setSessionsOpen] = createSignal(true)
  const [settingsOpen, setSettingsOpen] = createSignal(false)
  const sectionsID = createUniqueId()
  let sessionsTrigger: HTMLButtonElement | undefined
  const [removed, setRemoved] = createSignal<ParticipantView>()
  const counts = createMemo(() => liveCounts(props.project))
  const participants = createMemo(() => new Map([props.project.master, ...props.project.members].map((entry) => [entry.sessionID, entry])))
  const [expanded, setExpanded] = createSignal<{ readonly trigger: HTMLButtonElement }>()
  const [boardOpen, setBoardOpen] = createSignal(false)
  const [selected, setSelected] = createSignal<string>()
  const inspected = () => participants().get(selected() ?? "")
  let memberTrigger: HTMLButtonElement | undefined
  let memberScroll: HTMLElement | null = null
  let memberTop = 0
  const backToMembers = () => {
    setSelected(undefined)
    queueMicrotask(() => { if (memberScroll) memberScroll.scrollTop = memberTop; memberTrigger?.focus({ preventScroll: true }) })
  }
  const manage = (kind: ProjectDialog["kind"], trigger: HTMLElement, session?: ParticipantView) => {
    const project = props.project
    const returnFocus = props.onManage?.() ?? trigger
    data.setDialog({ kind, project, trigger: returnFocus, session })
  }
  const remove = async (entry: ParticipantView) => {
    const reached = await data.run("coordination.detach", removeMemberInput(props.project, entry.sessionID), `${entry.title} removed. The Session keeps its history. Removal does not wake it.`)
    if (shouldOfferDetachUndo({
      reached,
      unconfirmed: data.notice()?.tone === "attention",
      groups: data.groups(),
      projectID: props.project.id,
      sessionID: entry.sessionID,
    })) setRemoved(entry)
  }
  return <><section class="project-panel" aria-label="Project panel"><div class="project-panel__body"><Feedback data={data} />
    <div class="project-phone project-actions"><ProjectStatus project={props.project} data={data} /><button type="button" class="button button--ghost button--icon" aria-label="Refresh project" data-tooltip="Refresh project" disabled={data.query().isFetching} onClick={data.refresh}><Icon name="refresh" size={16} /></button></div>
    <button type="button" class="button button--secondary button--small project-panel__coordination" aria-label="Expand project coordination" onClick={(event) => setExpanded({ trigger: event.currentTarget })}><Icon name="team" size={16} />Project coordination</button>
    <div>
      <h2 class="project-section-heading"><button type="button" class="project-tab" aria-label="Project overview details" aria-expanded={overviewOpen()} aria-controls={`${sectionsID}-overview`} onClick={() => data.toggleOverview(props.project.id)}>Overview details<Icon name={overviewOpen() ? "chevron-up" : "chevron-down"} size={16} /></button></h2>
      <Collapsible id={`${sectionsID}-overview`} open={overviewOpen()}><div class="project-summary"><div class="project-actions"><For each={["running", "waiting", "idle", "failed"] as const}>{(state) => <span class="project-live" data-state={state}><span aria-hidden="true">{state === "running" ? "●" : state === "waiting" ? "△" : state === "failed" ? "×" : "○"}</span>{counts()[state]} {state}</span>}</For></div><Meter project={props.project} /><Sparkline project={props.project} now={data.now()} /></div></Collapsible>
    </div>
    <h2 class="project-section-heading"><button ref={sessionsTrigger} type="button" class="project-tab" aria-label="Project sessions" aria-expanded={sessionsOpen()} aria-controls={`${sectionsID}-sessions`} onClick={() => setSessionsOpen((value) => !value)}>Sessions <span>{props.project.members.length + 1}</span>{" "}<span class="project-live" data-state="waiting">{counts().waiting} waiting</span><Icon name={sessionsOpen() ? "chevron-up" : "chevron-down"} size={16} /></button></h2>
    <Collapsible id={`${sectionsID}-sessions`} open={sessionsOpen()}><div class="project-section-body">
      <div class="project-actions"><button class="button button--primary button--small" disabled={data.pending() || props.project.members.length >= maxMembers} onClick={(event) => manage("new", event.currentTarget)}><Icon name="plus" size={16} />New session…</button><button class="button button--secondary button--small" disabled={data.pending() || props.project.members.length >= maxMembers} onClick={(event) => manage("add", event.currentTarget)}><Icon name="plus" size={16} />Add session…</button></div>
      <Show when={removed()}>{(entry) => <button class="button button--ghost button--small" disabled={data.pending()} onClick={async () => { if (await data.run("coordination.attach", addMemberInput(props.project, entry().sessionID), "Session restored to the Project.")) setRemoved(undefined) }}>Undo removal of {entry().title}</button>}</Show>
      <ul class="project-members" aria-label={`Sessions in ${props.project.name}`}><For each={[...participants().keys()]}>{(id) => {
        const entry = () => participants().get(id)!
        return <ProjectMember entry={entry()} master={id === props.project.master.sessionID} data={data} onOpen={() => { props.onManage?.(); data.open(id) }} onRemove={() => void remove(entry())} onDelete={(trigger) => manage("delete-session", trigger, entry())} />
      }}</For></ul>
    </div></Collapsible>
    <h2 class="project-section-heading"><button type="button" class="project-tab" aria-label="Project settings" aria-expanded={settingsOpen()} aria-controls={`${sectionsID}-settings`} onClick={() => setSettingsOpen((value) => !value)}>Settings<Icon name={settingsOpen() ? "chevron-up" : "chevron-down"} size={16} /></button></h2>
    <Collapsible id={`${sectionsID}-settings`} open={settingsOpen()}><ProjectSettings data={data} project={props.project} onMaster={(trigger) => manage("master", trigger)} onMembers={() => { setSessionsOpen(true); queueMicrotask(() => sessionsTrigger?.focus({ preventScroll: true })) }} /></Collapsible>
    <ProjectFreshness data={data} /></div>
  </section>
    <Show when={expanded()} keyed>{(opened) => <Modal class="overlay--team-overview overlay--project-coordination" label="Project coordination" returnFocus={opened.trigger} onClose={() => { if (expanded() === opened) setExpanded(undefined) }} header={<div class="project-heading"><h2>{props.project.name}</h2><ProjectStatus project={props.project} data={data} /><ProjectFreshness data={data} /></div>}>
      <div class="project-coordination" classList={{ "project-coordination--inspecting": inspected() !== undefined }}>
        <section class="project-coordination__master" aria-label="Project master"><span class="project-badge project-badge--master">Master</span><h3>{props.project.master.title}</h3><LiveState participant={props.project.master} /><p class="project-meta">{props.project.master.directory}</p><Meter project={props.project} /><p class="field__hint">The master owns this Project. Members retain their own Sessions and histories.</p></section>
        <section class="project-coordination__members" aria-label="Project member sessions"><div class="project-pagehead"><h3>Project roster</h3><span class="project-meta">{sessionsLabel(props.project)}</span></div>
          <ul class="project-coordination__list"><For each={[...participants().keys()]}>{(id) => {
            const entry = () => participants().get(id)!
            return <li data-selected={selected() === id}><button type="button" data-action="inspect-member" aria-pressed={selected() === id} onClick={(event) => { memberTrigger = event.currentTarget; memberScroll = event.currentTarget.closest<HTMLElement>(".overlay__body"); memberTop = memberScroll?.scrollTop ?? 0; setSelected(id); if (window.matchMedia("(max-width: 767px), (max-height: 599px) and (pointer: coarse)").matches) queueMicrotask(() => { if (memberScroll) { memberScroll.scrollTop = 0; memberScroll.querySelector<HTMLButtonElement>('.project-coordination__inspector button')?.focus({ preventScroll: true }) } }) }}>
              <RosterIdentity entry={entry()} master={id === props.project.master.sessionID} data={data} />
              <code>{entry().directory}</code>
            </button></li>
          }}</For></ul>
        </section>
        <section class="project-coordination__pending" aria-label="Project pending requests"><h3>Pending requests</h3><Show when={[...participants().values()].some((entry) => entry.pending.length > 0)} fallback={<p class="field__hint">No pending requests reported.</p>}><For each={[...participants().keys()]}>{(id) => <For each={participants().get(id)!.pending}>{(request) => <article class="project-coordination__request"><header><Icon name="shield" size={16} /><strong>{participants().get(id)!.title}</strong><span class="project-meta">{request.kind}</span></header><p>{request.summary}</p><button type="button" class="button button--secondary button--small" onClick={() => { setExpanded(undefined); props.onManage?.(); data.open(id) }}>Open session to review<Icon name="external" size={16} /></button></article>}</For>}</For></Show></section>
        <details class="project-coordination__board" aria-label="Swarm Board" onToggle={(event) => setBoardOpen(event.currentTarget.open)}><summary>Swarm Board</summary><Show when={boardOpen()}><ProjectBoard data={data} project={props.project} onOpenSession={(id) => { setExpanded(undefined); props.onManage?.(); data.open(id) }} /></Show></details>
        <Show when={inspected()}>{(entry) => <aside class="project-coordination__inspector" aria-label="Selected project member"><div class="project-pagehead"><span class="project-meta">{entry().sessionID === props.project.master.sessionID ? "Selected Master" : "Selected member"}</span><button type="button" class="button button--ghost button--icon project-coordination__close" aria-label="Close member inspector" onClick={backToMembers}><Icon name="close" size={16} /></button></div><button type="button" class="button button--ghost project-coordination__back" onClick={backToMembers}><Icon name="arrow-left" size={16} />Back to members</button><h3>{entry().title}</h3><LiveState participant={entry()} /><p class="project-meta">{entry().directory}</p><Show when={entry().drivenBy}>{(driver) => <p>Driven by {driver().title} · master subagent</p>}</Show><For each={entry().pending}>{(request) => <p class="project-member__ask">{request.summary}</p>}</For><button type="button" class="button button--primary" onClick={() => { const id = entry().sessionID; setExpanded(undefined); props.onManage?.(); data.open(id) }}>Open session<Icon name="external" size={16} /></button></aside>}</Show>
      </div>
    </Modal>}</Show>
  </>
}

function ProjectRecipients(props: { readonly data: ProjectsData; readonly groupID: string }) {
  const remote = isServer ? undefined : props.data.remote
  return <Show when={remote}>{(current) => <ProjectRecipientsPanel link={current().store.link} scope={() => current().scope()} groupID={props.groupID} />}</Show>
}

export function ProjectBoard(props: { readonly data: ProjectsData; readonly project: ProjectDetail; readonly onOpenSession: (sessionID: string) => void }) {
  const data = props.data
  const board = createRemoteQuery(data.remote.store.queryClient, () => data.remote.queries.swarmBoard(data.remote.scope(), data.connected(), props.project.master.sessionID, props.project.id))
  const hidden = createMemo(() => isServer ? undefined : data.remote.state().hiddenSessionIDs)
  const view = createMemo(() => {
    const result = board()
    if (result.isError || !result.data) return undefined
    const value = swarmBoardView(result.data)
    if (!hidden()?.length) return value
    const excluded = new Set(hidden())
    const visible = (id?: string) => !id || !excluded.has(id)
    return {
      participants: value.participants.filter(row => visible(row.id)),
      tasks: value.tasks.filter(row => visible(row.sessionID) && visible(row.ownerID)),
      handoffs: value.handoffs.filter(row => visible(row.sessionID) && visible(row.fromID) && visible(row.toID)),
      reviews: value.reviews.filter(row => visible(row.sessionID) && visible(row.request.requestSessionID)),
    }
  })
  return <>
    <Show when={!data.connected() && !board().data}><p role="status">Reconnect the machine to read Swarm Board.</p></Show>
    <Show when={data.connected() && board().isPending}><p role="status">Reading Swarm Board…</p></Show>
    <Show when={board().isError}><p role="alert">{board().error?.message ?? "Swarm Board could not be read."}</p><button type="button" class="button button--secondary button--small" onClick={() => void board().refetch()}>Refresh Board</button></Show>
    <Show when={view()}>{(current) => <SwarmBoard view={current} onOpenSession={id => { if (!hidden()?.includes(id)) props.onOpenSession(id) }} />}</Show>
  </>
}

function ProjectSettings(props: { readonly data: ProjectsData; readonly project: ProjectDetail; readonly onMaster: (trigger: HTMLElement) => void; readonly onMembers: () => void; readonly onDone?: () => void; readonly focused?: boolean; readonly onHome?: () => void; readonly more?: () => JSX.Element }) {
  const data = props.data
  const settingsScope = () => {
    const scope = data.remote.scope()
    return JSON.stringify([scope?.deviceID, scope?.generation, props.project.id])
  }
  let activeScope = settingsScope()
  const [name, setName] = createSignal(props.project.name)
  const [nameDirty, setNameDirty] = createSignal(false)
  const [capped, setCapped] = createSignal(props.project.settings.concurrency !== null)
  const [limit, setLimit] = createSignal(String(props.project.settings.concurrency ?? 1))
  const [concurrencyDirty, setConcurrencyDirty] = createSignal(false)
  const current = props.project.settings.delegatedDecisions
  const [narrow, setNarrow] = createSignal(current !== undefined)
  const [categories, setCategories] = createSignal(current?.categories ?? data.ready()?.central?.categories ?? [])
  const [actions, setActions] = createSignal(current?.actions?.join("\n") ?? "")
  const [resources, setResources] = createSignal(current?.resources?.join("\n") ?? "")
  const [expiry, setExpiry] = createSignal<ExpiryChoice | "keep">(current?.expiresAt === undefined ? "none" : "keep")
  const [error, setError] = createSignal("")
  createEffect(on(() => [settingsScope(), props.project.revision, props.project.name, props.project.settings.concurrency] as const, ([nextScope, , nextName, nextConcurrency]) => {
    const sameScope = nextScope === activeScope
    activeScope = nextScope
    const reconciled = reconcileProjectSettingsDraft({
      sameScope,
      nameDirty: nameDirty(),
      concurrencyDirty: concurrencyDirty(),
      currentName: name(),
      currentCapped: capped(),
      currentLimit: limit(),
      nextName,
      nextConcurrency,
    })
    setName(reconciled.name)
    setCapped(reconciled.capped)
    setLimit(reconciled.limit)
    setNameDirty(reconciled.nameDirty)
    setConcurrencyDirty(reconciled.concurrencyDirty)
    if (!sameScope) {
      const delegated = props.project.settings.delegatedDecisions
      setNarrow(delegated !== undefined)
      setCategories(delegated?.categories ?? data.ready()?.central?.categories ?? [])
      setActions(delegated?.actions?.join("\n") ?? "")
      setResources(delegated?.resources?.join("\n") ?? "")
      setExpiry(delegated?.expiresAt === undefined ? "none" : "keep")
      setError("")
    }
  }, { defer: true }))
  const saveLimit = () => {
    const parsed = capped() ? parseConcurrency(limit()) : { value: null }
    if ("error" in parsed) { setError(parsed.error ?? "Invalid concurrency"); return undefined }
    setError("")
    const savedScope = activeScope
    const savedCapped = capped()
    const savedLimit = limit()
    return data.run("coordination.update", settingsInput(props.project, { ...props.project.settings, concurrency: parsed.value! }), "Concurrency updated.").then((ok) => {
      if (ok && activeScope === savedScope && capped() === savedCapped && limit() === savedLimit) setConcurrencyDirty(false)
      return ok
    })
  }
  const saveDelegation = () => {
    const a = parseList(actions(), { limit: 32, length: 512, noun: "action" })
    const r = parseList(resources(), { limit: 32, length: 512, noun: "resource" })
    if ("error" in a || "error" in r) { setError("error" in a ? a.error : "error" in r ? r.error : "Invalid patterns"); return }
    const choice = expiry()
    const expires = choice === "keep" ? current?.expiresAt : expiryAt(choice, Date.now())
    const delegated = { categories: categories(), ...(a.value.length ? { actions: a.value } : {}), ...(r.value.length ? { resources: r.value } : {}), ...(expires === undefined ? {} : { expiresAt: expires }) }
    const issue = narrow() ? delegationDraftIssue(data.ready()?.central, delegated, Date.now()) : undefined
    if (issue) { setError(issue); return }
    setError("")
    void data.run("coordination.update", settingsInput(props.project, { concurrency: props.project.settings.concurrency, ...(narrow() ? { delegatedDecisions: delegated } : {}) }), "Delegated decisions updated.")
  }
  const done = () => {
    if (!concurrencyDirty()) return props.onHome?.()
    void saveLimit()?.then((ok) => { if (ok) props.onHome?.() })
  }
  if (props.focused) return <div class="project-settings">
    <form class="project-setting" onSubmit={(event) => { event.preventDefault(); void saveLimit() }}><label class="field"><span class="field__label">Concurrent members</span><input class="input" inputMode="numeric" placeholder="No limit" value={capped() ? limit() : ""} onInput={(event) => editConcurrencyLimit(event.currentTarget, { capped: setCapped, limit: setLimit, dirty: setConcurrencyDirty })} onChange={() => void saveLimit()} /></label></form>
    <NotificationFilter data={data} project={props.project} compact />
    <div class="project-actions"><button type="button" class="button button--secondary button--small" onClick={props.onMembers}>Project members</button><button type="button" class="button button--primary button--small" disabled={data.pending()} onClick={done}>Done</button></div>
    <Show when={error()}><p class="projects__notice" data-tone="danger" role="alert">{error()}</p></Show>
    <details class="project-settings__more"><summary>More project settings</summary>
    <section class="project-setting"><h3>Name</h3><form onSubmit={(event) => { event.preventDefault(); const parsed = parseProjectName(name()); if ("error" in parsed) setError(parsed.error ?? "Invalid name"); else { const savedScope = activeScope; const savedName = name(); void data.run("coordination.update", renameInput(props.project, parsed.value), "Project name updated.").then((ok) => { if (ok && activeScope === savedScope && name() === savedName) setNameDirty(false) }) } }}><label class="field"><span class="field__label">Project name</span><input class="input" value={name()} maxLength={120} onInput={(event) => { setName(event.currentTarget.value); setNameDirty(true) }} /></label><button class="button button--secondary button--small" disabled={data.pending() || name() === props.project.name}>Save name</button></form></section>
    <section class="project-setting"><h3>Master</h3><div class="project-actions"><span class="project-badge project-badge--master">Master</span><strong>{props.project.master.title}</strong></div><button class="button button--secondary button--small" onClick={(event) => props.onMaster(event.currentTarget)}>Change master…</button><p class="field__hint">Choosing another master keeps {props.project.master.title} as an ordinary member.</p></section>
    <section class="project-setting"><h3>Delegated decisions</h3><p class="field__hint">{centralPolicyNote(data.ready()?.central)}</p><Segmented label="Delegation" value={narrow() ? "narrow" : "inherit"} disabled={!data.ready()?.central?.enabled} options={[{ id: "inherit", label: "Inherit central policy" }, { id: "narrow", label: "Narrow for this project" }]} onChange={(value) => setNarrow(value === "narrow")} /><Show when={narrow()}><div class="project-switches"><For each={delegatedCategories}>{(category) => <label class="switch"><input type="checkbox" checked={categories().includes(category)} disabled={!data.ready()?.central?.categories.includes(category)} onChange={() => setCategories(categories().includes(category) ? categories().filter((entry) => entry !== category) : [...categories(), category])} /><span>{category}</span></label>}</For></div><label class="field"><span class="field__label">Action patterns</span><textarea class="textarea" rows={2} value={actions()} onInput={(event) => setActions(event.currentTarget.value)} /></label><label class="field"><span class="field__label">Resource patterns</span><textarea class="textarea" rows={2} value={resources()} onInput={(event) => setResources(event.currentTarget.value)} /></label><CustomSelect label="Expires" placeholder="No expiry" value={expiry()} options={[...(current?.expiresAt === undefined ? [] : [{ value: "keep", label: "Keep current expiry" }]), ...expiryChoices.map((entry) => ({ value: entry.id, label: entry.label }))]} onChange={(value) => { const choice = value === "keep" ? "keep" : expiryChoices.find((entry) => entry.id === value)?.id; if (choice !== undefined) setExpiry(choice) }} /></Show><p class="field__hint">Effective categories: {effectiveDelegation(data.ready()?.central, props.project.settings.delegatedDecisions).categories.join(", ") || "none"}.</p><button class="button button--secondary button--small" disabled={data.pending() || !data.ready()?.central?.enabled} onClick={saveDelegation}>Save delegation</button></section>
    {props.more?.()}
    </details>
  </div>
  return <div class="project-settings"><section class="project-setting"><h3>Name</h3><form onSubmit={(event) => { event.preventDefault(); const parsed = parseProjectName(name()); if ("error" in parsed) setError(parsed.error ?? "Invalid name"); else { const savedScope = activeScope; const savedName = name(); void data.run("coordination.update", renameInput(props.project, parsed.value), "Project name updated.").then((ok) => { if (ok && activeScope === savedScope && name() === savedName) setNameDirty(false) }) } }}><label class="field"><span class="field__label">Project name</span><input class="input" value={name()} maxLength={120} onInput={(event) => { setName(event.currentTarget.value); setNameDirty(true) }} /></label><button class="button button--secondary button--small" disabled={data.pending() || name() === props.project.name}>Save name</button></form></section>
    <section class="project-setting"><h3>Master</h3><div class="project-actions"><span class="project-badge project-badge--master">Master</span><strong>{props.project.master.title}</strong></div><button class="button button--secondary button--small" onClick={(event) => props.onMaster(event.currentTarget)}>Change master…</button><p class="field__hint">Choosing another master keeps {props.project.master.title} as an ordinary member.</p></section>
    <section class="project-setting"><h3>Members</h3><p>{sessionsLabel(props.project)}, including the Master.</p><button class="button button--secondary button--small" onClick={props.onMembers}>Manage Sessions</button></section>
    <section class="project-setting"><h3>Concurrency limit</h3><Segmented label="Concurrency limit" value={capped() ? "limit" : "none"} options={[{ id: "none", label: "No limit" }, { id: "limit", label: "Set a limit" }]} onChange={(value) => { setCapped(value === "limit"); setConcurrencyDirty(true) }} /><Show when={capped()}><label class="field"><span class="field__label">Members running at once</span><input class="input" inputMode="numeric" value={limit()} onInput={(event) => { setLimit(event.currentTarget.value); setConcurrencyDirty(true) }} /></label></Show><p class="field__hint">When the limit is reached the master cannot message an idle member.</p><button class="button button--secondary button--small" disabled={data.pending()} onClick={saveLimit}>Save concurrency</button></section>
    <section class="project-setting"><h3>Delegated decisions</h3><p class="field__hint">{centralPolicyNote(data.ready()?.central)}</p><Segmented label="Delegation" value={narrow() ? "narrow" : "inherit"} disabled={!data.ready()?.central?.enabled} options={[{ id: "inherit", label: "Inherit central policy" }, { id: "narrow", label: "Narrow for this project" }]} onChange={(value) => setNarrow(value === "narrow")} /><Show when={narrow()}><div class="project-switches"><For each={delegatedCategories}>{(category) => <label class="switch"><input type="checkbox" checked={categories().includes(category)} disabled={!data.ready()?.central?.categories.includes(category)} onChange={() => setCategories(categories().includes(category) ? categories().filter((entry) => entry !== category) : [...categories(), category])} /><span>{category}</span></label>}</For></div><label class="field"><span class="field__label">Action patterns</span><textarea class="textarea" rows={2} value={actions()} onInput={(event) => setActions(event.currentTarget.value)} /></label><label class="field"><span class="field__label">Resource patterns</span><textarea class="textarea" rows={2} value={resources()} onInput={(event) => setResources(event.currentTarget.value)} /></label><CustomSelect label="Expires" placeholder="No expiry" value={expiry()} options={[...(current?.expiresAt === undefined ? [] : [{ value: "keep", label: "Keep current expiry" }]), ...expiryChoices.map((entry) => ({ value: entry.id, label: entry.label }))]} onChange={(value) => { const choice = value === "keep" ? "keep" : expiryChoices.find((entry) => entry.id === value)?.id; if (choice !== undefined) setExpiry(choice) }} /></Show><p class="field__hint">Effective categories: {effectiveDelegation(data.ready()?.central, props.project.settings.delegatedDecisions).categories.join(", ") || "none"}.</p><button class="button button--secondary button--small" disabled={data.pending() || !data.ready()?.central?.enabled} onClick={saveDelegation}>Save delegation</button></section>
    <NotificationFilter data={data} project={props.project} /><Show when={props.onDone}>{(done) => <div class="project-actions project-actions--end"><button type="button" class="button button--primary button--small" onClick={() => done()()}>Done</button></div>}</Show><Show when={error()}><p class="projects__notice" data-tone="danger" role="alert">{error()}</p></Show>
  </div>
}

export const categoryLabels: Record<ExternalKind, string> = { question: "Questions", permission: "Permission requests", review: "Guardrail reviews", failure: "Failures", completion: "Completion" }

export function projectNotificationSettings(props: { readonly data: ProjectsData; readonly project: ProjectDetail }) {
  const data = props.data
  const stored = () => data.remote.state().projectNotificationFilters?.[props.project.id] ?? data.remote.state().notificationFilter
  const filter = () => {
    const current = stored()
    return current.scope === "selected" ? { ...current, sessionIDs: (current.sessionIDs ?? []).filter((id) => id === props.project.master.sessionID) } : current
  }
  const masters = () => data.connected() && !data.query().isError ? [{ sessionID: props.project.master.sessionID, title: props.project.master.title }] : undefined
  const [status, setStatus] = createSignal("")
  const [relayKeeps, setRelayKeeps] = createSignal<boolean>()
  onMount(() => { void createPushHttp().key().then((key) => { if (key.ok) setRelayKeeps(key.value.projectFilters === true) }) })
  const apply = async (next: ReturnType<typeof filter>) => {
    const saved = data.remote.store.setNotificationFilter(next, props.project.id)
      && writeProjectMembers(browserStorage(), props.project.id, [props.project.master.sessionID, ...props.project.members.map((member) => member.sessionID)])
    if (!saved) { setStatus("Saved for this tab only. Browser storage refused the change."); return }
    if (typeof Notification === "undefined" || Notification.permission !== "granted") { setStatus("Saved. System alerts are not allowed in this browser yet."); return }
    setStatus("Saved for this project in this browser.")
    const result = await savePushCategories(browserPushPlatform(), createPushHttp(), () => pushCategoriesFor(readNotificationPreferences()), () => pushFilterWire(readFilter()))
    if (result.status === "error") setStatus(result.message ?? "Push alerts could not be updated.")
    if (result.status === "off") setStatus("Saved for this browser. No closed-app push subscription is active.")
    if (result.status === "on") setStatus("Project alerts updated for this browser and closed-app push.")
  }
  const scopeNote = () => `Applies to this project in this browser. Approvals and questions stay visible in YCoding.${relayKeeps() === false ? " Push may bring more alerts than chosen until the server is updated." : ""}`
  return { filter, masters, apply, status, scopeNote }
}

function NotificationFilter(props: { readonly data: ProjectsData; readonly project: ProjectDetail; readonly compact?: boolean }) {
  const { filter, masters, apply, status, scopeNote } = projectNotificationSettings(props)
  createEffect(() => { writeProjectMembers(browserStorage(), props.project.id, [props.project.master.sessionID, ...props.project.members.map((member) => member.sessionID)]) })
  if (props.compact) return <section class="project-setting"><div class="project-notify"><Icon name="settings" size={16} /><label class="project-notify__label" for="project-notify">Notify</label><select id="project-notify" class="input project-notify__select" value={filter().scope} onChange={(event) => { const value = event.currentTarget.value; if (value === "all" || value === "coordinators" || value === "selected") void apply(setScope(filter(), value)) }}><option value="all" selected={filter().scope === "all"}>All sessions</option><option value="coordinators" selected={filter().scope === "coordinators"}>All masters</option><option value="selected" selected={filter().scope === "selected"}>Selected masters</option></select></div><Show when={filter().scope === "selected"}><div class="project-switches" role="group" aria-label="Selected masters"><For each={masters() ?? []}>{(entry) => <label class="switch"><input type="checkbox" checked={filter().sessionIDs?.includes(entry.sessionID)} onChange={() => apply(toggleMaster(filter(), entry.sessionID))} /><span>{entry.title}</span></label>}</For></div></Show><details class="project-settings__more"><summary>Alert types</summary><div class="project-switches" role="group" aria-label="Notification categories"><For each={externalKinds}>{(kind) => <label class="switch"><input type="checkbox" checked={filter().categories === undefined || filter().categories!.includes(kind)} onChange={() => apply(toggleCategory(filter(), kind))} /><span>{categoryLabels[kind]}</span></label>}</For></div></details><p role="status" class="field__hint">{status()}</p><p class="field__hint">{scopeNote()}</p></section>
  return <section class="project-setting"><h3>Notifications</h3><p class="field__hint">{scopeNote()}</p><Segmented label="Notification scope" value={filter().scope} options={[{ id: "all", label: "All sessions (default)" }, { id: "coordinators", label: "All masters" }, { id: "selected", label: "Selected masters" }]} onChange={(scope) => apply(setScope(filter(), scope))} /><p class="field__hint">{filterLabel(filter(), masters())}</p><Show when={filter().scope === "selected"}><div class="project-switches" role="group" aria-label="Selected masters"><For each={masters() ?? []}>{(entry) => <label class="switch"><input type="checkbox" checked={filter().sessionIDs?.includes(entry.sessionID)} onChange={() => apply(toggleMaster(filter(), entry.sessionID))} /><span>{entry.title}</span></label>}</For></div></Show><div class="project-switches" role="group" aria-label="Notification categories"><For each={externalKinds}>{(kind) => <label class="switch"><input type="checkbox" checked={filter().categories === undefined || filter().categories!.includes(kind)} onChange={() => apply(toggleCategory(filter(), kind))} /><span>{categoryLabels[kind]}</span></label>}</For></div><p role="status" class="field__hint">{status()}</p></section>
}

export function ProjectsDialogs(props: { readonly data: ProjectsData }) {
  const data = props.data
  return <Show when={data.dialog()} keyed>{(entry) => {
    let close: (() => void) | undefined
    const [workspace, setWorkspace] = createSignal("")
    const [path, setPath] = createSignal("")
    const [title, setTitle] = createSignal("")
    const [created, setCreated] = createSignal<string>()
    const [unconfirmed, setUnconfirmed] = createSignal(false)
    const [error, setError] = createSignal("")
    const label = entry.kind === "delete-project" ? "Delete project" : entry.kind === "delete-session" ? "Delete Session" : entry.kind === "new" ? "New session in this project" : entry.kind === "master" ? "Change master" : "Add an existing Session"
    const choose = async (id: string) => {
      try {
        const changed = entry.kind === "master"
          ? await data.run("coordination.update", changeMasterInput(entry.project, id), "Master changed. The previous Master remains a member.")
          : await data.run("coordination.attach", addMemberInput(entry.project, id), "Session attached. It keeps running and keeps its history.")
        if (changed) close?.()
      } catch (cause) { setError(cause instanceof Error ? cause.message : "The Session could not be added.") }
    }
    const create = async () => {
      const directory = created() ? undefined : projectDirectoryTarget(path(), workspace())
      if (directory && "error" in directory) { setError(directory.error); return }
      const sessionName = sessionTitle(title())
      if ("error" in sessionName) { setError(sessionName.error); return }
      let id = created()
      if (!id && directory && "target" in directory) {
        const scope = data.remote.scope()
        if (!scope || data.pending()) return
        data.setPending(true)
        let result: Awaited<ReturnType<typeof data.remote.queries.createProjectSession>>
        try {
          result = await data.remote.queries.createProjectSession(scope, directory.target, undefined, sessionName.value)
        } catch (cause) {
          setError(cause instanceof Error ? cause.message : "The Session could not be created.")
          return
        } finally {
          data.setPending(false)
        }
        if (data.remote.scope()?.deviceID !== scope.deviceID || data.remote.scope()?.generation !== scope.generation) return
        if (!result.reached) { setUnconfirmed(result.unconfirmed === true); data.report(result, ""); return }
        id = result.sessionID
        setCreated(id)
      }
      if (id) await choose(id)
    }
    const originalScope = data.remote.scope()
    const remove = async () => {
      if (!sameScope(originalScope, data.remote.scope()) || data.dialog() !== entry || data.pending()) return
      if (entry.kind === "delete-project") { if (await data.run("coordination.delete", { groupID: entry.project.id }, "Project deleted. Its Sessions keep running and keep their histories.")) close?.(); return }
      const scope = data.remote.scope()
      const target = entry.session
      if (!scope || !target || entry.kind !== "delete-session") return
      const project = data.groups().find(group => group.detail.id === entry.project.id)?.detail
      const member = project?.members.find(item => item.sessionID === target.sessionID)
      if (!project || project.revision !== entry.project.revision || !member || member.directory !== target.directory ||
        member.workspaceID !== target.workspaceID || member.title !== target.title) {
        setError("The Project or Session changed. Close this dialog and choose the member again.")
        return
      }
      data.setPending(true)
      data.setNotice({ tone: "attention", text: "Deleting Session…" })
      const deletion = data.remote.queries.deleteProjectSession(scope, target.sessionID)
      close?.()
      const result = await deletion.finally(() => data.setPending(false))
      if (sameScope(scope, data.remote.scope())) data.report(result, "Session deleted.")
    }
    return <Modal label={label} class="overlay--confirm project-dialog" returnFocus={entry.trigger} onClose={() => data.setDialog(undefined)} requestClose={(handler) => { close = handler }}><Feedback data={data} />
      <Show when={entry.kind === "add"}><p>Attach a running root Session from any directory without restarting it.</p></Show>
      <Show when={entry.kind === "add" || entry.kind === "master"}><SessionPicker data={data} allowProject={entry.kind === "master" ? entry.project.id : undefined} selected={entry.kind === "master" ? entry.project.master.sessionID : undefined} onChoose={(id) => void choose(id)} label={entry.kind === "master" ? "Use as master" : "Add"} /></Show>
      <Show when={entry.kind === "new"}><DirectoryPicker data={data} path={path()} workspace={workspace()} onChange={(next, id) => { setPath(next); setWorkspace(id) }} /><TitleField value={title()} onChange={setTitle} placeholder="Optional" hint="Optional. Left blank, the Session takes its title from its first conversation." /><p>Creates the Session in the exact folder, Git repository or not, and adds it as a member.</p></Show>
      <Show when={entry.kind === "delete-project"}><p>Delete <strong>{entry.project.name}</strong>? Its Master and member Sessions keep running and keep their histories.</p></Show>
      <Show when={entry.kind === "delete-session"}><p>Delete <strong>{entry.session?.title}</strong> permanently? This stops running work and deletes this Session, its descendants and their histories. Separate forks and project files stay. This cannot be undone.</p></Show>
      <Show when={error()}><p class="projects__notice" data-tone="danger" role="alert">{error()}</p></Show><div class="project-actions project-actions--end"><button class="button button--secondary" onClick={() => close?.()}>Cancel</button><Show when={entry.kind === "new"}><button class="button button--primary" disabled={data.pending() || unconfirmed()} onClick={() => void create()}>{data.pending() ? "Creating…" : created() ? "Add created Session" : "Create and add"}</button></Show><Show when={entry.kind === "delete-project" || entry.kind === "delete-session"}><button class="button button--danger" disabled={data.pending()} onClick={() => void remove()}>{data.pending() ? "Deleting…" : label}</button></Show></div>
    </Modal>
  }}</Show>
}
