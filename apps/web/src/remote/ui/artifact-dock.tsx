import { For, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup, onMount, untrack, type JSX } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon, type IconName } from "../../ui/icon"
import { formatArtifactSize, previewBlocked, tableRows } from "../artifact"
import { useRemote } from "../context"
import { ArtifactPreview, hasBinaryNulByte, type PreviewTarget } from "./artifact-preview"
import {
  LOCAL_TEXT_PREVIEW_LIMIT,
  collectSessionArtifacts,
  createLocalFileItem,
  createLocalUrlRegistry,
  displayKindLabel,
  isolatedLocalHtmlDocument,
  localFileLifetimeNote,
  localFileScopeKey,
  retentionForOwner,
  type ArtifactDisplayKind,
  type DockArtifactEntry,
  type LocalFileItem,
} from "./artifact-dock-model"
import { Markdown } from "./markdown"
import "./artifact-dock.css"

function iconForKind(kind: ArtifactDisplayKind): IconName {
  if (kind === "folder") return "folder"
  if (kind === "audio") return "audio-lines"
  if (kind === "code") return "code"
  if (kind === "html") return "globe"
  if (kind === "archive") return "package"
  return "file"
}

const viewerTabs = ["Notes", "Image", "Audio", "Web", "Video", "PDF", "Files"] as const
type ViewerTab = (typeof viewerTabs)[number]

export function viewerTab(kind: ArtifactDisplayKind): ViewerTab {
  if (kind === "markdown" || kind === "text" || kind === "code" || kind === "table") return "Notes"
  if (kind === "image" || kind === "gif") return "Image"
  if (kind === "audio") return "Audio"
  if (kind === "html") return "Web"
  if (kind === "video") return "Video"
  if (kind === "pdf") return "PDF"
  return "Files"
}

type ViewerItem = {
  readonly id: string
  readonly name: string
  readonly tab: ViewerTab
  readonly entry?: DockArtifactEntry
  readonly local?: LocalFileItem
}

export function ArtifactDock(props: { readonly page?: { readonly title: string; readonly onOpenShelf: () => void } } = {}): JSX.Element {
  const remote = useRemote()
  const retention = retentionForOwner(remote.store)
  const [preview, setPreview] = createSignal<PreviewTarget>()
  const [notice, setNotice] = createSignal<string>()
  const [unscopedFiles, setUnscopedFiles] = createSignal<readonly LocalFileItem[]>([])
  const [retentionTick, setRetentionTick] = createSignal(0)
  const [activeLocal, setActiveLocal] = createSignal<{
    readonly item: LocalFileItem
    readonly opener: Element | null | (() => Element | null)
  }>()
  let dockElement: HTMLDivElement | undefined
  let fileInput: HTMLInputElement | undefined
  let nextUnscopedId = 0

  const sessionID = () => remote.state().activeSessionID
  const deviceID = () => remote.state().activeDeviceID
  const generation = () => remote.state().generation
  const localScope = createMemo(() => localFileScopeKey(deviceID(), sessionID()))
  const localFiles = createMemo(() => {
    retentionTick()
    const key = localScope()
    return key === undefined ? unscopedFiles() : retention.get(key)
  })

  const sessionDirectory = createMemo(() => {
    const state = remote.state()
    if (state.selectedSessionInfo?.id === state.activeSessionID && state.selectedSessionInfo?.directory) {
      return state.selectedSessionInfo.directory
    }
    return state.sessions.find((session) => session.id === state.activeSessionID)?.directory
  })

  const scopedView = createMemo(() => {
    const state = remote.state()
    if (!state.activeSessionID || state.view?.id !== state.activeSessionID) return undefined
    return state.view
  })

  const scopedTasks = createMemo(() => {
    const state = remote.state()
    const team = state.team
    if (!team || !state.activeSessionID) return undefined
    if (team.rootID === state.activeSessionID || team.tasks.some((task) => task.sessionID === state.activeSessionID)) {
      return team.tasks
    }
    return undefined
  })

  const artifacts = createMemo(() =>
    collectSessionArtifacts({
      sessionID: sessionID(),
      sessionDirectory: sessionDirectory(),
      messages: scopedView()?.messages ?? [],
      capturedChanges: scopedView()?.capturedChanges,
      tasks: scopedTasks(),
    }),
  )

  const scopeKey = () => `${deviceID() ?? ""}:${sessionID() ?? ""}:${generation()}`
  let lastScope = scopeKey()
  let lastLocalScope = localScope()
  createEffect(() => {
    const current = scopeKey()
    const currentLocal = localScope()
    if (current !== lastScope) {
      lastScope = current
      setPreview(undefined)
      setNotice(undefined)
    }
    if (currentLocal !== lastLocalScope) {
      lastLocalScope = currentLocal
      setActiveLocal(undefined)
    }
  })

  const openRemoteArtifact = (entry: DockArtifactEntry, opener: Element | null) => {
    const state = remote.state()
    if (!state.activeDeviceID || !state.activeSessionID) {
      setNotice("Open a Session to inspect its artifacts.")
      return
    }
    if (previewBlocked(state)) {
      setNotice(`Cannot open ${entry.label}: the machine is offline or reconnecting. Try again in a moment.`)
      return
    }
    setNotice(undefined)
    setActiveLocal(undefined)
    setPreview({
      reference: entry.reference,
      deviceID: state.activeDeviceID,
      sessionID: state.activeSessionID,
      generation: state.generation,
      opener,
      changed: entry.changed,
    })
  }

  const openLocalFile = (item: LocalFileItem, opener: Element | null | (() => Element | null)) => {
    setNotice(undefined)
    setPreview(undefined)
    setActiveLocal({ item, opener })
  }

  const findLocalRow = (id: string): HTMLButtonElement | null => {
    if (!dockElement) return null
    for (const row of dockElement.querySelectorAll<HTMLButtonElement>("button.artifact-dock__row[data-local-artifact-id]")) {
      if (row.dataset.localArtifactId === id) return row
    }
    return null
  }

  const removeLocalFile = (id: string) => {
    const key = localScope()
    if (key === undefined) {
      setUnscopedFiles((current) => current.filter((item) => item.id !== id))
    } else {
      retention.remove(key, id)
      setRetentionTick((value) => value + 1)
    }
    setActiveLocal((current) => (current?.item.id === id ? undefined : current))
  }

  const handleSelectedFiles = (event: Event) => {
    const input = event.currentTarget
    if (!(input instanceof HTMLInputElement) || !input.files || input.files.length === 0) return
    const selected = Array.from(input.files)
    const key = localScope()
    const added: readonly LocalFileItem[] =
      key === undefined
        ? selected.map((file) => createLocalFileItem(file, `panel-${++nextUnscopedId}`))
        : retention.add(key, selected)
    input.value = ""
    if (key === undefined) {
      setUnscopedFiles((current) => [...current, ...added])
    } else {
      setRetentionTick((value) => value + 1)
    }
    if (added[0] && props.page) {
      setChosenTab(viewerTab(added[0].displayKind))
      setChosen(added[0].id)
      return
    }
    if (added[0]) {
      const first = added[0]
      const fallbackOpener = document.activeElement
      openLocalFile(first, () => findLocalRow(first.id) ?? fallbackOpener)
    }
  }

  const [chosenTab, setChosenTab] = createSignal<ViewerTab>()
  const [chosen, setChosen] = createSignal<string>()
  const items = createMemo<readonly ViewerItem[]>(() => [
    ...[...artifacts().session, ...artifacts().childTasks].map((entry) => ({ id: entry.key, name: entry.label, tab: viewerTab(entry.kind), entry })),
    ...localFiles().map((local) => ({ id: local.id, name: local.file.name, tab: viewerTab(local.displayKind), local })),
  ])
  const tabs = createMemo(() => viewerTabs.filter((tab) => items().some((item) => item.tab === tab)))
  const activeViewerTab = createMemo(() => tabs().find((tab) => tab === chosenTab()) ?? tabs()[0])
  const tabItems = createMemo(() => items().filter((item) => item.tab === activeViewerTab()))
  const current = createMemo(() => tabItems().find((item) => item.id === chosen()) ?? tabItems()[0])
  const blocked = createMemo(() => previewBlocked(remote.state()))
  const remoteKey = createMemo(() => {
    const item = current()
    if (!item?.entry || !deviceID() || !sessionID() || blocked()) return undefined
    return `${scopeKey()}:${item.id}`
  })
  const remoteTarget = (): PreviewTarget => {
    const entry = current()!.entry!
    return { reference: entry.reference, deviceID: deviceID()!, sessionID: sessionID()!, generation: generation(), opener: null, changed: entry.changed }
  }

  const viewer = (page: { readonly title: string; readonly onOpenShelf: () => void }) => (
    <div class="artifact-viewer">
      <div class="artifact-viewer__folder">
        <Icon name="folder" size={16} />
        <div><strong>{page.title}</strong><small>Session artifacts · {items().length} {items().length === 1 ? "file" : "files"}</small></div>
      </div>
      <Show when={tabs().length > 0} fallback={<p class="artifact-dock__empty">No artifacts in this Session yet.</p>}>
        <div class="artifact-viewer__tabs" role="group" aria-label="Artifact type">
          <For each={tabs()}>{(tab) => <button type="button" aria-pressed={activeViewerTab() === tab} onClick={() => setChosenTab(tab)}>{tab}</button>}</For>
        </div>
        <Show when={tabItems().length > 1}>
          <ul class="artifact-viewer__list" aria-label={`${activeViewerTab()} files`}>
            <For each={tabItems()}>{(item) => <li><button type="button" title={item.entry?.path ?? item.name} aria-current={current()?.id === item.id ? "true" : undefined} onClick={() => setChosen(item.id)}>{item.name}</button></li>}</For>
          </ul>
        </Show>
        <Show when={current()?.entry && blocked()}><p class="artifact-dock__notice" role="status">Cannot open {current()?.name}: the machine is offline or reconnecting.</p></Show>
        <Show when={remoteKey()} keyed>{(_key) => <ArtifactPreview inline target={untrack(remoteTarget)} close={() => {}} />}</Show>
        <Show when={current()?.local} keyed>{(item) => <LocalFilePreview inline item={item} opener={null} close={() => {}} />}</Show>
      </Show>
      <input ref={fileInput} type="file" multiple hidden aria-label="Choose local files to preview" onChange={handleSelectedFiles} />
      <details class="preferences__more"><summary>More</summary><button type="button" class="button button--secondary artifact-viewer__action" onClick={() => fileInput?.click()}><Icon name="folder" size={15} />Open file</button></details>
      <Show when={sessionID()}><button type="button" class="button button--secondary artifact-viewer__action" onClick={page.onOpenShelf}>Open artifact shelf</button></Show>
    </div>
  )

  const renderRow = (entry: DockArtifactEntry) => {
    const isActive = () => preview()?.reference.resolvedPath === entry.path
    return (
      <li class="artifact-dock__item">
        <button
          type="button"
          class="artifact-dock__row"
          aria-pressed={isActive()}
          title={entry.path}
          onClick={(event) => openRemoteArtifact(entry, event.currentTarget)}
        >
          <span class="artifact-dock__row-icon">
            <Icon name={iconForKind(entry.kind)} size={15} />
          </span>
          <span class="artifact-dock__row-body">
            <span class="artifact-dock__row-label">{entry.label}</span>
            <span class="artifact-dock__row-meta">
              <span>{displayKindLabel(entry.kind)}</span>
              <Show when={entry.ownerLabel}>{(owner) => <span>· {owner()}</span>}</Show>
              <Show when={entry.changed}><span class="artifact-dock__badge">Changed</span></Show>
            </span>
          </span>
        </button>
      </li>
    )
  }

  if (props.page) return viewer(props.page)

  return (
    <div ref={dockElement} class="artifact-dock" data-artifact-dock="true">
      <Show when={notice()}>{(message) => <p class="artifact-dock__notice" role="status">{message()}</p>}</Show>

      <Show
        when={sessionID() !== undefined}
        fallback={<p class="artifact-dock__empty">Open a Session to inspect its artifacts.</p>}
      >
        <Show
          when={artifacts().session.length > 0 || artifacts().childTasks.length > 0}
          fallback={<p class="artifact-dock__empty">No artifact links in this Session yet.</p>}
        >
          <Show when={artifacts().session.length > 0}>
            <section class="artifact-dock__section" aria-label="Session artifacts">
              <h3 class="artifact-dock__heading">{remote.state().view?.title || "Session artifacts"}</h3>
              <ul class="artifact-dock__list" role="list">
                <For each={artifacts().session}>{renderRow}</For>
              </ul>
            </section>
          </Show>

          <Show when={artifacts().childTasks.length > 0}>
            <section class="artifact-dock__section" aria-label="Child tasks">
              <h3 class="artifact-dock__heading">Child tasks</h3>
              <ul class="artifact-dock__list" role="list">
                <For each={artifacts().childTasks}>{renderRow}</For>
              </ul>
            </section>
          </Show>
        </Show>
      </Show>

      <section class="artifact-dock__section" aria-label="Local previews">
        <h3 class="artifact-dock__heading">Local previews</h3>
        <Show when={localFiles().length > 0}>
          <ul class="artifact-dock__list" role="list">
            <For each={localFiles()}>{(item) => (
              <li class="artifact-dock__item">
                <button
                  type="button"
                  class="artifact-dock__row"
                  data-local-artifact-id={item.id}
                  aria-pressed={activeLocal()?.item.id === item.id}
                  title={item.file.name}
                  onClick={(event) => openLocalFile(item, () => findLocalRow(item.id) ?? event.currentTarget)}
                >
                  <span class="artifact-dock__row-icon">
                    <Icon name={iconForKind(item.displayKind)} size={15} />
                  </span>
                  <span class="artifact-dock__row-body">
                    <span class="artifact-dock__row-label">{item.file.name}</span>
                    <span class="artifact-dock__row-meta">
                      <span>{displayKindLabel(item.displayKind)}</span>
                      <span>· {formatArtifactSize(item.file.size)}</span>
                    </span>
                  </span>
                </button>
                <button
                  type="button"
                  class="artifact-dock__remove"
                  aria-label={`Remove ${item.file.name}`}
                  title={`Remove ${item.file.name}`}
                  onClick={() => removeLocalFile(item.id)}
                >
                  <Icon name="close" size={14} />
                </button>
              </li>
            )}</For>
          </ul>
        </Show>
        <input
          ref={fileInput}
          type="file"
          multiple
          hidden
          aria-label="Choose local files to preview"
          onChange={handleSelectedFiles}
        />
        <button
          type="button"
          class="artifact-dock__open-btn"
          onClick={() => fileInput?.click()}
        >
          <Icon name="folder" size={15} />
          <span>Open file</span>
        </button>
        <p class="artifact-dock__note">{localFileLifetimeNote(localScope() !== undefined)}</p>
      </section>

      <Show when={preview()} keyed>{(target) => <ArtifactPreview target={target} close={() => setPreview(undefined)} />}</Show>
      <Show when={activeLocal()} keyed>{(selected) => (
        <LocalFilePreview
          item={selected.item}
          opener={selected.opener}
          close={() => setActiveLocal(undefined)}
        />
      )}</Show>
    </div>
  )
}

function LocalFilePreview(props: {
  readonly item: LocalFileItem
  readonly opener: Element | null | (() => Element | null)
  readonly close: () => void
  readonly inline?: boolean
}): JSX.Element {
  const [expanded, setExpanded] = createSignal(false)
  const [source, setSource] = createSignal(false)
  const [zoom, setZoom] = createSignal(false)
  const [downloadUrl, setDownloadUrl] = createSignal<string>()
  const [previewUrl, setPreviewUrl] = createSignal<string>()
  const [text, setText] = createSignal<string>()
  const [truncated, setTruncated] = createSignal(false)
  const [error, setError] = createSignal<string>()
  const [mediaFailed, setMediaFailed] = createSignal(false)
  let closeButton: HTMLButtonElement | undefined

  const canToggleSource = () =>
    props.item.kind === "html" || props.item.kind === "markdown" || props.item.kind === "csv" || props.item.kind === "tsv"

  createEffect(() => {
    const { file, kind, mime } = props.item
    const registry = createLocalUrlRegistry()
    const controller = new AbortController()
    const signal = controller.signal
    setDownloadUrl(undefined)
    setPreviewUrl(undefined)
    setText(undefined)
    setTruncated(false)
    setError(undefined)
    setMediaFailed(false)
    setSource(false)
    setZoom(false)

    const download = registry.create(file)
    setDownloadUrl(download)

    if (kind === "image" && mime === "image/svg+xml") {
      void file.text().then((raw) => {
        if (signal.aborted) return
        setPreviewUrl(`data:image/svg+xml;charset=utf-8,${encodeURIComponent(raw)}`)
      }, () => {
        if (!signal.aborted) setError("Could not read this SVG file. Download the original instead.")
      })
    }
    if (kind === "image" && mime !== "image/svg+xml" || kind === "audio" || kind === "video" || kind === "pdf") {
      setPreviewUrl(download)
    }
    if (kind === "html" || kind === "markdown" || kind === "csv" || kind === "tsv" || kind === "text") {
      const slice = file.slice(0, LOCAL_TEXT_PREVIEW_LIMIT)
      void slice.arrayBuffer().then((buffer) => {
        if (signal.aborted) return
        if (hasBinaryNulByte(new Uint8Array(buffer))) {
          setError("Preview unavailable for this binary file. Download the original instead.")
          return
        }
        const content = new TextDecoder().decode(buffer)
        const isTruncated = file.size > LOCAL_TEXT_PREVIEW_LIMIT
        setTruncated(isTruncated)
        setText(content)
      }, () => {
        if (!signal.aborted) setError("Could not read this file. Download the original instead.")
      })
    }

    onCleanup(() => {
      controller.abort()
      registry.revokeAll()
    })
  })

  onMount(() => {
    if (props.inline) return
    closeButton?.focus({ preventScroll: true })
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      event.preventDefault()
      event.stopPropagation()
      props.close()
    }
    window.addEventListener("keydown", onKeyDown, true)
    onCleanup(() => {
      window.removeEventListener("keydown", onKeyDown, true)
      const target = typeof props.opener === "function" ? props.opener() : props.opener
      if (target instanceof HTMLElement && target.isConnected) {
        target.focus({ preventScroll: true })
      }
    })
  })

  const metaText = () =>
    `${displayKindLabel(props.item.displayKind)} · ${formatArtifactSize(props.item.file.size)}${truncated() ? " · First 512 KB" : ""}`

  const surface = () => (
      <section class="artifact-dock__viewer" data-inline={props.inline ? "true" : undefined} data-expanded={expanded()} aria-label={`Preview ${props.item.file.name}`}>
        <Show when={!props.inline}><header class="artifact-dock__viewer-header">
          <div class="artifact-dock__viewer-title">
            <strong title={props.item.file.name}>{props.item.file.name}</strong>
            <span class="artifact-dock__viewer-meta">{metaText()}</span>
          </div>
          <button
            type="button"
            class="button button--ghost button--icon"
            aria-label="Full window"
            title="Full window"
            aria-pressed={expanded()}
            onClick={() => setExpanded(!expanded())}
          >
            <Icon name="maximize" />
          </button>
          <Show when={downloadUrl()}>{(url) => (
            <a
              class="button button--ghost button--icon"
              aria-label="Download original"
              title="Download original"
              href={url()}
              download={props.item.file.name}
            >
              <Icon name="download" />
            </a>
          )}</Show>
          <button
            type="button"
            ref={closeButton}
            class="button button--ghost button--icon"
            aria-label="Close preview"
            title="Close"
            onClick={props.close}
          >
            <Icon name="close" />
          </button>
        </header></Show>

        <Show when={error()}>{(message) => <p class="artifact-dock__viewer-alert" role="alert">{message()}</p>}</Show>

        <div class="artifact-dock__viewer-body">
          <Switch fallback={
            <div class="artifact-dock__viewer-fallback">
              <p>Preview unavailable for this type. {props.item.file.name} · {formatArtifactSize(props.item.file.size)}</p>
              <Show when={downloadUrl()}>{(url) => (
                <a class="button" href={url()} download={props.item.file.name}>Download original</a>
              )}</Show>
            </div>
          }>
            <Match when={props.item.kind === "image" && previewUrl() !== undefined && !mediaFailed()}>
              <button
                type="button"
                class="artifact-dock__viewer-image"
                data-cursor={zoom() ? "action" : "zoom-in"}
                aria-label="Zoom image"
                aria-pressed={zoom()}
                onClick={() => setZoom(!zoom())}
              >
                <img
                  src={previewUrl()}
                  alt={props.item.file.name}
                  onError={() => {
                    setMediaFailed(true)
                    setError("This format could not be displayed here. The original file is unchanged.")
                  }}
                />
              </button>
            </Match>
            <Match when={(props.item.kind === "audio" || props.item.kind === "video") && previewUrl() !== undefined && !mediaFailed()}>
              <LocalMediaPlayer
                src={previewUrl()!}
                type={props.item.kind === "video" ? "video" : "audio"}
                onFail={() => {
                  setMediaFailed(true)
                  setError("This format could not be played here. The original file is unchanged.")
                }}
              />
            </Match>
            <Match when={props.item.kind === "pdf" && previewUrl() !== undefined}>
              <iframe title={props.item.file.name} src={previewUrl()} />
            </Match>
            <Match when={text() !== undefined && source()}>
              <pre tabindex="0">{text()}</pre>
            </Match>
            <Match when={props.item.kind === "html" && text() !== undefined}>
              <iframe
                title={`Static HTML preview: ${props.item.file.name}`}
                sandbox=""
                referrerpolicy="no-referrer"
                srcdoc={isolatedLocalHtmlDocument(text()!)}
              />
            </Match>
            <Match when={props.item.kind === "markdown" && text() !== undefined}>
              <Markdown text={text()!} />
            </Match>
            <Match when={(props.item.kind === "csv" || props.item.kind === "tsv") && text() !== undefined}>
              <LocalDataTable text={text()!} separator={props.item.kind === "csv" ? "," : "\t"} />
            </Match>
            <Match when={props.item.kind === "text" && text() !== undefined}>
              <pre tabindex="0">{text()}</pre>
            </Match>
            <Match when={props.item.kind !== "unsupported" && !error()}>
              <p class="artifact-dock__viewer-status" role="status">Loading {props.item.file.name}…</p>
            </Match>
          </Switch>
        </div>

        <Show when={(canToggleSource() && text() !== undefined) || truncated()}>
          <div class="artifact-dock__viewer-actions">
            <Show when={canToggleSource() && text() !== undefined}>
              <button type="button" class="button button--ghost" aria-pressed={source()} onClick={() => setSource(!source())}>
                {source() ? "Rendered" : "Source"}
              </button>
            </Show>
            <Show when={truncated()}>
              <span class="artifact-dock__viewer-note" role="status">Showing the first 512 KiB. Download the original for the full file.</span>
            </Show>
          </div>
        </Show>
        <Show when={props.inline ? downloadUrl() : undefined}>{(url) => <a class="button button--secondary artifact-preview__download" href={url()} download={props.item.file.name}><Icon name="download" />Download {props.item.file.name}</a>}</Show>
      </section>
  )
  return props.inline ? surface() : <Portal>{surface()}</Portal>
}

function LocalMediaPlayer(props: {
  readonly src: string
  readonly type: "audio" | "video"
  readonly onFail: () => void
}): JSX.Element {
  let element: HTMLMediaElement | undefined
  onCleanup(() => {
    if (!element) return
    element.pause()
    element.removeAttribute("src")
    element.load()
  })
  return props.type === "video"
    ? <video ref={(el) => { element = el }} controls playsinline preload="metadata" src={props.src} onError={props.onFail} />
    : <audio ref={(el) => { element = el }} controls preload="metadata" src={props.src} onError={props.onFail} />
}

function LocalDataTable(props: { readonly text: string; readonly separator: "," | "\t" }): JSX.Element {
  const rows = tableRows(props.text, props.separator)
  if (!rows) return <pre tabindex="0">{props.text}</pre>
  return (
    <table>
      <tbody>
        <For each={rows}>{(row, i) => (
          <tr>
            <For each={row}>{(cell) => (i() === 0 ? <th>{cell}</th> : <td>{cell}</td>)}</For>
          </tr>
        )}</For>
      </tbody>
    </table>
  )
}
