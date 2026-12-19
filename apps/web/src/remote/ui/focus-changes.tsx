import type { RemoteCapturedChangesPage } from "@ycoding-ai/remote"
import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { CustomSelect } from "../../ui/custom-select"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { describeOutcome } from "../outcome"
import { readCapturedChangesPage } from "../projection"
import { summarizeFileChanges } from "../file-change-diff"
import { FileChangeRow } from "./file-change-card"
import { onScreenEvent } from "./intelligent/screen-events"
import { promptUnits } from "./prompt-units"
import type { ReadingRoom } from "./reading-room"
import { WorkspaceFiles } from "./workspace-files"

type Files = RemoteCapturedChangesPage["data"]
const views = ["Automatic", "Split", "Unified"].map(label => ({ label, value: label }))
const key = (file: Files[number]) => JSON.stringify([file.placementMessageID, file.path])

export function FocusChanges(props: { readonly room: ReadingRoom }): JSX.Element {
  const remote = useRemote()
  const state = remote.state
  const view = () => state().view
  const [scope, setScope] = createSignal("")
  const [mode, setMode] = createSignal("Automatic")
  const [selected, select] = createSignal<string>()
  const [full, setFull] = createSignal<HTMLButtonElement>()
  const [wrap, setWrap] = createSignal(false)
  const [tree, setTree] = createSignal(true)
  const [only, setOnly] = createSignal(false)
  const [failure, setFailure] = createSignal<string>()
  const [loading, setLoading] = createSignal(false)
  const [refreshed, setRefreshed] = createSignal<Files>()
  const [copyStatus, setCopyStatus] = createSignal<string>()
  const [filesOpen, setFilesOpen] = createSignal(false)
  const resident = remote.select(state => state.view?.capturedChanges)
  const revision = createMemo(() => JSON.stringify([state().generation, state().activeDeviceID, state().activeSessionID, view()?.sourceEpoch]))
  const controller = createMemo(() => {
    revision()
    resident()
    const read = new AbortController()
    onCleanup(() => read.abort())
    return read
  })
  createEffect(() => {
    controller()
    setRefreshed(undefined)
    setLoading(false)
    setFailure(undefined)
  })
  const refresh = async () => {
    const sessionID = state().activeSessionID
    const current = remote.scope()
    if (!sessionID || !current || loading() || sessionID !== view()?.id) return
    const fence = remote.store.selectionFence()
    const signal = controller().signal
    const seen = new Set<string>()
    const files: Files[number][] = []
    setLoading(true)
    setFailure(undefined)
    let cursor: string | undefined
    do {
      const result = await remote.store.link.request(current, "session.capturedChanges.list", { sessionID, signal, ...(cursor ? { input: { cursor } } : {}) })
      if (signal.aborted) return
      if (fence !== remote.store.selectionFence()) {
        setLoading(false)
        return
      }
      const page = result.status === "ok" ? readCapturedChangesPage(result.value) : undefined
      if (!page || page.cursor?.next && seen.has(page.cursor.next)) {
        setFailure(result.status === "ok" ? "Captured changes could not be read." : describeOutcome(result, "Captured changes failed"))
        setLoading(false)
        return
      }
      files.push(...page.data)
      cursor = page.cursor?.next
      if (cursor) seen.add(cursor)
    } while (cursor)
    setRefreshed(files)
    setLoading(false)
  }
  const changes = createMemo(() => refreshed() ?? resident())
  const units = createMemo(() => promptUnits(view()?.messages ?? [], view()?.status))
  const options = createMemo(() => {
    const files = changes() ?? []
    const subjects = new Map(files.map(file => [file.placementMessageID, file.path]))
    const turns = units().flatMap((unit, index) => {
      const subject = unit.messageIDs.find(id => subjects.has(id))
      return subject ? [{ value: unit.id, label: `Turn ${index + 1} · ${subjects.get(subject) || "File change"}` }] : []
    })
    return [{ value: "", label: "Entire Session" }, ...turns.reverse()]
  })
  const turn = createMemo(() => scope() ? units().find(unit => unit.id === scope()) : undefined)
  const files = createMemo(() => (changes() ?? []).filter(file => !turn() || turn()!.messageIDs.includes(file.placementMessageID)))
  const totals = createMemo(() => summarizeFileChanges(files()))
  const current = createMemo(() => files().find(file => key(file) === selected()) ?? (selected() === "" ? undefined : files()[0]))
  const checks = () => props.room.events().filter(node => node.check && (!turn() || node.unitID === turn()?.id))
  const fileTarget = createMemo(() => {
    const deviceID = state().activeDeviceID
    const sessionID = state().activeSessionID
    return deviceID && sessionID ? { deviceID, sessionID } : undefined
  })
  onCleanup(onScreenEvent(screen => {
    if (screen === 96) {
      setFilesOpen(true)
      return
    }
    if (screen !== 21 && screen !== 97) return
    setFilesOpen(false)
    const first = files()[0]
    if (first) select(key(first))
  }))
  const copyDiff = async () => {
    const text = files()
      .flatMap(file => file.files.flatMap(patch => patch.diff ? [`--- ${file.path}\n${patch.diff}`] : []))
      .join("\n\n")
    if (!text) {
      setCopyStatus("No diff available to copy.")
      return
    }
    await navigator.clipboard.writeText(text).then(
      () => setCopyStatus("Copied diff."),
      () => setCopyStatus("Could not copy diff."),
    )
  }
  const openConversation = () => {
    setFull(undefined)
    window.dispatchEvent(new CustomEvent("ycoding:focus-conversation"))
    const input = document.getElementById("composer-input")
    if (input instanceof HTMLElement) input.focus({ preventScroll: true })
  }
  const openReview = () => {
    setFull(undefined)
    window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "review" }))
  }
  const list = (expanded: boolean) => {
    const rows = createMemo(() => expanded && only() && current() ? [current()!] : files())
    return <section class="file-change-card" aria-label="Captured file changes" data-mode={mode()} data-wrap={expanded && wrap()}>
      <ul class="file-change-card__files"><For each={rows().map(key)}>{id => {
        const file = () => rows().find(file => key(file) === id)!
        return <FileChangeRow file={file} selection={{
          get open() { return current() !== undefined && key(current()!) === id },
          toggle: () => select(current() && key(current()!) === id ? "" : id),
        }} />
      }}</For></ul>
    </section>
  }
  return <div class="focus-changes">
    <div class="focus-heading"><h3>Captured changes</h3>
      <button type="button" disabled={loading() || state().connection.kind !== "connected"} onClick={() => void refresh()}>Refresh</button>
      <button type="button" disabled={!files().length} onClick={event => setFull(event.currentTarget)}>Open full changes page</button>
    </div>
    <Show when={files().length > 0}>
      <div class="focus-changes__summary">
        <span class="file-change-card__totals" aria-label={`${totals().files} ${totals().files === 1 ? "file" : "files"} changed, ${totals().additions} additions, ${totals().deletions} deletions`}>
          <strong>{totals().files} {totals().files === 1 ? "file" : "files"} changed</strong>
          <span> · </span>
          <span class="file-change-card__added">+{totals().additions}</span>{" "}
          <span class="file-change-card__removed">−{totals().deletions}</span>
        </span>
        <div class="focus-changes__actions">
          <button type="button" data-action="copy-diff" onClick={() => void copyDiff()}>Copy diff</button>
          <button type="button" data-action="open-conversation" onClick={openConversation}>Open conversation</button>
          <button type="button" data-action="open-review" onClick={openReview}>Open review</button>
        </div>
      </div>
      <p class="focus-meta">Captured revision</p>
      <Show when={copyStatus()}><p role="status" class="focus-meta">{copyStatus()}</p></Show>
    </Show>
    <CustomSelect label="Scope" value={turn()?.id ?? ""} placeholder="Entire Session" options={options()} surfaceClass="focus-options" onChange={value => { setScope(value); select(undefined) }} />
    <CustomSelect label="View" value={mode()} placeholder="Automatic" options={views} surfaceClass="focus-options" onChange={setMode} />
    <Show when={scope() && !turn()}><p role="status">Turn unavailable · Entire Session</p></Show>
    <Show when={loading()}><p role="status">Reading captured changes…</p></Show>
    <Show when={failure()}><p role="alert">{failure()}{changes() ? " Showing last confirmed changes." : ""}</p></Show>
    <h3 class="focus-files-title">Changed files</h3>
    <Show when={files().length} fallback={<Show when={!loading() && !failure()}><p>{changes() === undefined ? state().live?.status === "loading" ? "Reading captured changes…" : "Captured changes unavailable." : turn() ? "No captured changes for this turn." : "No captured changes reported for this Session."}</p></Show>}>
      {list(false)}
    </Show>
    <Show when={checks().length}><h3 class="focus-files-title">Checks</h3><For each={checks()}>{node => <div class="focus-row">{node.label} · {node.state}<Show when={node.summary}><p>{node.summary}</p></Show></div>}</For></Show>
    <details class="focus-workspace-files" open={filesOpen()} onToggle={event => setFilesOpen(event.currentTarget.open)}>
      <summary>Workspace files</summary>
      <Show when={filesOpen() && fileTarget()}>{target => (
        <WorkspaceFiles
          deviceID={target().deviceID}
          sessionID={target().sessionID}
          connected={state().connection.kind === "connected"}
          search={(query) => remote.store.findFiles({ sessionID: target().sessionID }, query, 50)}
          readFile={(path, signal) => remote.store.loadSessionFile({ deviceID: target().deviceID, sessionID: target().sessionID, path }, signal)}
          openFile={(path) => remote.store.openSessionHtml({ deviceID: target().deviceID, sessionID: target().sessionID, path })}
        />
      )}</Show>
    </details>
    <Show when={full()}>{trigger => <Modal class="overlay--dialog focus-full" label="Captured changes" returnFocus={trigger()} onClose={() => setFull(undefined)}>
      <div class="focus-full__controls">
        <button type="button" aria-pressed={wrap()} onClick={() => setWrap(!wrap())}>Wrap diff lines</button>
        <button type="button" aria-pressed={tree()} onClick={() => setTree(!tree())}>Show file tree</button>
        <button type="button" aria-pressed={only()} onClick={() => setOnly(!only())}>Show selected file only</button>
      </div>
      <div class="focus-full__content">
        <Show when={tree()}><nav aria-label="Changed files"><For each={files()}>{file => <button type="button" aria-pressed={current() === file} onClick={() => select(key(file))}>{file.path}</button>}</For></nav></Show>
        {list(true)}
      </div>
    </Modal>}</Show>
  </div>
}
