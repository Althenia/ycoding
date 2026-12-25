import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import type { SessionInfoView } from "../store"
import type { TeamPanelData, TeamShell, TeamSubagent } from "./team-model"
import {
  canApplySessionUndo,
  collectOwnedSubtree,
  createEmptyArchiveState,
  defaultOpsFilters,
  removeOpsGroup,
  resolveOpsScreenSelection,
  restoreLastRemovedGroup,
  sameOpsScope,
  visibleSessionsAfterRemove,
  type RemovedOpsGroup,
} from "./team-ops"
import { AgentDetailView, OpsUndoBar, ShellOutputView } from "./team-ops-views"
import { TeamOpsWorkspace, TeamView } from "./team-view"

const now = 1_700_000_120_000

const tasks: readonly TeamSubagent[] = [
  {
    sessionID: "ses_child_1",
    parentID: "ses_root",
    description: "Inspect protocol bindings",
    agent: "researcher",
    state: "completed",
    revision: 2,
    updatedAt: now - 2_000,
    startedAt: now - 60_000,
    machineID: "dev_1",
    machineName: "MacBook Pro",
    projectID: "proj_1",
  },
  {
    sessionID: "ses_foreign_child",
    parentID: "ses_child_1",
    description: "Sibling project task",
    agent: "worker",
    state: "running",
    revision: 1,
    updatedAt: now - 1_000,
    startedAt: now - 30_000,
    machineID: "dev_1",
    machineName: "MacBook Pro",
    projectID: "proj_2",
  },
]

const shells: readonly TeamShell[] = [
  {
    id: "sh_1",
    ownerID: "ses_child_1",
    command: "bun test",
    status: "exited",
    startedAt: now - 40_000,
    completedAt: now - 5_000,
    cwd: "/repo",
    pid: 4242,
    exit: 0,
    machineID: "dev_1",
    machineName: "MacBook Pro",
    projectID: "proj_1",
  },
  {
    id: "sh_foreign",
    ownerID: "ses_child_1",
    command: "cargo test",
    status: "running",
    startedAt: now - 20_000,
    cwd: "/other-repo",
    pid: 5151,
    machineID: "dev_1",
    machineName: "MacBook Pro",
    projectID: "proj_2",
  },
  {
    id: "sh_untagged_foreign",
    ownerID: "ses_foreign_child",
    command: "vite dev",
    status: "running",
    startedAt: now - 10_000,
    cwd: "/other-repo",
    pid: 6262,
    machineID: "dev_1",
    machineName: "MacBook Pro",
  },
]

const teamData = (patch: Partial<TeamPanelData> = {}): TeamPanelData => ({
  rootID: "ses_root",
  status: "ready",
  tasks,
  pageLoading: false,
  shells,
  shellStatus: "ready",
  sideChats: [],
  sideChatStatus: "ready",
  sideChatLoading: false,
  ...patch,
})

const session = (id: string, archived: boolean): SessionInfoView => ({
  id,
  title: `Session ${id}`,
  updatedAt: now,
  archived,
})

const noopOutcome = async () => ({ status: "ok" as const, message: "" })

describe("session remove and scoped undo helpers", () => {
  test("binds undo strictly to the same active device and hides only archived removed rows", () => {
    const entry = { deviceID: "dev_1", sessionID: "ses_a", title: "Alpha" }
    expect(canApplySessionUndo(entry, "dev_1")).toBe(true)
    expect(canApplySessionUndo(entry, "dev_2")).toBe(false)
    expect(canApplySessionUndo(entry, undefined)).toBe(false)
    expect(canApplySessionUndo(undefined, "dev_1")).toBe(false)

    const rows = [session("ses_a", true), session("ses_b", false), session("ses_c", true)]
    expect(visibleSessionsAfterRemove(rows, new Set(["ses_a"])).map((item) => item.id)).toEqual(["ses_b", "ses_c"])
    expect(visibleSessionsAfterRemove([session("ses_a", false), session("ses_b", false)], new Set(["ses_a"])).map((item) => item.id)).toEqual(["ses_a", "ses_b"])
  })

  test("binds ops undo entries to the same device and root session and refuses cross-scope restore", () => {
    const entry: RemovedOpsGroup = {
      label: "bun test",
      taskIDs: [],
      shellIDs: ["sh_1"],
      deviceID: "dev_1",
      rootID: "ses_root",
    }
    expect(sameOpsScope(entry, "dev_1", "ses_root")).toBe(true)
    expect(sameOpsScope(entry, "dev_2", "ses_root")).toBe(false)
    expect(sameOpsScope(entry, "dev_1", "ses_other")).toBe(false)

    const archive = removeOpsGroup(createEmptyArchiveState(), entry)
    expect(restoreLastRemovedGroup(archive, { deviceID: "dev_2", rootID: "ses_root" }).restored).toBeUndefined()
    expect(restoreLastRemovedGroup(archive, { deviceID: "dev_1", rootID: "ses_other" }).restored).toBeUndefined()
    expect(restoreLastRemovedGroup(archive, { deviceID: "dev_1", rootID: "ses_root" }).restored?.shellIDs).toEqual(["sh_1"])
  })
})

describe("ops targeting and screen selection safety", () => {
  test("maps screens 7-13 and 39 non-mutatingly with first-available detail selection", () => {
    expect(resolveOpsScreenSelection(7, tasks, shells)).toEqual({ mode: "projects", machineMenuOpen: false })
    expect(resolveOpsScreenSelection(8, tasks, shells)).toEqual({ mode: "team", machineMenuOpen: false })
    expect(resolveOpsScreenSelection(9, tasks, shells)).toEqual({ mode: "subagents", machineMenuOpen: false })
    expect(resolveOpsScreenSelection(10, tasks, shells)).toEqual({ mode: "shells", machineMenuOpen: false })
    expect(resolveOpsScreenSelection(11, tasks, shells)).toEqual({
      mode: "subagents",
      detailKind: "agent",
      selectedTaskID: "ses_child_1",
      machineMenuOpen: false,
    })
    expect(resolveOpsScreenSelection(11, [], shells)).toEqual({
      mode: "subagents",
      detailKind: "agent",
      selectedTaskID: undefined,
      machineMenuOpen: false,
    })
    expect(resolveOpsScreenSelection(12, tasks, shells)).toEqual({
      mode: "shells",
      detailKind: "shell",
      selectedShellID: "sh_1",
      machineMenuOpen: false,
    })
    expect(resolveOpsScreenSelection(12, tasks, [])).toEqual({
      mode: "shells",
      detailKind: "shell",
      selectedShellID: undefined,
      machineMenuOpen: false,
    })
    expect(resolveOpsScreenSelection(13, tasks, shells)).toEqual({ mode: "running", machineMenuOpen: false })
    expect(resolveOpsScreenSelection(39, tasks, shells)).toEqual({ mode: "team", machineMenuOpen: true })
    expect(resolveOpsScreenSelection(1, tasks, shells)).toBeUndefined()
  })

  test("collectOwnedSubtree never sweep unrelated or foreign-project workloads", () => {
    expect(collectOwnedSubtree("", tasks, shells)).toEqual({ taskIDs: [], shellIDs: [] })

    const subtree = collectOwnedSubtree("ses_child_1", tasks, shells)
    expect(subtree.taskIDs).toEqual(["ses_child_1"])
    expect(subtree.shellIDs).toEqual(["sh_1"])
  })
})

describe("TeamView and team-ops views integration", () => {
  test("opening a Member family from a Project names its group, keeps repository shells and avoids false empty states", () => {
    const render = (data: TeamPanelData) => renderToString(() => <TeamOpsWorkspace
      data={() => data} mode="team" currentSessionID="ses_root" now={() => now}
      projects={[{ id: "cgrp_release", name: "Release", roots: ["ses_master", "ses_root"] }]}
      initialProjectID="cgrp_release" onOpen={() => {}} onBackToWorkspace={() => {}}
      onCancel={noopOutcome} onKillShell={noopOutcome}
      onViewShell={async () => ({ text: "", cursor: 0, size: 0, truncated: false })}
    />)
    const ready = render(teamData({ tasks: tasks.slice(0, 1), shells: shells.slice(0, 1) }))
    expect(ready).toContain("Release / MacBook Pro")
    expect(ready).toContain('data-shell-id="sh_1"')
    expect(ready).toContain("<span>Release</span>")
    const pending = render(teamData({ tasks: [], shells: [], status: "loading", shellStatus: "error" }))
    expect(pending).not.toContain("No tasks match these filters.")
    expect(pending).toContain("Shells unavailable")
  })

  test("renders team tree, machine filter menu, subagent detail, shell output, and undo bar via public components", () => {
    const treeHtml = renderToString(() => (
      <TeamView
        data={teamData}
        currentSessionID="ses_root"
        now={() => now}
        sheet={false}
        projects={[{ id: "proj_1", name: "ycoding" }]}
        machines={[{ id: "dev_1", name: "MacBook Pro", location: "Local" }]}
        activeMachineID="dev_1"
        opsView="team"
        openMachineMenu={1}
        onClose={() => {}}
        onOpen={() => {}}
        onOpenProject={() => {}}
        onCancel={noopOutcome}
        onAnswer={noopOutcome}
        onPin={noopOutcome}
        onContinueRecovery={noopOutcome}
        onLoadOlder={async () => {}}
        onViewShell={async () => ({ text: "4 pass", cursor: 6, size: 6, truncated: false })}
        onKillShell={noopOutcome}
        onOpenSideChat={() => {}}
        onCreateSideChat={async () => ({ status: "ok", sessionID: "ses_btw" })}
        onLoadOlderSideChats={async () => {}}
      />
    ))
    expect(treeHtml).toContain('data-ops-view="team"')
    expect(treeHtml).toContain('role="menu"')
    expect(treeHtml).toContain("MacBook Pro")

    const agentHtml = renderToString(() => (
      <AgentDetailView
        task={tasks[0]!}
        rootID="ses_root"
        linkedShells={[shells[0]!]}
        projects={[{ id: "proj_1", name: "ycoding" }]}
        machines={[{ id: "dev_1", name: "MacBook Pro", location: "Local" }]}
        now={() => now}
        canMessage
        canResume
        onBack={() => {}}
        onOpenSession={() => {}}
        onOpenProject={() => {}}
        onSelectShell={() => {}}
        onSteer={noopOutcome}
        onStop={noopOutcome}
        onRestart={noopOutcome}
        onRemove={() => {}}
      />
    ))
    expect(agentHtml).toContain("Inspect protocol bindings")

    const shellHtml = renderToString(() => (
      <ShellOutputView
        shell={shells[0]!}
        ownerLabel="researcher · Inspect protocol bindings" sessionName="Ship the release"
        projectName="ycoding"
        machineName="MacBook Pro"
        output={{ loading: false, hasLoaded: true, text: "4 pass", truncated: false }}
        now={() => now}
        onBack={() => {}}
        onOpenOwner={() => {}}
        onOpenProject={() => {}}
        onLoadMore={() => {}}
        onRetry={() => {}}
        onStop={() => {}}
        onRestart={() => {}}
        onRemove={() => {}}
      />
    ))
    expect(shellHtml).toContain("4 pass")

    const undoHtml = renderToString(() => <OpsUndoBar label="bun test" onUndo={() => {}} />)
    expect(undoHtml).toContain("Restore bun test")
    expect(defaultOpsFilters).toEqual({ projectID: undefined, machineID: undefined, state: "all" })
  })

  test("restarting an inspected shell selects only a confirmed new execution ID and guards shell live polling", async () => {
    const ops: Partial<typeof import("./team-ops")> = await import("./team-ops")
    expect(typeof ops.nextShellDetailAfterRestart).toBe("function")
    expect(typeof ops.shouldPollOpsShells).toBe("function")
    expect(typeof ops.resolveOpsProjectID).toBe("function")
    const nextShellDetailAfterRestart = ops.nextShellDetailAfterRestart!
    const shouldPollOpsShells = ops.shouldPollOpsShells!
    const resolveOpsProjectID = ops.resolveOpsProjectID!
    expect(
      nextShellDetailAfterRestart(
        { kind: "shell", id: "sh_old" },
        "sh_old",
        { status: "ok", shellID: "sh_new" },
      ),
    ).toBe("sh_new")
    expect(
      nextShellDetailAfterRestart(
        { kind: "shell", id: "sh_old" },
        "sh_old",
        { status: "ok", shellID: "sh_old" },
      ),
    ).toBeUndefined()
    expect(
      nextShellDetailAfterRestart(
        { kind: "shell", id: "sh_other" },
        "sh_old",
        { status: "ok", shellID: "sh_new" },
      ),
    ).toBeUndefined()
    expect(
      nextShellDetailAfterRestart(
        { kind: "agent", id: "sh_old" },
        "sh_old",
        { status: "ok", shellID: "sh_new" },
      ),
    ).toBeUndefined()
    expect(
      nextShellDetailAfterRestart(
        { kind: "shell", id: "sh_old" },
        "sh_old",
        { status: "failed", message: "Refused" },
      ),
    ).toBeUndefined()

    expect(
      shouldPollOpsShells({
        connected: true,
        visible: true,
        active: true,
        hasRunningShells: true,
      }),
    ).toBe(true)
    expect(
      shouldPollOpsShells({
        connected: true,
        visible: true,
        active: true,
        hasRunningShells: false,
        pollWhileIdle: true,
      }),
    ).toBe(true)
    expect(
      shouldPollOpsShells({
        connected: true,
        visible: false,
        active: true,
        hasRunningShells: true,
        pollWhileIdle: true,
      }),
    ).toBe(false)
    expect(
      shouldPollOpsShells({
        connected: false,
        visible: true,
        active: true,
        hasRunningShells: true,
        pollWhileIdle: true,
      }),
    ).toBe(false)

    const projectRefs = [{ id: "cgrp_release", name: "Release", roots: ["ses_root"] }]
    expect(resolveOpsProjectID(projectRefs, "ses_root", "global")).toBe("cgrp_release")
    expect(resolveOpsProjectID(projectRefs, "ses_other", "global")).toBe("global")
  })

  test("startOpsShellRefreshLoop gates on visibility, avoids overlapping or duplicate fetches, and stops timers while hidden or unmounted", async () => {
    const ops: Partial<typeof import("./team-ops")> = await import("./team-ops")
    expect(typeof ops.startOpsShellRefreshLoop).toBe("function")
    expect(typeof ops.isDocumentCurrentlyVisible).toBe("function")
    expect(typeof ops.isElementCurrentlyVisible).toBe("function")
    const startOpsShellRefreshLoop = ops.startOpsShellRefreshLoop!
    const isDocumentCurrentlyVisible = ops.isDocumentCurrentlyVisible!
    const isElementCurrentlyVisible = ops.isElementCurrentlyVisible!
    const scheduled = new Map<number, () => void>()
    let nextTimerID = 1
    let cancelled = 0
    const schedule = (callback: () => void) => {
      const id = nextTimerID
      nextTimerID += 1
      scheduled.set(id, callback)
      return () => {
        cancelled += 1
        scheduled.delete(id)
      }
    }

    let hiddenFetches = 0
    const stopHidden = startOpsShellRefreshLoop({
      refresh: async () => {
        hiddenFetches += 1
      },
      isVisible: () => false,
      schedule,
    })
    expect(hiddenFetches).toBe(0)
    expect(scheduled.size).toBe(0)
    stopHidden()

    let visible = true
    let calls = 0
    let resolvePending: (() => void) | undefined
    const stop = startOpsShellRefreshLoop({
      refresh: () => {
        calls += 1
        return new Promise<void>((resolve) => {
          resolvePending = resolve
        })
      },
      isVisible: () => visible,
      intervalMs: 2000,
      schedule,
    })
    expect(calls).toBe(1)
    expect(scheduled.size).toBe(0)

    resolvePending?.()
    await Promise.resolve()
    await Promise.resolve()
    expect(scheduled.size).toBe(1)

    const firstEntry = scheduled.entries().next().value
    if (!firstEntry) throw new Error("expected a scheduled refresh timer entry")
    const [firstTimerID, firstTick] = firstEntry
    scheduled.delete(firstTimerID)
    firstTick()
    expect(calls).toBe(2)
    expect(scheduled.size).toBe(0)

    visible = false
    resolvePending?.()
    await Promise.resolve()
    await Promise.resolve()
    expect(scheduled.size).toBe(0)
    stop()

    let deferredCalls = 0
    const stopDeferred = startOpsShellRefreshLoop({
      refresh: async () => {
        deferredCalls += 1
      },
      isVisible: () => true,
      immediate: false,
      schedule,
    })
    expect(deferredCalls).toBe(0)
    expect(scheduled.size).toBe(1)
    stopDeferred()
    expect(scheduled.size).toBe(0)
    expect(cancelled).toBeGreaterThanOrEqual(1)

    expect(isDocumentCurrentlyVisible()).toBe(true)
    expect(isElementCurrentlyVisible(undefined)).toBe(true)
    expect(isElementCurrentlyVisible({ closest: () => ({}) })).toBe(false)
    expect(isElementCurrentlyVisible({ closest: () => null })).toBe(true)

    const wiredHtml = renderToString(() => (
      <TeamOpsWorkspace
        data={teamData}
        mode="shells"
        currentSessionID="ses_root"
        now={() => now}
        onOpen={() => {}}
        onBackToWorkspace={() => {}}
        onCancel={noopOutcome}
        onKillShell={noopOutcome}
        onViewShell={async () => ({ text: "", cursor: 0, size: 0, truncated: false })}
        onRefreshShells={async () => {}}
      />
    ))
    expect(wiredHtml).toContain('data-ops-view="shells"')
  })
})
