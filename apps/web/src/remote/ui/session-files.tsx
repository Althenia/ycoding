import { Show, createMemo, createSignal, type JSX } from "solid-js"
import { useRemote } from "../context"
import { describeOutcome } from "../outcome"
import { readFsBrowse } from "../queries"
import type { FileFindResult } from "../catalog"
import { ArtifactPreview, type PreviewTarget } from "./artifact-preview"
import { resolveFileReference } from "./transcript-links"
import { WorkspaceFiles, isSafeWorkspacePath } from "./workspace-files"

export function createSessionFiles() {
  const remote = useRemote()
  const state = remote.state
  const target = createMemo(() => {
    const deviceID = state().activeDeviceID
    const sessionID = state().activeSessionID
    return deviceID && sessionID ? { deviceID, sessionID } : undefined
  }, undefined, { equals: (previous, next) => previous?.deviceID === next?.deviceID && previous?.sessionID === next?.sessionID })
  const sessionDirectory = createMemo(() => {
    const current = state()
    if (!current.activeSessionID) return undefined
    const selected = current.selectedSessionInfo
    if (selected?.id === current.activeSessionID && selected.directory) return selected.directory
    return current.sessions?.find(session => session.id === current.activeSessionID)?.directory
  })
  const listDirectory = async (folder: string, signal: AbortSignal): Promise<FileFindResult & { readonly truncated?: boolean }> => {
    const current = remote.scope()
    const root = sessionDirectory()?.replaceAll("\\", "/").replace(/\/+$/, "")
    if (!current || !root || (folder && !isSafeWorkspacePath(folder))) return { status: "failed", message: "Session folder unavailable." }
    const directory = folder ? `${root}/${folder}` : root
    const fence = remote.store.selectionFence()
    const outcome = await remote.store.link.request(current, "fs.browse", { input: { directory, includeFiles: true, showHidden: false }, signal, timeoutMs: 10_000 })
    if (signal.aborted || remote.store.selectionFence() !== fence) return { status: "failed", message: "Session changed while reading the folder." }
    if (outcome.status !== "ok") return { status: "failed", message: describeOutcome(outcome, "Folder browser") }
    const listing = readFsBrowse(outcome.value)
    if (!listing || listing.directory.replaceAll("\\", "/") !== directory) return { status: "failed", message: "The machine returned a different folder. Refresh to retry." }
    return {
      status: "ok",
      files: listing.entries.flatMap(entry => {
        if (!isSafeWorkspacePath(entry.name) || /[\\/]/.test(entry.name) || entry.path.replaceAll("\\", "/") !== `${directory}/${entry.name}`) return []
        return [{ path: folder ? `${folder}/${entry.name}` : entry.name, kind: entry.type, uri: entry.path }]
      }),
      truncated: listing.truncated,
    }
  }
  return { target, directory: sessionDirectory, listDirectory }
}

export function SessionFiles(props: {
  readonly target: { readonly deviceID: string; readonly sessionID: string }
  readonly files: ReturnType<typeof createSessionFiles>
  readonly page?: boolean
  readonly focusPath?: string
  readonly onViewChanges: () => void
  readonly onPreview: (target: PreviewTarget) => void
  readonly changed: (path: string) => boolean
}): JSX.Element {
  const remote = useRemote()
  const state = remote.state
  return <WorkspaceFiles
    page={props.page}
    deviceID={props.target.deviceID}
    sessionID={props.target.sessionID}
    connected={state().connection.kind === "connected"}
    focusPath={props.focusPath}
    sessionDirectory={props.files.directory()}
    listDirectory={props.files.directory() ? props.files.listDirectory : undefined}
    onViewChanges={props.onViewChanges}
    onOpenArtifact={(path, opener) => props.onPreview({
      reference: resolveFileReference({ raw: path, path }, props.files.directory()),
      deviceID: props.target.deviceID,
      sessionID: props.target.sessionID,
      generation: state().generation,
      opener,
      changed: props.changed(path),
    })}
    search={(query) => remote.store.findFiles({ sessionID: props.target.sessionID }, query, 50)}
    readFile={(path, signal) => remote.store.loadSessionFile({ deviceID: props.target.deviceID, sessionID: props.target.sessionID, path }, signal)}
    openFile={(path) => remote.store.openSessionHtml({ deviceID: props.target.deviceID, sessionID: props.target.sessionID, path })}
  />
}

export function SessionFilesPage(props: { readonly onViewChanges: () => void }): JSX.Element {
  const remote = useRemote()
  const files = createSessionFiles()
  const [preview, setPreview] = createSignal<PreviewTarget>()
  return <>
    <Show when={files.target()} keyed fallback={<p class="workspace-files__empty">Open a Session to browse its files.</p>}>{target =>
      <SessionFiles
        page
        target={target}
        files={files}
        onViewChanges={props.onViewChanges}
        onPreview={setPreview}
        changed={(path) => remote.state().view?.capturedChanges?.some(file => file.path === path) === true}
      />
    }</Show>
    <Show when={preview()} keyed>{target => <ArtifactPreview target={target} close={() => setPreview(undefined)} />}</Show>
  </>
}
