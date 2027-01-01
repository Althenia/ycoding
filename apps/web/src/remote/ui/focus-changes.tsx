import type { RemoteCapturedChangesPage } from "@ycoding-ai/remote"
import { For, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup, untrack, type JSX, type Setter, type Signal } from "solid-js"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { describeOutcome } from "../outcome"
import { revertReport, undoRefusal } from "../presentation/revert-report"
import { ArtifactPreview, type PreviewTarget } from "./artifact-preview"
import { readCapturedChangesPage, readStagedRevert } from "../projection"
import { summarizeFileChanges } from "../file-change-diff"
import { ChangesRestore, type RestoreBoundary, type RestoreOutcome, type StagedRestore } from "./changes-restore"
import { DiffCompare, type RevisionDiffSource, type RevisionKind } from "./diff-compare"
import { readBranchHeads, readRevisionDiff } from "./revision-diff"
import { FileChangeRow } from "./file-change-card"
import { onScreenEvent } from "./intelligent/screen-events"
import { promptUnits } from "./prompt-units"
import type { ReadingRoom } from "./reading-room"
import { ReviewChangesPanel, type ReviewableChangeFile } from "./review-changes-panel"
import { SessionFiles, createSessionFiles } from "./session-files"
import { changesIdentity, type ChangesSection, type ChangesView } from "./focus-changes-view"
import "./focus-changes.css"

type Files = RemoteCapturedChangesPage["data"]
const viewModes = ["Automatic", "Split", "Unified"] as const
const views = viewModes.map(label => ({ label, value: label }))
const sections: readonly { readonly id: ChangesSection; readonly label: string }[] = [
  { id: "changes", label: "Changes" },
  { id: "compare", label: "Compare" },
  { id: "review", label: "Review files" },
  { id: "restore", label: "Restore" },
]
const key = (file: Files[number]) => JSON.stringify([file.placementMessageID, file.path])

export function scopedChangesView<T extends { readonly id: string }>(
  activeSessionID: string | undefined,
  view: T | undefined,
): T | undefined {
  if (!activeSessionID || view?.id !== activeSessionID) return undefined
  return view
}

export function collectCopyableDiffText(
  files: readonly { readonly path: string; readonly files: readonly { readonly diff: string; readonly unavailable?: boolean }[] }[],
): string {
  return files
    .flatMap(file => file.files.flatMap(patch => !patch.unavailable && patch.diff ? [`--- ${file.path}\n${patch.diff}`] : []))
    .join("\n\n")
}

export function computePatchHash(file: Files[number]): string {
  const payload = JSON.stringify([
    file.placementMessageID,
    file.path,
    file.additions,
    file.deletions,
    file.status,
    file.files.map(patch => [patch.path, patch.status, patch.additions, patch.deletions, patch.unavailable === true, patch.diff]),
  ])
  let hash = 0x811c9dc5
  for (let index = 0; index < payload.length; index += 1) {
    hash ^= payload.charCodeAt(index)
    hash = Math.imul(hash, 0x01000193)
  }
  return (hash >>> 0).toString(16).padStart(8, "0")
}

export function FocusChanges(props: {
  readonly room: ReadingRoom
  readonly page?: 97 | 98
  readonly onNavigate?: (screen: 21 | 22 | 97 | 98) => void
}): JSX.Element {
  const remote = useRemote()
  const state = remote.state
  const scopedView = createMemo(() => scopedChangesView(state().activeSessionID, state().view))
  const [full, setFull] = createSignal<HTMLButtonElement>()
  const [failure, setFailure] = createSignal<string>()
  const [loading, setLoading] = createSignal(false)
  const [refreshed, setRefreshed] = createSignal<Files>()
  const [copyStatus, setCopyStatus] = createSignal<string>()
  const [preview, setPreview] = createSignal<PreviewTarget>()
  const [reread, setReread] = createSignal(0)
  const navRefs = new Map<string, HTMLButtonElement>()
  const sectionRefs = new Map<ChangesSection, HTMLButtonElement>()
  const resident = createMemo(() => scopedView()?.capturedChanges)
  const scopeIdentity = createMemo(() => changesIdentity(state()))
  const chosen = createMemo(() => props.room.changesView(scopeIdentity()))
  const held = <T,>(signal: (view: ChangesView) => Signal<T>) => [() => signal(chosen())[0](), ((value: Parameters<Setter<T>>[0]) => signal(chosen())[1](value)) as Setter<T>] as const
  const [panelSection, setSection] = held((view) => view.section)
  const section = () => props.page === 97 ? "compare" : props.page === 98 ? "restore" : panelSection()
  const navigateSection = (next: ChangesSection) => {
    if (!props.onNavigate) return setSection(next)
    const screens = { changes: 21, review: 22, compare: 97, restore: 98 } as const
    props.onNavigate(screens[next])
  }
  const [scope, setScope] = held((view) => view.scope)
  const [mode, setMode] = held((view) => view.mode)
  const [selected, select] = held((view) => view.selected)
  const [wrap, setWrap] = held((view) => view.wrap)
  const [tree, setTree] = held((view) => view.tree)
  const [only, setOnly] = held((view) => view.only)
  const [filesOpen, setFilesOpen] = held((view) => view.filesOpen)
  const [inspectPath, setInspectPath] = held((view) => view.inspectPath)
  const [compared, setCompared] = held((view) => view.compared)
  const [restoreTurn, setRestoreTurn] = held((view) => view.restoreTurn)
  const [reviewMarks, setReviewMarks] = held((view) => view.reviewMarks)
  const revision = createMemo(() => JSON.stringify([scopeIdentity(), scopedView()?.sourceEpoch]))
  let lastIdentity = scopeIdentity()
  createEffect(() => {
    const next = scopeIdentity()
    if (next === lastIdentity) return
    lastIdentity = next
    setCopyStatus(undefined)
    setFull(undefined)
    setPreview(undefined)
    navRefs.clear()
  })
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
    setCopyStatus(undefined)
  })
  onCleanup(() => {
    navRefs.clear()
    sectionRefs.clear()
  })
  const refresh = async () => {
    const sessionID = state().activeSessionID
    const current = remote.scope()
    if (!sessionID || !current || loading() || state().connection.kind !== "connected" || sessionID !== scopedView()?.id) return
    const fence = remote.store.selectionFence()
    const signal = controller().signal
    setReread(value => value + 1)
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
    if (signal.aborted || fence !== remote.store.selectionFence()) {
      setLoading(false)
      return
    }
    setRefreshed(files)
    setLoading(false)
  }
  const changes = createMemo(() => refreshed() ?? resident())
  const units = createMemo(() => promptUnits(scopedView()?.messages ?? [], scopedView()?.status))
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
  const scopeLabel = createMemo(() => {
    const currentTurn = turn()
    if (!currentTurn) return "Entire Session"
    const match = options().find(option => option.value === currentTurn.id)
    return match?.label ?? "Selected turn"
  })
  const files = createMemo(() => (changes() ?? []).filter(file => !turn() || turn()!.messageIDs.includes(file.placementMessageID)))
  const fileVersions = createMemo(() => {
    const versions = new Map<string, string>()
    for (const file of changes() ?? []) versions.set(file.path, `${versions.get(file.path) ?? ""}${computePatchHash(file)}.`)
    return versions
  })
  const reviewableFiles = createMemo((): readonly ReviewableChangeFile[] =>
    files().map(file => ({
      path: file.path,
      placementMessageID: file.placementMessageID,
      additions: file.additions,
      deletions: file.deletions,
      patchHash: fileVersions().get(file.path) ?? computePatchHash(file),
    })),
  )
  const restorableTurns = createMemo(() => {
    const placed = new Set((changes() ?? []).map(file => file.placementMessageID))
    return units().flatMap((unit, index) => unit.promptID && unit.messageIDs.some(id => placed.has(id))
      ? [{ unit, index, promptID: unit.promptID, label: `Turn ${index + 1}` }]
      : [])
  })
  const restoreTarget = createMemo(() => restorableTurns().find(item => item.unit.id === (restoreTurn() || turn()?.id)) ?? restorableTurns().at(-1))
  const restoreBoundary = createMemo((): RestoreBoundary | undefined => {
    const sessionID = state().activeSessionID
    const target = restoreTarget()
    if (!sessionID || !target) return undefined
    const covered = new Set(units().slice(target.index).flatMap(unit => unit.messageIDs))
    return {
      sessionID,
      messageID: target.promptID,
      revisionEpoch: scopedView()?.sourceEpoch,
      label: target.label,
      files: (changes() ?? []).filter(file => covered.has(file.placementMessageID)),
    }
  })
  const stagedRestore = createMemo((): StagedRestore | undefined => {
    const revert = scopedView()?.revert
    if (!revert) return undefined
    const index = units().findIndex(unit => unit.promptID === revert.messageID)
    return { messageID: revert.messageID, label: index < 0 ? "an earlier turn" : `Turn ${index + 1}`, files: revert.files, skipped: revert.skipped }
  })
  const connected = createMemo(() => state().connection.kind === "connected")
  const restoreRefusal = () => {
    if (!connected()) return "Reconnect to the device to undo or redo changes."
    if (state().selectedSessionInfo?.id === state().activeSessionID && state().selectedSessionInfo?.parentID) return "Subagent Sessions are read-only."
    if (scopedView()?.status === "running") return "Wait for the Session to finish before changing its files."
    if (scopedView()?.revert) return undefined
    return undoRefusal(scopedView()?.messages ?? [], restoreBoundary()?.files.map(file => file.placementMessageID) ?? [])
  }
  const changeRevert = async (operation: "session.revert.stage" | "session.revert.clear", input: Record<string, unknown>): Promise<RestoreOutcome> => {
    const sessionID = state().activeSessionID
    const current = remote.scope()
    if (!sessionID || !current || sessionID !== scopedView()?.id) return { status: "error", message: "Connect to the device first." }
    const outcome = await remote.store.link.request(current, operation, { sessionID, input, timeoutMs: 60_000 })
    setReread(value => value + 1)
    if (outcome.status === "ok") {
      const value = typeof outcome.value === "object" && outcome.value !== null ? outcome.value : undefined
      const result = readStagedRevert(value && Reflect.get(value, operation === "session.revert.stage" ? "data" : "report"))
      return { status: "ok", message: result && revertReport(operation === "session.revert.stage" ? "undone" : "redone", result.files, result.skipped ?? []) }
    }
    if (outcome.status === "unavailable" && outcome.reason !== "not-connected")
      return { status: "unknown", message: "The result is unknown. Refresh and check the files before trying again." }
    return { status: "error", message: describeOutcome(outcome, operation === "session.revert.stage" ? "Undo" : "Redo") }
  }
  const readComparison = async (kind: "working" | "branch", signal: AbortSignal): Promise<RevisionDiffSource> => {
    const sessionID = state().activeSessionID
    const current = remote.scope()
    if (!sessionID || !current || !connected()) return { status: "unavailable", files: [], reason: "Reconnect to the device to read this diff." }
    const branch = kind === "branch" ? await remote.store.link.request(current, "vcs.branch", { sessionID, signal }) : undefined
    if (branch && branch.status !== "ok") return { status: "error", files: [], reason: describeOutcome(branch, "Branch diff") }
    const heads = branch ? readBranchHeads(branch.value) : undefined
    if (branch && !heads?.default) return { status: "unavailable", files: [], reason: "This folder has no default branch to compare with." }
    const result = await remote.store.link.request(current, "vcs.diff", { sessionID, input: { mode: kind, context: 3 }, signal, timeoutMs: 30_000 })
    if (result.status !== "ok") return { status: "error", files: [], reason: describeOutcome(result, kind === "branch" ? "Branch diff" : "Working diff") }
    const files = readRevisionDiff(result.value, kind)
    if (!files) return { status: "error", files: [], reason: "The diff could not be read. Refresh to retry." }
    return {
      status: "ready",
      files,
      label: heads ? `${heads.current ?? "Detached HEAD"} against ${heads.default}` : "Uncommitted changes",
    }
  }
  const comparison = createMemo(() => {
    const signal = controller().signal
    const kind = compared()
    reread()
    connected()
    if (section() !== "compare" || kind === "captured") return undefined
    const [source, setSource] = createSignal<RevisionDiffSource>({ status: "loading", files: [] })
    void untrack(() => readComparison(kind, signal)).then(next => { if (!signal.aborted) setSource(next) })
    return { kind, source }
  })
  const comparisonSource = (kind: RevisionKind) => {
    const read = comparison()
    return read?.kind === kind ? read.source() : undefined
  }
  const totals = createMemo(() => summarizeFileChanges(files()))
  const current = createMemo(() => files().find(file => key(file) === selected()) ?? (selected() === "" ? undefined : files()[0]))
  const currentKey = createMemo(() => {
    const active = current()
    return active ? key(active) : undefined
  })
  const checks = () => props.room.events().filter(node => node.check && (!turn() || node.unitID === turn()?.id))
  const sessionFiles = createSessionFiles()
  const fileTarget = sessionFiles.target
  const sessionDirectory = sessionFiles.directory
  onCleanup(onScreenEvent(screen => {
    if (screen === 96) {
      setFull(undefined)
      setInspectPath(undefined)
      setSection("changes")
      setFilesOpen(true)
      return
    }
    if (screen === 22) {
      setFilesOpen(false)
      setFull(undefined)
      setSection("review")
      return
    }
    if (screen === 97) {
      setFilesOpen(false)
      setFull(undefined)
      setSection("compare")
      const first = files()[0]
      if (first) select(key(first))
      return
    }
    if (screen === 98) {
      setFilesOpen(false)
      setFull(undefined)
      setSection("restore")
      return
    }
    if (screen === 21) {
      setFull(undefined)
      setFilesOpen(false)
      setSection("changes")
      const first = files()[0]
      if (first) select(key(first))
    }
  }))
  const copyDiff = async () => {
    const text = collectCopyableDiffText(files())
    if (!text) {
      setCopyStatus("No diff available to copy.")
      return
    }
    const fence = remote.store.selectionFence()
    const signal = controller().signal
    await navigator.clipboard.writeText(text).then(
      () => {
        if (signal.aborted || fence !== remote.store.selectionFence()) return
        setCopyStatus("Copied diff.")
      },
      () => {
        if (signal.aborted || fence !== remote.store.selectionFence()) return
        setCopyStatus("Could not copy diff.")
      },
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
    navigateSection("review")
  }
  const inspectFileByPath = (path: string) => {
    setFull(undefined)
    const root = sessionDirectory()?.replaceAll("\\", "/").replace(/\/+$/, "")
    const target = path.replaceAll("\\", "/")
    setInspectPath(root && target.startsWith(`${root}/`) ? target.slice(root.length + 1) : target)
    navigateSection("changes")
    setFilesOpen(true)
  }
  const inspectSelectedFile = () => {
    const active = current()
    if (!active) return
    inspectFileByPath(active.path)
  }
  const handleSectionKeyDown = (event: KeyboardEvent, index: number) => {
    const step = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0
    let targetIndex = -1
    if (event.key === "Home") targetIndex = 0
    if (event.key === "End") targetIndex = sections.length - 1
    if (step !== 0) targetIndex = (index + step + sections.length) % sections.length
    if (targetIndex < 0) return
    event.preventDefault()
    const next = sections[targetIndex]
    if (!next) return
    navigateSection(next.id)
    sectionRefs.get(next.id)?.focus()
  }
  const handleNavKeyDown = (event: KeyboardEvent, index: number) => {
    const list = files()
    if (list.length === 0) return
    let nextIndex = -1
    if (event.key === "ArrowDown") nextIndex = Math.min(index + 1, list.length - 1)
    if (event.key === "ArrowUp") nextIndex = Math.max(index - 1, 0)
    if (event.key === "Home") nextIndex = 0
    if (event.key === "End") nextIndex = list.length - 1
    if (nextIndex < 0) return
    event.preventDefault()
    const nextFile = list[nextIndex]
    if (!nextFile) return
    const nextKey = key(nextFile)
    navRefs.get(nextKey)?.focus({ preventScroll: false })
  }
  const [closed, setClosed] = createSignal<ReadonlySet<string>>(new Set<string>())
  const list = (expanded: boolean) => {
    const rows = createMemo(() => expanded && only() && current() ? [current()!] : files())
    return <section class="file-change-card" aria-label="Captured file changes" data-mode={mode()} data-wrap={expanded && wrap()}>
      <ul class="file-change-card__files"><For each={rows().map(key)}>{id => {
        const file = () => rows().find(file => key(file) === id)!
        return <FileChangeRow file={file} selection={{
          get open() { return expanded ? currentKey() === id : !closed().has(id) },
          toggle: () => {
            if (expanded) return select(currentKey() === id ? "" : id)
            select(id)
            setClosed(current => new Set(current.has(id) ? [...current].filter(entry => entry !== id) : [...current, id]))
          },
        }} />
      }}</For></ul>
    </section>
  }
  return <div class="focus-changes" data-active-section={section()}>
    <Show when={section() === "changes"}>
      <button class="button button--ghost button--small focus-changes__lead" type="button" data-action="compare-revisions" onClick={() => setSection("compare")}><Icon name="git-branch" size={16} />Compare revisions</button>
    </Show>
    <Show when={section() !== "changes"}>
      <Show when={loading()}><p role="status">Reading captured changes…</p></Show>
      <Show when={failure()}><p role="alert">{failure()}{changes() ? " Showing last confirmed changes." : ""}</p></Show>
    </Show>
    <Switch>
      <Match when={section() === "compare"}>
        <DiffCompare
          deviceID={state().activeDeviceID}
          sessionID={state().activeSessionID}
          revisionEpoch={scopedView()?.sourceEpoch}
          turnScope={scopeLabel()}
          captured={files()}
          capturedStatus={changes() !== undefined ? "ready" : loading() || state().live?.status === "loading" ? "loading" : "unavailable"}
          working={comparisonSource("working")}
          branch={comparisonSource("branch")}
          defaultRevision={untrack(compared)}
          onSelectRevision={setCompared}
          defaultLayout={mode() === "Unified" ? "Unified" : "Split"}
          onOpenFile={inspectFileByPath}
          onOpenReview={openReview}
          onOpenRestore={() => navigateSection("restore")}
        />
      </Match>
      <Match when={section() === "review"}>
        <ReviewChangesPanel
          sessionID={state().activeSessionID ?? ""}
          revisionEpoch={scopedView()?.sourceEpoch ?? ""}
          files={reviewableFiles()}
          persistence="session-local"
          marks={reviewMarks()}
          onMarksChange={setReviewMarks}
          onOpenDiff={(path, placementMessageID) => {
            select(JSON.stringify([placementMessageID, path]))
            setSection("changes")
          }}
          onOpenTeamReview={() => window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "review" }))}
        />
      </Match>
      <Match when={section() === "restore"}>
        <ChangesRestore
          boundary={restoreBoundary()}
          staged={stagedRestore()}
          availability={restoreRefusal() ? "unavailable" : "available"}
          unavailableReason={restoreRefusal()}
          onUndo={boundary => changeRevert("session.revert.stage", { messageID: boundary.messageID, staged: scopedView()?.revert?.messageID ?? "" })}
          onRedo={staged => changeRevert("session.revert.clear", { staged: staged.messageID })}
          onBack={() => navigateSection("changes")}
        >
          <Show when={!stagedRestore() && restorableTurns().length > 1}>
            <CustomSelect label="Undo from" value={restoreTarget()?.unit.id ?? ""} placeholder="Latest turn" options={restorableTurns().map(item => ({ value: item.unit.id, label: item.label })).reverse()} surfaceClass="focus-options" onChange={setRestoreTurn} />
          </Show>
        </ChangesRestore>
      </Match>
      <Match when={section() === "changes"}>
        <Show when={files().length > 0}>
          <div class="focus-changes__summary">
            <span class="file-change-card__totals" aria-label={`${totals().files} ${totals().files === 1 ? "file" : "files"} changed, ${totals().additions} additions, ${totals().deletions} deletions`}>
              <strong>{totals().files} {totals().files === 1 ? "file" : "files"} changed</strong>
              <span> · </span>
              <span class="file-change-card__added">+{totals().additions}</span>{" "}
              <span class="file-change-card__removed">−{totals().deletions}</span>
            </span>
          </div>
        </Show>
        <Show when={scope() && !turn()}><p role="status">Turn unavailable · Entire Session</p></Show>
        <Show when={loading()}><p role="status">Reading captured changes…</p></Show>
        <Show when={failure()}><p role="alert">{failure()}{changes() ? " Showing last confirmed changes." : ""}</p></Show>
        <Show when={files().length} fallback={<Show when={!loading() && !failure()}><p>{changes() === undefined ? state().live?.status === "loading" ? "Reading captured changes…" : "Captured changes unavailable." : turn() ? "No captured changes for this turn." : "No captured changes reported for this Session."}</p></Show>}>
          {list(false)}
        </Show>
        <Show when={files().length > 0}>
          <div class="focus-changes__actions">
            <button class="button button--ghost button--small" type="button" data-action="copy-diff" onClick={() => void copyDiff()}><Icon name="copy" size={16} />Copy diff</button>
            <button class="button button--secondary button--small" type="button" data-action="open-conversation" onClick={openConversation}>Open conversation</button>
          </div>
          <Show when={copyStatus()}><p role="status" class="focus-meta">{copyStatus()}</p></Show>
        </Show>
        <Show when={checks().length}><h3 class="focus-files-title">Checks</h3><For each={checks()}>{node => <div class="focus-row">{node.label} · {node.state}<Show when={node.summary}><p>{node.summary}</p></Show></div>}</For></Show>
      </Match>
    </Switch>
    <details class="preferences__more focus-changes__more" open={filesOpen()}>
      <summary>More</summary>
    <div class="focus-heading"><h3>Captured changes</h3>
      <button class="button button--ghost button--small" type="button" disabled={loading() || state().connection.kind !== "connected"} onClick={() => void refresh()}>Refresh</button>
      <button class="button button--ghost button--small" type="button" disabled={!files().length} onClick={event => setFull(event.currentTarget)}>Open full changes page</button>
    </div>
    <div class="focus-changes__sections" role="group" aria-label="Changes view">
      <For each={sections}>{(item, index) => (
        <button
          ref={el => { sectionRefs.set(item.id, el) }}
          type="button"
          data-changes-section={item.id}
          aria-pressed={section() === item.id}
          onKeyDown={event => handleSectionKeyDown(event, index())}
          onClick={() => navigateSection(item.id)}
        >
          {item.label}
        </button>
      )}</For>
    </div>
      <Show when={section() === "changes"}>
        <p class="focus-changes__boundary">Captured revision · {scopeLabel()}</p>
        <Show when={current() && fileTarget()}>
          <button class="button button--ghost button--small" type="button" data-action="inspect-file" onClick={inspectSelectedFile}>Open file</button>
        </Show>
        <button class="button button--ghost button--small" type="button" data-action="open-review" onClick={openReview}>Open review</button>
        <CustomSelect label="Scope" value={turn()?.id ?? ""} placeholder="Entire Session" options={options()} surfaceClass="focus-options" onChange={value => { setScope(value); select(undefined) }} />
        <CustomSelect label="View" value={mode()} placeholder="Automatic" options={views} surfaceClass="focus-options" onChange={setMode} />
        <details class="focus-workspace-files" open={filesOpen()} onToggle={event => setFilesOpen(event.currentTarget.open)}>
          <summary>Workspace files</summary>
          <Show when={filesOpen() && fileTarget()}>{target => (
            <SessionFiles
              target={target()}
              files={sessionFiles}
              focusPath={inspectPath()}
              onViewChanges={() => setSection("compare")}
              onPreview={setPreview}
              changed={(path) => files().some(file => file.path === path)}
            />
          )}</Show>
        </details>
      </Show>
    </details>
    <Show when={preview()} keyed>{target => <ArtifactPreview target={target} close={() => setPreview(undefined)} />}</Show>
    <Show when={full()}>{trigger => <Modal class="overlay--dialog focus-full" label="Captured changes" returnFocus={trigger()} onClose={() => { navRefs.clear(); setFull(undefined) }}>
      <div class="focus-full__controls">
        <div class="focus-changes__modes" role="radiogroup" aria-label="Diff layout">
          <For each={viewModes}>{(option, index) => (
            <button class="button button--secondary button--small"
              type="button"
              role="radio"
              data-mode-option={option}
              aria-checked={mode() === option}
              tabindex={mode() === option ? 0 : -1}
              onKeyDown={event => {
                const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0
                if (!step) return
                event.preventDefault()
                const next = viewModes[(index() + step + viewModes.length) % viewModes.length]!
                setMode(next)
                event.currentTarget.parentElement?.querySelector<HTMLButtonElement>(`[data-mode-option="${next}"]`)?.focus()
              }}
              onClick={() => setMode(option)}
            >{option}</button>
          )}</For>
        </div>
        <button class="button button--ghost button--small" type="button" aria-pressed={wrap()} onClick={() => setWrap(!wrap())}>Wrap diff lines</button>
        <button class="button button--ghost button--small" type="button" aria-pressed={tree()} onClick={() => setTree(!tree())}>Show file tree</button>
        <button class="button button--ghost button--small" type="button" aria-pressed={only()} onClick={() => setOnly(!only())}>Show selected file only</button>
        <button class="button button--secondary button--small" type="button" data-action="copy-diff" onClick={() => void copyDiff()}>Copy diff</button>
        <Show when={current() && fileTarget()}>
          <button class="button button--secondary button--small" type="button" data-action="inspect-file" onClick={inspectSelectedFile}>Open file</button>
        </Show>
        <button class="button button--secondary button--small" type="button" data-action="open-review" onClick={openReview}>Open review</button>
      </div>
      <div class="focus-full__content">
        <Show when={tree()}><nav aria-label="Changed files"><For each={files()}>{(file, index) => {
          const id = key(file)
          return <button class="button button--ghost button--small"
            ref={el => { navRefs.set(id, el) }}
            type="button"
            aria-pressed={currentKey() === id}
            onKeyDown={event => handleNavKeyDown(event, index())}
            onClick={() => select(id)}
          >{file.path}</button>
        }}</For></nav></Show>
        {list(true)}
      </div>
    </Modal>}</Show>
  </div>
}
