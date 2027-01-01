import { expect, test } from "bun:test"
import {
  buildTeamTree,
  clearOpsFilters,
  collectOpsMachines,
  collectOpsProjects,
  collectOwnedSubtree,
  createEmptyArchiveState,
  defaultOpsFilters,
  filterShells,
  filterSubagents,
  opsActivityCounts,
  parseOpsScreenEvent,
  parseProjectScreenEvent,
  removeOpsGroup,
  removeProjectFromList,
  restoreLastRemovedGroup,
  restoreProjectToList,
  stopOwnedWork,
  shellOutputNotice,
  shellPidMatches,
  shouldPollTeamShellOutput,
  summarizeBatchOutcomes,
  validateOpsRemoveShell,
  validateOpsRemoveTask,
  validateOpsRestoreGroup,
  type OpsArchiveState,
  type OpsProjectRef,
  groupShellsByOwner,
  hasActiveOpsFilters,
} from "./team-ops"
import { taskExecution, shellExecution, type TeamShell, type TeamSubagent } from "./team-model"

const projects: readonly OpsProjectRef[] = [
  { id: "proj_ycoding", name: "ycoding", directory: "~/Code/ycoding", machineID: "mac_a", branch: "main" },
  { id: "proj_lab", name: "design-lab", directory: "D:\\Studio\\design-lab", machineID: "win_b", branch: "feat/grid" },
]

const tasks: readonly TeamSubagent[] = [
  {
    sessionID: "ses_arch",
    parentID: "ses_root",
    description: "Audit runtime boundaries",
    agent: "explorer",
    modelLabel: "gemini-helium",
    state: "running",
    revision: 1,
    updatedAt: 5_000,
    startedAt: 1_000,
    projectID: "proj_ycoding",
    machineID: "mac_a",
    machineName: "MacBook Pro",
    directory: "~/Code/ycoding",
    branch: "main",
  },
  {
    sessionID: "ses_win",
    parentID: "ses_root",
    description: "Verify Windows layout",
    agent: "reviewer",
    modelLabel: "gpt-5",
    state: "completed",
    revision: 2,
    updatedAt: 9_000,
    startedAt: 2_000,
    projectID: "proj_lab",
    machineID: "win_b",
    machineName: "Studio PC",
    directory: "D:\\Studio\\design-lab",
    branch: "feat/grid",
  },
  {
    sessionID: "ses_child_of_arch",
    parentID: "ses_arch",
    description: "Check shell inventory",
    agent: "worker",
    modelLabel: "gemini-helium",
    state: "waiting",
    revision: 1,
    updatedAt: 6_000,
    startedAt: 3_000,
    projectID: "proj_ycoding",
    machineID: "win_b",
    machineName: "Studio PC",
  },
]

const shells: readonly TeamShell[] = [
  {
    id: "sh_arch",
    ownerID: "ses_arch",
    command: "cargo test -p ycoding-desktop",
    status: "running",
    startedAt: 2_000,
    cwd: "~/Code/ycoding",
    pid: 4242,
    projectID: "proj_ycoding",
    machineID: "mac_a",
    machineName: "MacBook Pro",
  },
  {
    id: "sh_independent",
    ownerID: "ses_root",
    command: "bun run typecheck",
    status: "exited",
    startedAt: 1_000,
    completedAt: 4_000,
    cwd: "~/Code/ycoding",
    exit: 0,
    pid: 9001,
    projectID: "proj_ycoding",
    machineID: "mac_a",
    machineName: "MacBook Pro",
  },
  {
    id: "sh_win",
    ownerID: "ses_win",
    command: "bun test apps/web",
    status: "running",
    startedAt: 3_500,
    cwd: "D:\\Studio\\design-lab",
    pid: 7777,
    projectID: "proj_lab",
    machineID: "win_b",
    machineName: "Studio PC",
  },
]

test("parseOpsScreenEvent maps 1-based screen ids 7-13 and 39 non-mutatingly and ignores others", () => {
  expect(parseOpsScreenEvent(7)).toEqual({ opsView: "projects", machineMenuOpen: false })
  expect(parseOpsScreenEvent(8)).toEqual({ opsView: "team", machineMenuOpen: false })
  expect(parseOpsScreenEvent(9)).toEqual({ opsView: "subagents", machineMenuOpen: false })
  expect(parseOpsScreenEvent(10)).toEqual({ opsView: "shells", machineMenuOpen: false })
  expect(parseOpsScreenEvent(11)).toEqual({ opsView: "subagents", detailKind: "agent", machineMenuOpen: false })
  expect(parseOpsScreenEvent(12)).toEqual({ opsView: "shells", detailKind: "shell", machineMenuOpen: false })
  expect(parseOpsScreenEvent(13)).toEqual({ opsView: "running", machineMenuOpen: false })
  expect(parseOpsScreenEvent(39)).toEqual({ opsView: "team", machineMenuOpen: true })
  expect(parseOpsScreenEvent(0)).toBeUndefined()
  expect(parseOpsScreenEvent(6)).toBeUndefined()
  expect(parseOpsScreenEvent(14)).toBeUndefined()
  expect(parseOpsScreenEvent(38)).toBeUndefined()
  expect(parseOpsScreenEvent(40)).toBeUndefined()
  expect(parseOpsScreenEvent("8")).toBeUndefined()
  expect(parseOpsScreenEvent(null)).toBeUndefined()
})

test("buildTeamTree nests subagents and owned shells under lead and preserves lineage under machine filter", () => {
  const full = buildTeamTree({ rootID: "ses_root", tasks, shells, filters: defaultOpsFilters, archive: createEmptyArchiveState() })
  expect(full.rootShells.map((s) => s.id)).toEqual(["sh_independent"])
  expect(full.nodes.map((n) => n.task.sessionID)).toEqual(["ses_arch", "ses_win"])
  expect(full.nodes[0]?.shells.map((s) => s.id)).toEqual(["sh_arch"])
  expect(full.nodes[0]?.children.map((c) => c.task.sessionID)).toEqual(["ses_child_of_arch"])

  const winOnly = buildTeamTree({
    rootID: "ses_root",
    tasks,
    shells,
    filters: { projectID: undefined, machineID: "win_b", state: "all" },
    archive: createEmptyArchiveState(),
  })
  expect(winOnly.rootShells).toEqual([])
  expect(winOnly.nodes.map((n) => n.task.sessionID)).toEqual(["ses_arch", "ses_win"])
  expect(winOnly.nodes[0]?.contextOnly).toBe(true)
  expect(winOnly.nodes[0]?.shells).toEqual([])
  expect(winOnly.nodes[0]?.children.map((c) => c.task.sessionID)).toEqual(["ses_child_of_arch"])
  expect(winOnly.nodes[1]?.contextOnly).toBe(false)
  expect(winOnly.nodes[1]?.shells.map((s) => s.id)).toEqual(["sh_win"])
})

test("a paused child is active in the inventory, neither running nor stopped", () => {
  const paused = [{ ...tasks[0]!, state: "paused" as const }]
  const archive = createEmptyArchiveState()
  expect(filterSubagents(paused, defaultOpsFilters, archive)).toEqual(paused)
  expect(filterSubagents(paused, { ...defaultOpsFilters, state: "stopped" }, archive)).toEqual([])
  expect(filterSubagents(paused, { ...defaultOpsFilters, state: "running" }, archive)).toEqual([])
  expect(opsActivityCounts(paused, [], defaultOpsFilters, archive).activeTasks).toBe(1)
})

test("filterSubagents and filterShells combine project, machine, and state filters and keep completed work reachable", () => {
  const allStopped = filterSubagents(tasks, { ...defaultOpsFilters, state: "stopped" }, createEmptyArchiveState())
  expect(allStopped.map((t) => t.sessionID)).toEqual(["ses_win"])

  const ycodingMacRunningShells = filterShells(shells, { projectID: "proj_ycoding", machineID: "mac_a", state: "running" }, createEmptyArchiveState())
  expect(ycodingMacRunningShells.map((s) => s.id)).toEqual(["sh_arch"])

  const cleared = clearOpsFilters()
  expect(cleared).toEqual(defaultOpsFilters)
  expect(collectOpsProjects(projects, tasks, shells).map((p) => p.id)).toEqual(["proj_ycoding", "proj_lab"])
  expect(collectOpsMachines([], tasks, shells).map((m) => m.id)).toEqual(["mac_a", "win_b"])
})

test("removal tracks backend-confirmed ids for real restore without fabricating stopped states", () => {
  let archive: OpsArchiveState = createEmptyArchiveState()
  archive = removeOpsGroup(archive, {
    label: "Audit runtime boundaries",
    taskIDs: ["ses_arch", "ses_child_of_arch"],
    shellIDs: ["sh_arch"],
  })

  expect(filterSubagents(tasks, defaultOpsFilters, archive).map((t) => t.sessionID)).toEqual(["ses_win"])
  expect(filterShells(shells, defaultOpsFilters, archive).map((s) => s.id)).toEqual(["sh_independent", "sh_win"])
  const countsAfterRemove = opsActivityCounts(tasks, shells, defaultOpsFilters, archive)
  expect(countsAfterRemove).toEqual({ activeTasks: 0, runningShells: 1, totalTasks: 1, totalShells: 2 })

  const restored = restoreLastRemovedGroup(archive)
  expect(restored.restored?.taskIDs).toEqual(["ses_arch", "ses_child_of_arch"])
  expect(restored.restored?.shellIDs).toEqual(["sh_arch"])
  expect("restoredStoppedTaskIDs" in restored.state).toBe(false)
  expect("restoredStoppedShellIDs" in restored.state).toBe(false)

  // Real backend state is authoritative after undo — no client-side fake state rewrite.
  const countsAfterUndo = opsActivityCounts(tasks, shells, defaultOpsFilters, restored.state)
  expect(countsAfterUndo).toEqual({ activeTasks: 2, runningShells: 2, totalTasks: 3, totalShells: 3 })
})

test("summarizeBatchOutcomes surfaces per-item failures and unknown outcomes without hiding them", () => {
  const okOnly = summarizeBatchOutcomes("Stop subtree", [
    { id: "ses_a", outcome: { status: "ok" } },
    { id: "sh_1", outcome: { status: "ok" } },
  ])
  expect(okOnly).toEqual({ status: "ok" })

  const mixed = summarizeBatchOutcomes("Stop subtree", [
    { id: "ses_a", outcome: { status: "ok" } },
    { id: "ses_b", outcome: { status: "failed", message: "Permission denied" } },
    { id: "sh_1", outcome: { status: "unknown", message: "Timed out" } },
  ])
  expect(mixed.status).toBe("failed")
  expect(mixed.status !== "ok" && mixed.message).toContain("ses_b: Permission denied")
  expect(mixed.status !== "ok" && mixed.message).toContain("sh_1: Timed out")
})

test("collectOwnedSubtree gathers descendants and owned shells for subtree stop", () => {
  const subtree = collectOwnedSubtree("ses_arch", tasks, shells)
  expect(subtree.taskIDs).toEqual(["ses_arch", "ses_child_of_arch"])
  expect(subtree.shellIDs).toEqual(["sh_arch"])
})

test("parseProjectScreenEvent maps 07 and 81-87 non-mutatingly and ignores unrelated ids", () => {
  expect(parseProjectScreenEvent(7)).toEqual({ surface: "projects", tab: "home", creating: false })
  expect(parseProjectScreenEvent(81)).toEqual({ surface: "workspaces" })
  expect(parseProjectScreenEvent(82)).toEqual({ surface: "projects", creating: true })
  expect(parseProjectScreenEvent(83)).toEqual({ surface: "projects", tab: "home", creating: false })
  expect(parseProjectScreenEvent(84)).toEqual({ surface: "projects", tab: "sessions", creating: false })
  expect(parseProjectScreenEvent(85)).toEqual({ surface: "projects", tab: "settings", creating: false })
  expect(parseProjectScreenEvent(86)).toEqual({ surface: "projects", tab: "execution", creating: false })
  expect(parseProjectScreenEvent(87)).toEqual({ surface: "office" })
  expect(parseProjectScreenEvent(88)).toBeUndefined()
  expect(parseProjectScreenEvent("83")).toBeUndefined()
})

test("project removal hides only the removed project and leaves sibling projects running", () => {
  const archived = removeProjectFromList(createEmptyArchiveState(), "proj_ycoding")
  expect(archived.archivedProjectIDs.has("proj_ycoding")).toBe(true)
  expect(archived.archivedProjectIDs.has("proj_lab")).toBe(false)
  expect(filterSubagents(tasks, defaultOpsFilters, archived).map((t) => t.sessionID)).toEqual(["ses_win"])
  expect(filterShells(shells, defaultOpsFilters, archived).map((s) => s.id)).toEqual(["sh_win"])

  const restored = restoreProjectToList(archived, "proj_ycoding")
  expect(restored.archivedProjectIDs.has("proj_ycoding")).toBe(false)
})

test("shellOutputNotice distinguishes empty stream from unavailable error and shellPidMatches guards reused PIDs", () => {
  expect(shellOutputNotice({ loading: false, hasLoaded: true, text: "", error: undefined })).toEqual({ kind: "empty", message: "No output reported." })
  expect(shellOutputNotice({ loading: true, hasLoaded: true, text: "" })).toEqual({ kind: "empty", message: "No output reported." })
  expect(shellOutputNotice({ loading: false, hasLoaded: false, text: "", error: "Transport closed" })).toEqual({ kind: "unavailable", message: "Transport closed" })
  expect(shellOutputNotice({ loading: true, hasLoaded: false, text: "", error: undefined })).toEqual({ kind: "loading", message: "Loading output…" })
  expect(shellOutputNotice({ loading: false, hasLoaded: true, text: "ok\n", error: undefined })).toBeUndefined()

  expect(shellPidMatches(4242, 4242)).toBe(true)
  expect(shellPidMatches(4242, 9999)).toBe(false)
  expect(shellPidMatches(undefined, 4242)).toBe(true)
  expect(shellPidMatches(4242, undefined)).toBe(false)
})

test("shouldPollTeamShellOutput gates background polling when ops views leave shell detail", () => {
  expect(shouldPollTeamShellOutput({ sheet: true, tab: "subagents", opsMode: undefined, opsDetail: undefined, shellID: "sh_1" })).toBe(true)
  expect(shouldPollTeamShellOutput({ sheet: true, tab: "subagents", opsMode: "shells", opsDetail: { kind: "shell", id: "sh_1" }, shellID: "sh_1" })).toBe(true)
  expect(shouldPollTeamShellOutput({ sheet: true, tab: "subagents", opsMode: "shells", opsDetail: { kind: "shell", id: "sh_2" }, shellID: "sh_1" })).toBe(false)
  expect(shouldPollTeamShellOutput({ sheet: true, tab: "subagents", opsMode: "team", opsDetail: undefined, shellID: "sh_1" })).toBe(false)
  expect(shouldPollTeamShellOutput({ sheet: false, tab: "subagents", opsMode: undefined, opsDetail: undefined, shellID: "sh_1" })).toBe(false)
  expect(shouldPollTeamShellOutput({ sheet: false, tab: "shell", opsMode: undefined, opsDetail: undefined, shellID: "sh_1" })).toBe(true)
})

test("ops remove and restore guards refuse silent local mutations without backend handlers", () => {
  expect(validateOpsRemoveTask(false).status).toBe("failed")
  expect(validateOpsRemoveTask(true).status).toBe("ok")
  expect(validateOpsRemoveShell("exited", false).status).toBe("failed")
  expect(validateOpsRemoveShell("running", true).status).toBe("failed")
  expect(validateOpsRemoveShell("exited", true).status).toBe("ok")
  expect(validateOpsRestoreGroup({ taskIDs: ["t1"], shellIDs: [] }, { hasTaskRestore: false, hasShellRestore: true }).status).toBe("failed")
  expect(validateOpsRestoreGroup({ taskIDs: [], shellIDs: ["s1"] }, { hasTaskRestore: true, hasShellRestore: false }).status).toBe("failed")
  expect(validateOpsRestoreGroup({ taskIDs: ["t1"], shellIDs: ["s1"] }, { hasTaskRestore: true, hasShellRestore: true }).status).toBe("ok")
})

test("a partial inventory preserves remote owners separately from independent lead shells", () => {
  const side = { ...shells[0]!, id: "side", ownerID: "ses_btw" }
  const tree = buildTeamTree({ rootID: "ses_root", tasks, shells: [...shells, side], filters: defaultOpsFilters, archive: createEmptyArchiveState() })
  expect(tree.rootShells.map(shell => shell.id)).toEqual(["sh_independent"])
  expect(tree.otherShells.map(shell => shell.ownerID)).toEqual(["ses_btw"])
})

test("an invalidated subagent cannot claim newly reported processes under a missing parent", () => {
  expect(collectOwnedSubtree("ses_arch", tasks.slice(1), shells)).toEqual({ taskIDs: [], shellIDs: [] })
})

test("stop subtree skips terminal rows, rejects changed executions and reports each child failure", async () => {
  const calls: string[] = []
  const source = { tasks, shells: [...shells, { ...shells[1]!, ownerID: "ses_arch" }] }
  const stop = (target: TeamSubagent) => stopOwnedWork(target, source, async child => {
    calls.push(child.sessionID)
    return child.sessionID === "ses_arch" ? { status: "ok" } : { status: "failed", message: "Refused" }
  }, async shell => {
    calls.push(shell.id)
    return { status: "unknown", message: "No receipt" }
  })
  expect((await stop({ ...tasks[0]!, startedAt: 0 })).status).toBe("failed")
  expect((await stop({ ...tasks[0]!, revision: 0 })).status).toBe("failed")
  expect((await stop({ ...tasks[0]!, state: "completed" })).status).toBe("failed")
  expect(calls).toEqual([])
  const result = await stop(tasks[0]!)
  expect(calls.sort()).toEqual(["ses_arch", "ses_child_of_arch", "sh_arch"])
  expect(result.status !== "ok" && result.message).toContain("ses_child_of_arch: Refused")
  expect(result.status !== "ok" && result.message).toContain("sh_arch: No receipt")
})

test("removing a stopped record never hides a new execution with the same logical identifier", () => {
  const stopped = { ...tasks[0]!, state: "completed" as const }
  const exited = { ...shells[0]!, status: "exited" as const }
  const removed = removeOpsGroup(createEmptyArchiveState(), {
    label: "stopped work", taskIDs: [stopped.sessionID], shellIDs: [exited.id],
    executions: [taskExecution(stopped), shellExecution(exited)],
  })
  const restarted = { ...stopped, startedAt: 9000, state: "running" as const }
  const process = { ...exited, startedAt: 9000, status: "running" as const }
  expect(filterSubagents([stopped], defaultOpsFilters, removed)).toEqual([])
  expect(filterShells([exited], defaultOpsFilters, removed)).toEqual([])
  expect(filterSubagents([restarted], defaultOpsFilters, removed)).toEqual([restarted])
  expect(filterShells([process], defaultOpsFilters, removed)).toEqual([process])
  expect(buildTeamTree({ rootID: stopped.parentID, tasks: [restarted], shells: [process], filters: defaultOpsFilters, archive: removed }).nodes[0]?.shells).toEqual([process])
})

test("groupShellsByOwner merges shells from the same owner in first-seen order without mixing owners", () => {
  const s1 = { ...shells[0]!, id: "sh_o1", ownerID: "ses_side_a" }
  const s2 = { ...shells[1]!, id: "sh_o2", ownerID: "ses_side_b" }
  const s3 = { ...shells[2]!, id: "sh_o3", ownerID: "ses_side_a" }
  const grouped = groupShellsByOwner([s1, s2, s3])
  expect(grouped.map(g => [g.ownerID, g.shells.map(s => s.id)])).toEqual([
    ["ses_side_a", ["sh_o1", "sh_o3"]],
    ["ses_side_b", ["sh_o2"]],
  ])
  expect(groupShellsByOwner([])).toEqual([])
})

test("hasActiveOpsFilters detects project, machine, or state filters independently", () => {
  expect(hasActiveOpsFilters(defaultOpsFilters)).toBe(false)
  expect(hasActiveOpsFilters({ ...defaultOpsFilters, projectID: "proj_ycoding" })).toBe(true)
  expect(hasActiveOpsFilters({ ...defaultOpsFilters, machineID: "win_b" })).toBe(true)
  expect(hasActiveOpsFilters({ ...defaultOpsFilters, state: "running" })).toBe(true)
  expect(hasActiveOpsFilters({ ...defaultOpsFilters, state: "stopped" })).toBe(true)
})

test("collectOpsProjects preserves explicit Project-scoped roots alongside independent machine and state filtering", () => {
  const scoped: readonly OpsProjectRef[] = [
    { id: "cgrp_release", name: "Release", roots: ["ses_master", "ses_root"] },
  ]
  const merged = collectOpsProjects(scoped, tasks, shells)
  expect(merged[0]?.roots).toEqual(["ses_master", "ses_root"])
  const projectOnly = filterSubagents(tasks, { projectID: "proj_ycoding", machineID: undefined, state: "all" }, createEmptyArchiveState())
  expect(projectOnly.map(t => t.sessionID)).toEqual(["ses_arch", "ses_child_of_arch"])
  const projectAndMachine = filterSubagents(tasks, { projectID: "proj_ycoding", machineID: "win_b", state: "all" }, createEmptyArchiveState())
  expect(projectAndMachine.map(t => t.sessionID)).toEqual(["ses_child_of_arch"])
  const projectMachineAndState = filterSubagents(tasks, { projectID: "proj_ycoding", machineID: "win_b", state: "stopped" }, createEmptyArchiveState())
  expect(projectMachineAndState).toEqual([])
})
