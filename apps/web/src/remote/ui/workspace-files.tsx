import { For, Show, createEffect, createMemo, createSignal, onCleanup, untrack, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { formatArtifactSize, previewable } from "../artifact"
import type { FileFindResult, FileOption } from "../catalog"
import { copyText } from "./clipboard"
import { onScreenEvent } from "./intelligent/screen-events"
import "./workspace-files.css"

export type WorkspaceFilesProps = {
  readonly page?: boolean
  readonly deviceID: string
  readonly sessionID: string
  readonly connected: boolean
  readonly sessionDirectory?: string
  readonly initialFiles?: readonly FileOption[]
  readonly focusPath?: string
  readonly search: (query: string) => Promise<FileFindResult>
  readonly listDirectory?: (folderPath: string, signal: AbortSignal) => Promise<FileFindResult & { readonly truncated?: boolean }>
  readonly readFile: (path: string, signal: AbortSignal) => Promise<Uint8Array>
  readonly openFile: (path: string) => Promise<void>
  readonly onOpenArtifact?: (path: string, opener: Element | null) => void
  readonly onViewChanges?: () => void
}

export type FileTreeNode = {
  readonly name: string
  readonly path: string
  readonly kind: "directory" | "file"
  readonly depth: number
  readonly file?: FileOption
  readonly children: readonly FileTreeNode[]
}

const fileTypeNames: Readonly<Record<string, string>> = {
  ts: "TypeScript", tsx: "TypeScript", js: "JavaScript", jsx: "JavaScript", mjs: "JavaScript", cjs: "JavaScript",
  css: "CSS", html: "HTML", md: "Markdown", json: "JSON", toml: "TOML", yaml: "YAML", yml: "YAML",
  rs: "Rust", py: "Python", go: "Go", sh: "Shell", txt: "Text", pdf: "PDF",
  png: "Image", jpg: "Image", jpeg: "Image", gif: "Image", webp: "Image", svg: "Image",
  wav: "Audio", mp3: "Audio", m4a: "Audio", mp4: "Video", webm: "Video",
}

export function fileTypeName(name: string): string {
  const dot = name.lastIndexOf(".")
  if (dot <= 0) return "File"
  const extension = name.slice(dot + 1).toLowerCase()
  return fileTypeNames[extension] ?? `${extension.toUpperCase()} file`
}

const maxPreviewBytes = 512 * 1024
const maxSearchQueryChars = 200
const autoExpandAllLimit = 25

export function canOpenHtmlPath(path: string): boolean {
  return /\.html?$/i.test(path)
}

export function canPreviewArtifactPath(path: string): boolean {
  return previewable(path)
}

export function normalizeWorkspacePath(path: string): string {
  const normalized = path.replaceAll("\\", "/").replace(/\/+/g, "/")
  const trimmed = normalized.replace(/^(?:\.\/)+/, "").replace(/^\/+|\/+$/g, "")
  return trimmed
}

export function isSafeWorkspacePath(path: string): boolean {
  if (!path || /^(?:[\\/]|[a-z]:|~[\\/])/i.test(path)) return false
  for (let index = 0; index < path.length; index += 1) {
    const code = path.charCodeAt(index)
    if (code <= 0x1f || code === 0x7f) return false
  }
  const normalized = normalizeWorkspacePath(path)
  if (!normalized) return false
  return !normalized.split("/").some((segment) => segment === ".." || segment === ".")
}

export function parentFolderPath(path: string): string {
  const normalized = normalizeWorkspacePath(path)
  const slash = normalized.lastIndexOf("/")
  if (slash <= 0) return ""
  return normalized.slice(0, slash)
}

export function ancestorFolders(path: string): readonly string[] {
  const parent = parentFolderPath(path)
  if (!parent) return []
  const segments = parent.split("/")
  const result: string[] = []
  for (let index = 0; index < segments.length; index += 1) {
    result.push(segments.slice(0, index + 1).join("/"))
  }
  return result
}

export function folderBreadcrumbs(folderPath: string): readonly { readonly label: string; readonly path: string }[] {
  const normalized = normalizeWorkspacePath(folderPath)
  if (!normalized) return []
  const segments = normalized.split("/")
  return segments.map((segment, index) => ({
    label: segment,
    path: segments.slice(0, index + 1).join("/"),
  }))
}

type MutableTreeNode = {
  readonly name: string
  readonly path: string
  kind: "directory" | "file"
  file?: FileOption
  readonly children: Map<string, MutableTreeNode>
}

function finalizeNodes(nodes: Iterable<MutableTreeNode>, depth: number): FileTreeNode[] {
  const sorted = Array.from(nodes).sort((a, b) => {
    if (a.kind !== b.kind) return a.kind === "directory" ? -1 : 1
    return a.name.localeCompare(b.name, undefined, { sensitivity: "base" })
  })
  return sorted.map((node) => ({
    name: node.name,
    path: node.path,
    kind: node.kind,
    depth,
    ...(node.file ? { file: node.file } : {}),
    children: finalizeNodes(node.children.values(), depth + 1),
  }))
}

export function buildFileTree(entries: readonly FileOption[], scopeFolder?: string): readonly FileTreeNode[] {
  const scope = normalizeWorkspacePath(scopeFolder ?? "")
  const scopePrefix = scope ? `${scope}/` : ""
  const root = new Map<string, MutableTreeNode>()

  for (const entry of entries) {
    if (!isSafeWorkspacePath(entry.path)) continue
    const normalized = normalizeWorkspacePath(entry.path)
    if (!normalized) continue
    if (scope && !normalized.startsWith(scopePrefix)) continue
    const relative = scope ? normalized.slice(scopePrefix.length) : normalized
    const segments = relative.split("/").filter(Boolean)
    if (segments.length === 0) continue

    let cursor = root
    for (let index = 0; index < segments.length; index += 1) {
      const name = segments[index]!
      const isLast = index === segments.length - 1
      const relativePath = segments.slice(0, index + 1).join("/")
      const fullPath = scope ? `${scope}/${relativePath}` : relativePath
      let node = cursor.get(name)
      if (!node) {
        node = {
          name,
          path: fullPath,
          kind: isLast ? entry.kind : "directory",
          ...(isLast ? { file: { ...entry, path: normalized } } : {}),
          children: new Map(),
        }
        cursor.set(name, node)
      }
      if (!isLast || entry.kind === "directory") node.kind = "directory"
      if (isLast && !node.file) node.file = { ...entry, path: normalized }
      cursor = node.children
    }
  }

  return finalizeNodes(root.values(), 0)
}

export function flattenVisibleTree(
  nodes: readonly FileTreeNode[],
  expanded: ReadonlySet<string>,
): readonly FileTreeNode[] {
  const flat: FileTreeNode[] = []
  const visit = (items: readonly FileTreeNode[]) => {
    for (const node of items) {
      flat.push(node)
      if (node.kind === "directory" && expanded.has(node.path)) {
        visit(node.children)
      }
    }
  }
  visit(nodes)
  return flat
}

function initialExpandedSet(entries: readonly FileOption[]): Set<string> {
  const expanded = new Set<string>()
  const expandAll = entries.length <= autoExpandAllLimit
  for (const entry of entries) {
    const ancestors = ancestorFolders(entry.path)
    if (expandAll) {
      for (const folder of ancestors) expanded.add(folder)
      continue
    }
    if (ancestors[0]) expanded.add(ancestors[0])
  }
  return expanded
}

function summarizeEntries(entries: readonly FileOption[]): string {
  const deduped = new Map<string, FileOption["kind"]>()
  for (const entry of entries) {
    const path = normalizeWorkspacePath(entry.path)
    if (!path) continue
    if (deduped.get(path) === "directory") continue
    deduped.set(path, entry.kind)
  }
  let fileCount = 0
  let folderCount = 0
  for (const kind of deduped.values()) {
    if (kind === "directory") folderCount += 1
    if (kind === "file") fileCount += 1
  }
  const parts: string[] = []
  if (fileCount > 0 || folderCount === 0) parts.push(`${fileCount} ${fileCount === 1 ? "file" : "files"}`)
  if (folderCount > 0) parts.push(`${folderCount} ${folderCount === 1 ? "folder" : "folders"}`)
  return parts.join(" · ")
}

function workspaceRootLabel(directory?: string): string {
  const cleaned = directory?.replace(/[\\/]+$/, "") ?? ""
  const base = cleaned.split(/[\\/]/).at(-1) ?? ""
  return base || "Workspace"
}

function decodePreview(bytes: Uint8Array): { readonly text?: string; readonly note?: string } {
  if (bytes.byteLength > maxPreviewBytes) return { note: "File exceeds the 512 KiB inline preview limit." }
  const slice = bytes.subarray(0, Math.min(bytes.byteLength, 4096))
  if (slice.includes(0)) return { note: "Binary file preview is unavailable." }
  return { text: new TextDecoder("utf-8", { fatal: false }).decode(bytes) }
}

function mergeFileOptions(existing: readonly FileOption[], incoming: readonly FileOption[]): readonly FileOption[] {
  const map = new Map<string, FileOption>()
  for (const entry of existing) {
    if (!isSafeWorkspacePath(entry.path)) continue
    const path = normalizeWorkspacePath(entry.path)
    if (!path) continue
    map.set(path, { ...entry, path })
  }
  for (const entry of incoming) {
    if (!isSafeWorkspacePath(entry.path)) continue
    const path = normalizeWorkspacePath(entry.path)
    if (!path) continue
    const prev = map.get(path)
    map.set(path, { ...entry, path, kind: prev?.kind === "directory" || entry.kind === "directory" ? "directory" : "file" })
  }
  return Array.from(map.values())
}

export function WorkspaceFiles(props: WorkspaceFilesProps): JSX.Element {
  const [query, setQuery] = createSignal("")
  const [files, setFiles] = createSignal<readonly FileOption[]>(props.initialFiles ?? [])
  const [activeFolder, setActiveFolder] = createSignal("")
  const [expandedDirs, setExpandedDirs] = createSignal<ReadonlySet<string>>(initialExpandedSet(props.initialFiles ?? []))
  const [selectedPath, setSelectedPath] = createSignal<string>()
  const [selectedKind, setSelectedKind] = createSignal<"file" | "directory">("file")
  const [focusedPath, setFocusedPath] = createSignal<string>()
  const [content, setContent] = createSignal<string>()
  const [fileSize, setFileSize] = createSignal<number>()
  const [note, setNote] = createSignal<string>()
  const [error, setError] = createSignal<string>()
  const [searching, setSearching] = createSignal(false)
  const [loadingFile, setLoadingFile] = createSignal(false)
  const [truncated, setTruncated] = createSignal(false)
  const [loadingDir, setLoadingDir] = createSignal(false)
  const [statusMessage, setStatusMessage] = createSignal<string>()
  let root: HTMLElement | undefined
  let searchInput: HTMLInputElement | undefined
  let searchToken = 0
  let fileAbort: AbortController | undefined
  let dirAbort: AbortController | undefined
  const rowRefs = new Map<string, HTMLButtonElement>()

  const [opening, setOpening] = createSignal(false)
  const scopeKey = createMemo(() => JSON.stringify([props.deviceID, props.sessionID, props.sessionDirectory]))
  createEffect(() => {
    void scopeKey()
    fileAbort?.abort()
    dirAbort?.abort()
    searchToken += 1
    rowRefs.clear()
    const seeded = props.initialFiles ?? []
    setFiles(seeded)
    setTruncated(false)
    setQuery("")
    setActiveFolder("")
    setExpandedDirs(initialExpandedSet(seeded))
    setSelectedPath(undefined)
    setSelectedKind("file")
    setFocusedPath(undefined)
    setContent(undefined)
    setFileSize(undefined)
    setNote(undefined)
    setError(undefined)
    setSearching(false)
    setLoadingFile(false)
    setLoadingDir(false)
    setStatusMessage(undefined)
  })

  createEffect(() => {
    if (props.connected) return
    fileAbort?.abort()
    dirAbort?.abort()
    searchToken += 1
    setSearching(false)
    setLoadingDir(false)
    setLoadingFile(false)
  })

  onCleanup(() => {
    fileAbort?.abort()
    dirAbort?.abort()
    searchToken += 1
    rowRefs.clear()
  })

  onCleanup(onScreenEvent((screen) => {
    if (screen !== 96) return
    root?.scrollIntoView({ block: "nearest" })
    searchInput?.focus({ preventScroll: true })
  }))

  const scopedEntries = createMemo(() => {
    const scope = normalizeWorkspacePath(activeFolder())
    if (!scope) return files()
    const prefix = `${scope}/`
    return files().filter((entry) => {
      const normalized = normalizeWorkspacePath(entry.path)
      return normalized.startsWith(prefix)
    })
  })

  const treeNodes = createMemo(() => buildFileTree(files(), activeFolder()))
  const visibleRows = createMemo(() => props.page ? treeNodes() : flattenVisibleTree(treeNodes(), expandedDirs()))
  const breadcrumbs = createMemo(() => folderBreadcrumbs(activeFolder()))
  const summaryText = createMemo(() => summarizeEntries(scopedEntries()))

  const containingFolder = createMemo(() => {
    const current = selectedPath()
    if (!current) return activeFolder()
    if (selectedKind() === "directory") return normalizeWorkspacePath(current)
    return parentFolderPath(current)
  })

  const fullCopyPath = (relativePath: string) => {
    const normalized = normalizeWorkspacePath(relativePath)
    if (!normalized) return props.sessionDirectory ?? ""
    return normalized
  }

  const expandAncestors = (path: string) => {
    const ancestors = ancestorFolders(path)
    if (ancestors.length === 0) return
    setExpandedDirs((current) => {
      const next = new Set(current)
      for (const folder of ancestors) next.add(folder)
      return next
    })
  }

  const loadFolder = async (folderPath: string) => {
    if (folderPath && !isSafeWorkspacePath(folderPath)) {
      setError("Invalid folder path.")
      return
    }
    const normalized = normalizeWorkspacePath(folderPath)
    searchToken += 1
    setSearching(false)
    if (!props.listDirectory || !props.connected) return
    dirAbort?.abort()
    const controller = new AbortController()
    dirAbort = controller
    setLoadingDir(true)
    setError(undefined)
    await props.listDirectory(normalized, controller.signal).then((result) => {
      if (controller.signal.aborted) return
      setLoadingDir(false)
      if (result.status !== "ok") {
        setError(result.message)
        return
      }
      setFiles(current => mergeFileOptions(current.filter(entry => parentFolderPath(entry.path) !== normalized), result.files))
      setTruncated(result.truncated === true)
      if (normalized) expandAncestors(normalized)
    }, (reason: unknown) => {
      if (controller.signal.aborted) return
      setLoadingDir(false)
      setError(reason instanceof Error ? reason.message : "Could not list folder.")
    })
  }

  const runSearch = async (event?: SubmitEvent, overrideQuery?: string) => {
    event?.preventDefault()
    if (!props.connected) {
      setError("Connect to search workspace files.")
      return
    }
    const trimmed = (overrideQuery ?? query()).trim()
    if (!trimmed) {
      setError("Enter a file search query.")
      return
    }
    if (trimmed.length > maxSearchQueryChars) {
      setError(`Search query must be ${maxSearchQueryChars} characters or fewer.`)
      return
    }
    dirAbort?.abort()
    setLoadingDir(false)
    const token = ++searchToken
    setSearching(true)
    setError(undefined)
    setStatusMessage(undefined)
    await props.search(trimmed).then((result) => {
      if (token !== searchToken) return
      setSearching(false)
      if (result.status !== "ok") {
        setError(result.message)
        return
      }
      const safe = result.files.filter((entry) => isSafeWorkspacePath(entry.path))
      setTruncated(false)
      setFiles(safe)
      setExpandedDirs(initialExpandedSet(safe))
      const selected = selectedPath()
      if (selected) expandAncestors(selected)
    }, (reason: unknown) => {
      if (token !== searchToken) return
      setSearching(false)
      setError(reason instanceof Error ? reason.message : "Could not search workspace files.")
    })
  }

  const toggleDirectory = (path: string) => {
    fileAbort?.abort()
    setLoadingFile(false)
    setError(undefined)
    const normalized = normalizeWorkspacePath(path)
    const isExpanded = expandedDirs().has(normalized)
    setExpandedDirs((current) => {
      const next = new Set(current)
      if (isExpanded) next.delete(normalized)
      if (!isExpanded) next.add(normalized)
      return next
    })
    setSelectedPath(normalized)
    setSelectedKind("directory")
    setFocusedPath(normalized)
    setContent(undefined)
    setFileSize(undefined)
    setNote(undefined)
    setStatusMessage(undefined)
    if (!isExpanded && props.listDirectory) void loadFolder(normalized)
  }

  const focusFolder = (folderPath: string) => {
    const normalized = normalizeWorkspacePath(folderPath)
    setActiveFolder(normalized)
    setStatusMessage(undefined)
    if (normalized) {
      expandAncestors(normalized)
      setExpandedDirs((current) => {
        const next = new Set(current)
        next.add(normalized)
        return next
      })
    }
    if (props.listDirectory && props.connected) void loadFolder(normalized)
  }

  const searchFolder = (folderPath: string) => {
    const normalized = normalizeWorkspacePath(folderPath)
    if (!normalized) return
    setQuery(normalized)
    focusFolder(normalized)
    void runSearch(undefined, normalized)
  }

  const clearSearch = () => {
    searchToken += 1
    fileAbort?.abort()
    dirAbort?.abort()
    setSearching(false)
    setLoadingDir(false)
    setLoadingFile(false)
    setQuery("")
    setActiveFolder("")
    setError(undefined)
    setStatusMessage(undefined)
    const seeded = props.initialFiles ?? []
    setFiles(seeded)
    setExpandedDirs(initialExpandedSet(seeded))
    setSelectedPath(undefined)
    setContent(undefined)
    if (props.listDirectory && props.connected) void loadFolder("")
    searchInput?.focus({ preventScroll: true })
  }

  const selectFile = async (path: string) => {
    if (!isSafeWorkspacePath(path)) {
      setError("Invalid file path.")
      return
    }
    const normalized = normalizeWorkspacePath(path)
    if (!props.connected) {
      setError("Connect to read workspace files.")
      return
    }
    fileAbort?.abort()
    const controller = new AbortController()
    fileAbort = controller
    expandAncestors(normalized)
    setSelectedPath(normalized)
    setSelectedKind("file")
    setFocusedPath(normalized)
    setContent(undefined)
    setFileSize(undefined)
    setNote(undefined)
    setError(undefined)
    setStatusMessage(undefined)
    setLoadingFile(true)
    await props.readFile(normalized, controller.signal).then((bytes) => {
      if (controller.signal.aborted) return
      setFileSize(bytes.byteLength)
      const decoded = decodePreview(bytes)
      setContent(decoded.text)
      setNote(decoded.note)
      setLoadingFile(false)
    }, (reason: unknown) => {
      if (controller.signal.aborted) return
      setLoadingFile(false)
      setError(reason instanceof Error ? reason.message : "Could not read file.")
    })
  }

  const focusRow = (path: string) => {
    setFocusedPath(path)
    rowRefs.get(path)?.focus({ preventScroll: false })
  }

  const handleTreeKeyDown = (event: KeyboardEvent, node: FileTreeNode) => {
    const rows = visibleRows()
    const index = rows.findIndex((item) => item.path === node.path)
    if (index < 0) return

    if (event.key === "ArrowDown") {
      event.preventDefault()
      const next = rows[index + 1]
      if (next) focusRow(next.path)
      return
    }
    if (event.key === "ArrowUp") {
      event.preventDefault()
      const prev = rows[index - 1]
      if (prev) focusRow(prev.path)
      return
    }
    if (event.key === "Home") {
      event.preventDefault()
      const first = rows[0]
      if (first) focusRow(first.path)
      return
    }
    if (event.key === "End") {
      event.preventDefault()
      const last = rows.at(-1)
      if (last) focusRow(last.path)
      return
    }
    if (event.key === "ArrowRight" && node.kind === "directory") {
      event.preventDefault()
      if (!expandedDirs().has(node.path)) {
        toggleDirectory(node.path)
        return
      }
      const firstChild = rows[index + 1]
      if (firstChild && firstChild.depth > node.depth) focusRow(firstChild.path)
      return
    }
    if (event.key === "ArrowLeft") {
      event.preventDefault()
      if (node.kind === "directory" && expandedDirs().has(node.path)) {
        toggleDirectory(node.path)
        return
      }
      const parent = parentFolderPath(node.path)
      if (parent && rows.some((row) => row.path === parent)) focusRow(parent)
      return
    }
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault()
      if (node.kind === "directory") {
        toggleDirectory(node.path)
        return
      }
      void selectFile(node.path)
    }
  }

  const handleCopy = async (value: string, successLabel: string, failureLabel: string) => {
    if (!value) return
    const path = selectedPath()
    const owner = scopeKey()
    const copied = await copyText(value).catch(() => false)
    if (owner !== scopeKey() || path !== selectedPath()) return
    setStatusMessage(copied ? successLabel : failureLabel)
  }

  const openSelectedHtml = async () => {
    const path = selectedPath()
    if (!path || !isSafeWorkspacePath(path) || selectedKind() !== "file" || !props.connected || !canOpenHtmlPath(path)) return
    if (opening()) return
    setOpening(true)
    setError(undefined)
    setStatusMessage(undefined)
    const activeScope = scopeKey()
    const targetPath = path
    await props.openFile(path).then(
      () => {
        if (scopeKey() !== activeScope || selectedPath() !== targetPath) return
        setStatusMessage("Opened on Session machine.")
      },
      (reason: unknown) => {
        if (scopeKey() !== activeScope || selectedPath() !== targetPath) return
        setError(reason instanceof Error ? reason.message : "Could not open file.")
      },
    ).finally(() => setOpening(false))
  }

  const connected = createMemo(() => props.connected)
  const focusPath = createMemo(() => props.focusPath)
  const canList = createMemo(() => props.listDirectory !== undefined)
  createEffect(() => {
    scopeKey()
    if (!connected()) return
    const incoming = focusPath()
    if (!incoming) {
      if (canList()) untrack(() => void loadFolder(""))
      return
    }
    if (!isSafeWorkspacePath(incoming)) {
      setError("This change is outside the Session workspace.")
      return
    }
    const normalized = normalizeWorkspacePath(incoming)
    const parent = parentFolderPath(normalized)
    setActiveFolder(parent)
    untrack(() => {
      if (props.listDirectory) void loadFolder(parent)
      void selectFile(normalized)
    })
  })

  const openArtifactTarget = (path: string, opener: Element | null) => {
    if (!props.onOpenArtifact) return
    const target = selectedKind() === "directory" && !path.endsWith("/") ? `${path}/` : path
    props.onOpenArtifact(target, opener)
  }

  const activeTabPath = createMemo(() => {
    const focused = focusedPath()
    const rows = visibleRows()
    if (focused && rows.some((row) => row.path === focused)) return focused
    return rows[0]?.path
  })

  return (
    <section ref={root} class="workspace-files" classList={{ "workspace-files--page": props.page }} aria-label="Workspace files">
      <header class="workspace-files__head">
        <Show when={!props.page}>
        <div class="workspace-files__title-row">
          <h3>Workspace files</h3>
          <Show when={files().length > 0}>
            <span class="workspace-files__count">{summaryText()}</span>
          </Show>
        </div>
        </Show>

        <nav class="workspace-files__crumbs" aria-label="Folder path">
          <button
            type="button"
            class="workspace-files__crumb"
            aria-current={activeFolder() === "" ? "location" : undefined}
            onClick={() => focusFolder("")}
          >
            {workspaceRootLabel(props.sessionDirectory)}
          </button>
          <For each={breadcrumbs()}>{(crumb, index) => (
            <>
              <span class="workspace-files__crumb-sep" aria-hidden="true">/</span>
              <button
                type="button"
                class="workspace-files__crumb"
                aria-current={index() === breadcrumbs().length - 1 ? "location" : undefined}
                onClick={() => focusFolder(crumb.path)}
              >
                {crumb.label}
              </button>
            </>
          )}</For>
        </nav>

        <Show when={!props.page || !props.listDirectory}>
        <form class="workspace-files__search" onSubmit={(event) => void runSearch(event)}>
          <div class="workspace-files__search-box">
            <Icon name="search" size={14} />
            <input
              ref={searchInput}
              type="search"
              class="input"
              aria-label="Search workspace files"
              placeholder="Search files…"
              maxlength={maxSearchQueryChars}
              value={query()}
              onInput={(event) => setQuery(event.currentTarget.value)}
            />
          </div>
          <button type="submit" class="button button--secondary button--small" disabled={!props.connected || searching()}>
            {searching() ? "Searching…" : "Find"}
          </button>
          <Show when={query().length > 0 || activeFolder().length > 0}>
            <button type="button" class="button button--ghost button--small" onClick={clearSearch}>
              Clear
            </button>
          </Show>
        </form>
        </Show>
      </header>

      <Show when={error()}><p class="workspace-files__error" role="alert">{error()}</p></Show>
      <Show when={truncated()}><p class="workspace-files__empty" role="status">Only part of this folder is listed. Search for a specific file.</p></Show>
      <Show when={loadingDir()}><p class="workspace-files__empty" role="status">Listing folder…</p></Show>

      <Show when={!props.page && activeFolder()}>
        <div class="workspace-files__scope-bar">
          <span>Folder: <code>{activeFolder()}</code></span>
          <div class="workspace-files__actions">
            <Show when={!props.listDirectory}>
              <button
                type="button"
                class="button button--ghost button--small"
                disabled={!props.connected || searching()}
                onClick={() => searchFolder(activeFolder())}
              >
                Find in folder
              </button>
            </Show>
            <button
              type="button"
              class="button button--ghost button--small"
              onClick={() => focusFolder("")}
            >
              All results
            </button>
          </div>
        </div>
      </Show>

      <Show
        when={visibleRows().length > 0}
        fallback={
          <p class="workspace-files__empty">
            {activeFolder()
              ? "No loaded matches inside this folder."
              : props.page && props.listDirectory ? "This folder has no files." : "Search to browse authorized files in this Session."}
          </p>
        }
      >
        <div class="workspace-files__tree" role={props.page ? "group" : "tree"} aria-label="Workspace file tree">
          <For each={visibleRows()}>{(node) => {
            const isDir = node.kind === "directory"
            const isExpanded = () => isDir && expandedDirs().has(node.path)
            const isSelected = () => selectedPath() === node.path
            return (
              <button
                ref={(el) => { rowRefs.set(node.path, el) }}
                type="button"
                role={props.page ? undefined : "treeitem"}
                class="workspace-files__row"
                data-kind={node.kind}
                aria-level={props.page ? undefined : node.depth + 1}
                aria-expanded={isDir && !props.page ? isExpanded() : undefined}
                aria-selected={props.page ? undefined : isSelected()}
                aria-current={props.page && isSelected() ? "true" : undefined}
                tabindex={props.page || activeTabPath() === node.path ? 0 : -1}
                title={node.path}
                style={{ "--tree-depth": String(node.depth) }}
                onKeyDown={(event) => { if (!props.page) handleTreeKeyDown(event, node) }}
                onClick={() => {
                  if (isDir && props.page) {
                    setSelectedPath(undefined)
                    focusFolder(node.path)
                    return
                  }
                  if (isDir) {
                    toggleDirectory(node.path)
                    return
                  }
                  void selectFile(node.path)
                }}
              >
                <Show when={!props.page}>
                  <span class="workspace-files__row-chevron" aria-hidden="true">
                    <Show when={isDir}>
                      <Icon name={isExpanded() ? "chevron-down" : "chevron-right"} size={13} />
                    </Show>
                  </span>
                </Show>
                <span class="workspace-files__row-icon" aria-hidden="true">
                  <Icon name={isDir ? "folder" : "file"} size={14} />
                </span>
                <span class="workspace-files__row-name">
                  {node.name}
                  <Show when={props.page}><small>{isDir ? "Folder" : fileTypeName(node.name)}</small></Show>
                </span>
                <Show when={props.page}><span class="workspace-files__row-go" aria-hidden="true"><Icon name="chevron-right" size={14} /></span></Show>
              </button>
            )
          }}</For>
        </div>
      </Show>

      <Show when={selectedPath()}>{(path) => (
        <article class="workspace-files__preview" aria-label={selectedKind() === "directory" ? `Folder ${path()}` : `Preview of ${path()}`}>
          <Show when={!props.page}>
          <div class="workspace-files__preview-head">
            <div class="workspace-files__preview-meta">
              <code>{path()}</code>
              <span class="workspace-files__containing">
                {selectedKind() === "directory" ? "Folder" : `Containing folder: ${containingFolder() || "Workspace root"}`}
                <Show when={fileSize() !== undefined}><span> · {formatArtifactSize(fileSize()!)}</span></Show>
              </span>
            </div>
            <div class="workspace-files__actions">
              <button
                type="button"
                class="button button--ghost button--small"
                onClick={() => focusFolder(containingFolder())}
              >
                {selectedKind() === "directory" ? "Browse folder" : "Show folder"}
              </button>
              <button
                type="button"
                class="button button--ghost button--small"
                onClick={() => void handleCopy(fullCopyPath(path()), "Copied path.", "Could not copy path.")}
              >
                <Icon name="copy" size={13} />
                <span>Copy path</span>
              </button>
              <Show when={containingFolder() !== "" && selectedKind() === "file"}>
                <button
                  type="button"
                  class="button button--ghost button--small"
                  onClick={() => void handleCopy(fullCopyPath(containingFolder()), "Copied folder path.", "Could not copy folder path.")}
                >
                  Copy folder
                </button>
              </Show>
              <Show when={content() !== undefined}>
                <button
                  type="button"
                  class="button button--ghost button--small"
                  onClick={() => void handleCopy(content()!, "Copied code.", "Could not copy code.")}
                >
                  Copy code
                </button>
              </Show>
              <Show when={selectedKind() === "file" && canOpenHtmlPath(path())}>
                <button
                  type="button"
                  class="button button--ghost button--small"
                  disabled={!props.connected || opening()}
                  onClick={() => void openSelectedHtml()}
                >
                  <Icon name="external" size={13} />
                  <span>Open HTML</span>
                </button>
              </Show>
              <Show when={props.onOpenArtifact && (selectedKind() === "directory" || canPreviewArtifactPath(path()))}>
                <button
                  type="button"
                  class="button button--ghost button--small"
                  onClick={(event) => openArtifactTarget(path(), event.currentTarget)}
                >
                  Open preview
                </button>
              </Show>
              <Show when={props.onViewChanges}>
                <button
                  type="button"
                  class="button button--ghost button--small"
                  onClick={() => props.onViewChanges?.()}
                >
                  View changes
                </button>
              </Show>
            </div>
          </div>
          </Show>
          <Show when={loadingFile()}><p class="workspace-files__empty" role="status">Reading file…</p></Show>
          <Show when={note()}><p class="workspace-files__empty" role="status">{note()}</p></Show>
          <Show when={statusMessage()}><p class="workspace-files__empty" role="status">{statusMessage()}</p></Show>
          <Show when={content() !== undefined}><pre tabindex="0"><code>{content()}</code></pre></Show>
          <Show when={props.page}>
            <div class="workspace-files__actions">
              <Show when={content() !== undefined}>
                <button type="button" class="button button--secondary button--small" onClick={() => void handleCopy(content()!, "Copied code.", "Could not copy code.")}>Copy code</button>
              </Show>
              <Show when={content() === undefined && !loadingFile() && props.onOpenArtifact && canPreviewArtifactPath(path())}>
                <button type="button" class="button button--secondary button--small" onClick={(event) => openArtifactTarget(path(), event.currentTarget)}>Open preview</button>
              </Show>
              <Show when={props.onViewChanges}>
                <button type="button" class="button button--secondary button--small" onClick={() => props.onViewChanges?.()}>View changes</button>
              </Show>
            </div>
          </Show>
        </article>
      )}</Show>
    </section>
  )
}
