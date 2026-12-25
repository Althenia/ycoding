import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import type { RemoteWorkspaceInfo } from "@ycoding-ai/remote"
import { Icon } from "../../ui/icon"
import { Link } from "../../ui/link"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { workspaceLabels } from "../view-model"
import { InlineDirectoryExplorer, RemotePathPicker, type PathSelection } from "./path-picker"
import "./workspaces.css"

export function middleTruncatePath(path: string, maxLength = 46): string {
  if (path.length <= maxLength || maxLength <= 5) return path
  const separator = path.includes("\\") && !path.includes("/") ? "\\" : "/"
  const parts = path.split(separator).filter((part) => part.length > 0)
  const prefix = path.startsWith(separator) ? separator : ""
  if (parts.length >= 2) {
    const head = `${prefix}${parts[0]}`
    const tail = parts[parts.length - 1]!
    const candidate = `${head}${separator}…${separator}${tail}`
    if (candidate.length <= maxLength) return candidate
  }
  const available = maxLength - 1
  const headLen = Math.max(1, Math.floor(available * 0.4))
  const tailLen = Math.max(1, available - headLen)
  return `${path.slice(0, headLen)}…${path.slice(path.length - tailLen)}`
}

export function WorkspacesPage(props: {
  readonly phoneLayout: boolean
  readonly onNewChat?: (workspaceID: string) => void
  readonly onNewProject?: (workspaceID: string) => void
}): JSX.Element {
  const remote = useRemote()
  const connected = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.workspaces(remote.scope(), connected()))
  const workspaces = () => query().data ?? []
  const labels = () => workspaceLabels(workspaces())
  const activeDevice = () => remote.state().devices.find((entry) => entry.id === remote.state().activeDeviceID)
  const machineLabel = () => {
    const device = activeDevice()
    if (device) return remote.deviceName(device)
    const connection = remote.state().connection
    if (connection.kind === "connected") return connection.deviceName
    return undefined
  }

  const [filter, setFilter] = createSignal("")
  const [selectedID, setSelectedID] = createSignal(remote.state().selectedWorkspaceID)
  const [mobileSheet, setMobileSheet] = createSignal<{ readonly id: string; readonly trigger: HTMLButtonElement }>()
  const [pickerOpen, setPickerOpen] = createSignal(false)
  const [pickerTrigger, setPickerTrigger] = createSignal<HTMLElement>()
  const [detailOpen, setDetailOpen] = createSignal(false)
  const [notice, setNotice] = createSignal<{ readonly tone: "success" | "danger"; readonly text: string }>()

  const machine = () => {
    const scope = remote.scope()
    return JSON.stringify([scope?.deviceID, scope?.generation])
  }
  let request = 0
  onCleanup(() => { request++ })
  createEffect(on(machine, () => {
    request++
    setSelectedID(remote.state().selectedWorkspaceID)
    setMobileSheet(undefined)
    setPickerOpen(false)
    setDetailOpen(false)
    setFilter("")
    setNotice(undefined)
  }, { defer: true }))

  createEffect(() => {
    const preferred = remote.state().selectedWorkspaceID
    if (selectedID() === undefined && preferred !== undefined && workspaces().some((ws) => ws.id === preferred)) {
      setSelectedID(preferred)
    }
  })

  const filtered = createMemo(() => {
    const needle = filter().trim().toLowerCase()
    const list = workspaces()
    if (!needle) return list
    const map = labels()
    return list.filter((ws) => `${map.get(ws.id) ?? ws.name ?? ""} ${ws.directory}`.toLowerCase().includes(needle))
  })

  createEffect(() => {
    if (!props.phoneLayout && mobileSheet() !== undefined) setMobileSheet(undefined)
  })

  const detailWorkspace = createMemo(() => {
    const id = selectedID()
    if (id === undefined) return undefined
    return filtered().find((ws) => ws.id === id)
  })

  const committedWorkspace = createMemo(() => {
    const id = remote.state().selectedWorkspaceID
    if (id === undefined) return undefined
    return workspaces().find((ws) => ws.id === id)
  })

  const heroWorkspace = createMemo(() => committedWorkspace() ?? detailWorkspace())
  const heroIsCommitted = createMemo(() => committedWorkspace() !== undefined)

  const selectRow = (workspace: RemoteWorkspaceInfo) => {
    request++
    setSelectedID(workspace.id)
    remote.store.selectWorkspace(workspace.id)
  }

  const sheetWorkspace = createMemo(() => {
    const entry = mobileSheet()
    return entry ? workspaces().find((ws) => ws.id === entry.id) : undefined
  })

  const rootCount = createMemo(() => new Set(workspaces().map((ws) => ws.projectID)).size)

  const copiesFor = (workspace: RemoteWorkspaceInfo): readonly RemoteWorkspaceInfo[] =>
    workspaces().filter((candidate) => candidate.id === workspace.id || candidate.projectID === workspace.projectID)

  const handleOpenedSelection = (selection: PathSelection) => {
    if (!pickerOpen() || !connected()) return
    request++
    setFilter("")
    setPickerOpen(false)
    if (selection.workspaceID) {
      setSelectedID(selection.workspaceID)
      remote.store.selectWorkspace(selection.workspaceID)
      setNotice({ tone: "success", text: `Opened ${middleTruncatePath(selection.path)}.` })
      return
    }
    void openDirectFolder(selection.path)
  }

  const openDirectFolder = async (directory: string) => {
    const scope = remote.scope()
    if (!scope || !connected()) return
    const ticket = ++request
    const result = await remote.queries.openWorkspace(scope, { directory })
    if (ticket !== request || remote.scope()?.deviceID !== scope.deviceID || remote.scope()?.generation !== scope.generation) return
    if (!result.reached) {
      setNotice({ tone: "danger", text: result.message })
      return
    }
    setFilter("")
    setSelectedID(result.workspace.id)
    remote.store.selectWorkspace(result.workspace.id)
    setNotice({ tone: "success", text: `Opened ${middleTruncatePath(result.workspace.directory)}.` })
  }

  const openPicker = (trigger: HTMLElement) => {
    setNotice(undefined)
    request++
    setPickerTrigger(trigger)
    setPickerOpen(true)
  }

  return (
    <section class="sessions-page workspaces-page" aria-label="Workspaces">
      <header class="workspaces-head">
        <span class="workspaces-head__eyebrow">PROJECT COORDINATION</span>
        <h1>Workspaces</h1>
      </header>

      <section class="workspaces-band workspaces-band--landscape" aria-label="Current workspace">
        <div class="workspaces-band__landscape" aria-hidden="true" />
        <div class="workspaces-band__scrim" aria-hidden="true" />
        <div class="workspaces-band__body">
          <span class="workspaces-band__kicker">
            {heroIsCommitted() || heroWorkspace() === undefined ? "CURRENT WORKSPACE" : "SELECTED WORKSPACE"}
          </span>
          <Show
            when={heroWorkspace()}
            fallback={
              <>
                <p class="workspaces-band__path workspaces-band__path--empty">No workspace selected</p>
                <span class="workspaces-band__meta">
                  {machineLabel() ? `${machineLabel()} · ` : ""}Select a folder below or add one on the connected machine.
                </span>
              </>
            }
          >
            {(current) => (
              <>
                <p class="workspaces-band__path" title={current().directory}>
                  <Show
                    when={middleTruncatePath(current().directory) !== current().directory}
                    fallback={current().directory}
                  >
                    <span class="workspaces-band__path-visual" aria-hidden="true">
                      {middleTruncatePath(current().directory)}
                    </span>
                    <span class="workspaces-band__path-sr">{current().directory}</span>
                  </Show>
                </p>
                <span class="workspaces-band__meta">
                  {machineLabel() ? `${machineLabel()} · ` : ""}
                  {labels().get(current().id) ?? current().name ?? current().directory}
                  <Show when={current().branch}>
                    {(branch) => (
                      <>
                        {" · "}
                        <span class="workspace-nav__branch">{branch()}</span>
                      </>
                    )}
                  </Show>
                </span>
              </>
            )}
          </Show>
        </div>
      </section>

      <Show when={notice()}>
        {(item) => <p class="workspaces-notice" data-tone={item().tone} role={item().tone === "danger" ? "alert" : "status"}>{item().text}</p>}
      </Show>

      <Show
        when={connected() || (remote.state().activeDeviceID !== undefined && workspaces().length > 0)}
        fallback={<p role="status">Connect to a machine to see its workspaces.</p>}
      >
        <Show when={!query().isFetching || workspaces().length > 0} fallback={<p role="status">Finding your workspaces…</p>}>
          <Show
            when={!query().isError}
            fallback={
              <div role="alert">
                <p>{query().error?.message ?? "Workspaces could not be loaded."}</p>
                <button type="button" class="button button--secondary" onClick={() => void query().refetch()}>Retry</button>
              </div>
            }
          >
            <Show
              when={workspaces().length > 0}
              fallback={
                <div class="workspaces-empty">
                  <h2>No previously opened workspaces</h2>
                  <p>No previously opened workspaces are available. Add any folder on the connected machine to register it here.</p>
                  <div class="workspaces-actions">
                    <button type="button" class="button button--secondary button--small" disabled={!connected()} onClick={(event) => openPicker(event.currentTarget)}>
                      <Icon name="folder-plus" size={16} />
                      Add folder
                    </button>
                  </div>
                </div>
              }
            >
              <div class="workspaces-shell">
                <div class="workspaces-rail-column">
                  <aside class="workspaces-rail" aria-label="Registered workspaces">
                    <details class="preferences__more"><summary>More</summary>
                    <div class="workspaces-rail__bar">
                      <div class="workspaces-rail__meta">
                        <span>WORKSPACES ({workspaces().length})</span>
                        <span>{rootCount() === 1 ? "1 root" : `${rootCount()} roots`}</span>
                      </div>
                      <label class="workspaces-rail__search">
                        <Icon name="search" size={14} />
                        <input
                          type="search"
                          aria-label="Filter workspaces"
                          placeholder="Filter by name or path"
                          value={filter()}
                          onInput={(event) => setFilter(event.currentTarget.value)}
                        />
                      </label>
                    </div>
                    </details>
                    <Show
                      when={filtered().length > 0}
                      fallback={<p class="path-picker__status" role="status">No workspace matches that filter.</p>}
                    >
                      <ul class="workspace-nav__list" onKeyDown={event => {
                        if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
                        if (!["Home", "End", "ArrowUp", "ArrowDown"].includes(event.key)) return
                        const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".workspace-nav__inspect")]
                        const index = rows.findIndex(row => row === event.target)
                        if (index < 0) return
                        const next = event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1 : index + (event.key === "ArrowDown" ? 1 : -1)
                        event.preventDefault()
                        const target = rows[(next + rows.length) % rows.length]
                        target?.focus()
                        const workspace = filtered()[(next + rows.length) % rows.length]
                        if (workspace) {
                          selectRow(workspace)
                        }
                      }}>
                        <For each={filtered()}>
                          {(workspace) => {
                            const name = () => labels().get(workspace.id) ?? workspace.name ?? workspace.directory
                            const isSelected = () => selectedID() === workspace.id
                            return (
                              <li
                                class="workspace-nav__item"
                                data-selected={isSelected() ? "true" : undefined}
                              >
                                <button
                                  type="button"
                                  class="workspace-nav__inspect"
                                  aria-label={`View workspace ${name()}`}
                                  aria-current={isSelected() ? "true" : undefined}
                                  onClick={(event) => {
                                    selectRow(workspace)
                                    if (props.phoneLayout) setMobileSheet({ id: workspace.id, trigger: event.currentTarget })
                                  }}
                                >
                                  <Icon name="folder" size={16} />
                                  <span>
                                    <strong class="workspace-nav__path" title={workspace.directory}>{workspace.directory}</strong>
                                    <span class="project-meta">
                                      <Show when={machineLabel()}>{(label) => <>{label()} · </>}</Show>
                                      {name()}
                                      <Show when={workspace.branch}>
                                        {(branch) => (
                                          <>
                                            {" · "}
                                            <span class="workspace-nav__branch">{branch()}</span>
                                          </>
                                        )}
                                      </Show>
                                    </span>
                                  </span>
                                  <Show
                                    when={isSelected()}
                                    fallback={<Icon name="chevron-right" size={16} class="workspace-nav__chevron" />}
                                  >
                                    <span class="workspace-nav__check" aria-hidden="true">
                                      <Icon name="check" size={16} />
                                    </span>
                                  </Show>
                                </button>
                              </li>
                            )
                          }}
                        </For>
                      </ul>
                    </Show>
                  </aside>

                  <div class="workspaces-actions" role="group" aria-label="Workspace actions">
                    <button
                      type="button"
                      class="button button--secondary button--small"
                      disabled={!connected()}
                      onClick={(event) => openPicker(event.currentTarget)}
                    >
                      <Icon name="folder-plus" size={16} />
                      Add folder
                    </button>
                    <Show when={props.onNewChat}>
                      {(startChat) => (
                        <button
                          type="button"
                          class="button button--primary button--small"
                          disabled={!connected() || detailWorkspace() === undefined}
                          onClick={() => {
                            const current = detailWorkspace()
                            if (current) startChat()(current.id)
                          }}
                        >
                          <Icon name="plus" size={16} />
                          New chat
                        </button>
                      )}
                    </Show>
                    <Show
                      when={props.onNewProject}
                      fallback={
                        <Link
                          to="/remote/projects"
                          class="button button--secondary button--small"
                          ariaLabel="Create project in Projects"
                          onClick={() => {
                            const current = detailWorkspace()
                            if (current) remote.store.selectWorkspace(current.id)
                          }}
                        >
                          New project
                        </Link>
                      }
                    >
                      {(startProject) => (
                        <button
                          type="button"
                          class="button button--secondary button--small"
                          disabled={!connected() || detailWorkspace() === undefined}
                          onClick={() => {
                            const current = detailWorkspace()
                            if (current) startProject()(current.id)
                          }}
                        >
                          New project
                        </button>
                      )}
                    </Show>
                    <button
                      type="button"
                      class="button button--ghost button--icon"
                      aria-label="Refresh workspaces"
                      data-tooltip="Refresh workspaces"
                      disabled={!connected() || query().isFetching}
                      onClick={() => void query().refetch()}
                    >
                      <Icon name="refresh" size={16} />
                    </button>
                  </div>
                </div>

                <Show when={detailWorkspace()}>
                  {(workspace) => {
                    const name = () => labels().get(workspace().id) ?? workspace().name ?? workspace().directory
                    const copies = () => copiesFor(workspace())
                    return (
                      <details
                        class="workspaces-disclosure"
                        open={detailOpen()}
                        onToggle={(event) => setDetailOpen(event.currentTarget.open)}
                      >
                        <summary class="workspaces-disclosure__summary">
                          <span>Workspace details &amp; tracked copies</span>
                          <span class="workspaces-disclosure__meta">
                            {copies().length === 1 ? "1 copy" : `${copies().length} copies`}
                          </span>
                          <Icon name="chevron-right" size={16} class="workspaces-disclosure__chevron" />
                        </summary>
                        <article class="workspaces-detail" aria-label={`Workspace ${name()}`}>
                        <header class="workspaces-detail__header">
                          <div class="workspaces-detail__identity">
                            <div class="workspaces-detail__title-row">
                              <h2>{name()}</h2>
                              <span class="workspaces-row__status">Registered</span>
                            </div>
                            <p class="workspaces-detail__path">{workspace().directory}</p>
                            <p class="workspaces-detail__root">project id {workspace().projectID}</p>
                          </div>
                          <div class="workspaces-detail__actions">
                            <Link
                              to="/remote/sessions"
                              class="button button--secondary button--small"
                              ariaLabel="Open workspace Sessions"
                              onClick={() => remote.store.selectWorkspace(workspace().id)}
                            >
                              Open Sessions
                              <Icon name="arrow-right" size={14} />
                            </Link>
                          </div>
                        </header>

                        <section class="workspaces-section" aria-label="Tracked working copies">
                          <div class="workspaces-section__head">
                            <h3 class="workspaces-section__title">Tracked working copies</h3>
                            <span class="workspaces-section__title">
                              {copies().length === 1 ? "1 directory" : `${copies().length} directories`}
                            </span>
                          </div>
                          <ul class="workspaces-copies">
                            <For each={copies()}>
                              {(copy) => (
                                <li class="workspaces-copies__row">
                                  <span class="workspaces-copies__name">{labels().get(copy.id) ?? copy.name ?? "workspace"}</span>
                                  <span class="workspaces-copies__path">{copy.directory}</span>
                                  <span class="workspaces-row__status">Registered</span>
                                </li>
                              )}
                            </For>
                          </ul>
                        </section>

                        <section class="workspaces-section" aria-label="Folder explorer">
                          <div class="workspaces-section__head">
                            <h3 class="workspaces-section__title">Folder explorer</h3>
                          </div>
                          <Show when={detailOpen()}>
                            <InlineDirectoryExplorer
                              directory={workspace().directory}
                              onOpenDirectory={(dir) => void openDirectFolder(dir)}
                            />
                          </Show>
                        </section>
                        </article>
                      </details>
                    )
                  }}
                </Show>
              </div>
            </Show>
          </Show>
        </Show>
      </Show>

      <Show when={props.phoneLayout && sheetWorkspace() ? sheetWorkspace() : undefined}>
        {(workspace) => (
          <Modal
            class="overlay--sheet overlay--workspace-details"
            label={labels().get(workspace().id) ?? workspace().directory}
            returnFocus={mobileSheet()!.trigger}
            onClose={() => setMobileSheet(undefined)}
          >
            <div class="workspaces-sheet__handle" aria-hidden="true" />
            <div class="pane">
              <dl class="defs">
                <Show when={machineLabel()}>
                  {(label) => (
                    <div class="defs__row">
                      <dt>Machine</dt>
                      <dd>{label()}</dd>
                    </div>
                  )}
                </Show>
                <div class="defs__row">
                  <dt>Directory</dt>
                  <dd>{workspace().directory}</dd>
                </div>
                <div class="defs__row">
                  <dt>Status</dt>
                  <dd><span class="workspaces-row__status">Registered</span></dd>
                </div>
              </dl>
              <div class="workspaces-sheet__actions">
                <Show when={props.onNewChat}>
                  {(startChat) => (
                    <button
                      type="button"
                      class="button button--primary"
                      disabled={!connected()}
                      onClick={() => {
                        const id = workspace().id
                        setMobileSheet(undefined)
                        startChat()(id)
                      }}
                    >
                      <Icon name="plus" size={16} />
                      New chat
                    </button>
                  )}
                </Show>
                <Show
                  when={props.onNewProject}
                  fallback={
                    <Link
                      to="/remote/projects"
                      class="button button--secondary"
                      ariaLabel="Create project in Projects"
                      onClick={() => {
                        remote.store.selectWorkspace(workspace().id)
                        setMobileSheet(undefined)
                      }}
                    >
                      New project
                      <Icon name="chevron-right" />
                    </Link>
                  }
                >
                  {(startProject) => (
                    <button
                      type="button"
                      class="button button--secondary"
                      disabled={!connected()}
                      onClick={() => {
                        const id = workspace().id
                        setMobileSheet(undefined)
                        startProject()(id)
                      }}
                    >
                      New project
                    </button>
                  )}
                </Show>
                <Link
                  to="/remote/sessions"
                  class="button button--secondary"
                  ariaLabel="Open workspace Sessions"
                  onClick={() => {
                    remote.store.selectWorkspace(workspace().id)
                    setMobileSheet(undefined)
                  }}
                >
                  Open Sessions
                  <Icon name="chevron-right" />
                </Link>
              </div>
            </div>
          </Modal>
        )}
      </Show>

      <RemotePathPicker
        open={pickerOpen()}
        mode="directory"
        registerWorkspace
        confirmLabel="Open folder"
        returnFocus={pickerTrigger()}
        onClose={() => setPickerOpen(false)}
        onSelect={handleOpenedSelection}
      />
    </section>
  )
}
