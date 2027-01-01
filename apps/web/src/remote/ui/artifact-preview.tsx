import { For, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon } from "../../ui/icon"
import { streamURL } from "../../pwa/artifact-stream"
import {
  appendArtifactPage,
  artifactPositionKey,
  artifactPositions,
  artifactBlob,
  artifactResponse,
  artifactThumbnail,
  artifactType,
  chunkSize,
  classifyArtifactError,
  formatArtifactSize,
  isTaskArtifactPath,
  tableRows,
  type ArtifactErrorKind,
  type ArtifactListEntry,
  type ArtifactListPage,
  type ArtifactReader,
  type ArtifactResolution,
} from "../artifact"
import { useRemote } from "../context"
import { ArtifactReport } from "./artifact-report"
import { onScreenEvent } from "./intelligent/screen-events"
import { Markdown } from "./markdown"
import type { ResolvedFileReference } from "./transcript-links"
import "./artifact-preview.css"

export type PreviewTarget = {
  reference: ResolvedFileReference
  deviceID: string
  sessionID: string
  generation: number
  opener: Element | null
  changed: boolean
}

type Content = {
  mime: string
  kind: string
  name: string
  size: number
  revision?: string
  url?: string
  text?: string
  download: string
}

type ErrorState = {
  kind: ArtifactErrorKind
  message: string
}

const folderKinds = [
  { value: "", label: "All" },
  { value: "video", label: "Videos" },
  { value: "trace", label: "Traces" },
  { value: "image", label: "Images" },
  { value: "report", label: "Reports" },
  { value: "directory", label: "Folders" },
  { value: "file", label: "Files" },
] as const

const pageSize = 50

function isUnknownResolveError(reason: unknown): boolean {
  const message = reason instanceof Error ? reason.message.toLowerCase() : ""
  return message.includes("unknown_operation") || message.includes("unknown operation") || message.includes("update ycoding")
}

function statusMessage(resolved: ArtifactResolution): string {
  if (resolved.status === "expired") return "This artifact has expired and is no longer available on the Session machine."
  if (resolved.status === "generating") return "This artifact is still being generated. Refresh to check again."
  return "This artifact is missing or was removed from the Session machine."
}

function parentSubpath(subpath: string): string {
  const parts = subpath.split("/").filter(Boolean)
  parts.pop()
  return parts.join("/")
}

function joinRelativeResource(entryPath: string, resource: string): string {
  const baseParts = entryPath.split("/").filter(Boolean)
  baseParts.pop()
  const nextParts = [...baseParts]
  for (const part of resource.split("/")) {
    if (!part || part === ".") continue
    if (part === "..") return resource
    nextParts.push(part)
  }
  return nextParts.join("/")
}

const fallbackTextExtensions = new Map(Object.entries({
  md: "text/markdown", markdown: "text/markdown", html: "text/html", htm: "text/html",
  csv: "text/csv", tsv: "text/tab-separated-values", json: "application/json", jsonl: "application/json",
  ndjson: "application/json", xml: "application/xml", css: "text/css", scss: "text/css",
  js: "text/javascript", mjs: "text/javascript", cjs: "text/javascript", log: "text/x-log",
  sql: "application/sql", toml: "application/toml", yaml: "application/yaml", yml: "application/yaml",
  txt: "text/plain", vtt: "text/vtt", rs: "text/plain", ts: "text/plain", tsx: "text/plain",
  jsx: "text/plain", py: "text/plain", go: "text/plain", java: "text/plain", kt: "text/plain",
  c: "text/plain", h: "text/plain", cpp: "text/plain", cc: "text/plain", hpp: "text/plain",
  cs: "text/plain", rb: "text/plain", php: "text/plain", swift: "text/plain", sh: "text/plain",
  bash: "text/plain", zsh: "text/plain", fish: "text/plain", diff: "text/plain", patch: "text/plain",
  ini: "text/plain", conf: "text/plain",
}))

export function isTextMime(mime: string): boolean {
  const normalized = mime.toLowerCase()
  return normalized.startsWith("text/") ||
    normalized === "application/json" ||
    normalized === "application/xml" ||
    normalized === "application/javascript" ||
    normalized === "application/x-javascript" ||
    normalized === "application/sql" ||
    normalized === "application/toml" ||
    normalized === "application/yaml"
}

export function previewMimeForPath(path: string, mime: string): string {
  const normalized = mime.trim().toLowerCase()
  if (normalized && normalized !== "application/octet-stream") return normalized
  const guessed = artifactType(path).toLowerCase()
  if (guessed !== "application/octet-stream") return guessed
  const ext = path.replace(/[?#].*$/, "").split(".").at(-1)?.toLowerCase() ?? ""
  return fallbackTextExtensions.get(ext) ?? "application/octet-stream"
}

export function hasBinaryNulByte(bytes: Uint8Array): boolean {
  const limit = Math.min(bytes.length, 4096)
  for (let index = 0; index < limit; index += 1) {
    if (bytes[index] === 0) return true
  }
  return false
}

function entryKindLabel(kind: string): string {
  if (kind === "directory") return "Folder"
  if (kind === "bundle") return "Bundle"
  if (kind === "report") return "Report"
  if (kind === "video") return "Video"
  if (kind === "audio") return "Audio"
  if (kind === "image") return "Image"
  if (kind === "trace") return "Trace"
  if (kind === "pdf") return "PDF"
  if (kind === "table") return "Table"
  if (kind === "markdown") return "Markdown"
  return "File"
}

export function ArtifactPreview(props: { target: PreviewTarget; close: () => void; inline?: boolean }) {
  const remote = useRemote()
  const target = props.target
  const rawPath = target.reference.resolvedPath
  const normalizedPath = rawPath.replace(/\/+$/, "") || rawPath
  const fallbackName = normalizedPath.split(/[\\/]/).at(-1) ?? normalizedPath
  const identity = { deviceID: target.deviceID, sessionID: target.sessionID, path: rawPath }

  const [refresh, setRefresh] = createSignal(0)
  const [expanded, setExpanded] = createSignal(false)
  const [resolution, setResolution] = createSignal<ArtifactResolution>()
  const [legacyMode, setLegacyMode] = createSignal(false)
  const [subpath, setSubpath] = createSignal("")
  const [kindFilter, setKindFilter] = createSignal("")
  const [textFilter, setTextFilter] = createSignal("")
  const [listing, setListing] = createSignal<ArtifactListPage>()
  let more: AbortController | undefined
  const [listingLoading, setListingLoading] = createSignal(false)
  const [loadingMore, setLoadingMore] = createSignal(false)
  const [selectedEntry, setSelectedEntry] = createSignal<ArtifactListEntry>()
  const [content, setContent] = createSignal<Content>()
  const [error, setError] = createSignal<ErrorState>()
  const [mediaFailed, setMediaFailed] = createSignal(false)
  const [media, setMedia] = createSignal<string>()
  const [tabMedia, setTabMedia] = createSignal<string>()
  const [popup, setPopup] = createSignal<Window>()
  const [confirm, setConfirm] = createSignal(false)
  const [opening, setOpening] = createSignal(false)
  const [source, setSource] = createSignal(false)
  const [zoom, setZoom] = createSignal(false)

  const isFolderRoot = createMemo(() => {
    const resolved = resolution()
    return resolved !== undefined && (resolved.kind === "directory" || resolved.kind === "bundle")
  })
  const viewingFolder = createMemo(() => isFolderRoot() && selectedEntry() === undefined)
  const positionKey = () => {
    const resolved = resolution()
    return resolved === undefined ? undefined : artifactPositionKey({ deviceID: target.deviceID, sessionID: target.sessionID, ownerSessionID: resolved.ownerSessionID, artifactID: resolved.artifactID }, selectedEntry()?.path)
  }

  const activeName = createMemo(() => {
    const entry = selectedEntry()
    if (entry) return entry.name
    const resolved = resolution()
    if (resolved) return resolved.displayName
    return fallbackName
  })

  const activeMime = createMemo(() => {
    const entry = selectedEntry()
    if (entry) return entry.mime || artifactType(entry.path)
    const resolved = resolution()
    if (resolved) return resolved.mime || artifactType(resolved.resolvedPath)
    return artifactType(normalizedPath)
  })

  const isHtml = createMemo(() => activeMime() === "text/html")

  const makeReader = (entry?: ArtifactListEntry, resolved?: ArtifactResolution) =>
    (resource?: string): ArtifactReader => (offset, length, signal, expectedRevision) => {
      const targetPath = resolved?.resolvedPath ?? rawPath
      const effectiveResource = entry
        ? (resource ? joinRelativeResource(entry.path, resource) : entry.path)
        : resource
      const revision = resource ? expectedRevision : (expectedRevision ?? entry?.revision ?? resolved?.revision)
      return remote.store.readArtifact({
        deviceID: target.deviceID,
        sessionID: target.sessionID,
        path: targetPath,
        artifactID: resolved?.artifactID,
        resource: effectiveResource,
        offset,
        length,
        expectedRevision: revision,
      }, signal)
    }

  const [hovered, setHovered] = createSignal<ArtifactListEntry>()
  const [thumbnail, setThumbnail] = createSignal<string>()
  let folderTop = 0
  let returnPath: string | undefined
  const backToFolder = () => {
    returnPath = selectedEntry()?.path
    setError(undefined)
    setConfirm(false)
    setMedia(undefined)
    setSelectedEntry(undefined)
  }
  createEffect(() => {
    const entry = hovered()
    const page = listing()
    const resolved = resolution()
    setThumbnail(undefined)
    if (!entry || !resolved || !viewingFolder() || !page?.items.includes(entry)) return
    const controller = new AbortController()
    let url: string | undefined
    void artifactThumbnail(entry, makeReader(entry, resolved)(), controller.signal).then(blob => {
      if (!blob || controller.signal.aborted) return
      url = URL.createObjectURL(blob)
      setThumbnail(url)
    }, () => undefined)
    onCleanup(() => {
      controller.abort()
      if (url) URL.revokeObjectURL(url)
    })
  })

  const activeReader = (resource?: string) => makeReader(selectedEntry(), resolution())(resource)

  const failWith = (reason: unknown) => setError(classifyArtifactError(reason))

  const openNative = async () => {
    if (opening() || selectedEntry() || !confirm() || !content()) return
    setOpening(true)
    const resolved = resolution()
    const pathToOpen = resolved?.resolvedPath ?? rawPath
    await remote.store.openSessionHtml({ deviceID: target.deviceID, sessionID: target.sessionID, path: pathToOpen }).then(props.close, failWith)
    setOpening(false)
    setConfirm(false)
  }

  let closeButton: HTMLButtonElement | undefined
  onMount(() => {
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.repeat || document.querySelector("dialog[open]")) return
      if (props.inline && !confirm() && !media() && !selectedEntry() && !subpath()) return
      event.preventDefault()
      event.stopPropagation()
      if (confirm()) { setConfirm(false); return }
      if (media()) { setMedia(undefined); return }
      if (selectedEntry()) { backToFolder(); return }
      if (subpath()) { setSubpath(parentSubpath(subpath())); return }
      props.close()
    }
    window.addEventListener("keydown", escape, true)
    onCleanup(() => window.removeEventListener("keydown", escape, true))
    if (props.inline) return
    closeButton?.focus({ preventScroll: true })
    onCleanup(() => {
      if (target.opener instanceof HTMLElement && target.opener.isConnected) target.opener.focus({ preventScroll: true })
    })
    onCleanup(onScreenEvent(screen => {
      if (screen === 20 || screen === 99) closeButton?.focus({ preventScroll: true })
    }))
  })

  const newTab = () => {
    const tab = window.open("about:blank", "_blank")
    if (!tab) { setError({ kind: "error", message: "Your browser blocked the preview tab." }); return }
    tab.opener = null
    tab.document.title = activeName()
    for (const style of document.querySelectorAll('style,link[rel="stylesheet"]')) tab.document.head.append(style.cloneNode(true))
    popup()?.close()
    setTabMedia(undefined)
    setPopup(tab)
    tab.addEventListener("pagehide", () => setPopup(current => current === tab ? undefined : current), { once: true })
  }

  createEffect(() => {
    refresh()
    const controller = new AbortController()
    const signal = controller.signal
    setResolution(undefined)
    setLegacyMode(false)
    setListing(undefined)
    setSelectedEntry(undefined)
    setContent(undefined)
    setMedia(undefined)
    setError(undefined)
    setMediaFailed(false)
    setConfirm(false)
    setSource(false)
    setZoom(false)

    void remote.store.resolveArtifact(identity, signal).then((resolved) => {
      if (signal.aborted) return
      setResolution(resolved)
      if (resolved.status === "ready" && resolved.reportEntry && !subpath()) openReportEntry()
      if (resolved.status === "missing" || resolved.status === "expired" || resolved.status === "generating") {
        setError({ kind: resolved.status, message: statusMessage(resolved) })
      }
    }, (reason: unknown) => {
      if (signal.aborted) return
      if (isUnknownResolveError(reason) && !rawPath.endsWith("/") && !isTaskArtifactPath(rawPath)) {
        setLegacyMode(true)
        return
      }
      failWith(reason)
    })

    onCleanup(() => controller.abort())
  })

  createEffect(() => {
    refresh()
    const resolved = resolution()
    if (!resolved || (resolved.kind !== "directory" && resolved.kind !== "bundle") || resolved.status !== "ready") return
    const currentSubpath = subpath()
    const currentKind = kindFilter()
    const currentFilter = textFilter().trim()
    const controller = new AbortController()
    const signal = controller.signal
    setListing(undefined)
    setLoadingMore(false)
    folderTop = 0
    setHovered(undefined)
    setListingLoading(true)
    setError(undefined)

    void remote.store.listArtifact({
      deviceID: target.deviceID,
      sessionID: target.sessionID,
      artifactID: resolved.artifactID,
      path: resolved.resolvedPath,
      subpath: currentSubpath || undefined,
      kind: currentKind || undefined,
      filter: currentFilter || undefined,
      limit: pageSize,
    }, signal).then((page) => {
      if (signal.aborted) return
      setListingLoading(false)
      if (page.artifactID !== resolved.artifactID || page.subpath !== currentSubpath) {
        failWith(new Error("Artifact changed. Refresh the preview."))
        return
      }
      setListing({
        artifactID: page.artifactID,
        items: page.items,
        totalCount: page.totalCount,
        nextCursor: page.nextCursor,
        reportEntry: page.reportEntry ?? resolved.reportEntry,
        revision: page.revision,
        subpath: page.subpath,
      })
    }, (reason: unknown) => {
      if (signal.aborted) return
      setListingLoading(false)
      failWith(reason)
    })

    onCleanup(() => {
      controller.abort()
      more?.abort()
    })
  })

  const loadMore = () => {
    const resolved = resolution()
    const current = listing()
    if (!resolved || !current?.nextCursor || loadingMore()) return
    const controller = new AbortController()
    more = controller
    setLoadingMore(true)
    void remote.store.listArtifact({
      deviceID: target.deviceID,
      sessionID: target.sessionID,
      artifactID: resolved.artifactID,
      path: resolved.resolvedPath,
      subpath: subpath() || undefined,
      kind: kindFilter() || undefined,
      filter: textFilter().trim() || undefined,
      cursor: current.nextCursor,
      limit: pageSize,
    }, controller.signal).then(page => {
      if (!controller.signal.aborted && listing() === current) setListing(appendArtifactPage(current, page))
    }).catch((reason: unknown) => {
      if (!controller.signal.aborted) failWith(reason)
    }).finally(() => {
      if (!controller.signal.aborted) setLoadingMore(false)
    })
  }

  const openReportEntry = () => {
    const resolved = resolution()
    const reportPath = listing()?.reportEntry ?? resolved?.reportEntry
    if (!resolved || !reportPath) return
    const reportName = reportPath.split("/").at(-1) ?? reportPath
    setSelectedEntry({
      path: reportPath,
      name: reportName,
      kind: "report",
      mime: "text/html",
      size: 0,
      modifiedMs: resolved.modifiedMs,
      revision: "",
    })
  }

  createEffect(() => {
    refresh()
    const resolved = resolution()
    const entry = selectedEntry()
    const legacy = legacyMode()
    const shouldLoadFile = legacy || (resolved !== undefined && resolved.status === "ready" && (entry !== undefined || (resolved.kind !== "directory" && resolved.kind !== "bundle")))
    if (!shouldLoadFile) {
      setContent(undefined)
      return
    }

    const controller = new AbortController()
    const signal = controller.signal
    const urls: string[] = []
    const url = (blob: Blob) => {
      signal.throwIfAborted()
      const value = URL.createObjectURL(blob)
      urls.push(value)
      return value
    }
    setContent(undefined)
    setMedia(undefined)
    setError(undefined)
    setConfirm(false)
    setSource(false)
    setZoom(false)

    const read = makeReader(entry, resolved)()
    const initialMime = entry ? (entry.mime || artifactType(entry.path)) : (resolved?.mime || artifactType(normalizedPath))
    const initialName = entry ? entry.name : (resolved?.displayName ?? fallbackName)
    const initialKind = entry ? entry.kind : (resolved?.kind ?? "file")
    const pinnedRevision = entry?.revision ? entry.revision : (entry ? undefined : resolved?.revision)

    const load = async (): Promise<Content> => {
      const head = await read(0, 0, signal, pinnedRevision)
      const size = head.size
      const revision = head.revision ?? pinnedRevision
      const rawMime = head.mime ?? initialMime
      const mime = previewMimeForPath(initialName, rawMime)
      const isMedia = /^(audio|video)\//.test(mime)
      const isArchive = mime === "application/zip" || initialKind === "trace"
      if (size > (isMedia ? 4 : 32) * chunkSize) {
        const stream = await streamURL(range => artifactResponse(read, size, isMedia ? mime : "application/octet-stream", range, signal, revision), signal)
        return { mime, kind: initialKind, name: initialName, size, revision, url: isMedia ? stream : undefined, download: stream + "?download" }
      }
      const data = await artifactBlob(read, mime, signal, size, revision)
      const download = url(data.slice(0, size, "application/octet-stream"))
      if (isArchive) return { mime, kind: initialKind, name: initialName, size, revision, download }
      if (mime === "image/svg+xml") return { mime, kind: initialKind, name: initialName, size, revision, download, url: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(await data.text())}` }
      if (isTextMime(mime)) {
        const headBytes = new Uint8Array(await data.slice(0, 4096).arrayBuffer())
        if (hasBinaryNulByte(headBytes)) return { mime, kind: initialKind, name: initialName, size, revision, download }
        return { mime, kind: initialKind, name: initialName, size, revision, download, text: await data.text() }
      }
      return { mime, kind: initialKind, name: initialName, size, revision, download, url: url(data) }
    }

    void load().then(result => { if (!signal.aborted) setContent(result) }, reason => { if (!signal.aborted) failWith(reason) })

    onCleanup(() => {
      controller.abort()
      for (const value of urls) URL.revokeObjectURL(value)
      popup()?.close()
    })
  })

  const breadcrumbs = createMemo(() => {
    const parts = subpath().split("/").filter(Boolean)
    return parts.map((segment, index) => ({
      label: segment,
      path: parts.slice(0, index + 1).join("/"),
    }))
  })

  const renderFile = (item: Content, tab?: Window) => <Switch fallback={
    <div class="artifact-preview__fallback">
      <p>{item.kind === "trace" || item.mime === "application/zip"
        ? `Trace archive (${formatArtifactSize(item.size)}). Download the archive to inspect it locally.`
        : item.size > 32 * chunkSize
          ? `File exceeds the in-app preview limit (${formatArtifactSize(item.size)}). Download the original instead.`
          : `No inline preview for ${item.mime} (${formatArtifactSize(item.size)}). Download the original instead.`}</p>
      <a class="button" href={item.download} download={item.name}>Download original</a>
    </div>
  }>
    <Match when={item.text !== undefined && source()}><pre tabindex="0">{item.text}</pre></Match>
    <Match when={item.mime === "text/html" && item.text !== undefined}>
      <ArtifactReport
        html={item.text!}
        filename={item.name}
        reader={activeReader}
        play={tab ? setTabMedia : setMedia}
        fail={(msg) => setError({ kind: "error", message: msg })}
        close={tab ? () => tab.close() : props.close}
      />
    </Match>
    <Match when={item.mime === "text/markdown" && item.text !== undefined}><Markdown text={item.text!} /></Match>
    <Match when={(item.mime === "text/csv" || item.mime === "text/tab-separated-values") && item.text !== undefined}>
      <DataTable text={item.text!} separator={item.mime === "text/csv" ? "," : "\t"} />
    </Match>
    <Match when={item.text !== undefined}><pre tabindex="0">{item.text}</pre></Match>
    <Match when={item.url && item.mime.startsWith("image/") && !mediaFailed()}>
      <button type="button" class="artifact-preview__image" data-cursor={zoom() ? "action" : "zoom-in"} aria-label="Zoom image" aria-pressed={zoom()} on:click={() => setZoom(!zoom())}>
        <img src={item.url} alt={item.name} onError={() => {
          setMediaFailed(true)
          setError({ kind: "unsupported", message: "Cannot display this image. Download the original instead." })
        }} />
      </button>
    </Match>
    <Match when={item.url && item.mime === "application/pdf"}><iframe title={item.name} src={item.url} /></Match>
    <Match when={item.url && /^(audio|video)\//.test(item.mime) && !mediaFailed()}><Player src={item.url!} type={item.mime} fail={(msg) => {
      setMediaFailed(true)
      setError({ kind: "unsupported", message: msg })
    }} /></Match>
  </Switch>

  const renderFolder = () => <div class="artifact-preview__folder" data-artifact-folder="true"
    ref={element => queueMicrotask(() => {
      if (!element.isConnected) return
      element.scrollTop = folderTop
      if (!returnPath) return
      const row = Array.from(element.querySelectorAll<HTMLButtonElement>("[data-artifact-entry]")).find(item => item.dataset.artifactEntry === returnPath)
      const fallback = element.querySelector<HTMLButtonElement>("[data-artifact-open-report]")
      ;(row ?? fallback)?.focus({ preventScroll: true })
      returnPath = undefined
    })}
    onScroll={event => { folderTop = event.currentTarget.scrollTop }}>
    <div class="artifact-preview__toolbar">
      <nav class="artifact-preview__breadcrumbs" aria-label="Folder path">
        <button type="button" class="button button--ghost" aria-current={subpath() === "" ? "location" : undefined} onClick={() => setSubpath("")}>
          {resolution()?.displayName ?? fallbackName}
        </button>
        <For each={breadcrumbs()}>{(crumb, index) => <>
          <span class="artifact-preview__crumb-sep" aria-hidden="true">/</span>
          <button
            type="button"
            class="button button--ghost"
            aria-current={index() === breadcrumbs().length - 1 ? "location" : undefined}
            onClick={() => setSubpath(crumb.path)}
          >
            {crumb.label}
          </button>
        </>}</For>
      </nav>
      <Show when={listing()?.reportEntry ?? resolution()?.reportEntry}>
        <button type="button" class="button" data-artifact-open-report="true" onClick={openReportEntry}>Open report</button>
      </Show>
    </div>
    <div class="artifact-preview__filters">
      <label class="artifact-preview__search">
        <Icon name="search" />
        <input
          type="search"
          aria-label="Filter artifacts"
          placeholder="Filter files…"
          value={textFilter()}
          onInput={(event) => setTextFilter(event.currentTarget.value)}
        />
      </label>
      <div class="artifact-preview__chips" role="group" aria-label="Filter by kind">
        <For each={folderKinds}>{(chip) => (
          <button
            type="button"
            class="button button--ghost artifact-preview__chip"
            aria-pressed={kindFilter() === chip.value}
            data-artifact-kind-filter={chip.value || "all"}
            onClick={() => setKindFilter(chip.value)}
          >
            {chip.label}
          </button>
        )}</For>
      </div>
    </div>
    <Show when={listingLoading() && !listing()}><p role="status">Loading folder…</p></Show>
    <Show when={listing()}>{(page) => <>
      <div class="artifact-preview__summary">
        <span>Showing {page().items.length} of {page().totalCount} {page().totalCount === 1 ? "item" : "items"}</span>
      </div>
      <Show when={page().items.length > 0} fallback={<p class="artifact-preview__empty">No matching artifacts in this folder.</p>}>
        <ul class="artifact-preview__list" role="list">
          <For each={page().items}>{(entry) => (
            <li>
              <button
                type="button"
                class="artifact-preview__row"
                data-artifact-entry={entry.path}
                data-artifact-kind={entry.kind}
                title={entry.name}
                onPointerEnter={() => setHovered(entry)}
                onFocus={() => setHovered(entry)}
                onPointerLeave={() => setHovered(undefined)}
                onBlur={() => setHovered(undefined)}
                onClick={() => {
                  if (entry.kind === "directory") {
                    setSubpath(entry.path)
                    return
                  }
                  setSelectedEntry(entry)
                }}
              >
                <span class="artifact-preview__thumbnail">
                  <Show when={hovered() === entry && thumbnail()} fallback={<Icon name={entry.kind === "directory" ? "folder" : "file"} />}>
                    {url => <img src={url()} alt="" />}
                  </Show>
                </span>
                <span class="artifact-preview__row-name">{entry.name}</span>
                <span class="artifact-preview__row-kind">{entryKindLabel(entry.kind)}</span>
                <span class="artifact-preview__row-size">{entry.kind === "directory" ? "" : formatArtifactSize(entry.size)}</span>
              </button>
            </li>
          )}</For>
        </ul>
      </Show>
      <Show when={page().nextCursor}>
        <div class="artifact-preview__more">
          <button type="button" class="button button--ghost" disabled={loadingMore()} onClick={loadMore}>
            {loadingMore() ? "Loading more…" : `Load more (${page().totalCount - page().items.length} remaining)`}
          </button>
        </div>
      </Show>
    </>}</Show>
  </div>

  const metaSummary = createMemo(() => {
    const entry = selectedEntry()
    if (entry) return `${entryKindLabel(entry.kind)} · ${formatArtifactSize(content()?.size ?? entry.size)}`
    const resolved = resolution()
    if (!resolved) return undefined
    if (resolved.kind === "directory" || resolved.kind === "bundle") {
      const count = listing()?.totalCount ?? resolved.entryCount
      return count !== undefined ? `${entryKindLabel(resolved.kind)} · ${count} ${count === 1 ? "item" : "items"}` : entryKindLabel(resolved.kind)
    }
    return `${entryKindLabel(resolved.kind)} · ${formatArtifactSize(resolved.size)}`
  })

  const surface = () => <>
    <section class="artifact-preview" data-inline={props.inline ? "true" : undefined} data-expanded={expanded()} aria-label={`Preview ${activeName()}`}>
      <Show when={!props.inline || isFolderRoot()}><header>
        <Show when={selectedEntry() && isFolderRoot()}>
          <button type="button" class="button button--ghost" aria-label="Back to folder" title="Browse files" onClick={backToFolder}><Icon name="arrow-left" /><Show when={selectedEntry()?.kind === "report"}>Browse files</Show></button>
        </Show>
        <div class="artifact-preview__title">
          <strong title={resolution()?.resolvedPath ?? rawPath}>{activeName()}</strong>
          <Show when={metaSummary()}>{(meta) => <span class="artifact-preview__meta">{meta()}</span>}</Show>
        </div>
        <Show when={!props.inline}>
        <button type="button" class="button button--ghost button--icon" aria-label="Refresh preview" title="Refresh" onClick={() => setRefresh(v => v + 1)}><Icon name="refresh" /></button>
        <button type="button" class="button button--ghost button--icon" aria-label="Open preview in new tab" title="Open in new tab" disabled={!content()} onClick={newTab}><Icon name="external" /></button>
        <button type="button" class="button button--ghost button--icon" aria-label="Full window" title="Full window" aria-pressed={expanded()} onClick={() => setExpanded(!expanded())}><Icon name="maximize" /></button>
        <Show when={content()}>{item => <a class="button button--ghost button--icon" aria-label="Download original" title="Download original" href={item().download} download={item().name}><Icon name="download" /></a>}</Show>
        <button type="button" ref={closeButton} class="button button--ghost button--icon" aria-label="Close preview" title="Close" onClick={props.close}><Icon name="close" /></button>
        </Show>
      </header></Show>
      <Show when={error()}>{(issue) => (
        <div class="artifact-preview__alert" role="alert" data-error-kind={issue().kind}>
          <span>{issue().message}</span>
          <Show when={issue().kind === "changed" || issue().kind === "generating" || issue().kind === "offline"}>
            <button type="button" class="button button--ghost" onClick={() => setRefresh(v => v + 1)}>Refresh</button>
          </Show>
        </div>
      )}</Show>
      <Show when={confirm()}><div class="artifact-preview__actions"><span>The Session machine may be a different device. Interactive content can access the network and local resources under the default application's permissions.</span>
        <button class="button" type="button" disabled={opening()} onClick={() => void openNative()}>Open on Session machine</button>
        <button class="button button--ghost" type="button" disabled={opening()} onClick={() => setConfirm(false)}>Cancel</button></div></Show>
      <div class="artifact-preview__body" ref={body => {
        const track = (event: Event) => {
          const item = content()
          const key = positionKey()
          const source = event.target
          if (viewingFolder() || !item?.revision || key === undefined) return
          if (source instanceof HTMLMediaElement) artifactPositions.remember(key, item.revision, source.currentTime)
          else if (source instanceof HTMLElement && (source === body || source.parentElement === body)) artifactPositions.remember(key, item.revision, source.scrollTop)
        }
        body.addEventListener("scroll", track, true)
        body.addEventListener("timeupdate", track, true)
        body.addEventListener("loadedmetadata", event => {
          const key = positionKey()
          const revision = content()?.revision
          const at = key === undefined || revision === undefined ? undefined : artifactPositions.recall(key, revision)
          if (at !== undefined && event.target instanceof HTMLMediaElement) event.target.currentTime = at
        }, true)
        createEffect(() => {
          const item = content()
          const key = positionKey()
          if (!item?.revision || viewingFolder() || key === undefined) return
          const at = artifactPositions.recall(key, item.revision)
          if (at === undefined) return
          queueMicrotask(() => {
            body.scrollTop = at
            if (body.firstElementChild instanceof HTMLElement) body.firstElementChild.scrollTop = at
          })
        })
      }}>
        <Show when={viewingFolder()} fallback={
          <Show when={content()} keyed fallback={!error() && <p role="status">Loading {activeName()}…</p>}>{item => renderFile(item)}</Show>
        }>
          {renderFolder()}
        </Show>
        <Show when={media()} keyed>{resource => <ReportMedia read={activeReader(resource)} resource={resource} close={() => setMedia(undefined)} />}</Show>
      </div>
      <Show when={!viewingFolder() && (isHtml() || target.changed || (content()?.text !== undefined && (content()?.mime === "text/html" || content()?.mime === "text/markdown" || content()?.mime === "text/csv" || content()?.mime === "text/tab-separated-values")))}><div class="artifact-preview__actions">
        <Show when={content()?.text !== undefined && (content()?.mime === "text/html" || content()?.mime === "text/markdown" || content()?.mime === "text/csv" || content()?.mime === "text/tab-separated-values")}><button type="button" class="button button--ghost" aria-pressed={source()} onClick={() => setSource(!source())}>{source() ? "Rendered" : "Source"}</button></Show>
        <Show when={target.changed}><button type="button" class="button button--ghost" onClick={() => { props.close(); window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "changes" })) }}>Changes</button></Show>
        <Show when={isHtml() && !selectedEntry() && content() && (legacyMode() || resolution()?.actions.includes("open_native"))}><button type="button" class="button button--ghost" onClick={() => setConfirm(true)}>Open on Session machine…</button></Show>
      </div></Show>
      <Show when={props.inline ? content() : undefined}>{item => <a class="button button--secondary artifact-preview__download" href={item().download} download={item().name}><Icon name="download" />Download {item().name}</a>}</Show>
    </section>
    <Show when={popup()} keyed>{tab => <Portal mount={tab.document.body}>
      <div class="artifact-preview" data-expanded="true">
        <div class="artifact-preview__body">
          <Show when={content()} keyed>{item => renderFile(item, tab)}</Show>
          <Show when={tabMedia()} keyed>{resource => <ReportMedia read={activeReader(resource)} resource={resource} close={() => setTabMedia(undefined)} />}</Show>
        </div>
      </div>
    </Portal>}</Show>
  </>
  return props.inline ? surface() : <Portal>{surface()}</Portal>
}

export function Player(props: { src: string; type: string; fail: (reason: string) => void; onReady?: (video: HTMLVideoElement) => void }) {
  const fail = () => props.fail("Cannot play this format or stream. Download the original instead.")
  let element: HTMLMediaElement | undefined
  onCleanup(() => {
    if (!element) return
    element.pause()
    element.removeAttribute("src")
    element.load()
  })
  return props.type.startsWith("video/")
    ? <video ref={el => { element = el }} controls playsinline preload="metadata" src={props.src} onLoadedMetadata={event => props.onReady?.(event.currentTarget)} onError={fail} />
    : <audio ref={el => { element = el }} controls preload="metadata" src={props.src} onError={fail} />
}

function ReportMedia(props: { read: ArtifactReader; resource: string; close: () => void }) {
  const [src, setSrc] = createSignal<string>()
  const [error, setError] = createSignal<string>()
  const type = artifactType(props.resource)
  const controller = new AbortController()
  const signal = controller.signal
  onMount(() => {
    void props.read(0, 0, signal).then(async result => {
      const url = await streamURL(range => artifactResponse(props.read, result.size, type, range, signal, result.revision), signal)
      if (!signal.aborted) setSrc(url)
    }).catch((reason: unknown) => setError(reason instanceof Error ? reason.message : "Media unavailable"))
  })
  onCleanup(() => controller.abort())
  return <div class="artifact-preview__media">
    <button type="button" class="button button--ghost" on:click={props.close}>Back to report</button>
    <Show when={error()}>{reason => <p role="alert">{reason()}</p>}</Show>
    <Show when={src()}>{url => <><Player src={url()} type={type} fail={setError} /><a class="button button--ghost" href={url() + "?download"} download={props.resource.split("/").at(-1)}>Download</a></>}</Show>
  </div>
}

function DataTable(props: { text: string; separator: "," | "\t" }) {
  const rows = tableRows(props.text, props.separator)
  if (!rows) return <pre tabindex="0">{props.text}</pre>
  return <table><tbody><For each={rows}>{(row, i) => <tr><For each={row}>{cell => i() === 0 ? <th>{cell}</th> : <td>{cell}</td>}</For></tr>}</For></tbody></table>
}
