import { isSessionDirectoryPath } from "@ycoding-ai/remote"
import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import { formatElapsedClock } from "../meeting"
import { Icon, type IconName } from "../../ui/icon"
import {
  activityCounts,
  canCancelSubagent,
  shellExecution,
  taskExecution,
  taskStateLabel,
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
  groupShellsByOwner,
  hasActiveOpsFilters,
  isShellRunning,
  isTaskRunning,
  machineNameOf,
  opsActivityCounts,
  projectNameOf,
  shellOutputNotice,
  type OpsArchiveState,
  type OpsFilters,
  type OpsMachineRef,
  type OpsProjectRef,
  type OpsStateFilter,
  type TeamTreeNode,
} from "./team-ops"
import { KeyedRows } from "./keyed-rows"
import { middlePath } from "./middle-path"
import "./team-ops.css"

const elapsed = (start: number | undefined, end: number | undefined) => start === undefined || end === undefined ? "—" : formatElapsedClock(end - start)

function AgentGlyph() {
  return <svg class="team-ops__agent" width="23" height="23" viewBox="0 0 12 12" shape-rendering="crispEdges" fill="currentColor" fill-rule="evenodd" aria-hidden="true">
    <path d="M5 1h2v2h3v2h1v5H9v1H3v-1H1V5h1V3h3zM5 8h2v1H5zM3 5h2v2H3zM7 5h2v2H7z" />
    <path d="M3 1h2v2h2V1h2v2h1v1h1v5H9v2H7V9H5v2H3V9H1V4h1V3h1zM3 5h2v2H3zM7 5h2v2H7z" />
    <path d="M1 1h2v2h6V1h2v4h1v4h-2v1H8v1H4v-1H2V9H0V5h1zM3 5h2v2H3zM7 5h2v2H7z" />
  </svg>
}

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
  const toggle = () => root?.querySelector<HTMLButtonElement>(".team-ops__filter-btn")
  const close = () => {
    props.onClose()
    toggle()?.focus({ preventScroll: true })
  }
  const keys = (event: KeyboardEvent) => {
    if (event.key === "Escape" && props.open) {
      event.preventDefault()
      event.stopPropagation()
      close()
      return
    }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return
    event.preventDefault()
    if (!props.open) {
      props.onToggle()
      return
    }
    const items = Array.from(root?.querySelectorAll<HTMLButtonElement>("[role=menuitemradio]") ?? [])
    const index = items.findIndex(item => item === document.activeElement)
    const next = event.key === "Home"
      ? 0
      : event.key === "End"
        ? items.length - 1
        : index === -1
          ? (event.key === "ArrowDown" ? 0 : items.length - 1)
          : (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length
    items[next]?.focus()
  }
  createEffect(() => {
    if (!props.open || !root) return
    const group = root
    const menu = group.querySelector<HTMLElement>("[role=menu]")
    const position = () => {
      if (!menu || !group.parentElement) return
      const bounds = group.parentElement.getBoundingClientRect()
      const offset = group.getBoundingClientRect().left - bounds.left
      menu.style.insetInlineStart = `${Math.min(0, bounds.width - offset - menu.offsetWidth)}px`
    }
    position()
    const observer = new ResizeObserver(position)
    if (group.parentElement) observer.observe(group.parentElement)
    if (menu) observer.observe(menu)
    menu?.querySelector<HTMLButtonElement>("[aria-checked=true]")?.focus({ preventScroll: true })
    const outside = (event: Event) => { if (event.target instanceof Node && !group.contains(event.target)) props.onClose() }
    document.addEventListener("pointerdown", outside, true)
    document.addEventListener("focusin", outside, true)
    onCleanup(() => {
      observer.disconnect()
      document.removeEventListener("pointerdown", outside, true)
      document.removeEventListener("focusin", outside, true)
    })
  })
  return <div ref={root} class="team-ops__filter-group" data-control={props.control} onKeyDown={keys}>
    <button type="button" class="team-ops__filter-btn" aria-haspopup="menu" aria-expanded={props.open} onClick={props.onToggle}>
      <Show when={props.control !== "state-filter"}><Icon name={props.icon} size={17} /></Show>
      <span>{props.label}</span>
      <Icon name="chevron-down" size={14} />
    </button>
    <Show when={props.open}>
      <div class="team-ops__menu" role="menu" aria-label={props.menuLabel} onClick={event => {
        if (event.target instanceof Element && event.target.closest("[role=menuitemradio]")) {
          toggle()?.focus({ preventScroll: true })
        }
      }}>{props.children}</div>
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
    <button type="button" role="menuitemradio" tabindex="-1" class="team-ops__menu-item" aria-checked={props.selectedMachineID === undefined} onClick={() => props.onSelect(undefined)}>
      <span>All machines</span>
      <Show when={props.selectedMachineID === undefined}><Icon name="check" size={14} /></Show>
    </button>
    <For each={props.machines}>{(machine) => <button type="button" role="menuitemradio" tabindex="-1" class="team-ops__menu-item" aria-checked={props.selectedMachineID === machine.id} onClick={() => props.onSelect(machine.id)}>
      <span>{machine.name}</span>
      <Show when={machine.location}>{(loc) => <span class="team-ops__menu-meta">{loc()}</span>}</Show>
      <Show when={props.selectedMachineID === machine.id}><Icon name="check" size={14} /></Show>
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
      <button type="button" role="menuitemradio" tabindex="-1" class="team-ops__menu-item" aria-checked={props.filters.projectID === undefined} onClick={() => { props.onFilterChange({ ...props.filters, projectID: undefined }); setProjectOpen(false) }}>
        <span>All projects</span>
      </button>
      <For each={props.projects}>{(project) => <button type="button" role="menuitemradio" tabindex="-1" class="team-ops__menu-item" aria-checked={props.filters.projectID === project.id} onClick={() => { props.onFilterChange({ ...props.filters, projectID: project.id }); setProjectOpen(false) }}>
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
        <For each={["all", "running", "stopped"] as const}>{(state) => <button type="button" role="menuitemradio" tabindex="-1" class="team-ops__menu-item" aria-checked={props.filters.state === state} onClick={() => { props.onFilterChange({ ...props.filters, state }); setStateOpen(false) }}>
          <span>{stateOptionLabel(state)}</span>
        </button>}</For>
      </FilterMenuButton>
    </Show>
  </div>
}

export function OpsUndoBar(props: { readonly label: string; readonly disabled?: boolean; readonly onUndo: () => void }): JSX.Element {
  return <div class="team-ops__undo" role="status">
    <button type="button" class="team-view__button" data-action="undo-remove" disabled={props.disabled} onClick={props.onUndo}>
      <Icon name="undo" size={14} />
      <span>Restore {props.label}</span>
    </button>
  </div>
}

export function OpsTaskRow(props: {
  readonly task: TeamSubagent
  readonly action?: "Open" | "Inspect"
  readonly contextOnly?: boolean
  readonly selected?: boolean
  readonly compact?: boolean
  readonly projects: readonly OpsProjectRef[]
  readonly now: () => number
  readonly onSelect: (id: string) => void
  readonly disabled?: boolean
  readonly onToggle?: (id: string, running: boolean) => void
  readonly childToggle?: {
    readonly expanded: boolean
    readonly count: number
    readonly controls: string
    readonly forcedOpen: boolean
    readonly onToggle: () => void
  }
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
    <button type="button" class="team-ops__hit" aria-label={`${props.action ?? "Inspect"} ${props.task.description}`} aria-description={`${props.task.parentID} · ${taskStateLabel(props.task)} · ${meta()}`} onClick={() => props.onSelect(props.task.sessionID)}>
      <span class="team-ops__avatar" data-kind="agent" data-tone={avatarTone(state())} aria-hidden="true">
        <AgentGlyph />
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
        <Show when={state() !== "running"}><span>{taskStateLabel(props.task)}</span></Show>
        <Show when={props.task.startedAt !== undefined}>{elapsed(props.task.startedAt, running() ? props.now() : props.task.updatedAt)}</Show>
        <Show when={props.compact}><Icon name="chevron-right" size={14} /></Show>
      </span>
    </button>
    <Show when={!props.compact ? props.childToggle : undefined}>{toggle =>
      <button
        type="button"
        class="team-ops__expand"
        data-control="toggle-children"
        aria-expanded={toggle().expanded}
        aria-controls={toggle().controls}
        aria-label={`${toggle().expanded ? "Collapse" : "Expand"} ${toggle().count} ${toggle().count === 1 ? "child" : "children"} of ${props.task.description}`}
        disabled={toggle().forcedOpen}
        onClick={() => toggle().onToggle()}
      >
        <Icon name={toggle().expanded ? "chevron-down" : "chevron-right"} size={14} />
      </button>
    }</Show>
    <Show when={props.onToggle && !props.contextOnly && !props.compact}>
      <button type="button" class="team-view__icon" classList={{ "team-view__icon--danger": running() }} disabled={props.disabled || (running() && !canCancelSubagent(state()))} aria-label={`${running() ? "Stop" : "Restart"} ${props.task.description}`}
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
  readonly disabled?: boolean
  readonly onToggle?: (id: string, running: boolean) => void
}): JSX.Element {
  const status = () => props.shell.status
  const running = () => isShellRunning(props.shell)
  const details = () => [
    projectNameOf(props.projects, props.shell.projectID) ?? props.shell.cwd?.split(/[\\/]/).filter(Boolean).at(-1),
    props.shell.machineName ?? props.shell.machineID,
    props.ownerLabel,
  ].filter((part): part is string => Boolean(part)).join(" / ")
  const shortCommand = () => props.shell.command.split(/\s+/).slice(0, 2).join(" ")
  return <div class="team-ops__row" data-shell-id={props.shell.id} data-selected={props.selected ? "true" : undefined}>
    <button type="button" class="team-ops__hit" aria-label={`Inspect ${props.shell.command}`} aria-description={`${props.shell.ownerID} · ${status()} · ${details()}`} onClick={() => props.onSelect(props.shell.id)}>
      <span class="team-ops__avatar" data-kind="shell" data-tone={avatarTone(status())} aria-hidden="true">
        <Icon name="terminal" size={18} />
        <i class="team-ops__avatar-dot" data-state={status()} data-running={running() ? "true" : undefined} />
      </span>
      <span class="team-ops__title">
        <span class="team-ops__title-line">
          <strong title={props.shell.command}>{shortCommand()}</strong>
        </span>
        <small>{details()}</small>
        <Show when={!props.compact}><code title={props.shell.command}>{props.shell.command}</code></Show>
      </span>
      <span class="team-ops__age">
        <Show when={!running()}><span>{status()}{props.shell.exit === undefined ? "" : ` · Exit ${props.shell.exit}`}</span></Show>
        <Show when={running() || props.shell.completedAt !== undefined}>{elapsed(props.shell.startedAt, running() ? props.now() : props.shell.completedAt)}</Show>
        <Show when={props.compact}><Icon name="chevron-right" size={14} /></Show>
      </span>
    </button>
    <Show when={props.onToggle && !props.compact}>
      <button type="button" class="team-view__icon" classList={{ "team-view__icon--danger": running() }} disabled={props.disabled} aria-label={`${running() ? "Stop" : "Restart"} ${props.shell.command}`}
        onClick={() => props.onToggle?.(props.shell.id, running())}>
        <Icon name={running() ? "stop" : "play"} size={14} />
      </button>
    </Show>
  </div>
}

const nodeExecution = (node: TeamTreeNode) => taskExecution(node.task)

function TreeNodeView(props: {
  readonly node: TeamTreeNode
  readonly data: () => TeamPanelData
  readonly projects: readonly OpsProjectRef[]
  readonly selectedID?: string
  readonly now: () => number
  readonly onSelectTask: (id: string) => void
  readonly onSelectShell: (id: string) => void
  readonly disabled?: boolean
  readonly onToggleTask: (id: string, running: boolean) => void
  readonly onToggleShell: (id: string, running: boolean) => void
  readonly isCollapsed: (key: string) => boolean
  readonly onToggleCollapse: (key: string) => void
  readonly nested?: boolean
}): JSX.Element {
  const key = () => taskExecution(props.node.task)
  const childCount = () => props.node.shells.length + props.node.children.length
  const expanded = () => props.node.contextOnly || !props.isCollapsed(key())
  const childrenID = () => `team-children-${props.node.task.sessionID}`
  return <div class={props.nested ? "team-ops__child-node" : "team-ops__tree-node"}>
    <OpsTaskRow
      task={props.node.task}
      contextOnly={props.node.contextOnly}
      selected={props.selectedID === props.node.task.sessionID}
      projects={props.projects}
      now={props.now}
      onSelect={props.onSelectTask}
      disabled={props.disabled}
      onToggle={props.onToggleTask}
      childToggle={childCount() > 0 ? {
        expanded: expanded(),
        count: childCount(),
        controls: childrenID(),
        forcedOpen: props.node.contextOnly,
        onToggle: () => { if (!props.node.contextOnly) props.onToggleCollapse(key()) },
      } : undefined}
    />
    <Show when={childCount() > 0 && expanded()}>
      <div id={childrenID()} class="team-ops__children">
        <KeyedRows rows={props.node.shells} identity={shellExecution}>{shell => <div class="team-ops__child-node">
          <OpsShellRow shell={shell()} ownerLabel={shellOwnerLabel(shell(), props.data())} selected={props.selectedID === shell().id} projects={props.projects} now={props.now} onSelect={props.onSelectShell} disabled={props.disabled} onToggle={props.onToggleShell} />
        </div>}</KeyedRows>
        <KeyedRows rows={props.node.children} identity={nodeExecution}>{child => <TreeNodeView node={child()} data={props.data} projects={props.projects} selectedID={props.selectedID} now={props.now} onSelectTask={props.onSelectTask} onSelectShell={props.onSelectShell} disabled={props.disabled} onToggleTask={props.onToggleTask} onToggleShell={props.onToggleShell} isCollapsed={props.isCollapsed} onToggleCollapse={props.onToggleCollapse} nested />}</KeyedRows>
      </div>
    </Show>
  </div>
}

export function TeamTreeOpsView(props: {
  readonly data: () => TeamPanelData
  readonly leadName?: string
  readonly onOpenLead?: (id: string) => void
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
  readonly disabled?: boolean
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
  const [collapsed, setCollapsed] = createSignal<ReadonlySet<string>>(new Set())
  const isCollapsed = (key: string) => collapsed().has(key)
  const onToggleCollapse = (key: string) => setCollapsed(current => {
    const next = new Set(current)
    if (next.has(key)) next.delete(key)
    else next.add(key)
    return next
  })
  const otherGroups = createMemo(() => groupShellsByOwner(tree().otherShells))
  const counts = createMemo(() => opsActivityCounts(props.data().tasks, props.data().shells, props.filters, props.archive))
  const totals = createMemo(() => {
    const data = props.data()
    const all = activityCounts(data)
    const unfiltered = !props.filters.projectID && !props.filters.machineID && !props.archive.archivedProjectIDs.size && counts().totalTasks === data.tasks.length
    const active = unfiltered ? all.subagents : counts().activeTasks
    const more = unfiltered ? all.partialTasks : !!data.next || (data.total ?? 0) > data.tasks.length
    const agents = data.status === "ready" ? `${active}${more ? "+" : ""} active subagent${active === 1 && !more ? "" : "s"}` : "Subagent count unknown"
    const processes = counts().runningShells
    const shells = data.shellStatus === "ready" ? `${processes}${all.partialShells ? "+" : ""} shell${processes === 1 && !all.partialShells ? "" : "s"}` : "Shell count unknown"
    return `${agents} · ${shells}`
  })
  const filtered = () => hasActiveOpsFilters(props.filters)
  const empty = () => tree().nodes.length === 0 && tree().rootShells.length === 0 && tree().otherShells.length === 0
  return <div class="team-ops" data-ops-view="team">
    <OpsFilterBar projects={props.projects} machines={props.machines} filters={props.filters} machineMenuOpen={props.machineMenuOpen} onFilterChange={props.onFilterChange} onMachineMenuOpenChange={props.onMachineMenuOpenChange} />
    <section class="team-ops__card" aria-label="Team hierarchy">
      <div class="team-ops__lead">
        <div class="team-ops__lead-id">
          <span class="team-ops__lead-mark" aria-hidden="true"><img src="/brand/ycoding-mark.svg" alt="" width="40" height="40" /></span>
          <div>
            <h2><Show when={props.onOpenLead} fallback={props.leadName ?? "Team lead"}>{open =>
              <button class="team-ops__lead-link" type="button" onClick={() => open()(props.data().rootID)}>{props.leadName ?? "Team lead"}</button>
            }</Show></h2>
            <small>{props.leadName ? "Team lead · " : ""}{totals()}</small>
          </div>
        </div>
        <small class="visually-hidden">{props.data().rootID}</small>
      </div>
      <Show when={!empty()} fallback={<Show when={props.data().status === "ready" && props.data().shellStatus === "ready"}><div class="team-ops__empty" role="status">
        <span>{filtered() ? "No tasks match these filters." : "No tasks reported."}</span>
        <Show when={filtered()}><button type="button" class="team-view__button" onClick={props.onClearFilters}>Clear filters</button></Show>
      </div></Show>}>
        <div class="team-ops__tree">
          <KeyedRows rows={tree().nodes} identity={nodeExecution}>{node => <TreeNodeView node={node()} data={props.data} projects={props.projects} selectedID={props.selectedID} now={props.now} onSelectTask={props.onSelectTask} onSelectShell={props.onSelectShell} disabled={props.disabled} onToggleTask={props.onToggleTask} onToggleShell={props.onToggleShell} isCollapsed={isCollapsed} onToggleCollapse={onToggleCollapse} />}</KeyedRows>
          <KeyedRows rows={tree().rootShells} identity={shellExecution}>{shell => <div class="team-ops__tree-node">
            <OpsShellRow shell={shell()} ownerLabel={shellOwnerLabel(shell(), props.data())} selected={props.selectedID === shell().id} projects={props.projects} now={props.now} onSelect={props.onSelectShell} disabled={props.disabled} onToggle={props.onToggleShell} />
          </div>}</KeyedRows>
        </div>
        <Show when={otherGroups().length > 0}>
          <section class="team-ops__other-owners" aria-label="Other shell owners">
            <KeyedRows rows={otherGroups()} identity={group => group.ownerID}>{group => <div class="team-ops__owner" data-owner-id={group().ownerID}>
              <span class="team-ops__owner-head">{shellOwnerLabel(group().shells[0]!, props.data())} · {group().ownerID}</span>
              <KeyedRows rows={group().shells} identity={shellExecution}>{shell =>
                <OpsShellRow shell={shell()} ownerLabel={shellOwnerLabel(shell(), props.data())} selected={props.selectedID === shell().id} projects={props.projects} now={props.now} onSelect={props.onSelectShell} disabled={props.disabled} onToggle={props.onToggleShell} />
              }</KeyedRows>
            </div>}</KeyedRows>
          </section>
        </Show>
      </Show>
    </section>
  </div>
}

export function SubagentsOpsView(props: {
  readonly status?: TeamPanelData["status"]
  readonly tasks: readonly TeamSubagent[]
  readonly shells: readonly TeamShell[]
  readonly projects: readonly OpsProjectRef[]
  readonly filters: OpsFilters
  readonly archive: OpsArchiveState
  readonly selectedID?: string
  readonly now: () => number
  readonly onSelectTask: (id: string) => void
  readonly disabled?: boolean
  readonly onToggleTask: (id: string, running: boolean) => void
  readonly onClearFilters: () => void
}): JSX.Element {
  const rows = createMemo(() => filterSubagents(props.tasks, props.filters, props.archive))
  const filtered = () => hasActiveOpsFilters(props.filters)
  return <section class="team-ops__card" data-ops-view="subagents" aria-label="Filtered subagents">
    <Show when={rows().length > 0} fallback={<Show when={(props.status ?? "ready") === "ready"}><div class="team-ops__empty" role="status">
      <span>{filtered() ? "No tasks match these filters." : "No subagents reported."}</span>
      <Show when={filtered()}><button type="button" class="team-view__button" onClick={props.onClearFilters}>Clear filters</button></Show>
    </div></Show>}>
      <KeyedRows rows={rows()} identity={taskExecution}>{task => <OpsTaskRow task={task()} selected={props.selectedID === task().sessionID} projects={props.projects} now={props.now} onSelect={props.onSelectTask} disabled={props.disabled} onToggle={props.onToggleTask} />}</KeyedRows>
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
  readonly disabled?: boolean
  readonly onToggleShell: (id: string, running: boolean) => void
  readonly onClearFilters: () => void
}): JSX.Element {
  const rows = createMemo(() => filterShells(props.data().shells, props.filters, props.archive))
  const filtered = () => hasActiveOpsFilters(props.filters)
  return <section class="team-ops__card" data-ops-view="shells" aria-label="Filtered shells">
    <Show when={rows().length > 0} fallback={<Show when={props.data().shellStatus === "ready"}><div class="team-ops__empty" role="status">
      <span>{filtered() ? "No tasks match these filters." : "No shells reported."}</span>
      <Show when={filtered()}><button type="button" class="team-view__button" onClick={props.onClearFilters}>Clear filters</button></Show>
    </div></Show>}>
      <KeyedRows rows={rows()} identity={shellExecution}>{shell => <OpsShellRow shell={shell()} ownerLabel={shellOwnerLabel(shell(), props.data())} selected={props.selectedID === shell().id} projects={props.projects} now={props.now} onSelect={props.onSelectShell} disabled={props.disabled} onToggle={props.onToggleShell} />}</KeyedRows>
    </Show>
  </section>
}

function WorkLocation(props: {
  readonly label: "Location" | "Directory"
  readonly machineName?: string
  readonly machineLocation?: string
  readonly directory?: string
  readonly branch?: string
}) {
  const unknown = "Not reported by this machine"
  const directory = () => isSessionDirectoryPath(props.directory) ? props.directory : undefined
  return <>
    <Show when={props.machineName}>{name => <div class="team-ops__info-row"><dt>Machine</dt><dd>{name()}<Show when={props.machineLocation}>{location => ` · ${location()}`}</Show></dd></div>}</Show>
    <div class="team-ops__info-row"><dt>{props.label}</dt><dd title={directory()} aria-label={directory()}>{middlePath(directory() ?? unknown)}</dd></div>
    <div class="team-ops__info-row"><dt>Branch</dt><dd>{props.branch?.trim() || unknown}</dd></div>
  </>
}

export function AgentDetailView(props: {
  readonly task: TeamSubagent
  readonly branch?: string
  readonly directory?: string
  readonly rootID: string
  readonly linkedShells: readonly TeamShell[]
  readonly projects: readonly OpsProjectRef[]
  readonly machines: readonly OpsMachineRef[]
  readonly now: () => number
  readonly canMessage: boolean
  readonly restarting?: boolean
  readonly canResume: boolean
  readonly failureMessage?: string
  readonly outputText?: string
  readonly disabled?: boolean
  readonly children?: JSX.Element
  readonly parentName?: string
  readonly onOpenParent?: (sessionID: string) => void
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
  let disposed = false
  onCleanup(() => { disposed = true })
  const executionKey = () => taskExecution(props.task)
  createEffect(on(executionKey, () => {
    setDraft("")
    setStatus(undefined)
    setBusy(false)
  }, { defer: true }))
  const running = () => isActiveSubagent(props.task.state)
  const ownedProcessRunning = () => !running() && props.linkedShells.some(isShellRunning)
  const canSteer = () => !props.disabled && canCancelSubagent(props.task.state) && !busy()
  const machineLocation = () => props.machines.find((machine) => machine.id === props.task.machineID)?.location
  const runAction = (action: () => Promise<TeamActionOutcome>, success?: string) => {
    const key = executionKey()
    setBusy(true)
    setStatus(undefined)
    void action().then(
      (outcome) => {
        if (disposed || executionKey() !== key) return
        if (outcome.status === "ok") {
          if (success) {
            setDraft("")
            setStatus(success)
          }
        } else {
          setStatus(outcome.message)
        }
      },
      (cause: unknown) => {
        if (disposed || executionKey() !== key) return
        setStatus(cause instanceof Error ? cause.message : "Action failed.")
      },
    ).finally(() => {
      if (!disposed && executionKey() === key) setBusy(false)
    })
  }
  const submitSteer = (event: SubmitEvent) => {
    event.preventDefault()
    const text = draft().trim()
    if (!text || !canSteer() || !props.onSteer) return
    const steer = props.onSteer
    runAction(() => steer(text), "Message sent.")
  }
  return <section class="team-ops__detail" data-detail="agent" aria-label="Agent detail">
    <div class="team-ops__detail-head">
      <div class="team-ops__detail-identity">
        <span class="team-ops__avatar" data-kind="agent" data-tone={avatarTone(props.task.state)} aria-hidden="true">
          <AgentGlyph />
          <i class="team-ops__avatar-dot" data-state={props.task.state} data-running={running() ? "true" : undefined} />
        </span>
        <div class="team-ops__detail-copy">
          <div class="team-ops__detail-title-row">
            <h3>{props.task.agent ?? "Subagent"}</h3>
            <span class="team-ops__eyebrow">Subagent</span>
          </div>
          <span class="team-ops__detail-meta" data-running={running() ? "true" : undefined}>
            {props.task.state === "running" ? "Running" : taskStateLabel(props.task)} · {elapsed(props.task.startedAt, running() ? props.now() : props.task.updatedAt)}
          </span>
        </div>
      </div>
      <button type="button" class="team-view__button" onClick={props.onBack}><Icon name="arrow-left" size={14} />Back</button>
    </div>
    <p class="team-ops__detail-desc">{props.task.description}</p>
    <Show when={props.failureMessage}>{(message) => <p class="team-view__error" role="alert">{message()}</p>}</Show>
    <Show when={status()}>{(message) => <p role="status">{message()}</p>}</Show>
    <div class="team-ops__ctrl">
      <Show when={running()} fallback={<Show when={props.canResume && props.onRestart}><button type="button" class="team-view__button team-view__button--primary" disabled={props.disabled || busy() || props.restarting} aria-busy={props.restarting ? "true" : undefined} onClick={() => { if (props.onRestart) runAction(props.onRestart) }}><Icon name="play" size={14} />{props.restarting ? "Starting…" : "Restart"}</button></Show>}>
        <button type="button" class="team-view__button team-view__button--danger" disabled={props.disabled || busy() || !canCancelSubagent(props.task.state)} onClick={() => runAction(props.onStop)}><Icon name="stop" size={14} />Stop</button>
      </Show>
      <button type="button" class="team-view__button" disabled={props.disabled || busy() || ownedProcessRunning()} onClick={props.onRemove}><Icon name="trash" size={14} />Remove</button>
    </div>
    <Show when={ownedProcessRunning()}><p class="team-view__note" role="status">Stop the linked shells before removing this subagent.</p></Show>
    <dl class="team-ops__info">
      <Show when={props.task.projectID}>{(pid) => <div class="team-ops__info-row"><dt>Project</dt><dd><Show when={props.onOpenProject} fallback={projectNameOf(props.projects, pid())}>{open => <button type="button" class="team-ops__inline-link" onClick={() => open()(pid())}>{projectNameOf(props.projects, pid())}</button>}</Show></dd></div>}</Show>
      <div class="team-ops__info-row"><dt>Owner</dt><dd><button type="button" class="team-ops__inline-link" onClick={() => (props.onOpenParent ?? props.onOpenSession)(props.task.parentID)}>{props.parentName ?? (props.task.parentID === props.rootID ? "Team lead" : props.task.parentID)}<Icon name="arrow-up-right" size={14} /></button></dd></div>
      <div class="team-ops__info-row"><dt>Session</dt><dd><button type="button" class="team-ops__inline-link" aria-label={`Open session ${props.task.sessionID}`} onClick={() => props.onOpenSession(props.task.sessionID)}>{props.task.sessionID}<Icon name="arrow-up-right" size={14} /></button></dd></div>
      <WorkLocation label="Location" machineName={machineNameOf(props.machines, props.task.machineID, props.task.machineName)} machineLocation={machineLocation()}
        directory={props.task.directory ?? props.directory} branch={props.branch ?? props.task.branch} />
      <div class="team-ops__info-row"><dt>Model</dt><dd>{props.task.modelLabel ?? "Not reported by this machine"}</dd></div>
      <For each={props.linkedShells.filter(shell => shell.pid !== undefined)}>{shell => <div class="team-ops__info-row"><dt>Process</dt><dd><button type="button" class="team-ops__inline-link" onClick={() => props.onSelectShell(shell.id)}>PID {shell.pid}</button></dd></div>}</For>
    </dl>
    <Show when={props.linkedShells.length > 0}>
      <div>
        <span class="team-ops__eyebrow">Linked shell</span>
        <KeyedRows rows={props.linkedShells} identity={shellExecution}>{shell => <OpsShellRow shell={shell()} ownerLabel={props.task.agent ?? "Subagent"} compact projects={props.projects} now={props.now} onSelect={props.onSelectShell} />}</KeyedRows>
      </div>
    </Show>
    <Show when={props.outputText}>{(text) => <div><span class="team-ops__eyebrow">Output</span><pre class="team-ops__logs" tabindex="0">{text()}</pre></div>}</Show>
    {props.children}
    <Show when={props.canMessage && props.onSteer}>
      <form class="team-ops__steer" onSubmit={submitSteer}>
        <input type="text" aria-label={`Message ${props.task.description}`} placeholder={`Message ${props.task.description}…`} value={draft()} disabled={!canSteer()} onInput={(event) => setDraft(event.currentTarget.value)} />
        <button type="submit" class="team-view__button team-view__button--primary" aria-label="Send" disabled={!canSteer() || !draft().trim()}><Icon name="arrow-up" size={16} /></button>
      </form>
    </Show>
  </section>
}

export function ShellOutputView(props: {
  readonly shell: TeamShell
  readonly ownerLabel: string
  readonly sessionName: string
  readonly projectName?: string
  readonly machineName?: string
  readonly machineLocation?: string
  readonly branch?: string
  readonly assignment?: string
  readonly disabled?: boolean
  readonly missing?: boolean
  readonly outputDisabled?: boolean
  readonly onOpenSession?: (sessionID: string) => void
  readonly output: { readonly evictedLines?: number; readonly status?: string; readonly command?: string; readonly loading: boolean; readonly hasLoaded: boolean; readonly text: string; readonly error?: string; readonly truncated: boolean; readonly hasMore?: boolean }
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
  const original = shellExecution(props.shell)
  const status = () => props.shell.status !== "running" ? props.shell.status : props.output.status && props.output.status !== "running" ? props.output.status : props.missing ? "Exit unconfirmed" : "running"
  const running = () => status() === "running"
  const disabled = () => props.disabled || props.missing || shellExecution(props.shell) !== original || status() !== props.shell.status
  const command = () => props.output.command ?? props.shell.command
  let following = true
  createEffect(on(() => shellExecution(props.shell), () => { following = true }, { defer: true }))
  const followTail = () => {
    if (following && preRef) preRef.scrollTop = preRef.scrollHeight
  }
  const bindOutput = (element: HTMLPreElement) => {
    preRef = element
    const resize = new ResizeObserver(followTail)
    resize.observe(element)
    onCleanup(() => {
      resize.disconnect()
      preRef = undefined
    })
  }
  const jumpToLatest = () => {
    following = true
    followTail()
    preRef?.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" })
  }
  const text = createMemo(() => props.output.text)
  createEffect((previous: number) => {
    text()
    const evicted = props.output.evictedLines ?? 0
    if (following) queueMicrotask(followTail)
    if (!following && preRef && evicted > previous) {
      const lineHeight = Number.parseFloat(getComputedStyle(preRef).lineHeight)
      if (Number.isFinite(lineHeight) && lineHeight > 0) {
        preRef.scrollTop = Math.max(0, preRef.scrollTop - (evicted - previous) * lineHeight)
      }
    }
    return evicted
  }, 0)
  return <section class="team-ops__detail" data-detail="shell" aria-label="Shell output">
    <div class="team-ops__detail-head">
      <div class="team-ops__detail-identity">
        <span class="team-ops__avatar" data-kind="shell" data-tone={avatarTone(status())} aria-hidden="true">
          <Icon name="terminal" size={18} />
          <i class="team-ops__avatar-dot" data-state={status()} data-running={running() ? "true" : undefined} />
        </span>
        <div class="team-ops__detail-copy">
          <div class="team-ops__detail-title-row">
            <h3>{command()}</h3>
            <span class="team-ops__eyebrow">Shell</span>
          </div>
          <span class="team-ops__detail-meta" data-running={running() ? "true" : undefined}>
            {running() ? "Running" : status()} · {elapsed(props.shell.startedAt, running() ? props.now() : props.shell.completedAt)}
          </span>
        </div>
      </div>
      <button type="button" class="team-view__button" onClick={props.onBack}><Icon name="arrow-left" size={14} />Back</button>
    </div>
    <Show when={props.assignment}>{assignment => <p class="team-ops__detail-desc">{assignment()}</p>}</Show>
    <div class="team-ops__ctrl">
      <Show when={running()} fallback={<Show when={props.onRestart}><button type="button" class="team-view__button team-view__button--primary" disabled={disabled()} onClick={() => { if (!disabled()) props.onRestart?.(props.shell.pid) }}><Icon name="play" size={14} />Restart</button></Show>}>
        <button type="button" class="team-view__button team-view__button--danger" disabled={disabled()} onClick={() => { if (!disabled()) props.onStop() }}><Icon name="stop" size={14} />Stop</button>
      </Show>
      <button type="button" class="team-view__button" disabled={disabled() || running()} onClick={() => { if (!disabled() && !running()) props.onRemove() }}><Icon name="trash" size={14} />Remove</button>
    </div>
    <dl class="team-ops__info">
      <Show when={props.projectName}>{name => <div class="team-ops__info-row"><dt>Project</dt><dd><Show when={props.onOpenProject} fallback={name()}>{open => <button type="button" class="team-ops__inline-link" onClick={() => open()()}>{name()}<Icon name="arrow-up-right" size={14} /></button>}</Show></dd></div>}</Show>
      <div class="team-ops__info-row"><dt>Owner</dt><dd><button type="button" class="team-ops__inline-link" onClick={props.onOpenOwner}>{props.ownerLabel}<Icon name="arrow-up-right" size={14} /></button></dd></div>
      <div class="team-ops__info-row"><dt>Session</dt><dd><Show when={props.onOpenSession} fallback={props.sessionName}>{open => <button type="button" class="team-ops__inline-link" onClick={() => open()(props.shell.ownerID)}>{props.sessionName}<Icon name="arrow-up-right" size={14} /></button>}</Show></dd></div>
      <WorkLocation label="Directory" machineName={props.machineName} machineLocation={props.machineLocation} directory={props.shell.cwd} branch={props.branch} />
      <div class="team-ops__info-row"><dt>Command</dt><dd>{command()}</dd></div>
      <Show when={props.shell.pid !== undefined}><div class="team-ops__info-row"><dt>Process</dt><dd>PID {props.shell.pid}</dd></div></Show>
      <Show when={props.shell.exit !== undefined}><div class="team-ops__info-row"><dt>Exit status</dt><dd>Exit {props.shell.exit}</dd></div></Show>
    </dl>
    <details class="team-ops__more"><summary>More</summary><dl class="team-ops__info">
      <div class="team-ops__info-row"><dt>Execution</dt><dd>{props.shell.id}</dd></div>
      <div class="team-ops__info-row"><dt>Duration</dt><dd>{elapsed(props.shell.startedAt, running() ? props.now() : props.shell.completedAt)}</dd></div>
    </dl></details>
    <div class="team-ops__output-heading"><h3>Output</h3><button type="button" class="team-view__button" disabled={!props.output.text} onClick={jumpToLatest}>Jump to latest</button></div>
    <Show when={props.output.hasLoaded && props.output.text.length > 0}>
      <pre ref={bindOutput} class="team-ops__logs" tabindex="0" onScroll={event => {
        const box = event.currentTarget
        following = box.scrollHeight - box.clientHeight - box.scrollTop <= 2
      }}>{text()}</pre>
    </Show>
    <Show when={notice()}>{item => <div role={item().kind === "unavailable" ? "alert" : "status"}>
      <p class={item().kind === "unavailable" ? "team-view__error" : "team-view__note"}>{item().message}</p>
      <Show when={item().kind === "idle" || item().kind === "unavailable"}>
        <button type="button" class="team-view__button" data-action={item().kind === "idle" ? "load-output" : "retry-output"} disabled={props.outputDisabled} onClick={props.onRetry}>{item().kind === "idle" ? "Load output" : "Retry output"}</button>
      </Show>
    </div>}</Show>
    <Show when={props.output.hasMore}><button type="button" class="team-view__button" disabled={props.output.loading || props.outputDisabled} onClick={props.onLoadMore}>Load more output</button></Show>
    <Show when={props.output.truncated}><p class="team-view__note">Only the retained output tail is shown.</p></Show>
  </section>
}
