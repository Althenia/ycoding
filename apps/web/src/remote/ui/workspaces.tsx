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

  const [filter, setFilter] = createSignal("")
  const [selectedID, setSelectedID] = createSignal<string | undefined>(undefined)
  const [mobileSheet, setMobileSheet] = createSignal<{ readonly id: string; readonly trigger: HTMLButtonElement }>()
  const [pickerOpen, setPickerOpen] = createSignal(false)
  const [pickerTrigger, setPickerTrigger] = createSignal<HTMLElement>()
  const [notice, setNotice] = createSignal<{ readonly tone: "success" | "danger"; readonly text: string }>()

  const machine = () => {
    const scope = remote.scope()
    return JSON.stringify([scope?.deviceID, scope?.generation])
  }
  let request = 0
  onCleanup(() => { request++ })
  createEffect(on(machine, () => {
    request++
    setSelectedID(undefined)
    setMobileSheet(undefined)
    setPickerOpen(false)
    setFilter("")
    setNotice(undefined)
  }, { defer: true }))

  const filtered = createMemo(() => {
    const needle = filter().trim().toLowerCase()
    const list = workspaces()
    if (!needle) return list
    const map = labels()
    return list.filter((ws) => `${map.get(ws.id) ?? ws.name ?? ""} ${ws.directory}`.toLowerCase().includes(needle))
  })

  createEffect(() => {
    const list = filtered()
    const current = selectedID()
    if (list.length === 0) return
    if (current === undefined || !list.some((ws) => ws.id === current)) {
      const preferred = remote.state().selectedWorkspaceID
      setSelectedID(list.some((ws) => ws.id === preferred) ? preferred : list[0]!.id)
    }
  })

  createEffect(() => {
    if (!props.phoneLayout && mobileSheet() !== undefined) setMobileSheet(undefined)
  })

  const selected = createMemo(() => {
    const id = selectedID()
    return filtered().find((ws) => ws.id === id) ?? filtered()[0]
  })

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
      setNotice({ tone: "success", text: `Opened ${selection.path}.` })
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
    setNotice({ tone: "success", text: `Opened ${result.workspace.directory}.` })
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
        <div class="workspaces-head__copy">
          <span class="workspaces-head__eyebrow">Workspaces · Directory catalog</span>
          <h1>Workspaces</h1>
          <p>Browse registered repositories or open any folder on the connected machine.</p>
        </div>
        <div class="workspaces-head__actions">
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
          <button
            type="button"
            class="button button--primary button--small"
            disabled={!connected()}
            onClick={(event) => openPicker(event.currentTarget)}
          >
            <Icon name="folder" size={16} />
            Open folder…
          </button>
        </div>
      </header>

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
                  <p>No previously opened workspaces are available. Open any folder on the connected machine to register it here.</p>
                  <button type="button" class="button button--primary" disabled={!connected()} onClick={(event) => openPicker(event.currentTarget)}>
                    <Icon name="folder" size={16} />
                    Open folder…
                  </button>
                </div>
              }
            >
              <div class="workspaces-shell">
                <aside class="workspaces-rail" aria-label="Registered workspaces">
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
                      event.stopPropagation()
                      rows[next]?.focus()
                      if (!props.phoneLayout) rows[next]?.click()
                    }}>
                      <For each={filtered()}>
                        {(workspace) => {
                          const name = () => labels().get(workspace.id) ?? workspace.name ?? workspace.directory
                          const isSelected = () => !props.phoneLayout && selected()?.id === workspace.id
                          return (
                            <li class="workspace-nav__item" data-selected={isSelected()}>
                              <button
                                type="button"
                                class="workspace-nav__inspect"
                                aria-label={`View workspace ${name()}`}
                                aria-current={isSelected() ? "true" : undefined}
                                onClick={(event) => {
                                  request++
                                  setSelectedID(workspace.id)
                                  if (props.phoneLayout) setMobileSheet({ id: workspace.id, trigger: event.currentTarget })
                                }}
                              >
                                <Icon name="folder" size={16} />
                                <span>
                                  <strong>{name()}</strong>
                                  <span class="project-meta">{workspace.directory}</span>
                                </span>
                                <Icon name="chevron-right" size={16} />
                              </button>
                            </li>
                          )
                        }}
                      </For>
                    </ul>
                  </Show>
                </aside>

                <Show when={selected()}>
                  {(workspace) => {
                    const name = () => labels().get(workspace().id) ?? workspace().name ?? workspace().directory
                    const copies = () => copiesFor(workspace())
                    return (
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
                            <Show when={props.onNewChat}>
                              {(startChat) => (
                                <button
                                  type="button"
                                  class="button button--primary button--small"
                                  disabled={!connected()}
                                  onClick={() => startChat()(workspace().id)}
                                >
                                  <Icon name="plus" size={16} />
                                  New chat in folder
                                </button>
                              )}
                            </Show>
                            <Show when={props.onNewProject} fallback={
                              <Link
                                to="/remote/projects"
                                class="button button--secondary button--small"
                                ariaLabel="Create project in Projects"
                                onClick={() => remote.store.selectWorkspace(workspace().id)}
                              >
                                New project
                              </Link>
                            }>
                              {(startProject) => (
                                <button
                                  type="button"
                                  class="button button--secondary button--small"
                                  disabled={!connected()}
                                  onClick={() => startProject()(workspace().id)}
                                >
                                  New project
                                </button>
                              )}
                            </Show>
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
                          <InlineDirectoryExplorer
                            directory={workspace().directory}
                            onOpenDirectory={(dir) => void openDirectFolder(dir)}
                          />
                        </section>
                      </article>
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
                      New chat in folder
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
