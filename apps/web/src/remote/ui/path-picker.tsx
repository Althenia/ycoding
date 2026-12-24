import { isSessionDirectoryPath } from "@ycoding-ai/remote"
import { For, Show, createEffect, createMemo, createSignal, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import type { FsBrowseEntry, FsBrowseListing } from "../queries"
import { workspaceLabels } from "../view-model"
import "./path-picker.css"

export type PathPickerMode = "directory" | "any"

export type PathSelection = {
  readonly path: string
  readonly type: "directory" | "file"
  readonly workspaceID?: string
}

export function formatEntrySize(bytes: number | undefined): string {
  if (bytes === undefined) return ""
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
}

export function breadcrumbSegments(directory: string, home: string): readonly { readonly label: string; readonly path: string }[] {
  const normalized = directory.replace(/\\/g, "/")
  const normalizedHome = home.replace(/\\/g, "/").replace(/\/+$/, "")
  if (normalizedHome && (normalized === normalizedHome || normalized.startsWith(`${normalizedHome}/`))) {
    const rest = normalized.slice(normalizedHome.length).split("/").filter(Boolean)
    const items: { readonly label: string; readonly path: string }[] = [{ label: "~", path: home }]
    let current = normalizedHome
    for (const part of rest) {
      current = `${current}/${part}`
      items.push({ label: part, path: current })
    }
    return items
  }
  const drive = /^[A-Za-z]:/.exec(normalized)?.[0]
  if (drive) {
    const parts = normalized.slice(drive.length).split("/").filter(Boolean)
    const items: { readonly label: string; readonly path: string }[] = [{ label: `${drive}\\`, path: `${drive}\\` }]
    let current = drive
    for (const part of parts) {
      current = `${current}\\${part}`
      items.push({ label: part, path: current })
    }
    return items
  }
  const parts = normalized.split("/").filter(Boolean)
  const items: { readonly label: string; readonly path: string }[] = [{ label: "/", path: "/" }]
  let current = ""
  for (const part of parts) {
    current = `${current}/${part}`
    items.push({ label: part, path: current })
  }
  return items
}

export function validateNewFolderName(raw: string): { readonly name: string } | { readonly error: string } {
  const name = raw.trim()
  if (!name) return { error: "Enter a folder name." }
  if (new TextEncoder().encode(name).length > 255) return { error: "Folder name must be 255 UTF-8 bytes or fewer." }
  if (name === "." || name === ".." || /[/\\]/.test(name) || /[\x00-\x1f\x7f]/.test(name)) {
    return { error: "Folder name cannot contain path separators or control characters." }
  }
  return { name }
}

export function RemotePathPicker(props: {
  readonly open: boolean
  readonly mode: PathPickerMode
  readonly title?: string
  readonly initialDirectory?: string
  readonly confirmLabel?: string
  readonly registerWorkspace?: boolean
  readonly returnFocus?: HTMLElement
  readonly onPickLocalFolder?: () => void
  readonly onClose: () => void
  readonly onSelect: (selection: PathSelection) => void
}): JSX.Element {
  return (
    <Show when={props.open}>
      <RemotePathPickerModal
        mode={props.mode}
        title={props.title}
        initialDirectory={props.initialDirectory}
        confirmLabel={props.confirmLabel}
        registerWorkspace={props.registerWorkspace}
        returnFocus={props.returnFocus}
        onPickLocalFolder={props.onPickLocalFolder}
        onClose={props.onClose}
        onSelect={props.onSelect}
      />
    </Show>
  )
}

function RemotePathPickerModal(props: {
  readonly mode: PathPickerMode
  readonly title?: string
  readonly initialDirectory?: string
  readonly confirmLabel?: string
  readonly registerWorkspace?: boolean
  readonly returnFocus?: HTMLElement
  readonly onPickLocalFolder?: () => void
  readonly onClose: () => void
  readonly onSelect: (selection: PathSelection) => void
}): JSX.Element {
  const remote = useRemote()
  const connected = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const activeDevice = () => remote.state().devices.find((entry) => entry.id === remote.state().activeDeviceID)
  const machineLabel = () => activeDevice() ? remote.deviceName(activeDevice()!) : "connected machine"

  const [directory, setDirectory] = createSignal(props.initialDirectory?.trim() ?? "")
  const [address, setAddress] = createSignal(props.initialDirectory?.trim() ?? "")
  const [showHidden, setShowHidden] = createSignal(false)
  const [selected, setSelected] = createSignal<PathSelection | undefined>(undefined)
  const [creatingFolder, setCreatingFolder] = createSignal(false)
  const [newFolderName, setNewFolderName] = createSignal("")
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal("")

  const workspacesQuery = createRemoteQuery(remote.store.queryClient, () => remote.queries.workspaces(remote.scope(), connected()))
  const workspaces = () => workspacesQuery().data ?? []
  const labels = () => workspaceLabels(workspaces())

  const listingQuery = createRemoteQuery(remote.store.queryClient, () =>
    remote.queries.browseDirectory(remote.scope(), connected(), {
      directory: directory() || undefined,
      showHidden: showHidden(),
      includeFiles: props.mode === "any",
    }),
  )
  const listing = (): FsBrowseListing | undefined => listingQuery().data

  let typing = false

  createEffect(() => {
    const resolved = listing()?.directory
    if (resolved) {
      if (!typing) setAddress(resolved)
      setError("")
    }
  })

  const crumbs = createMemo(() => {
    const data = listing()
    if (!data) return []
    return breadcrumbSegments(data.directory, data.home)
  })

  const navigateTo = (target: string) => {
    typing = false
    setError("")
    setSelected(undefined)
    setCreatingFolder(false)
    setDirectory(target)
    setAddress(target)
  }

  const jumpToAddress = (event: SubmitEvent) => {
    event.preventDefault()
    const typed = address().trim()
    if (!typed) return
    if (!isSessionDirectoryPath(typed)) {
      setError("Enter an absolute path (such as /srv/app, C:\\Work or \\\\server\\share\\dir), or start with ~.")
      return
    }
    navigateTo(typed)
  }

  const createFolder = async (event: SubmitEvent) => {
    event.preventDefault()
    const scope = remote.scope()
    const parent = listing()?.directory ?? directory()
    if (!scope || !parent || busy()) return
    const parsed = validateNewFolderName(newFolderName())
    if ("error" in parsed) {
      setError(parsed.error)
      return
    }
    setBusy(true)
    setError("")
    const outcome = await remote.queries.openWorkspace(scope, { parent, name: parsed.name })
    setBusy(false)
    if (!outcome.reached) {
      setError(outcome.message)
      return
    }
    setNewFolderName("")
    setCreatingFolder(false)
    navigateTo(outcome.workspace.directory)
    setSelected({ path: outcome.workspace.directory, type: "directory", workspaceID: outcome.workspace.id })
  }

  const activeTarget = (): PathSelection | undefined => {
    const picked = selected()
    if (picked) return picked
    const current = listing()?.directory ?? (isSessionDirectoryPath(address().trim()) ? address().trim() : undefined)
    if (!current) return undefined
    return { path: current, type: "directory" }
  }

  let closeModal: (() => void) | undefined

  const confirm = async () => {
    const target = activeTarget()
    if (!target || busy()) return
    if (props.mode === "directory" && target.type !== "directory") {
      setError("Choose a folder.")
      return
    }
    if (props.registerWorkspace && target.type === "directory" && target.workspaceID === undefined) {
      const scope = remote.scope()
      if (!scope) {
        setError("Connect to a machine before selecting a folder.")
        return
      }
      setBusy(true)
      setError("")
      const opened = await remote.queries.openWorkspace(scope, { directory: target.path })
      setBusy(false)
      if (!opened.reached) {
        setError(opened.message)
        return
      }
      props.onSelect({ path: opened.workspace.directory, type: "directory", workspaceID: opened.workspace.id })
      closeModal?.()
      return
    }
    props.onSelect(target)
    closeModal?.()
  }

  const modalTitle = () => props.title ?? (props.mode === "any" ? `Choose folder or file · ${machineLabel()}` : `Choose folder · ${machineLabel()}`)
  const confirmText = () => {
    if (busy()) return "Opening…"
    if (props.confirmLabel) return props.confirmLabel
    const target = activeTarget()
    if (target?.type === "file") return "Select file"
    return "Select folder"
  }

  const focusTarget = (): HTMLElement => props.returnFocus ?? (document.activeElement instanceof HTMLElement ? document.activeElement : document.body)

  return (
    <Modal
      class="overlay--path-picker"
      label={modalTitle()}
      returnFocus={focusTarget()}
      onClose={props.onClose}
      requestClose={(handler) => { closeModal = handler }}
    >
      <div class="path-picker__handle" aria-hidden="true" />
      <div class="path-picker__toolbar">
        <form class="path-picker__address" onSubmit={jumpToAddress}>
          <input
            class="input"
            type="text"
            autocomplete="off"
            spellcheck={false}
            aria-label="Folder path on connected machine"
            placeholder="/path/to/folder or ~/folder"
            value={address()}
            onInput={(event) => { typing = true; setAddress(event.currentTarget.value) }}
          />
          <button type="submit" class="button button--secondary button--small" disabled={!connected() || listingQuery().isFetching}>
            Go
          </button>
        </form>

        <div class="path-picker__controls">
          <button
            type="button"
            class="button button--ghost button--small"
            disabled={!connected() || !listing()?.home}
            onClick={() => { const home = listing()?.home; if (home) navigateTo(home) }}
          >
            Home (~)
          </button>
          <button
            type="button"
            class="button button--ghost button--small"
            disabled={!connected() || !listing()?.parent}
            onClick={() => { const parent = listing()?.parent; if (parent) navigateTo(parent) }}
          >
            <Icon name="arrow-up" size={14} />
            Up
          </button>
          <button
            type="button"
            class="button button--ghost button--small"
            disabled={!connected() || !listing()?.directory}
            aria-expanded={creatingFolder()}
            onClick={() => { setCreatingFolder((open) => !open); setError("") }}
          >
            <Icon name="plus" size={14} />
            New folder
          </button>
          <Show when={props.onPickLocalFolder}>
            {(pickLocal) => (
              <button
                type="button"
                class="button button--ghost button--small"
                onClick={() => { closeModal?.(); pickLocal()() }}
              >
                <Icon name="folder" size={14} />
                Upload local folder…
              </button>
            )}
          </Show>
          <label class="path-picker__toggle">
            <input
              type="checkbox"
              checked={showHidden()}
              onChange={(event) => setShowHidden(event.currentTarget.checked)}
            />
            Show hidden
          </label>
        </div>

        <Show when={crumbs().length > 0}>
          <nav class="path-picker__crumbs" aria-label="Folder breadcrumbs">
            <For each={crumbs()}>
              {(crumb, index) => (
                <>
                  <Show when={index() > 0}><span class="path-picker__crumb-sep" aria-hidden="true">›</span></Show>
                  <button
                    type="button"
                    class="path-picker__crumb"
                    aria-current={index() === crumbs().length - 1 ? "location" : undefined}
                    onClick={() => navigateTo(crumb.path)}
                  >
                    {crumb.label}
                  </button>
                </>
              )}
            </For>
          </nav>
        </Show>

        <Show when={workspaces().length > 0}>
          <div class="path-picker__recent" aria-label="Recent workspaces">
            <span class="path-picker__recent-label">Recent</span>
            <For each={workspaces().slice(0, 6)}>
              {(ws) => (
                <button
                  type="button"
                  class="path-picker__recent-item"
                  onClick={() => {
                    navigateTo(ws.directory)
                    setSelected({ path: ws.directory, type: "directory", workspaceID: ws.id })
                  }}
                >
                  <Icon name="folder" size={14} />
                  <span>{labels().get(ws.id) ?? ws.name ?? ws.directory}</span>
                </button>
              )}
            </For>
          </div>
        </Show>

        <Show when={creatingFolder()}>
          <form class="path-picker__create" onSubmit={(event) => void createFolder(event)}>
            <input
              class="input"
              type="text"
              autocomplete="off"
              spellcheck={false}
              aria-label="New folder name"
              placeholder="new-folder-name"
              value={newFolderName()}
              onInput={(event) => setNewFolderName(event.currentTarget.value)}
            />
            <button type="submit" class="button button--primary button--small" disabled={busy()}>
              {busy() ? "Creating…" : "Create"}
            </button>
            <button type="button" class="button button--ghost button--small" onClick={() => { setCreatingFolder(false); setNewFolderName("") }}>
              Cancel
            </button>
          </form>
        </Show>
      </div>

      <div class="path-picker__list-wrap">
        <Show when={error()}>
          <p class="path-picker__error" role="alert">{error()}</p>
        </Show>
        <Show when={listingQuery().isError}>
          <p class="path-picker__error" role="alert">{listingQuery().error?.message ?? "Folder could not be read."}</p>
        </Show>
        <Show
          when={!listingQuery().isPending || listing() !== undefined}
          fallback={<p class="path-picker__status" role="status">Reading folder on {machineLabel()}…</p>}
        >
          <Show
            when={(listing()?.entries.length ?? 0) > 0}
            fallback={<p class="path-picker__status" role="status">{props.mode === "any" ? "This folder is empty." : "No subfolders here. Select this folder or create a new one."}</p>}
          >
            <ul class="path-picker__list" role="listbox" aria-label="Directory entries">
              <For each={listing()?.entries ?? []}>
                {(entry: FsBrowseEntry) => {
                  const isSelected = () => selected()?.path === entry.path
                  return (
                    <li class="path-picker__row" data-kind={entry.type} data-selected={isSelected()}>
                      <button
                        type="button"
                        class="path-picker__item"
                        role="option"
                        aria-selected={isSelected()}
                        onClick={() => setSelected({ path: entry.path, type: entry.type })}
                        onDblClick={() => {
                          if (entry.type === "directory") navigateTo(entry.path)
                          else {
                            setSelected({ path: entry.path, type: "file" })
                            void confirm()
                          }
                        }}
                      >
                        <Icon name={entry.type === "directory" ? "folder" : "file"} size={16} />
                        <span class="path-picker__name">{entry.type === "directory" ? `${entry.name}/` : entry.name}</span>
                        <Show when={entry.type === "file" && entry.size !== undefined}>
                          <span class="path-picker__size">{formatEntrySize(entry.size)}</span>
                        </Show>
                      </button>
                      <Show when={entry.type === "directory"}>
                        <button
                          type="button"
                          class="path-picker__enter"
                          aria-label={`Open ${entry.name}`}
                          onClick={() => navigateTo(entry.path)}
                        >
                          <Icon name="chevron-right" size={16} />
                        </button>
                      </Show>
                    </li>
                  )
                }}
              </For>
            </ul>
            <Show when={listing()?.truncated}>
              <p class="path-picker__status" role="status">Showing the first 500 entries. Enter a narrower path above to jump directly.</p>
            </Show>
          </Show>
        </Show>
      </div>

      <footer class="path-picker__footer">
        <span class="path-picker__selected">
          {activeTarget()?.path ?? "Choose a path on the connected machine"}
        </span>
        <div class="path-picker__actions">
          <button type="button" class="button button--secondary button--small" onClick={() => closeModal?.()}>
            Cancel
          </button>
          <button
            type="button"
            class="button button--primary button--small"
            disabled={!activeTarget() || busy() || (!selected() && listingQuery().isFetching)}
            onClick={() => void confirm()}
          >
            {confirmText()}
          </button>
        </div>
      </footer>
    </Modal>
  )
}

export function InlineDirectoryExplorer(props: {
  readonly directory: string
  readonly onOpenDirectory: (path: string) => void
}): JSX.Element {
  const remote = useRemote()
  const connected = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const [currentDir, setCurrentDir] = createSignal(props.directory)
  const [showHidden, setShowHidden] = createSignal(false)

  createEffect(() => {
    setCurrentDir(props.directory)
  })

  const query = createRemoteQuery(remote.store.queryClient, () =>
    remote.queries.browseDirectory(remote.scope(), connected() && currentDir().length > 0, {
      directory: currentDir(),
      showHidden: showHidden(),
      includeFiles: true,
    }),
  )
  const listing = () => query().data
  const crumbs = createMemo(() => {
    const data = listing()
    if (!data) return []
    return breadcrumbSegments(data.directory, data.home)
  })

  return (
    <div class="path-explorer">
      <div class="path-explorer__head">
        <span class="path-explorer__label">Connected machine folder explorer</span>
        <div class="path-picker__controls">
          <Show when={listing()?.parent}>
            {(parent) => (
              <button type="button" class="button button--ghost button--small" onClick={() => setCurrentDir(parent())}>
                <Icon name="arrow-up" size={14} />
                Up
              </button>
            )}
          </Show>
          <label class="path-picker__toggle">
            <input type="checkbox" checked={showHidden()} onChange={(event) => setShowHidden(event.currentTarget.checked)} />
            Show hidden
          </label>
          <Show when={currentDir() !== props.directory}>
            <button type="button" class="button button--secondary button--small" onClick={() => props.onOpenDirectory(currentDir())}>
              Open this folder
            </button>
          </Show>
        </div>
      </div>

      <Show when={crumbs().length > 0}>
        <nav class="path-picker__crumbs" aria-label="Explorer breadcrumbs">
          <For each={crumbs()}>
            {(crumb, index) => (
              <>
                <Show when={index() > 0}><span class="path-picker__crumb-sep" aria-hidden="true">›</span></Show>
                <button
                  type="button"
                  class="path-picker__crumb"
                  aria-current={index() === crumbs().length - 1 ? "location" : undefined}
                  onClick={() => setCurrentDir(crumb.path)}
                >
                  {crumb.label}
                </button>
              </>
            )}
          </For>
        </nav>
      </Show>

      <div class="path-explorer__surface">
        <div class="path-picker__list-wrap">
          <Show when={query().isError}>
            <p class="path-picker__error" role="alert">{query().error?.message ?? "Folder contents unavailable."}</p>
          </Show>
          <Show when={!query().isPending || listing() !== undefined} fallback={<p class="path-picker__status" role="status">Reading folder…</p>}>
            <Show when={(listing()?.entries.length ?? 0) > 0} fallback={<p class="path-picker__status">Folder is empty.</p>}>
              <ul class="path-picker__list">
                <For each={listing()?.entries ?? []}>
                  {(entry) => (
                    <li class="path-picker__row" data-kind={entry.type}>
                      <button
                        type="button"
                        class="path-picker__item"
                        onClick={() => { if (entry.type === "directory") setCurrentDir(entry.path) }}
                      >
                        <Icon name={entry.type === "directory" ? "folder" : "file"} size={16} />
                        <span class="path-picker__name">{entry.type === "directory" ? `${entry.name}/` : entry.name}</span>
                        <Show when={entry.type === "file" && entry.size !== undefined}>
                          <span class="path-picker__size">{formatEntrySize(entry.size)}</span>
                        </Show>
                      </button>
                      <Show when={entry.type === "directory"}>
                        <button type="button" class="path-picker__enter" aria-label={`Open folder ${entry.name}`} onClick={() => props.onOpenDirectory(entry.path)}>
                          <Icon name="plus" size={14} />
                        </button>
                      </Show>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
          </Show>
        </div>
      </div>
    </div>
  )
}
