import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import {
  AgentDetailView,
  MachineFilterMenu,
  OpsFilterBar,
  OpsUndoBar,
  ShellOutputView,
  ShellsOpsView,
  SubagentsOpsView,
  TeamTreeOpsView,
} from "./team-ops-views"
import { RunningOpsDock } from "./running-sessions"
import { TeamOpsWorkspace, TeamView } from "./team-view"
import { createEmptyArchiveState, defaultOpsFilters, type OpsMachineRef, type OpsProjectRef } from "./team-ops"
import type { TeamPanelData, TeamShell, TeamSubagent } from "./team-model"

const projects: readonly OpsProjectRef[] = [
  { id: "proj_ycoding", name: "ycoding", directory: "~/Code/ycoding", machineID: "mac_a", branch: "main" },
  { id: "proj_lab", name: "design-lab", directory: "D:\\Studio\\design-lab", machineID: "win_b", branch: "feat/grid" },
]

const machines: readonly OpsMachineRef[] = [
  { id: "mac_a", name: "MacBook Pro", location: "Local · macOS" },
  { id: "win_b", name: "Studio PC", location: "Remote · Windows" },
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
    sessionID: "ses_done",
    parentID: "ses_root",
    description: "Completed audit",
    agent: "reviewer",
    modelLabel: "gpt-5",
    state: "completed",
    revision: 2,
    updatedAt: 8_000,
    startedAt: 2_000,
    projectID: "proj_lab",
    machineID: "win_b",
    machineName: "Studio PC",
    directory: "D:\\Studio\\design-lab",
    branch: "feat/grid",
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
    id: "sh_exit",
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
]

const data: TeamPanelData = {
  rootID: "ses_root",
  status: "ready",
  pageLoading: false,
  shellStatus: "ready",
  sideChats: [],
  sideChatStatus: "ready",
  sideChatLoading: false,
  tasks,
  shells,
}

test("Screen 08 Team tree renders lead, connector hierarchy, owned shell, independent shell, and filter controls", () => {
  const html = renderToString(() => (
    <TeamTreeOpsView
      data={() => data}
      projects={projects}
      machines={machines}
      filters={defaultOpsFilters}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectTask={() => {}}
      onSelectShell={() => {}}
      onToggleTask={() => {}}
      onToggleShell={() => {}}
      onFilterChange={() => {}}
      onClearFilters={() => {}}
      machineMenuOpen={false}
      onMachineMenuOpenChange={() => {}}
    />
  ))
  expect(html).toContain("team-ops__tree")
  expect(html).toContain("team-ops__tree-node")
  expect(html).toContain("team-ops__child-node")
  expect(html).toContain("Audit runtime boundaries")
  expect(html).toContain("cargo test -p ycoding-desktop")
  expect(html).toContain("bun run typecheck")
  expect(html).toContain("All machines")
  expect(html).toContain("All projects")
})

test("Screen 09 Subagents view filters and keeps completed work reachable with undo bar", () => {
  const html = renderToString(() => (
    <>
      <OpsFilterBar
        projects={projects}
        machines={machines}
        filters={defaultOpsFilters}
        showState
        machineMenuOpen={false}
        onFilterChange={() => {}}
        onMachineMenuOpenChange={() => {}}
      />
      <SubagentsOpsView
        tasks={tasks}
        shells={shells}
        projects={projects}
        filters={defaultOpsFilters}
        archive={createEmptyArchiveState()}
        now={() => 10_000}
        onSelectTask={() => {}}
        onToggleTask={() => {}}
        onClearFilters={() => {}}
      />
      <OpsUndoBar label="Old subagent" onUndo={() => {}} />
    </>
  ))
  expect(html).toContain("All states")
  expect(html).toContain("Completed audit")
  expect(html).toContain("Audit runtime boundaries")
  expect(html).toContain("Restore Old subagent")
})

test("Screen 10 Shells view shows command, project, host, exit status and empty vs unavailable states", () => {
  const html = renderToString(() => (
    <ShellsOpsView
      data={() => data}
      projects={projects}
      filters={defaultOpsFilters}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectShell={() => {}}
      onToggleShell={() => {}}
      onClearFilters={() => {}}
    />
  ))
  expect(html).toContain("cargo test -p ycoding-desktop")
  expect(html).not.toContain("PID 4242")
  expect(html).toContain("Exit 0")
  expect(html).toContain("MacBook Pro")
})

test("Screen 11 Agent detail shows metadata, linked shell, steer form, stop and restart actions", () => {
  const html = renderToString(() => (
    <AgentDetailView
      task={tasks[0]!}
      rootID="ses_root"
      linkedShells={[shells[0]!]}
      projects={projects}
      machines={machines}
      now={() => 10_000}
      canMessage
      canResume
      onBack={() => {}}
      onOpenSession={() => {}}
      onOpenProject={() => {}}
      onSelectShell={() => {}}
      onSteer={async () => ({ status: "ok" })}
      onStop={async () => ({ status: "ok" })}
      onRestart={async () => ({ status: "ok" })}
      onRemove={() => {}}
    />
  ))
  expect(html).toContain("Audit runtime boundaries")
  expect(html).toContain("~/Code/ycoding")
  expect(html).toContain("main")
  expect(html).toContain("gemini-helium")
  expect(html).toContain("Linked shell")
  expect(html).toContain("cargo test -p ycoding-desktop")
  expect(html).toContain("Message ")
  expect(html).toContain("Stop")
  expect(html).toContain("Remove")
})

test("Screen 12 Shell output distinguishes empty stream from unavailable error and includes jump to latest and PID", () => {
  const emptyHtml = renderToString(() => (
    <ShellOutputView
      shell={shells[1]!}
      ownerLabel="Main session" sessionName="Ship the release"
      projectName="ycoding"
      machineName="MacBook Pro"
      output={{ loading: false, hasLoaded: true, text: "", truncated: false }}
      now={() => 10_000}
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
  expect(emptyHtml).toContain("No output reported.")
  expect(emptyHtml).toContain("PID 9001")
  expect(emptyHtml).toContain("Exit 0")
  expect(emptyHtml).toContain("Jump to latest")
  expect(emptyHtml).not.toContain("</div>}")

  const errHtml = renderToString(() => (
    <ShellOutputView
      shell={shells[0]!}
      ownerLabel="explorer · Audit runtime boundaries" sessionName="Ship the release"
      projectName="ycoding"
      machineName="MacBook Pro"
      output={{ loading: false, hasLoaded: false, text: "", error: "Device disconnected", truncated: false }}
      now={() => 10_000}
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
  expect(errHtml).toContain("Device disconnected")
  expect(errHtml).toContain("Retry output")
  expect(errHtml).not.toContain("No output reported.")

  const unloadedHtml = renderToString(() => (
    <ShellOutputView
      shell={shells[0]!}
      ownerLabel="explorer · Audit runtime boundaries" sessionName="Ship the release"
      projectName="ycoding"
      machineName="MacBook Pro"
      output={{ loading: false, hasLoaded: false, text: "", truncated: false }}
      now={() => 10_000}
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
  expect(unloadedHtml).toContain("Load output")
  expect(unloadedHtml).toContain("Output not loaded yet.")
  expect(unloadedHtml).not.toContain("No output reported.")
})

test("Screen 13 RunningOpsDock groups active agents and shells and respects removals", () => {
  const html = renderToString(() => (
    <RunningOpsDock
      data={() => data}
      projects={projects}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectTask={() => {}}
      onSelectShell={() => {}}
      onOpenTeam={() => {}}
      onOpenProjects={() => {}}
    />
  ))
  expect(html).toContain("2 active tasks")
  expect(html).toContain("Audit runtime boundaries")
  expect(html).toContain("cargo test -p ycoding-desktop")
  expect(html).not.toContain("Completed audit")
  expect(html).not.toContain("bun run typecheck")
  expect(html).toContain("View team")
  expect(html).toContain("View projects")
})

test("Screen 39 MachineFilterMenu lists All machines and each real machine", () => {
  const html = renderToString(() => (
    <MachineFilterMenu
      machines={machines}
      selectedMachineID="win_b"
      open
      onToggle={() => {}}
      onSelect={() => {}}
    />
  ))
  expect(html).toContain("All machines")
  expect(html).toContain("MacBook Pro")
  expect(html).toContain("Studio PC")
  expect(html).toContain('aria-checked="true"')
})

const noopOutcome = async () => ({ status: "ok" as const })
const renderTeamOps = (overrides: {
  readonly opsView?: "team" | "subagents" | "shells" | "running"
  readonly openMachineMenu?: number
  readonly activeMachineID?: string
}) => renderToString(() => (
  <TeamView
    data={() => data}
    currentSessionID="ses_root"
    now={() => 10_000}
    sheet={false}
    projects={projects}
    machines={machines}
    activeMachineID={overrides.activeMachineID}
    opsView={overrides.opsView}
    openMachineMenu={overrides.openMachineMenu}
    onClose={() => {}}
    onOpen={() => {}}
    onOpenProject={() => {}}
    onCancel={noopOutcome}
    onAnswer={noopOutcome}
    onPin={noopOutcome}
    onContinueRecovery={noopOutcome}
    onMessageSubagent={noopOutcome}
    onResumeSubagent={noopOutcome}
    onRemoveSubagent={noopOutcome}
    onRestoreSubagent={noopOutcome}
    onRemoveShell={noopOutcome}
    onRestoreShell={noopOutcome}
    onRestartShell={noopOutcome}
    onLoadOlder={async () => {}}
    onViewShell={async () => ({ text: "", cursor: 0, size: 0, truncated: false })}
    onKillShell={noopOutcome}
    onOpenSideChat={() => {}}
    onCreateSideChat={async () => ({ status: "ok", sessionID: "ses_btw" })}
    onLoadOlderSideChats={async () => {}}
  />
))

test("TeamView renders ops views 08, 09, 10, 13 and 39 when opsView prop is supplied", () => {
  const treeHtml = renderTeamOps({ opsView: "team" })
  expect(treeHtml).toContain('data-ops-view="team"')
  expect(treeHtml).toContain("team-ops__tree")
  expect(treeHtml).toContain("Audit runtime boundaries")

  const subagentsHtml = renderTeamOps({ opsView: "subagents" })
  expect(subagentsHtml).toContain('data-ops-view="subagents"')
  expect(subagentsHtml).toContain("Completed audit")

  const shellsHtml = renderTeamOps({ opsView: "shells" })
  expect(shellsHtml).toContain('data-ops-view="shells"')
  expect(shellsHtml).toContain("data-shell-id")

  const runningHtml = renderTeamOps({ opsView: "running" })
  expect(runningHtml).toContain('data-ops-view="running"')
  expect(runningHtml).toContain("2 active tasks")

  const menuHtml = renderTeamOps({ opsView: "team", openMachineMenu: 1, activeMachineID: "win_b" })
  expect(menuHtml).toContain('role="menu"')
  expect(menuHtml).toContain("Studio PC")
  expect(menuHtml).toContain("MacBook Pro")
})

test("Screens 08-12, 39 render full-width op-page workspace with custom filter menus, avatars, and paired detail pane", () => {
  const filterHtml = renderToString(() => (
    <OpsFilterBar
      projects={projects}
      machines={machines}
      filters={defaultOpsFilters}
      showState
      machineMenuOpen={false}
      onFilterChange={() => {}}
      onMachineMenuOpenChange={() => {}}
    />
  ))
  expect(filterHtml).not.toContain("<select")
  expect(filterHtml).toContain('data-control="project-filter"')
  expect(filterHtml).toContain('data-control="machine-filter"')
  expect(filterHtml).toContain('data-control="state-filter"')

  const wsHtml = renderToString(() => (
    <TeamOpsWorkspace
      mode="team"
      workspaceLabel="Board"
      onBackToWorkspace={() => {}}
      data={() => data}
      currentSessionID="ses_root"
      now={() => 10_000}
      projects={projects}
      machines={machines}
      onOpen={() => {}}
      onOpenProject={() => {}}
      onCancel={noopOutcome}
      onResumeSubagent={noopOutcome}
      onRemoveSubagent={noopOutcome}
      onRestoreSubagent={noopOutcome}
      onRemoveShell={noopOutcome}
      onRestoreShell={noopOutcome}
      onRestartShell={noopOutcome}
      onMessageSubagent={noopOutcome}
      onViewShell={async () => ({ text: "", cursor: 0, size: 0, truncated: false })}
      onKillShell={noopOutcome}
    />
  ))
  expect(wsHtml).toContain('class="op-page')
  expect(wsHtml).toContain('data-ops-workspace="team"')
  expect(wsHtml).toContain("<h1>Team</h1>")
  expect(wsHtml).toContain("Board")
  expect(wsHtml).toContain("team-ops__avatar")
  expect(wsHtml).toContain("team-ops__tree")

  const detailHtml = renderToString(() => (
    <TeamOpsWorkspace
      mode="subagents"
      initialDetail={{ kind: "agent", id: "ses_arch" }}
      workspaceLabel="Focus"
      onBackToWorkspace={() => {}}
      data={() => data}
      currentSessionID="ses_root"
      now={() => 10_000}
      projects={projects}
      machines={machines}
      onOpen={() => {}}
      onOpenProject={() => {}}
      onCancel={noopOutcome}
      onResumeSubagent={noopOutcome}
      onRemoveSubagent={noopOutcome}
      onRestoreSubagent={noopOutcome}
      onRemoveShell={noopOutcome}
      onRestoreShell={noopOutcome}
      onRestartShell={noopOutcome}
      onMessageSubagent={noopOutcome}
      onViewShell={async () => ({ text: "", cursor: 0, size: 0, truncated: false })}
      onKillShell={noopOutcome}
    />
  ))
  expect(detailHtml).toContain("op-page--with-detail")
  expect(detailHtml).toContain('data-ops-view="subagents"')
  expect(detailHtml).toContain('data-detail="agent"')
  expect(detailHtml).toContain("Local · macOS")
  expect(detailHtml).toContain("gemini-helium")

  const dockHtml = renderToString(() => (
    <RunningOpsDock
      data={() => data}
      projects={projects}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectTask={() => {}}
      onSelectShell={() => {}}
      onOpenTeam={() => {}}
      onOpenProjects={() => {}}
    />
  ))
  expect(dockHtml).toContain("team-ops__scenery")
  expect(dockHtml).toContain("Running now")
  expect(dockHtml).toContain("2 active tasks")
})

test("an active device is not a machine filter, and incomplete inventory stays pageable", () => {
  const html = renderToString(() => <TeamOpsWorkspace mode="subagents" data={() => ({ ...data, next: "more", total: 3 })}
    currentSessionID="ses_root" activeMachineID="mac_a" now={() => 10_000} machines={machines} projects={projects}
    onOpen={() => {}} onCancel={noopOutcome} onKillShell={noopOutcome} onLoadOlder={async () => {}}
    onBackToWorkspace={() => {}} onViewShell={async () => { throw new Error("unexpected output read") }} />)
  expect(html).toContain("Completed audit")
  expect(html).toContain("All machines")
  expect(html).toContain("Load older")
  expect(html).toContain("00:09")
})

test("a shell read failure preserves the last confirmed output and names its owner and execution", () => {
  const html = renderToString(() => <ShellOutputView shell={shells[0]!} ownerLabel="explorer" sessionName="Audit runtime boundaries" now={() => 10_000}
    output={{ loading: false, hasLoaded: true, text: "committed bytes", error: "Machine disconnected", truncated: false }}
    onBack={() => {}} onOpenOwner={() => {}} onLoadMore={() => {}} onRetry={() => {}} onStop={() => {}} onRemove={() => {}} />)
  expect(html).toContain("committed bytes")
  expect(html).toContain("Retry output")
  expect(html).toContain("Machine disconnected")
  expect(html).toContain("Audit runtime boundaries")
  expect(html).toContain("sh_arch")
})

test("Running includes direct navigation to the agent and the owning shell, not a static command", () => {
  const html = renderTeamOps({ opsView: "running" })
  expect(html).toContain("Elapsed")
  expect(html).toContain("Inspect cargo test -p ycoding-desktop")
  expect(html).toContain("View team")
  expect(html).not.toContain("team-ops__scenery")
})

const renderSelection = (currentSessionID: string, inventory: TeamPanelData, connected = true) => renderToString(() =>
  <TeamOpsWorkspace mode="team" initialDetail={{ kind: "agent", id: "ses_arch" }} leadName="Coordinator"
    data={() => inventory} currentSessionID={currentSessionID} connected={connected} now={() => 10_000}
    projects={projects} machines={machines} onOpen={() => {}} onBackToWorkspace={() => {}} onCancel={noopOutcome}
    onKillShell={noopOutcome} onViewShell={async () => { throw new Error("Rendering must not fetch") }} />)

test("a pending family change cannot display another root's agent or accept actions for its shell", () => {
  const stale = renderSelection("ses_unrelated", data)
  expect(stale).not.toContain("Audit runtime boundaries")
  expect(stale).not.toContain("sh_arch")
  const child = renderSelection("ses_arch", data)
  expect(child).toContain("Audit runtime boundaries")
  expect(child).toContain("Open session")
})

test("offline team retains confirmed process metadata but has no enabled stop or restart control", () => {
  const html = renderSelection("ses_root", data, false)
  expect(html).toContain("data-shell-id")
  const actions = html.match(/<button[^>]*aria-label="(?:Stop|Restart) [^>]+>/g) ?? []
  expect(actions.length).toBeGreaterThan(0)
  expect(actions.filter(tag => !tag.includes("disabled"))).toEqual([])
  expect(html).toContain("Reconnect")
})

test("team shows the unfiltered authoritative active count and the selected agent's process, not an unrelated PID", () => {
  const html = renderSelection("ses_root", { ...data, activeTotal: 11, total: 20, next: "older" })
  expect(html).toContain("11 active subagents")
  const detail = html.slice(html.indexOf('data-detail="agent"'))
  expect(detail).toContain("PID 4242")
  expect(detail).not.toContain("PID 9001")
  expect(detail).toContain("Coordinator")
})

test("a disappeared shell cannot claim a stale running state from a previous output page", () => {
  const html = renderToString(() => <ShellOutputView shell={shells[0]!} ownerLabel="explorer" sessionName="Audit runtime boundaries" now={() => 10_000} missing
    output={{ loading: false, hasLoaded: true, status: "running", text: "last capture", truncated: false }}
    onBack={() => {}} onOpenOwner={() => {}} onLoadMore={() => {}} onRetry={() => {}} onStop={() => {}} onRemove={() => {}} />)
  expect(html).toContain("last capture")
  expect(html).toContain("Exit unconfirmed")
  expect(html).not.toContain(">Stop</button>")
})

test("the device that supplied a direct child fills missing host facts without replacing another recorded host", () => {
  const unlabelled = { ...tasks[0]!, machineID: undefined, machineName: undefined }
  const html = renderToString(() => <TeamOpsWorkspace mode="subagents" data={() => ({ ...data, tasks: [unlabelled, tasks[1]!] })}
    currentSessionID="ses_root" activeMachineID="mac_a" machines={machines} projects={projects} now={() => 10_000}
    onOpen={() => {}} onCancel={noopOutcome} onKillShell={noopOutcome} onBackToWorkspace={() => {}}
    onViewShell={async () => { throw new Error("Rendering must not read") }} />)
  expect(html).toContain("ycoding / MacBook Pro")
  expect(html).toContain("design-lab / Studio PC")
})

test("Screen 08 Team tree groups repeated otherShells under one owner heading and renders child expansion controls", () => {
  const otherA = { ...shells[0]!, id: "sh_btw_1", ownerID: "ses_btw", command: "echo one" }
  const otherB = { ...shells[0]!, id: "sh_btw_2", ownerID: "ses_btw", command: "echo two" }
  const html = renderToString(() => (
    <TeamTreeOpsView
      data={() => ({
        ...data,
        sideChats: [{ id: "ses_btw", title: "Side note", updatedAt: 5_000 }],
        shells: [...shells, otherA, otherB],
      })}
      projects={projects}
      machines={machines}
      filters={defaultOpsFilters}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectTask={() => {}}
      onSelectShell={() => {}}
      onToggleTask={() => {}}
      onToggleShell={() => {}}
      onFilterChange={() => {}}
      onClearFilters={() => {}}
      machineMenuOpen={false}
      onMachineMenuOpenChange={() => {}}
    />
  ))
  expect((html.match(/data-owner-id="ses_btw"/g) ?? []).length).toBe(1)
  expect(html).toContain("echo one")
  expect(html).toContain("echo two")
  expect(html).toContain('data-control="toggle-children"')
  expect(html).toContain('aria-expanded="true"')
  expect(html).toContain("team-ops__children")
})

test("Screen 08 Team tree keeps authoritative activeTotal when removedTaskIDs only contains a stale restarted execution", () => {
  const restarted = { ...tasks[0]!, startedAt: 9_000 }
  const archive = {
    ...createEmptyArchiveState(),
    removedTaskIDs: new Set([tasks[0]!.sessionID]),
    undoStack: [{
      label: "old run",
      taskIDs: [tasks[0]!.sessionID],
      shellIDs: [],
      executions: [JSON.stringify([tasks[0]!.machineID, tasks[0]!.parentID, tasks[0]!.sessionID, tasks[0]!.startedAt])],
    }],
  }
  const html = renderToString(() => (
    <TeamTreeOpsView
      data={() => ({ ...data, tasks: [restarted, tasks[1]!], activeTotal: 7, total: 12, next: "more" })}
      projects={projects}
      machines={machines}
      filters={defaultOpsFilters}
      archive={archive}
      now={() => 10_000}
      onSelectTask={() => {}}
      onSelectShell={() => {}}
      onToggleTask={() => {}}
      onToggleShell={() => {}}
      onFilterChange={() => {}}
      onClearFilters={() => {}}
      machineMenuOpen={false}
      onMachineMenuOpenChange={() => {}}
    />
  ))
  expect(html).toContain("7 active subagents")
})

test("Screen 09 and 10 avoid false empty states while loading and omit Clear filters when unfiltered", () => {
  const loadingShells = renderToString(() => (
    <ShellsOpsView
      data={() => ({ ...data, shells: [], shellStatus: "loading" })}
      projects={projects}
      filters={defaultOpsFilters}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectShell={() => {}}
      onToggleShell={() => {}}
      onClearFilters={() => {}}
    />
  ))
  expect(loadingShells).not.toContain("No tasks match these filters.")
  expect(loadingShells).not.toContain("Clear filters")

  const emptyUnfilteredShells = renderToString(() => (
    <ShellsOpsView
      data={() => ({ ...data, shells: [], shellStatus: "ready" })}
      projects={projects}
      filters={defaultOpsFilters}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectShell={() => {}}
      onToggleShell={() => {}}
      onClearFilters={() => {}}
    />
  ))
  expect(emptyUnfilteredShells).toContain("No shells reported.")
  expect(emptyUnfilteredShells).not.toContain("Clear filters")

  const emptyFilteredSubagents = renderToString(() => (
    <SubagentsOpsView
      tasks={tasks}
      shells={shells}
      projects={projects}
      filters={{ ...defaultOpsFilters, machineID: "missing" }}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectTask={() => {}}
      onToggleTask={() => {}}
      onClearFilters={() => {}}
    />
  ))
  expect(emptyFilteredSubagents).toContain("No tasks match these filters.")
  expect(emptyFilteredSubagents).toContain("Clear filters")

  const emptyUnfilteredSubagents = renderToString(() => (
    <SubagentsOpsView
      tasks={[]}
      shells={[]}
      projects={projects}
      filters={defaultOpsFilters}
      archive={createEmptyArchiveState()}
      now={() => 10_000}
      onSelectTask={() => {}}
      onToggleTask={() => {}}
      onClearFilters={() => {}}
    />
  ))
  expect(emptyUnfilteredSubagents).toContain("No subagents reported.")
  expect(emptyUnfilteredSubagents).not.toContain("Clear filters")
})

test("Screen 12 ShellOutputView aligns avatar state, tone, and heading with effective status and command", () => {
  const html = renderToString(() => (
    <ShellOutputView
      shell={shells[0]!}
      ownerLabel="explorer" sessionName="Audit runtime boundaries"
      now={() => 10_000}
      missing
      output={{ loading: false, hasLoaded: true, command: "cargo test --locked", status: "timeout", text: "timed out", truncated: false }}
      onBack={() => {}}
      onOpenOwner={() => {}}
      onLoadMore={() => {}}
      onRetry={() => {}}
      onStop={() => {}}
      onRemove={() => {}}
    />
  ))
  expect(html).toContain('data-tone="danger"')
  expect(html).toContain('data-state="timeout"')
  expect(html).toContain("<h3>cargo test --locked</h3>")
})

test("team-ops.css matches v3 390px tree connector geometry and avoids float eyebrow", async () => {
  const css = await Bun.file(new URL("./team-ops.css", import.meta.url)).text()
  expect(css).toContain("@container (max-width: 390px)")
  expect(css).toContain("inset-block-start: 29px")
  expect(css).toContain("block-size: 44px")
  expect(css).toContain("margin-inline-start: 27px")
  expect(css).not.toContain("float: inline-end")
  expect(css).toContain(".team-ops__expand")
  expect(css).toContain(".team-ops__other-owners")
})

test("TeamOpsWorkspace subagents mode does not show loading/error and empty state simultaneously", () => {
  for (const status of ["loading", "error", "unsupported"] as const) {
    const html = renderToString(() => (
      <TeamOpsWorkspace
        mode="subagents"
        data={() => ({ ...data, status, tasks: [] })}
        currentSessionID="ses_root"
        now={() => 10_000}
        projects={projects}
        machines={machines}
        onOpen={() => {}}
        onBackToWorkspace={() => {}}
        onCancel={noopOutcome}
        onKillShell={noopOutcome}
        onViewShell={async () => ({ text: "", cursor: 0, size: 0, truncated: false })}
      />
    ))
    expect(html).not.toContain("No subagents reported.")
    expect(html).not.toContain("No tasks match these filters.")
  }
})

test("Agent detail says Starting and holds Restart while the restart is in flight", () => {
  const html = renderToString(() => (
    <AgentDetailView task={{ ...tasks[0]!, state: "cancelled" }} rootID="ses_root" linkedShells={[]} projects={projects} machines={machines} now={() => 10_000}
      canMessage={false} canResume restarting onBack={() => {}} onOpenSession={() => {}} onSelectShell={() => {}} onStop={async () => ({ status: "ok" })}
      onRestart={async () => ({ status: "ok" })} onRemove={() => {}} />
  ))
  const button = html.match(/<button[^>]*aria-busy="true"[^>]*>.*?<\/button>/)?.[0] ?? ""
  expect(button).toContain("Starting…")
  expect(button).toContain("disabled")
})

test("an agent detail keeps its Location, Branch and Model rows when the machine reports none", () => {
  const bare = { ...tasks[0]!, branch: undefined, modelLabel: undefined, directory: undefined, projectID: undefined }
  const html = renderToString(() => <TeamOpsWorkspace mode="subagents" initialDetail={{ kind: "agent", id: "ses_arch" }}
    data={() => ({ ...data, tasks: [bare], shells: [] })} currentSessionID="ses_root" now={() => 10_000}
    projects={[]} machines={[]} onOpen={() => {}} onCancel={noopOutcome} onKillShell={noopOutcome} onBackToWorkspace={() => {}}
    onViewShell={async () => { throw new Error("Rendering must not read") }} />)
  for (const label of ["Location", "Branch", "Model"]) expect(html).toMatch(new RegExp(`<dt[^>]*>${label}</dt><dd[^>]*>Not reported by this machine</dd>`))
})

const renderShellDetail = (shell: TeamShell) => {
  const html = renderToString(() =>
    <TeamOpsWorkspace mode="team" initialDetail={{ kind: "shell", id: shell.id }}
      data={() => ({ ...data, shells: [shell] })} currentSessionID="ses_root" connected now={() => 10_000}
      projects={projects} machines={machines} onOpen={() => {}} onBackToWorkspace={() => {}} onCancel={noopOutcome}
      onKillShell={noopOutcome} onViewShell={async () => { throw new Error("Rendering must not fetch") }} />)
  return html.slice(html.indexOf('data-detail="shell"')).replace(/<!--[^>]*-->/g, "")
}

test("a shell detail names its Session and never shows its ID or an unnamed Session's timestamp", () => {
  const unnamed = renderShellDetail({ ...shells[1]!, ownerTitle: "New session - 2026-12-26T00:36:25.441Z" })
  expect(unnamed).toMatch(/team-ops__detail-desc[^>]*>New session</)
  expect(unnamed).toMatch(/Session<\/dt><dd[^>]*><button[^>]*>New session</)
  expect(unnamed).not.toContain("2026-12-26T00:36:25")
  expect(unnamed).not.toContain(">ses_root<")
  const named = renderShellDetail({ ...shells[1]!, ownerTitle: "Ship the release" })
  expect(named).toMatch(/Session<\/dt><dd[^>]*><button[^>]*>Ship the release</)
  const owned = renderShellDetail(shells[0]!)
  expect(owned).toMatch(/Session<\/dt><dd[^>]*><button[^>]*>Audit runtime boundaries</)
  expect(owned).not.toContain(">ses_arch<")
})

test("the selected shell uses its own working location and never borrows a branch from a different machine or directory", () => {
  const other = renderShellDetail({ ...shells[0]!, cwd: "/work/shell" })
  expect(other).toMatch(/<dt>Directory<\/dt><dd[^>]*>\/work\/shell<\/dd>/)
  expect(other.match(/>\/work\/shell</g)).toHaveLength(1)
  expect(other).toContain("<dt>Branch</dt><dd>Not reported by this machine</dd>")
  const remote = renderShellDetail({ ...shells[0]!, machineID: "win_b" })
  expect(remote).toContain("<dt>Branch</dt><dd>Not reported by this machine</dd>")
  expect(renderShellDetail(shells[0]!)).toContain("<dt>Branch</dt><dd>main</dd>")
  expect(renderShellDetail({ ...shells[0]!, cwd: undefined })).toContain("<dt>Directory</dt><dd>Not reported by this machine</dd>")
})

test("the inspected worktree is readable once without repeating a long private folder above output", () => {
  const directory = "/Users/dev/data/tasks/long-shared-prefix/private-worker/machine/Screen review"
  const shell = renderShellDetail({ ...shells[0]!, cwd: directory })
  const agent = renderSelection("ses_root", { ...data, tasks: [{ ...tasks[0]!, directory }] })
  for (const html of [agent, shell]) {
    expect(html.match(/>\/Users\/…\/machine\/Screen review</g)).toHaveLength(1)
    expect(html).toContain(`title="${directory}"`)
    expect(html).toContain(`aria-label="${directory}"`)
    expect(html).not.toContain(`>${directory}<`)
  }
})
