import { isActiveSubagent, type TeamActionOutcome, type TeamShell, type TeamSubagent } from "./team-model"

export type OpsView = "projects" | "team" | "subagents" | "shells" | "running"
export type OpsStateFilter = "all" | "running" | "stopped"

export type OpsScreenTarget = {
  readonly opsView: OpsView
  readonly detailKind?: "agent" | "shell"
  readonly machineMenuOpen: boolean
}

export type OpsProjectRef = {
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

export type RemovedOpsGroup = {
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

export function createOpsScreenListener(onScreen: (target: OpsScreenTarget) => void): () => void {
  if (typeof window === "undefined") return () => {}
  const handler = (event: Event) => {
    if (!(event instanceof CustomEvent)) return
    const target = parseOpsScreenEvent(event.detail)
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

export function filterSubagents(
  tasks: readonly TeamSubagent[],
  filters: OpsFilters,
  archive: OpsArchiveState,
): readonly TeamSubagent[] {
  return tasks.filter((task) => {
    if (archive.removedTaskIDs.has(task.sessionID)) return false
    if (task.projectID !== undefined && archive.archivedProjectIDs.has(task.projectID)) return false
    if (!matchesProject(task.projectID, filters.projectID)) return false
    if (!matchesMachine(task.machineID, filters.machineID)) return false
    return matchesState(isTaskRunning(task), filters.state)
  })
}

export function filterShells(
  shells: readonly TeamShell[],
  filters: OpsFilters,
  archive: OpsArchiveState,
): readonly TeamShell[] {
  return shells.filter((shell) => {
    if (archive.removedShellIDs.has(shell.id)) return false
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
  readonly nodes: readonly TeamTreeNode[]
}

export function buildTeamTree(input: {
  readonly rootID: string
  readonly tasks: readonly TeamSubagent[]
  readonly shells: readonly TeamShell[]
  readonly filters: OpsFilters
  readonly archive: OpsArchiveState
}): TeamTree {
  const visibleTasks = input.tasks.filter((task) => {
    if (input.archive.removedTaskIDs.has(task.sessionID)) return false
    return task.projectID === undefined || !input.archive.archivedProjectIDs.has(task.projectID)
  })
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
  const rootShells = matchingShells.filter((shell) => shell.ownerID === input.rootID || !taskIDs.has(shell.ownerID))
  return { rootID: input.rootID, rootShells, nodes }
}

export function collectOwnedSubtree(
  rootTaskID: string,
  tasks: readonly TeamSubagent[],
  shells: readonly TeamShell[],
): { readonly taskIDs: readonly string[]; readonly shellIDs: readonly string[] } {
  if (rootTaskID.trim().length === 0) return { taskIDs: [], shellIDs: [] }
  const rootTask = tasks.find((task) => task.sessionID === rootTaskID)
  const rootProjectID = rootTask?.projectID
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

export function projectScopedTargets(
  projectID: string,
  projectSessionIDs: readonly string[],
  tasks: readonly TeamSubagent[],
  shells: readonly TeamShell[],
): { readonly taskIDs: readonly string[]; readonly shellIDs: readonly string[] } {
  if (projectID.trim().length === 0) return { taskIDs: [], shellIDs: [] }
  const foreignSessions = new Set<string>()
  for (const task of tasks) {
    if (task.projectID !== undefined && task.projectID !== projectID) {
      foreignSessions.add(task.sessionID)
    }
  }
  const ownedSessions = new Set<string>(
    projectSessionIDs.filter((id) => id.trim().length > 0 && !foreignSessions.has(id)),
  )
  const taskIDs = new Set<string>()
  let expanded = true
  while (expanded) {
    expanded = false
    for (const task of tasks) {
      if (taskIDs.has(task.sessionID)) continue
      if (task.projectID !== undefined && task.projectID !== projectID) continue
      if (foreignSessions.has(task.sessionID)) continue
      const sameProject = task.projectID === projectID
      const ownedByProject =
        task.projectID === undefined &&
        !foreignSessions.has(task.parentID) &&
        (ownedSessions.has(task.parentID) || ownedSessions.has(task.sessionID))
      const childOfProjectTask =
        !foreignSessions.has(task.parentID) &&
        ownedSessions.has(task.parentID) &&
        (task.projectID === undefined || task.projectID === projectID)
      if (sameProject || ownedByProject || childOfProjectTask) {
        taskIDs.add(task.sessionID)
        ownedSessions.add(task.sessionID)
        expanded = true
      }
    }
  }
  const shellIDs = shells
    .filter((shell) => {
      if (shell.projectID !== undefined && shell.projectID !== projectID) return false
      if (shell.projectID === projectID) return true
      return !foreignSessions.has(shell.ownerID) && ownedSessions.has(shell.ownerID)
    })
    .map((shell) => shell.id)
  return { taskIDs: [...taskIDs], shellIDs }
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
  const removedTaskIDs = new Set(state.removedTaskIDs)
  const removedShellIDs = new Set(state.removedShellIDs)
  for (const id of last.taskIDs) removedTaskIDs.delete(id)
  for (const id of last.shellIDs) removedShellIDs.delete(id)
  return {
    restored: last,
    state: {
      ...state,
      removedTaskIDs,
      removedShellIDs,
      undoStack: state.undoStack.slice(0, -1),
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
  if (!input.loading && input.hasLoaded && input.text.length === 0) return { kind: "empty", message: "No output reported." }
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

export function projectNameOf(projects: readonly OpsProjectRef[], projectID: string | undefined): string | undefined {
  if (!projectID) return undefined
  return projects.find((project) => project.id === projectID)?.name ?? projectID
}

export function machineNameOf(machines: readonly OpsMachineRef[], machineID: string | undefined, fallback?: string): string | undefined {
  if (!machineID) return fallback
  return machines.find((machine) => machine.id === machineID)?.name ?? fallback ?? machineID
}
