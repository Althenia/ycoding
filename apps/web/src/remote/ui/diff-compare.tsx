import type { RemoteCapturedChangesPage } from "@ycoding-ai/remote"
import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { filePathParts, parseUnifiedPatch, summarizeFileChanges, type DiffCell, type DiffLine } from "../file-change-diff"
import "./diff-compare.css"

export type DiffFileEntry = RemoteCapturedChangesPage["data"][number]
export type RevisionKind = "captured" | "working" | "branch"
export type DiffLayoutMode = "Split" | "Unified"

export type RevisionDiffSource = {
  readonly status: "ready" | "loading" | "error" | "unavailable"
  readonly files: readonly DiffFileEntry[]
  readonly reason?: string
  readonly label?: string
}

export type RevisionIdentity = {
  readonly deviceID?: string
  readonly sessionID?: string
  readonly revisionEpoch?: string
  readonly turnScope?: string
  readonly revision: RevisionKind
}

const revisionTabs: readonly { readonly id: RevisionKind; readonly label: string }[] = [
  { id: "captured", label: "Captured" },
  { id: "working", label: "Working" },
  { id: "branch", label: "Branch" },
]

const layoutModes: readonly DiffLayoutMode[] = ["Split", "Unified"]

const fileEntryKey = (file: DiffFileEntry) => JSON.stringify([file.placementMessageID, file.path])

export function revisionIdentityKey(identity: RevisionIdentity): string {
  return JSON.stringify([
    identity.deviceID ?? "",
    identity.sessionID ?? "",
    identity.revisionEpoch ?? "",
    identity.turnScope ?? "",
    identity.revision,
  ])
}

export function isRevisionResultCurrent(expectedKey: string, currentKey: string): boolean {
  return expectedKey.length > 0 && expectedKey === currentKey
}

export function collectCopyableDiff(files: readonly DiffFileEntry[]): string {
  return files
    .flatMap((file) => file.files.flatMap((patch) => !patch.unavailable && patch.diff ? [`--- ${file.path}\n${patch.diff}`] : []))
    .join("\n\n")
}

export function resolveRevisionAvailability(
  revision: RevisionKind,
  source: RevisionDiffSource | undefined,
): { readonly available: boolean; readonly reason?: string } {
  if (source?.status === "ready") return { available: true }
  if (source?.status === "loading") return { available: true }
  if (source?.reason) return { available: false, reason: source.reason }
  if (revision === "working") {
    return { available: false, reason: "Working tree diff not read." }
  }
  if (revision === "branch") {
    return { available: false, reason: "Branch diff not read." }
  }
  return { available: true }
}

export type DiffCompareProps = {
  readonly deviceID?: string
  readonly sessionID?: string
  readonly revisionEpoch?: string
  readonly turnScope?: string
  readonly captured: readonly DiffFileEntry[]
  readonly capturedStatus?: RevisionDiffSource["status"]
  readonly working?: RevisionDiffSource
  readonly branch?: RevisionDiffSource
  readonly defaultRevision?: RevisionKind
  readonly defaultLayout?: DiffLayoutMode
  readonly onSelectRevision?: (revision: RevisionKind) => void
  readonly onOpenFile?: (path: string) => void
  readonly onOpenReview?: () => void
  readonly onOpenRestore?: () => void
}

export function DiffCompare(props: DiffCompareProps): JSX.Element {
  const [revision, setRevision] = createSignal<RevisionKind>(props.defaultRevision ?? "captured")
  const [layout, setLayout] = createSignal<DiffLayoutMode>(props.defaultLayout ?? "Split")
  const [collapsed, setCollapsed] = createSignal<ReadonlySet<string>>(new Set())
  const [copyStatus, setCopyStatus] = createSignal<string>()
  const tabRefs = new Map<RevisionKind, HTMLButtonElement>()
  const modeRefs = new Map<DiffLayoutMode, HTMLButtonElement>()

  const identity = createMemo(() => revisionIdentityKey({
    deviceID: props.deviceID,
    sessionID: props.sessionID,
    revisionEpoch: props.revisionEpoch,
    turnScope: props.turnScope,
    revision: revision(),
  }))

  const choose = (next: RevisionKind) => {
    setRevision(next)
    props.onSelectRevision?.(next)
  }

  let alive = true
  onCleanup(() => {
    alive = false
    tabRefs.clear()
    modeRefs.clear()
  })

  createEffect(() => {
    void identity()
    setCollapsed(new Set<string>())
    setCopyStatus(undefined)
  })

  const activeSource = createMemo((): RevisionDiffSource => {
    const current = revision()
    if (current === "working") {
      return props.working ?? { status: "unavailable", files: [], reason: resolveRevisionAvailability("working", undefined).reason }
    }
    if (current === "branch") {
      return props.branch ?? { status: "unavailable", files: [], reason: resolveRevisionAvailability("branch", undefined).reason }
    }
    return { status: props.capturedStatus ?? "ready", files: props.captured, reason: props.capturedStatus === "unavailable" ? "Captured changes unavailable. Refresh to retry." : undefined, label: props.turnScope ? `Captured · ${props.turnScope}` : "Captured revision" }
  })

  const availability = createMemo(() => resolveRevisionAvailability(revision(), activeSource()))
  const files = createMemo(() => activeSource().status === "ready" ? activeSource().files : [])
  const totals = createMemo(() => summarizeFileChanges(files()))

  const toggleFile = (id: string) => {
    setCollapsed((current) => {
      const next = new Set(current)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const copyAll = async () => {
    const expected = identity()
    const text = collectCopyableDiff(files())
    if (!text) {
      setCopyStatus("No diff available to copy.")
      return
    }
    await navigator.clipboard.writeText(text).then(
      () => {
        if (!alive || !isRevisionResultCurrent(expected, identity())) return
        setCopyStatus("Copied diff.")
      },
      () => {
        if (!alive || !isRevisionResultCurrent(expected, identity())) return
        setCopyStatus("Could not copy diff.")
      },
    )
  }

  const handleTabKeyDown = (event: KeyboardEvent, index: number) => {
    const step = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0
    let targetIndex = -1
    if (event.key === "Home") targetIndex = 0
    if (event.key === "End") targetIndex = revisionTabs.length - 1
    if (step !== 0) targetIndex = (index + step + revisionTabs.length) % revisionTabs.length
    if (targetIndex < 0) return
    event.preventDefault()
    const next = revisionTabs[targetIndex]
    if (!next) return
    choose(next.id)
    tabRefs.get(next.id)?.focus()
  }

  const handleLayoutKeyDown = (event: KeyboardEvent, index: number) => {
    const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0
    if (step === 0) return
    event.preventDefault()
    const next = layoutModes[(index + step + layoutModes.length) % layoutModes.length]
    if (!next) return
    setLayout(next)
    modeRefs.get(next)?.focus()
  }

  return (
    <section class="diff-compare" data-revision={revision()} data-layout={layout()} aria-label="Compare revisions">
      <div class="diff-compare__bar">
        <div class="diff-compare__tabs" role="tablist" aria-label="Revision">
          <For each={revisionTabs}>{(tab, index) => (
            <button
              ref={(el) => { tabRefs.set(tab.id, el) }}
              type="button"
              role="tab"
              class="diff-compare__tab"
              data-revision={tab.id}
              aria-selected={revision() === tab.id}
              tabindex={revision() === tab.id ? 0 : -1}
              onKeyDown={(event) => handleTabKeyDown(event, index())}
              onClick={() => choose(tab.id)}
            >
              {tab.label}
            </button>
          )}</For>
        </div>
        <div class="diff-compare__layout" role="radiogroup" aria-label="Diff layout">
          <For each={layoutModes}>{(mode, index) => (
            <button
              ref={(el) => { modeRefs.set(mode, el) }}
              type="button"
              role="radio"
              class="diff-compare__mode"
              data-layout={mode}
              aria-checked={layout() === mode}
              tabindex={layout() === mode ? 0 : -1}
              onKeyDown={(event) => handleLayoutKeyDown(event, index())}
              onClick={() => setLayout(mode)}
            >
              {mode}
            </button>
          )}</For>
        </div>
      </div>

      <Show when={activeSource().label || props.revisionEpoch}>
        <p class="diff-compare__meta">
          {activeSource().label ?? revisionTabs.find((tab) => tab.id === revision())?.label}
          <Show when={props.revisionEpoch}>{(epoch) => <span> · {epoch()}</span>}</Show>
        </p>
      </Show>

      <Show when={activeSource().status === "loading"}>
        <p class="diff-compare__empty" role="status">Reading revision diff…</p>
      </Show>

      <Show when={!availability().available || activeSource().status === "error"}>
        <p class="diff-compare__empty" role={activeSource().status === "error" ? "alert" : "status"}>
          {availability().reason ?? activeSource().reason ?? "This revision diff is unavailable."}
        </p>
      </Show>

      <Show when={activeSource().status === "ready"}>
        <Show when={files().length > 0} fallback={<p class="diff-compare__empty">No file changes in this revision.</p>}>
          <div class="diff-compare__summary">
            <span class="diff-compare__totals">
              <strong>{totals().files} {totals().files === 1 ? "file" : "files"} changed</strong>
              <span>·</span>
              <span class="diff-compare__added">+{totals().additions}</span>
              <span class="diff-compare__removed">−{totals().deletions}</span>
            </span>
          </div>

          <ul class="diff-compare__list" role="list">
            <For each={files()}>{(file) => {
              const id = fileEntryKey(file)
              const open = () => !collapsed().has(id)
              const parts = filePathParts(file.path)
              return (
                <li class="diff-compare__file" data-diff-file={file.path}>
                  <div class="diff-compare__file-head">
                    <button
                      type="button"
                      class="diff-compare__file-toggle"
                      aria-expanded={open()}
                      onClick={() => toggleFile(id)}
                    >
                      <span>
                        <span class="diff-compare__dir">{parts.directory}</span>
                        <span>{parts.basename}</span>
                      </span>
                      <span class="diff-compare__file-counts">
                        <span class="diff-compare__added">+{file.additions}</span>
                        <span class="diff-compare__removed">−{file.deletions}</span>
                      </span>
                    </button>
                    <Show when={props.onOpenFile}>
                      <button type="button" class="button button--ghost button--small" onClick={() => props.onOpenFile?.(file.path)}>Open file</button>
                    </Show>
                  </div>
                  <Show when={open()}>
                    <div class="diff-compare__body" tabindex="0">
                      <For each={file.files}>{(patch) => {
                        const parsed = () => patch.unavailable ? undefined : parseUnifiedPatch(patch.diff)
                        return (
                          <Show when={parsed()} fallback={<p class="diff-compare__empty">Diff unavailable for this file.</p>}>
                            {(diff) => (
                              <Show
                                when={layout() === "Split"}
                                fallback={
                                  <div class="diff-compare__unified" aria-label={`Unified diff for ${file.path}`}>
                                    <For each={diff().unified}>{(line) => line.kind === "hunk"
                                      ? <div class="diff-compare__hunk">{line.text}</div>
                                      : <UnifiedRow line={line} />}</For>
                                  </div>
                                }
                              >
                                <div class="diff-compare__split" aria-label={`Split diff for ${file.path}`}>
                                  <For each={diff().split}>{(row) => row.kind === "hunk"
                                    ? <div class="diff-compare__hunk">{row.text}</div>
                                    : <>
                                        <SplitCell cell={row.old} />
                                        <SplitCell cell={row.new} />
                                      </>}</For>
                                </div>
                              </Show>
                            )}
                          </Show>
                        )
                      }}</For>
                    </div>
                  </Show>
                </li>
              )
            }}</For>
          </ul>
        </Show>
      </Show>

      <div class="diff-compare__actions">
        <Show when={files().length > 0}>
          <button type="button" class="button button--ghost button--small" data-action="copy-diff" onClick={() => void copyAll()}>Copy diff</button>
        </Show>
        <Show when={props.onOpenRestore}>
          <button type="button" class="button button--secondary button--small" data-action="open-restore" onClick={() => props.onOpenRestore?.()}>Restore changes</button>
        </Show>
        <Show when={props.onOpenReview}>
          <button type="button" class="button button--secondary button--small" data-action="open-review" onClick={() => props.onOpenReview?.()}>Open review</button>
        </Show>
        <Show when={copyStatus()}>{(message) => <span class="diff-compare__meta" role="status">{message()}</span>}</Show>
      </div>
    </section>
  )
}

function SplitCell(props: { readonly cell?: DiffCell }): JSX.Element {
  return (
    <div class={`diff-compare__line${props.cell ? ` diff-compare__line--${props.cell.kind}` : " diff-compare__line--empty"}`}>
      <span class="diff-compare__num">{props.cell?.number ?? ""}</span>
      <span class="diff-compare__code">{props.cell?.text ?? ""}</span>
    </div>
  )
}

function UnifiedRow(props: { readonly line: Exclude<DiffLine, { readonly kind: "hunk" }> }): JSX.Element {
  return (
    <div class={`diff-compare__line diff-compare__line--${props.line.kind}`}>
      <span class="diff-compare__num">{props.line.oldNumber ?? ""}</span>
      <span class="diff-compare__num">{props.line.newNumber ?? ""}</span>
      <span class="diff-compare__code">{props.line.kind === "added" ? `+ ${props.line.text}` : props.line.kind === "removed" ? `− ${props.line.text}` : `  ${props.line.text}`}</span>
    </div>
  )
}
