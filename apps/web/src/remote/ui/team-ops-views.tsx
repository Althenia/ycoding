import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import {
  formatElapsed,
  isActiveSubagent,
  shellOwnerLabel,
  type TeamActionOutcome,
  type TeamPanelData,
  type TeamShell,
  type TeamSubagent,
} from "./team-model"
import {
  buildTeamTree,
  filterShells,
  filterSubagents,
  isShellRunning,
  isTaskRunning,
  machineNameOf,
  opsActivityCounts,
  projectNameOf,
  shellOutputNotice,
  shellPidMatches,
  type OpsArchiveState,
  type OpsFilters,
  type OpsMachineRef,
  type OpsProjectRef,
  type OpsStateFilter,
  type TeamTreeNode,
} from "./team-ops"
import "./team-ops.css"

function avatarTone(state: string): "danger" | "warning" | undefined {
  if (state === "failed" || state === "lost" || state === "timeout" || state === "memory-limit") return "danger"
  if (state === "waiting") return "warning"
  return undefined
}

function stateOptionLabel(state: OpsStateFilter): string {
  if (state === "running") return "Running"
  if (state === "stopped") return "Stopped"
  return "All states"
}

function useMenuDismiss(open: () => boolean, container: () => HTMLElement | undefined, onClose: () => void) {
  createEffect(() => {
    if (!open() || typeof document === "undefined") return
    const onPointerDown = (event: PointerEvent) => {
      const node = container()
      if (node && event.target instanceof Node && !node.contains(event.target)) onClose()
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.stopPropagation(); onClose() }
    }
    document.addEventListener("pointerdown", onPointerDown, true)
    document.addEventListener("keydown", onKeyDown, true)
    onCleanup(() => {
      document.removeEventListener("pointerdown", onPointerDown, true)
      document.removeEventListener("keydown", onKeyDown, true)
    })
  })
}

function FilterMenuButton(props: {
  readonly control: string
  readonly icon: IconName
  readonly label: string
  readonly menuLabel: string
  readonly open: boolean
  readonly onToggle: () => void
  readonly onClose: () => void
  readonly children: JSX.Element
}): JSX.Element {
  let root: HTMLDivElement | undefined
  useMenuDismiss(() => props.open, () => root, props.onClose)
  return <div ref={root} class="team-ops__filter-group" data-control={props.control}>
    <button type="button" class="team-ops__filter-btn" aria-haspopup="menu" aria-expanded={props.open} onClick={props.onToggle}>
      <Icon name={props.icon} size={14} />
      <span>{props.label}</span>
      <Icon name="chevron-down" size={14} />
    </button>
    <Show when={props.open}>
      <div class="team-ops__menu" role="menu" aria-label={props.menuLabel}>{props.children}</div>
    </Show>
  </div>
}

export function MachineFilterMenu(props: {
  readonly machines: readonly OpsMachineRef[]
  readonly selectedMachineID: string | undefined
  readonly open: boolean
  readonly onToggle: () => void
  readonly onSelect: (machineID: string | undefined) => void
}): JSX.Element {
  const currentLabel = () => props.selectedMachineID === undefined
    ? "All machines"
    : machineNameOf(props.machines, props.selectedMachineID) ?? props.selectedMachineID
  return <FilterMenuButton
    control="machine-filter"
    icon="laptop"
    label={currentLabel()}
    menuLabel="Machine filter"
    open={props.open}
    onToggle={props.onToggle}
    onClose={() => { if (props.open) props.onToggle() }}
  >
    <button type="button" role="menuitemradio" class="team-ops__menu-item" aria-checked={props.selectedMachineID === undefined} onClick={() => props.onSelect(undefined)}>
      <span>All machines</span>
    </button>
    <For each={props.machines}>{(machine) => <button type="button" role="menuitemradio" class="team-ops__menu-item" aria-checked={props.selectedMachineID === machine.id} onClick={() => props.onSelect(machine.id)}>
      <span>{machine.name}</span>
      <Show when={machine.location}>{(loc) => <span class="team-ops__menu-meta">{loc()}</span>}</Show>
    </button>}</For>
  </FilterMenuButton>
}

export function OpsFilterBar(props: {
  readonly projects: readonly OpsProjectRef[]
  readonly machines: readonly OpsMachineRef[]
  readonly filters: OpsFilters
  readonly showState?: boolean
  readonly machineMenuOpen: boolean
  readonly onFilterChange: (next: OpsFilters) => void
  readonly onMachineMenuOpenChange: (open: boolean) => void
}): JSX.Element {
  const [projectOpen, setProjectOpen] = createSignal(false)
  const [stateOpen, setStateOpen] = createSignal(false)
  const currentProjectLabel = () => props.filters.projectID === undefined
    ? "All projects"
    : projectNameOf(props.projects, props.filters.projectID) ?? props.filters.projectID
  return <div class="team-ops__filters" role="group" aria-label="Operations filters">
    <FilterMenuButton
      control="project-filter"
      icon="folder"
      label={currentProjectLabel()}
      menuLabel="Project filter"
      open={projectOpen()}
      onToggle={() => { setProjectOpen((value) => !value); setStateOpen(false); props.onMachineMenuOpenChange(false) }}
      onClose={() => setProjectOpen(false)}
    >
      <button type="button" role="menuitemradio" class="team-ops__menu-item" aria-checked={props.filters.projectID === undefined} onClick={() => { props.onFilterChange({ ...props.filters, projectID: undefined }); setProjectOpen(false) }}>
        <span>All projects</span>
      </button>
      <For each={props.projects}>{(project) => <button type="button" role="menuitemradio" class="team-ops__menu-item" aria-checked={props.filters.projectID === project.id} onClick={() => { props.onFilterChange({ ...props.filters, projectID: project.id }); setProjectOpen(false) }}>
        <span>{project.name}</span>
        <Show when={project.branch}>{(branch) => <span class="team-ops__menu-meta">{branch()}</span>}</Show>
      </button>}</For>
    </FilterMenuButton>
    <MachineFilterMenu
      machines={props.machines}
      selectedMachineID={props.filters.machineID}
      open={props.machineMenuOpen}
      onToggle={() => { setProjectOpen(false); setStateOpen(false); props.onMachineMenuOpenChange(!props.machineMenuOpen) }}
      onSelect={(machineID) => {
        props.onFilterChange({ ...props.filters, machineID })
        props.onMachineMenuOpenChange(false)
      }}
    />
    <Show when={props.showState}>
      <FilterMenuButton
        control="state-filter"
        icon="list"
        label={stateOptionLabel(props.filters.state)}
        menuLabel="State filter"
        open={stateOpen()}
        onToggle={() => { setStateOpen((value) => !value); setProjectOpen(false); props.onMachineMenuOpenChange(false) }}
        onClose={() => setStateOpen(false)}
      >
        <For each={["all", "running", "stopped"] as const}>{(state) => <button type="button" role="menuitemradio" class="team-ops__menu-item" aria-checked={props.filters.state === state} onClick={() => { props.onFilterChange({ ...props.filters, state }); setStateOpen(false) }}>
          <span>{stateOptionLabel(state)}</span>
        </button>}</For>
      </FilterMenuButton>
    </Show>
  </div>
}

export function OpsUndoBar(props: { readonly label: string; readonly onUndo: () => void }): JSX.Element {
  return <div class="team-ops__undo" role="status">
    <button type="button" class="team-view__button" data-action="undo-remove" onClick={props.onUndo}>
      <Icon name="undo" size={14} />
      <span>Restore {props.label}</span>
    </button>
  </div>
}

export function OpsTaskRow(props: {
  readonly task: TeamSubagent
  readonly contextOnly?: boolean
  readonly selected?: boolean
  readonly compact?: boolean
  readonly projects: readonly OpsProjectRef[]
  readonly now: () => number
  readonly onSelect: (id: string) => void
  readonly onToggle?: (id: string, running: boolean) => void
}): JSX.Element {
  const state = () => props.task.state
  const running = () => isTaskRunning(props.task)
  const meta = () => [
    projectNameOf(props.projects, props.task.projectID),
    props.task.machineName ?? props.task.machineID,
  ].filter((part): part is string => Boolean(part)).join(" / ")
  const codeLine = () => [
    props.task.branch,
    props.task.modelLabel,
    props.task.contextTotal !== undefined && props.task.contextLimit
      ? `${Math.round((props.task.contextTotal / props.task.contextLimit) * 100)}% ctx`
      : undefined,
  ].filter((part): part is string => Boolean(part)).join(" · ")
  return <div class="team-ops__row" data-task-id={props.task.sessionID} data-context={props.contextOnly ? "true" : undefined} data-selected={props.selected ? "true" : undefined}>
    <button type="button" class="team-ops__hit" aria-label={`Inspect ${props.task.description}`} onClick={() => props.onSelect(props.task.sessionID)}>
      <span class="team-ops__avatar" data-kind="agent" data-tone={avatarTone(state())} aria-hidden="true">
        <Icon name="team" size={18} />
        <i class="team-ops__avatar-dot" data-state={state()} data-running={running() ? "true" : undefined} />
      </span>
      <span class="team-ops__title">
        <span class="team-ops__title-line">
          <strong>{props.task.agent ?? "Subagent"}</strong>
          <span class="team-ops__desc">{props.task.description}</span>
        </span>
        <Show when={meta()}>{(line) => <small>{line()}</small>}</Show>
        <Show when={!props.compact && (codeLine() || props.task.directory)}>
          <code>{codeLine() || props.task.directory}</code>
        </Show>
      </span>
      <span class="team-ops__age">
        {running() ? formatElapsed(props.task.startedAt, props.now()) : state()}
        <Show when={props.compact}><Icon name="chevron-right" size={14} /></Show>
      </span>
    </button>
    <Show when={props.onToggle && !props.contextOnly && !props.compact}>
      <button type="button" class="team-view__icon" classList={{ "team-view__icon--danger": running() }} aria-label={`${running() ? "Stop" : "Restart"} ${props.task.description}`}
        onClick={() => props.onToggle?.(props.task.sessionID, running())}>
        <Icon name={running() ? "stop" : "play"} size={14} />
      </button>
    </Show>
  </div>
}

export function OpsShellRow(props: {
  readonly shell: TeamShell
  readonly ownerLabel: string
  readonly selected?: boolean
  readonly compact?: boolean
  readonly projects: readonly OpsProjectRef[]
  readonly now: () => number
  readonly onSelect: (id: string) => void
  readonly onToggle?: (id: string, running: boolean) => void
}): JSX.Element {
  const status = () => props.shell.status
  const running = () => isShellRunning(props.shell)
  const details = () => [
    projectNameOf(props.projects, props.shell.projectID),
    props.shell.machineName ?? props.shell.machineID,
    props.ownerLabel,
  ].filter((part): part is string => Boolean(part)).join(" / ")
  const codeLine = () => [
    props.shell.cwd,
    props.shell.pid !== undefined ? `PID ${props.shell.pid}` : undefined,
    props.shell.exit !== undefined ? `Exit ${props.shell.exit}` : undefined,
  ].filter((part): part is string => Boolean(part)).join(" · ")
  return <div class="team-ops__row" data-shell-id={props.shell.id} data-selected={props.selected ? "true" : undefined}>
    <button type="button" class="team-ops__hit" aria-label={`Inspect ${props.shell.command}`} onClick={() => props.onSelect(props.shell.id)}>
      <span class="team-ops__avatar" data-kind="shell" data-tone={avatarTone(status())} aria-hidden="true">
        <Icon name="terminal" size={18} />
        <i class="team-ops__avatar-dot" data-state={status()} data-running={running() ? "true" : undefined} />
      </span>
      <span class="team-ops__title">
        <span class="team-ops__title-line">
          <strong>{props.shell.command}</strong>
        </span>
        <small>{details()}</small>
        <Show when={!props.compact && codeLine()}><code>{codeLine()}</code></Show>
      </span>
      <span class="team-ops__age">
        {running() ? formatElapsed(props.shell.startedAt, props.now()) : status()}
        <Show when={props.compact}><Icon name="chevron-right" size={14} /></Show>
      </span>
    </button>
    <Show when={props.onToggle && !props.compact}>
      <button type="button" class="team-view__icon" classList={{ "team-view__icon--danger": running() }} aria-label={`${running() ? "Stop" : "Restart"} ${props.shell.command}`}
        onClick={() => props.onToggle?.(props.shell.id, running())}>
        <Icon name={running() ? "stop" : "play"} size={14} />
      </button>
    </Show>
  </div>
}

function TreeNodeView(props: {
  readonly node: TeamTreeNode
  readonly data: () => TeamPanelData
  readonly projects: readonly OpsProjectRef[]
  readonly selectedID?: string
  readonly now: () => number
  readonly onSelectTask: (id: string) => void
  readonly onSelectShell: (id: string) => void
  readonly onToggleTask: (id: string, running: boolean) => void
  readonly onToggleShell: (id: string, running: boolean) => void
  readonly nested?: boolean
}): JSX.Element {
  return <div class={props.nested ? "team-ops__child-node" : "team-ops__tree-node"}>
    <OpsTaskRow task={props.node.task} contextOnly={props.node.contextOnly} selected={props.selectedID === props.node.task.sessionID} projects={props.projects} now={props.now} onSelect={props.onSelectTask} onToggle={props.onToggleTask} />
    <For each={props.node.shells}>{(shell) => <div class="team-ops__child-node">
      <OpsShellRow shell={shell} ownerLabel={shellOwnerLabel(shell, props.data())} selected={props.selectedID === shell.id} projects={props.projects} now={props.now} onSelect={props.onSelectShell} onToggle={props.onToggleShell} />
    </div>}</For>
    <For each={props.node.children}>{(child) => <TreeNodeView node={child} data={props.data} projects={props.projects} selectedID={props.selectedID} now={props.now} onSelectTask={props.onSelectTask} onSelectShell={props.onSelectShell} onToggleTask={props.onToggleTask} onToggleShell={props.onToggleShell} nested />}</For>
  </div>
}

export function TeamTreeOpsView(props: {
  readonly data: () => TeamPanelData
  readonly projects: readonly OpsProjectRef[]
  readonly machines: readonly OpsMachineRef[]
  readonly filters: OpsFilters
  readonly archive: OpsArchiveState
  readonly selectedID?: string
  readonly now: () => number
  readonly machineMenuOpen: boolean
  readonly onFilterChange: (next: OpsFilters) => void
  readonly onMachineMenuOpenChange: (open: boolean) => void
  readonly onClearFilters: () => void
  readonly onSelectTask: (id: string) => void
  readonly onSelectShell: (id: string) => void
  readonly onToggleTask: (id: string, running: boolean) => void
  readonly onToggleShell: (id: string, running: boolean) => void
}): JSX.Element {
  const tree = createMemo(() => buildTeamTree({
    rootID: props.data().rootID,
    tasks: props.data().tasks,
    shells: props.data().shells,
    filters: props.filters,
    archive: props.archive,
  }))
  const counts = createMemo(() => opsActivityCounts(props.data().tasks, props.data().shells, props.filters, props.archive))
  const empty = () => tree().nodes.length === 0 && tree().rootShells.length === 0
  return <div class="team-ops" data-ops-view="team">
    <OpsFilterBar projects={props.projects} machines={props.machines} filters={props.filters} machineMenuOpen={props.machineMenuOpen} onFilterChange={props.onFilterChange} onMachineMenuOpenChange={props.onMachineMenuOpenChange} />
    <section class="team-ops__card" aria-label="Team hierarchy">
      <div class="team-ops__lead">
        <div class="team-ops__lead-id">
          <span class="team-ops__lead-mark" aria-hidden="true"><Icon name="team" size={20} /></span>
          <div>
            <h2>Team lead</h2>
            <small>{counts().activeTasks} active subagent{counts().activeTasks === 1 ? "" : "s"} · {counts().runningShells} shell{counts().runningShells === 1 ? "" : "s"}</small>
          </div>
        </div>
        <small>{props.data().rootID}</small>
      </div>
      <Show when={!empty()} fallback={<div class="team-ops__empty" role="status">
        <span>No tasks match these filters.</span>
        <button type="button" class="team-view__button" onClick={props.onClearFilters}>Clear filters</button>
      </div>}>
        <div class="team-ops__tree">
          <For each={tree().nodes}>{(node) => <TreeNodeView node={node} data={props.data} projects={props.projects} selectedID={props.selectedID} now={props.now} onSelectTask={props.onSelectTask} onSelectShell={props.onSelectShell} onToggleTask={props.onToggleTask} onToggleShell={props.onToggleShell} />}</For>
          <For each={tree().rootShells}>{(shell) => <div class="team-ops__tree-node">
            <OpsShellRow shell={shell} ownerLabel={shellOwnerLabel(shell, props.data())} selected={props.selectedID === shell.id} projects={props.projects} now={props.now} onSelect={props.onSelectShell} onToggle={props.onToggleShell} />
          </div>}</For>
        </div>
      </Show>
    </section>
  </div>
}

export function SubagentsOpsView(props: {
  readonly tasks: readonly TeamSubagent[]
  readonly shells: readonly TeamShell[]
  readonly projects: readonly OpsProjectRef[]
  readonly filters: OpsFilters
  readonly archive: OpsArchiveState
  readonly selectedID?: string
  readonly now: () => number
  readonly onSelectTask: (id: string) => void
  readonly onToggleTask: (id: string, running: boolean) => void
  readonly onClearFilters: () => void
}): JSX.Element {
  const rows = createMemo(() => filterSubagents(props.tasks, props.filters, props.archive))
  return <section class="team-ops__card" data-ops-view="subagents" aria-label="Filtered subagents">
    <Show when={rows().length > 0} fallback={<div class="team-ops__empty" role="status">
      <span>No tasks match these filters.</span>
      <button type="button" class="team-view__button" onClick={props.onClearFilters}>Clear filters</button>
    </div>}>
      <For each={rows()}>{(task) => <OpsTaskRow task={task} selected={props.selectedID === task.sessionID} projects={props.projects} now={props.now} onSelect={props.onSelectTask} onToggle={props.onToggleTask} />}</For>
    </Show>
  </section>
}

export function ShellsOpsView(props: {
  readonly data: () => TeamPanelData
  readonly projects: readonly OpsProjectRef[]
  readonly filters: OpsFilters
  readonly archive: OpsArchiveState
  readonly selectedID?: string
  readonly now: () => number
  readonly onSelectShell: (id: string) => void
  readonly onToggleShell: (id: string, running: boolean) => void
  readonly onClearFilters: () => void
}): JSX.Element {
  const rows = createMemo(() => filterShells(props.data().shells, props.filters, props.archive))
  return <section class="team-ops__card" data-ops-view="shells" aria-label="Filtered shells">
    <Show when={rows().length > 0} fallback={<div class="team-ops__empty" role="status">
      <span>No tasks match these filters.</span>
      <button type="button" class="team-view__button" onClick={props.onClearFilters}>Clear filters</button>
    </div>}>
      <For each={rows()}>{(shell) => <OpsShellRow shell={shell} ownerLabel={shellOwnerLabel(shell, props.data())} selected={props.selectedID === shell.id} projects={props.projects} now={props.now} onSelect={props.onSelectShell} onToggle={props.onToggleShell} />}</For>
    </Show>
  </section>
}

export function AgentDetailView(props: {
  readonly task: TeamSubagent
  readonly rootID: string
  readonly linkedShells: readonly TeamShell[]
  readonly projects: readonly OpsProjectRef[]
  readonly machines: readonly OpsMachineRef[]
  readonly now: () => number
  readonly canMessage: boolean
  readonly canResume: boolean
  readonly failureMessage?: string
  readonly outputText?: string
  readonly onBack: () => void
  readonly onOpenSession: (sessionID: string) => void
  readonly onOpenProject?: (projectID: string) => void
  readonly onSelectShell: (shellID: string) => void
  readonly onSteer?: (text: string) => Promise<TeamActionOutcome>
  readonly onStop: () => Promise<TeamActionOutcome>
  readonly onRestart?: () => Promise<TeamActionOutcome>
  readonly onRemove: () => void
}): JSX.Element {
  const [draft, setDraft] = createSignal("")
  const [status, setStatus] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const running = () => isActiveSubagent(props.task.state)
  const machineLocation = () => props.machines.find((machine) => machine.id === props.task.machineID)?.location
  const submitSteer = (event: SubmitEvent) => {
    event.preventDefault()
    const text = draft().trim()
    if (!text || !running() || !props.onSteer || busy()) return
    setBusy(true)
    setStatus(undefined)
    void props.onSteer(text).then((outcome) => {
      if (outcome.status === "ok") { setDraft(""); setStatus("Message sent.") }
      else setStatus(outcome.message)
    }).finally(() => setBusy(false))
  }
  return <section class="team-ops__detail" data-detail="agent" aria-label="Agent detail">
    <div class="team-ops__detail-head">
      <div class="team-ops__detail-identity">
        <span class="team-ops__avatar" data-kind="agent" data-tone={avatarTone(props.task.state)} aria-hidden="true">
          <Icon name="team" size={18} />
          <i class="team-ops__avatar-dot" data-state={props.task.state} data-running={running() ? "true" : undefined} />
        </span>
        <div>
          <span class="team-ops__eyebrow">Subagent</span>
          <h3>{props.task.agent ?? "Subagent"}</h3>
          <span class="team-ops__detail-meta" data-running={running() ? "true" : undefined}>
            {running() ? "Running" : props.task.state} · {formatElapsed(props.task.startedAt, running() ? props.now() : props.task.updatedAt)}
          </span>
        </div>
      </div>
      <button type="button" class="team-view__button" onClick={props.onBack}><Icon name="arrow-left" size={14} />Back</button>
    </div>
    <p class="team-ops__detail-desc">{props.task.description}</p>
    <Show when={props.failureMessage}>{(message) => <p class="team-view__error" role="alert">{message()}</p>}</Show>
    <Show when={status()}>{(message) => <p role="status">{message()}</p>}</Show>
    <div class="team-ops__ctrl">
      <Show when={running()} fallback={<Show when={props.canResume && props.onRestart}><button type="button" class="team-view__button team-view__button--primary" disabled={busy()} onClick={() => { setBusy(true); void props.onRestart?.().then((outcome) => { if (outcome.status !== "ok") setStatus(outcome.message) }).finally(() => setBusy(false)) }}><Icon name="play" size={14} />Restart</button></Show>}>
        <button type="button" class="team-view__button team-view__button--danger" disabled={busy()} onClick={() => { setBusy(true); void props.onStop().then((outcome) => { if (outcome.status !== "ok") setStatus(outcome.message) }).finally(() => setBusy(false)) }}><Icon name="stop" size={14} />Stop</button>
      </Show>
      <button type="button" class="team-view__button" onClick={() => props.onOpenSession(props.task.sessionID)}>Open session</button>
      <button type="button" class="team-view__button" onClick={props.onRemove}><Icon name="trash" size={14} />Remove</button>
    </div>
    <dl class="team-ops__info">
      <Show when={props.task.projectID}>{(pid) => <div class="team-ops__info-row"><dt>Project</dt><dd><button type="button" class="team-ops__inline-link" onClick={() => props.onOpenProject?.(pid())}>{projectNameOf(props.projects, pid())}</button></dd></div>}</Show>
      <div class="team-ops__info-row"><dt>Parent</dt><dd>{props.task.parentID === props.rootID ? "Team lead" : props.task.parentID}</dd></div>
      <div class="team-ops__info-row"><dt>Session</dt><dd>{props.task.sessionID}</dd></div>
      <Show when={props.task.machineID ?? props.task.machineName}><div class="team-ops__info-row"><dt>Machine</dt><dd>{machineNameOf(props.machines, props.task.machineID, props.task.machineName)}</dd></div></Show>
      <Show when={machineLocation()}>{(location) => <div class="team-ops__info-row"><dt>Location</dt><dd>{location()}</dd></div>}</Show>
      <Show when={props.task.directory}>{(dir) => <div class="team-ops__info-row"><dt>Directory</dt><dd>{dir()}</dd></div>}</Show>
      <Show when={props.task.branch}>{(branch) => <div class="team-ops__info-row"><dt>Branch</dt><dd>{branch()}</dd></div>}</Show>
      <Show when={props.task.modelLabel}>{(model) => <div class="team-ops__info-row"><dt>Model</dt><dd>{model()}</dd></div>}</Show>
    </dl>
    <Show when={props.linkedShells.length > 0}>
      <div>
        <span class="team-ops__eyebrow">Linked shell</span>
        <For each={props.linkedShells}>{(shell) => <OpsShellRow shell={shell} ownerLabel={props.task.agent ?? "Subagent"} compact projects={props.projects} now={props.now} onSelect={props.onSelectShell} />}</For>
      </div>
    </Show>
    <Show when={props.outputText}>{(text) => <div><span class="team-ops__eyebrow">Output</span><pre class="team-ops__logs" tabindex="0">{text()}</pre></div>}</Show>
    <Show when={props.canMessage && props.onSteer}>
      <form class="team-ops__steer" onSubmit={submitSteer}>
        <input type="text" aria-label={`Message ${props.task.description}`} placeholder={`Message ${props.task.description}…`} value={draft()} disabled={!running() || busy()} onInput={(event) => setDraft(event.currentTarget.value)} />
        <button type="submit" class="team-view__button team-view__button--primary" disabled={!running() || busy() || !draft().trim()}>Send</button>
      </form>
    </Show>
  </section>
}

export function ShellOutputView(props: {
  readonly shell: TeamShell
  readonly ownerLabel: string
  readonly projectName?: string
  readonly machineName?: string
  readonly machineLocation?: string
  readonly output: { readonly loading: boolean; readonly hasLoaded: boolean; readonly text: string; readonly error?: string; readonly truncated: boolean; readonly hasMore?: boolean }
  readonly now: () => number
  readonly onBack: () => void
  readonly onOpenOwner: () => void
  readonly onOpenProject?: () => void
  readonly onLoadMore: () => void
  readonly onRetry: () => void
  readonly onStop: () => void
  readonly onRestart?: (expectedPid: number | undefined) => void
  readonly onRemove: () => void
}): JSX.Element {
  let preRef: HTMLPreElement | undefined
  const notice = () => shellOutputNotice(props.output)
  const running = () => props.shell.status === "running"
  const pidGuardOK = (observedPid: number | undefined) => shellPidMatches(props.shell.pid, observedPid)
  const jumpToLatest = () => { if (preRef) preRef.scrollTop = preRef.scrollHeight }
  return <section class="team-ops__detail" data-detail="shell" aria-label="Shell output">
    <div class="team-ops__detail-head">
      <div class="team-ops__detail-identity">
        <span class="team-ops__avatar" data-kind="shell" data-tone={avatarTone(props.shell.status)} aria-hidden="true">
          <Icon name="terminal" size={18} />
          <i class="team-ops__avatar-dot" data-state={props.shell.status} data-running={running() ? "true" : undefined} />
        </span>
        <div>
          <span class="team-ops__eyebrow">Shell</span>
          <h3>{props.shell.command}</h3>
          <span class="team-ops__detail-meta" data-running={running() ? "true" : undefined}>
            {running() ? "Running" : props.shell.status} · {formatElapsed(props.shell.startedAt, props.shell.completedAt ?? props.now())}
          </span>
        </div>
      </div>
      <button type="button" class="team-view__button" onClick={props.onBack}><Icon name="arrow-left" size={14} />Back</button>
    </div>
    <div class="team-ops__ctrl">
      <Show when={running()} fallback={<Show when={props.onRestart}><button type="button" class="team-view__button team-view__button--primary" onClick={() => { if (pidGuardOK(props.shell.pid)) props.onRestart?.(props.shell.pid) }}><Icon name="play" size={14} />Restart</button></Show>}>
        <button type="button" class="team-view__button team-view__button--danger" onClick={props.onStop}><Icon name="stop" size={14} />Stop</button>
      </Show>
      <button type="button" class="team-view__button" onClick={props.onRemove}><Icon name="trash" size={14} />Remove</button>
      <button type="button" class="team-view__button" onClick={jumpToLatest}>Jump to latest</button>
    </div>
    <dl class="team-ops__info">
      <Show when={props.projectName}>{(name) => <div class="team-ops__info-row"><dt>Project</dt><dd><button type="button" class="team-ops__inline-link" onClick={props.onOpenProject}>{name()}</button></dd></div>}</Show>
      <div class="team-ops__info-row"><dt>Owner</dt><dd><button type="button" class="team-ops__inline-link" onClick={props.onOpenOwner}>{props.ownerLabel}</button></dd></div>
      <Show when={props.machineName}>{(name) => <div class="team-ops__info-row"><dt>Machine</dt><dd>{name()}</dd></div>}</Show>
      <Show when={props.machineLocation}>{(location) => <div class="team-ops__info-row"><dt>Location</dt><dd>{location()}</dd></div>}</Show>
      <Show when={props.shell.cwd}>{(cwd) => <div class="team-ops__info-row"><dt>Directory</dt><dd>{cwd()}</dd></div>}</Show>
      <Show when={props.shell.pid !== undefined}><div class="team-ops__info-row"><dt>Process</dt><dd>PID {props.shell.pid}</dd></div></Show>
      <Show when={props.shell.exit !== undefined}><div class="team-ops__info-row"><dt>Exit status</dt><dd>Exit {props.shell.exit}</dd></div></Show>
      <div class="team-ops__info-row"><dt>Duration</dt><dd>{formatElapsed(props.shell.startedAt, props.shell.completedAt ?? props.now())}</dd></div>
    </dl>
    <Show when={notice()} fallback={<pre ref={preRef} class="team-ops__logs" tabindex="0">{props.output.text}</pre>}>
      {(item) => <Show when={item().kind === "unavailable"} fallback={
        <Show when={item().kind === "idle"} fallback={<pre ref={preRef} class="team-ops__logs" role="status" tabindex="0">{item().message}</pre>}>
          <div role="status"><p class="team-view__note">{item().message}</p><button type="button" class="team-view__button" data-action="load-output" onClick={props.onRetry}>Load output</button></div>
        </Show>
      }>
        <div role="alert"><p class="team-view__error">{item().message}</p><button type="button" class="team-view__button" data-action="retry-output" onClick={props.onRetry}>Retry output</button></div>
      </Show>}
    </Show>
    <Show when={props.output.hasMore}><button type="button" class="team-view__button" disabled={props.output.loading} onClick={props.onLoadMore}>Load more output</button></Show>
    <Show when={props.output.truncated}><p class="team-view__note">Output was truncated on the device.</p></Show>
  </section>
}
