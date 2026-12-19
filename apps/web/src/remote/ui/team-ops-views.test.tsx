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

test("Screen 10 Shells view shows command, cwd, host, PID, exit status and empty vs unavailable states", () => {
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
  expect(html).toContain("PID 4242")
  expect(html).toContain("Exit 0")
  expect(html).toContain("MacBook Pro")
  expect(html).toContain("~/Code/ycoding")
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
      ownerLabel="Main session"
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
      ownerLabel="explorer · Audit runtime boundaries"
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
      ownerLabel="explorer · Audit runtime boundaries"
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
  expect(shellsHtml).toContain("PID 4242")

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
