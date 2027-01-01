import { canCancelSubagent, isActiveSubagent, shellExecution, taskExecution, type TeamPanelData, type TeamActionOutcome, type TeamShell, type TeamSubagent } from "./team-model"

export type OpsView = "projects" | "team" | "subagents" | "shells" | "running"
export type OpsStateFilter = "all" | "running" | "stopped"

export type OpsScreenTarget = {
  readonly opsView: OpsView
  readonly detailKind?: "agent" | "shell"
  readonly machineMenuOpen: boolean
}

export type OpsProjectRef = {
  readonly roots?: readonly string[]
  readonly id: string
  readonly name: string
  readonly directory?: string
  readonly branch?: string
  readonly machineID?: string
}

export type OpsMachineRef = {
  readonly id: string
  readonly name: string
  readonly location?: string
}

export type OpsFilters = {
  readonly projectID: string | undefined
  readonly machineID: string | undefined
  readonly state: OpsStateFilter
}

export const defaultOpsFilters: OpsFilters = {
  projectID: undefined,
  machineID: undefined,
  state: "all",
}

export const clearOpsFilters = (): OpsFilters => defaultOpsFilters

export function hasActiveOpsFilters(filters: OpsFilters): boolean {
  return filters.projectID !== undefined || filters.machineID !== undefined || filters.state !== "all"
}

export function groupShellsByOwner(
  shells: readonly TeamShell[],
): readonly { readonly ownerID: string; readonly shells: readonly TeamShell[] }[] {
  const map = new Map<string, TeamShell[]>()
  for (const shell of shells) {
    const existing = map.get(shell.ownerID)
    if (existing) existing.push(shell)
    else map.set(shell.ownerID, [shell])
  }
  return [...map.entries()].map(([ownerID, items]) => ({ ownerID, shells: items }))
}

export type RemovedOpsGroup = {
  readonly executions?: readonly string[]
  readonly label: string
  readonly taskIDs: readonly string[]
  readonly shellIDs: readonly string[]
  readonly deviceID?: string
  readonly rootID?: string
}

export type SessionUndoRef = {
  readonly deviceID: string
  readonly sessionID: string
  readonly title: string
}

export type OpsScreenSelection = {
  readonly mode: OpsView
  readonly detailKind?: "agent" | "shell"
  readonly selectedTaskID?: string
  readonly selectedShellID?: string
  readonly machineMenuOpen: boolean
}

export function canApplySessionUndo(
  entry: SessionUndoRef | undefined,
  activeDeviceID: string | undefined,
): boolean {
  return entry !== undefined && activeDeviceID !== undefined && entry.deviceID === activeDeviceID
}

export function visibleSessionsAfterRemove<T extends { readonly id: string; readonly archived: boolean }>(
  sessions: readonly T[],
  removedIDs: ReadonlySet<string>,
): readonly T[] {
  return sessions.filter((item) => !(item.archived && removedIDs.has(item.id)))
}

export function sameOpsScope(
  entry: { readonly deviceID?: string; readonly rootID?: string } | undefined,
  activeDeviceID: string | undefined,
  activeRootID: string | undefined,
): boolean {
  if (!entry) return false
  if (entry.deviceID !== undefined && entry.deviceID !== activeDeviceID) return false
  if (entry.rootID !== undefined && entry.rootID !== activeRootID) return false
  return true
}

export function resolveOpsScreenSelection(
  detail: unknown,
  tasks: readonly TeamSubagent[],
  shells: readonly TeamShell[],
): OpsScreenSelection | undefined {
  const target = parseOpsScreenEvent(detail)
  if (!target) return undefined
  if (target.detailKind === "agent") {
    return {
      mode: target.opsView,
      detailKind: "agent",
      selectedTaskID: tasks[0]?.sessionID,
      machineMenuOpen: target.machineMenuOpen,
    }
  }
  if (target.detailKind === "shell") {
    return {
      mode: target.opsView,
      detailKind: "shell",
      selectedShellID: shells[0]?.id,
      machineMenuOpen: target.machineMenuOpen,
    }
  }
  return {
    mode: target.opsView,
    machineMenuOpen: target.machineMenuOpen,
  }
}

export type OpsArchiveState = {
  readonly archivedProjectIDs: ReadonlySet<string>
  readonly removedTaskIDs: ReadonlySet<string>
  readonly removedShellIDs: ReadonlySet<string>
  readonly undoStack: readonly RemovedOpsGroup[]
}

export const createEmptyArchiveState = (): OpsArchiveState => ({
  archivedProjectIDs: new Set<string>(),
  removedTaskIDs: new Set<string>(),
  removedShellIDs: new Set<string>(),
  undoStack: [],
})

export function parseOpsScreenEvent(detail: unknown): OpsScreenTarget | undefined {
  if (typeof detail !== "number" || !Number.isInteger(detail)) return undefined
  if (detail === 7) return { opsView: "projects", machineMenuOpen: false }
  if (detail === 8) return { opsView: "team", machineMenuOpen: false }
  if (detail === 9) return { opsView: "subagents", machineMenuOpen: false }
  if (detail === 10) return { opsView: "shells", machineMenuOpen: false }
  if (detail === 11) return { opsView: "subagents", detailKind: "agent", machineMenuOpen: false }
  if (detail === 12) return { opsView: "shells", detailKind: "shell", machineMenuOpen: false }
  if (detail === 13) return { opsView: "running", machineMenuOpen: false }
  if (detail === 39) return { opsView: "team", machineMenuOpen: true }
  return undefined
}

export type ProjectScreenTarget =
  | { readonly surface: "workspaces" }
  | { readonly surface: "office" }
  | { readonly surface: "projects"; readonly creating: true }
  | { readonly surface: "projects"; readonly creating: false; readonly tab: "home" | "sessions" | "execution" | "settings" }

export function parseProjectScreenEvent(detail: unknown): ProjectScreenTarget | undefined {
  if (typeof detail !== "number" || !Number.isInteger(detail)) return undefined
  if (detail === 7 || detail === 83) return { surface: "projects", tab: "home", creating: false }
  if (detail === 81) return { surface: "workspaces" }
  if (detail === 82) return { surface: "projects", creating: true }
  if (detail === 84) return { surface: "projects", tab: "sessions", creating: false }
  if (detail === 85) return { surface: "projects", tab: "settings", creating: false }
  if (detail === 86) return { surface: "projects", tab: "execution", creating: false }
  if (detail === 87) return { surface: "office" }
  return undefined
}

export function createProjectScreenListener(onScreen: (target: ProjectScreenTarget) => void): () => void {
  if (typeof window === "undefined") return () => {}
  const handler = (event: Event) => {
    if (!(event instanceof CustomEvent)) return
    const target = parseProjectScreenEvent(event.detail)
    if (target) onScreen(target)
  }
  window.addEventListener("ycoding-screen", handler)
  return () => window.removeEventListener("ycoding-screen", handler)
}

export const isTaskRunning = (task: TeamSubagent): boolean => isActiveSubagent(task.state)
export const isShellRunning = (shell: TeamShell): boolean => shell.status === "running"

const matchesProject = (itemProjectID: string | undefined, projectID: string | undefined): boolean =>
  projectID === undefined || itemProjectID === projectID

const matchesMachine = (itemMachineID: string | undefined, machineID: string | undefined): boolean =>
  machineID === undefined || itemMachineID === machineID

const matchesState = (running: boolean, filter: OpsStateFilter): boolean =>
  filter === "all" || (filter === "running" ? running : !running)

function isRemoved(archive: OpsArchiveState, row: TeamSubagent | TeamShell) {
  const task = "sessionID" in row
  if (task ? !archive.removedTaskIDs.has(row.sessionID) : !archive.removedShellIDs.has(row.id)) return false
  const execution = task ? taskExecution(row) : shellExecution(row)
  return archive.undoStack.some(group => group.executions ? group.executions.includes(execution) && !(task ? isTaskRunning(row) : isShellRunning(row))
    : task ? group.taskIDs.includes(row.sessionID) : group.shellIDs.includes(row.id))
}

export function filterSubagents(
  tasks: readonly TeamSubagent[],
  filters: OpsFilters,
  archive: OpsArchiveState,
): readonly TeamSubagent[] {
  return tasks.filter((task) => {
    if (isRemoved(archive, task)) return false
    if (task.projectID !== undefined && archive.archivedProjectIDs.has(task.projectID)) return false
    if (!matchesProject(task.projectID, filters.projectID)) return false
    if (!matchesMachine(task.machineID, filters.machineID)) return false
    if (task.state === "paused") return filters.state === "all"
    return matchesState(isTaskRunning(task), filters.state)
  })
}

export function filterShells(
  shells: readonly TeamShell[],
  filters: OpsFilters,
  archive: OpsArchiveState,
): readonly TeamShell[] {
  return shells.filter((shell) => {
    if (isRemoved(archive, shell)) return false
    if (shell.projectID !== undefined && archive.archivedProjectIDs.has(shell.projectID)) return false
    if (!matchesProject(shell.projectID, filters.projectID)) return false
    if (!matchesMachine(shell.machineID, filters.machineID)) return false
    return matchesState(isShellRunning(shell), filters.state)
  })
}

export type TeamTreeNode = {
  readonly task: TeamSubagent
  readonly contextOnly: boolean
  readonly shells: readonly TeamShell[]
  readonly children: readonly TeamTreeNode[]
}

export type TeamTree = {
  readonly rootID: string
  readonly rootShells: readonly TeamShell[]
  readonly otherShells: readonly TeamShell[]
  readonly nodes: readonly TeamTreeNode[]
}

export function buildTeamTree(input: {
  readonly rootID: string
  readonly tasks: readonly TeamSubagent[]
  readonly shells: readonly TeamShell[]
  readonly filters: OpsFilters
  readonly archive: OpsArchiveState
}): TeamTree {
  const visibleTasks = filterSubagents(input.tasks, defaultOpsFilters, input.archive)
  const matchingTaskIDs = new Set(filterSubagents(visibleTasks, input.filters, input.archive).map((task) => task.sessionID))
  const matchingShells = filterShells(input.shells, input.filters, input.archive)
  const taskIDs = new Set(visibleTasks.map((task) => task.sessionID))
  const childrenByParent = new Map<string, TeamSubagent[]>()
  for (const task of visibleTasks) {
    const list = childrenByParent.get(task.parentID) ?? []
    childrenByParent.set(task.parentID, [...list, task])
  }
  const shellsByOwner = new Map<string, TeamShell[]>()
  for (const shell of matchingShells) {
    const list = shellsByOwner.get(shell.ownerID) ?? []
    shellsByOwner.set(shell.ownerID, [...list, shell])
  }
  const buildNode = (task: TeamSubagent, seen: ReadonlySet<string>): TeamTreeNode | undefined => {
    if (seen.has(task.sessionID)) return undefined
    const nextSeen = new Set([...seen, task.sessionID])
    const children = (childrenByParent.get(task.sessionID) ?? [])
      .map((child) => buildNode(child, nextSeen))
      .filter((node): node is TeamTreeNode => node !== undefined)
    const ownedShells = shellsByOwner.get(task.sessionID) ?? []
    const matched = matchingTaskIDs.has(task.sessionID)
    if (!matched && children.length === 0 && ownedShells.length === 0) return undefined
    return { task, contextOnly: !matched, shells: ownedShells, children }
  }
  const topLevel = visibleTasks.filter((task) => task.parentID === input.rootID || !taskIDs.has(task.parentID))
  const nodes = topLevel
    .map((task) => buildNode(task, new Set([input.rootID])))
    .filter((node): node is TeamTreeNode => node !== undefined)
  const rootShells = shellsByOwner.get(input.rootID) ?? []
  const otherShells = matchingShells.filter(shell => shell.ownerID !== input.rootID && !taskIDs.has(shell.ownerID))
  return { rootID: input.rootID, rootShells, otherShells, nodes }
}

export function collectOwnedSubtree(
  rootTaskID: string,
  tasks: readonly TeamSubagent[],
  shells: readonly TeamShell[],
): { readonly taskIDs: readonly string[]; readonly shellIDs: readonly string[] } {
  if (rootTaskID.trim().length === 0) return { taskIDs: [], shellIDs: [] }
  const rootTask = tasks.find((task) => task.sessionID === rootTaskID)
  if (!rootTask) return { taskIDs: [], shellIDs: [] }
  const rootProjectID = rootTask.projectID
  const seen = new Set<string>([rootTaskID])
  const queue: string[] = [rootTaskID]
  while (queue.length > 0) {
    const current = queue.shift()!
    for (const task of tasks) {
      if (rootProjectID !== undefined && task.projectID !== undefined && task.projectID !== rootProjectID) continue
      if (task.parentID === current && !seen.has(task.sessionID)) {
        seen.add(task.sessionID)
        queue.push(task.sessionID)
      }
    }
  }
  const taskIDs = [...seen]
  const shellIDs = shells
    .filter((shell) => {
      if (!seen.has(shell.ownerID)) return false
      if (rootProjectID !== undefined && shell.projectID !== undefined && shell.projectID !== rootProjectID) return false
      return true
    })
    .map((shell) => shell.id)
  return { taskIDs, shellIDs }
}

export async function stopOwnedWork(
  target: TeamSubagent,
  data: Pick<TeamPanelData, "tasks" | "shells">,
  cancel: (task: TeamSubagent) => Promise<TeamActionOutcome>,
  kill: (shell: TeamShell) => Promise<TeamActionOutcome>,
): Promise<TeamActionOutcome> {
  const current = data.tasks.find(item => item.sessionID === target.sessionID)
  if (!current || current.revision !== target.revision || !canCancelSubagent(current.state) || current.state !== target.state || taskExecution(current) !== taskExecution(target)) {
    return { status: "failed", message: "The task changed. Select it again." }
  }
  const subtree = collectOwnedSubtree(target.sessionID, data.tasks, data.shells)
  const run = async (id: string, send: () => Promise<TeamActionOutcome>) => ({ id, outcome: await send().catch((cause: unknown): TeamActionOutcome => ({
    status: "unknown", message: cause instanceof Error ? cause.message : "No receipt received.",
  })) })
  const results = await Promise.all([
    ...data.shells.filter(shell => subtree.shellIDs.includes(shell.id) && isShellRunning(shell)).map(shell => run(shell.id, () => kill(shell))),
    ...data.tasks.filter(task => subtree.taskIDs.includes(task.sessionID) && canCancelSubagent(task.state)).map(task => run(task.sessionID, () => cancel(task))),
  ])
  return summarizeBatchOutcomes("Stop subtree", results)
}

export function summarizeBatchOutcomes(
  label: string,
  results: readonly { readonly id: string; readonly outcome: TeamActionOutcome }[],
): TeamActionOutcome {
  const failures = results.filter((entry): entry is { readonly id: string; readonly outcome: Exclude<TeamActionOutcome, { readonly status: "ok" }> } => entry.outcome.status !== "ok")
  if (failures.length === 0) return { status: "ok" }
  const summary = failures.map((entry) => `${entry.id}: ${entry.outcome.message}`).join("; ")
  return { status: "failed", message: `${label} partially failed (${failures.length}/${results.length}): ${summary}` }
}

export function removeOpsGroup(state: OpsArchiveState, group: RemovedOpsGroup): OpsArchiveState {
  const removedTaskIDs = new Set([...state.removedTaskIDs, ...group.taskIDs])
  const removedShellIDs = new Set([...state.removedShellIDs, ...group.shellIDs])
  return {
    ...state,
    removedTaskIDs,
    removedShellIDs,
    undoStack: [...state.undoStack, group],
  }
}

export function restoreLastRemovedGroup(
  state: OpsArchiveState,
  scope?: { readonly deviceID?: string; readonly rootID?: string },
): {
  readonly state: OpsArchiveState
  readonly restored?: RemovedOpsGroup
} {
  const last = state.undoStack.at(-1)
  if (!last) return { state }
  if (scope !== undefined && !sameOpsScope(last, scope.deviceID, scope.rootID)) return { state }
  const undoStack = state.undoStack.slice(0, -1)
  const removedTaskIDs = new Set(undoStack.flatMap(group => group.taskIDs))
  const removedShellIDs = new Set(undoStack.flatMap(group => group.shellIDs))
  return {
    restored: last,
    state: {
      ...state,
      removedTaskIDs,
      removedShellIDs,
      undoStack,
    },
  }
}

export function removeProjectFromList(state: OpsArchiveState, projectID: string): OpsArchiveState {
  return { ...state, archivedProjectIDs: new Set([...state.archivedProjectIDs, projectID]) }
}

export function restoreProjectToList(state: OpsArchiveState, projectID: string): OpsArchiveState {
  const archivedProjectIDs = new Set(state.archivedProjectIDs)
  archivedProjectIDs.delete(projectID)
  return { ...state, archivedProjectIDs }
}

export function opsActivityCounts(
  tasks: readonly TeamSubagent[],
  shells: readonly TeamShell[],
  filters: OpsFilters,
  archive: OpsArchiveState,
): { readonly activeTasks: number; readonly runningShells: number; readonly totalTasks: number; readonly totalShells: number } {
  const visibleTasks = filterSubagents(tasks, { ...filters, state: "all" }, archive)
  const visibleShells = filterShells(shells, { ...filters, state: "all" }, archive)
  return {
    activeTasks: visibleTasks.filter(isTaskRunning).length,
    runningShells: visibleShells.filter(isShellRunning).length,
    totalTasks: visibleTasks.length,
    totalShells: visibleShells.length,
  }
}

export function collectOpsProjects(
  explicit: readonly OpsProjectRef[],
  tasks: readonly TeamSubagent[],
  shells: readonly TeamShell[],
): readonly OpsProjectRef[] {
  const map = new Map<string, OpsProjectRef>()
  for (const project of explicit) map.set(project.id, project)
  for (const task of tasks) {
    if (task.projectID && !map.has(task.projectID)) {
      map.set(task.projectID, { id: task.projectID, name: task.projectID, directory: task.directory, branch: task.branch, machineID: task.machineID })
    }
  }
  for (const shell of shells) {
    if (shell.projectID && !map.has(shell.projectID)) {
      map.set(shell.projectID, { id: shell.projectID, name: shell.projectID, directory: shell.cwd, machineID: shell.machineID })
    }
  }
  return [...map.values()]
}

export function collectOpsMachines(
  explicit: readonly OpsMachineRef[],
  tasks: readonly TeamSubagent[],
  shells: readonly TeamShell[],
): readonly OpsMachineRef[] {
  const map = new Map<string, OpsMachineRef>()
  for (const machine of explicit) map.set(machine.id, machine)
  for (const task of tasks) {
    if (task.machineID && !map.has(task.machineID)) {
      map.set(task.machineID, { id: task.machineID, name: task.machineName ?? task.machineID })
    }
  }
  for (const shell of shells) {
    if (shell.machineID && !map.has(shell.machineID)) {
      map.set(shell.machineID, { id: shell.machineID, name: shell.machineName ?? shell.machineID })
    }
  }
  return [...map.values()]
}

export function shellOutputNotice(input: {
  readonly loading: boolean
  readonly hasLoaded: boolean
  readonly text: string
  readonly error?: string
}): { readonly kind: "loading" | "unavailable" | "empty" | "idle"; readonly message: string } | undefined {
  if (input.error) return { kind: "unavailable", message: input.error }
  if (input.loading && !input.hasLoaded) return { kind: "loading", message: "Loading output…" }
  if (!input.loading && !input.hasLoaded) return { kind: "idle", message: "Output not loaded yet." }
  if (input.hasLoaded && input.text.length === 0) return { kind: "empty", message: "No output reported." }
  return undefined
}

export function shouldPollTeamShellOutput(input: {
  readonly sheet: boolean
  readonly tab: string
  readonly opsMode: Exclude<OpsView, "projects"> | undefined
  readonly opsDetail: { readonly kind: "agent" | "shell"; readonly id: string } | undefined
  readonly shellID: string
}): boolean {
  if (input.opsMode !== undefined) {
    return input.opsDetail?.kind === "shell" && input.opsDetail.id === input.shellID
  }
  return input.sheet || input.tab === "shell"
}

export function validateOpsRemoveTask(hasHandler: boolean): TeamActionOutcome {
  if (!hasHandler) return { status: "failed", message: "Removing subagents is unavailable on this connection." }
  return { status: "ok" }
}

export function validateOpsRemoveShell(status: TeamShell["status"], hasHandler: boolean): TeamActionOutcome {
  if (!hasHandler) return { status: "failed", message: "Removing shells is unavailable on this connection." }
  if (status === "running") return { status: "failed", message: "Stop the running shell before removing it." }
  return { status: "ok" }
}

export function validateOpsRestoreGroup(
  group: Pick<RemovedOpsGroup, "taskIDs" | "shellIDs">,
  handlers: { readonly hasTaskRestore: boolean; readonly hasShellRestore: boolean },
): TeamActionOutcome {
  if (group.taskIDs.length > 0 && !handlers.hasTaskRestore) {
    return { status: "failed", message: "Restoring subagents is unavailable on this connection." }
  }
  if (group.shellIDs.length > 0 && !handlers.hasShellRestore) {
    return { status: "failed", message: "Restoring shells is unavailable on this connection." }
  }
  return { status: "ok" }
}

export function shellPidMatches(expectedPid: number | undefined, currentPid: number | undefined): boolean {
  if (expectedPid === undefined) return true
  return currentPid !== undefined && expectedPid === currentPid
}

export function nextShellDetailAfterRestart(
  current: { readonly kind: "agent" | "shell"; readonly id: string } | undefined,
  restartedFromID: string,
  outcome: TeamActionOutcome,
): string | undefined {
  if (outcome.status !== "ok") return undefined
  if (current?.kind !== "shell" || current.id !== restartedFromID) return undefined
  const nextID = outcome.shellID
  return typeof nextID === "string" && nextID.length > 0 && nextID !== restartedFromID ? nextID : undefined
}

export function shouldPollOpsShells(input: {
  readonly connected: boolean
  readonly visible: boolean
  readonly active: boolean
  readonly hasRunningShells: boolean
  readonly pollWhileIdle?: boolean
}): boolean {
  return input.connected && input.visible && input.active && (input.hasRunningShells || input.pollWhileIdle === true)
}

export function isDocumentCurrentlyVisible(): boolean {
  return typeof document === "undefined" || document.visibilityState !== "hidden"
}

export function isElementCurrentlyVisible(element: { readonly closest: (selector: string) => unknown } | undefined): boolean {
  if (!isDocumentCurrentlyVisible()) return false
  if (!element) return true
  return element.closest("[hidden], [inert], [aria-hidden='true']") === null
}

export function startOpsShellRefreshLoop(input: {
  readonly refresh: () => Promise<void>
  readonly isVisible: () => boolean
  readonly intervalMs?: number
  readonly immediate?: boolean
  readonly schedule?: (callback: () => void, ms: number) => () => void
}): () => void {
  const intervalMs = input.intervalMs ?? 2000
  const schedule = input.schedule ?? ((callback: () => void, ms: number) => {
    const id = setTimeout(callback, ms)
    return () => clearTimeout(id)
  })
  let stopped = false
  let inFlight = false
  let cancelTimer: (() => void) | undefined

  const clearTimer = () => {
    if (cancelTimer === undefined) return
    const cancel = cancelTimer
    cancelTimer = undefined
    cancel()
  }

  const arm = () => {
    if (stopped || cancelTimer !== undefined || !input.isVisible()) return
    cancelTimer = schedule(() => {
      cancelTimer = undefined
      run()
    }, intervalMs)
  }

  const run = () => {
    if (stopped || inFlight) return
    if (!input.isVisible()) {
      clearTimer()
      return
    }
    inFlight = true
    void input.refresh().catch(() => {}).finally(() => {
      inFlight = false
      if (!stopped && input.isVisible()) arm()
    })
  }

  if (!input.isVisible()) return () => {}
  if (input.immediate === false) arm()
  if (input.immediate !== false) run()

  return () => {
    stopped = true
    clearTimer()
  }
}

export function resolveOpsProjectID(
  projects: readonly OpsProjectRef[],
  rootID: string,
  itemProjectID: string | undefined,
): string | undefined {
  return projects.find((item) => item.roots?.includes(rootID))?.id ?? itemProjectID
}

export function projectNameOf(projects: readonly OpsProjectRef[], projectID: string | undefined): string | undefined {
  if (!projectID) return undefined
  return projects.find((project) => project.id === projectID)?.name ?? projectID
}

export function machineNameOf(machines: readonly OpsMachineRef[], machineID: string | undefined, fallback?: string): string | undefined {
  if (!machineID) return fallback
  return machines.find((machine) => machine.id === machineID)?.name ?? fallback ?? machineID
}
