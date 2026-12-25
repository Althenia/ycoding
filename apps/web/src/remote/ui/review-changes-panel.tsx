import { For, Show, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import "./review-changes-panel.css"

export type ReviewableChangeFile = {
  readonly path: string
  readonly placementMessageID: string
  readonly additions: number
  readonly deletions: number
  readonly patchHash: string
}

export type FileReviewStatus = "reviewed" | "needs_work"
export type FileReviewAction = FileReviewStatus | "cleared"

export type FileReviewMark = {
  readonly status: FileReviewStatus
  readonly updatedAt: number
}

export type FileReviewOutcome =
  | { readonly status: "ok" }
  | { readonly status: "unknown"; readonly message: string }
  | { readonly status: "error"; readonly message: string }

export type ReconciledReviewEntry = {
  readonly file: ReviewableChangeFile
  readonly key: string
  readonly status?: FileReviewStatus
  readonly stale: boolean
}

export function fileReviewRevisionKey(sessionID: string, revisionEpoch: string, file: ReviewableChangeFile): string {
  return JSON.stringify([sessionID, revisionEpoch, file.placementMessageID, file.path, file.patchHash])
}

export function reconcileReviewMarks(
  sessionID: string,
  revisionEpoch: string,
  files: readonly ReviewableChangeFile[],
  marks: ReadonlyMap<string, FileReviewMark>,
): readonly ReconciledReviewEntry[] {
  const markedPaths = new Set<string>()
  for (const storedKey of marks.keys()) {
    const parsed: unknown = JSON.parse(storedKey)
    if (Array.isArray(parsed) && parsed[0] === sessionID && typeof parsed[3] === "string") {
      markedPaths.add(JSON.stringify([parsed[2], parsed[3]]))
    }
  }
  return files.map((file) => {
    const key = fileReviewRevisionKey(sessionID, revisionEpoch, file)
    const mark = marks.get(key)
    if (mark) return { file, key, status: mark.status, stale: false }
    return { file, key, stale: markedPaths.has(JSON.stringify([file.placementMessageID, file.path])) }
  })
}

export type ReviewChangesPanelProps = {
  readonly sessionID: string
  readonly revisionEpoch: string
  readonly files: readonly ReviewableChangeFile[]
  readonly persistence: "session-local" | "host"
  readonly marks?: ReadonlyMap<string, FileReviewMark>
  readonly onMarksChange?: (marks: ReadonlyMap<string, FileReviewMark>) => void
  readonly onDecide?: (input: { readonly file: ReviewableChangeFile; readonly status: FileReviewAction }) => Promise<FileReviewOutcome>
  readonly onOpenDiff?: (path: string, placementMessageID: string) => void
  readonly onOpenTeamReview?: () => void
}

export function ReviewChangesPanel(props: ReviewChangesPanelProps): JSX.Element {
  const [internalMarks, setInternalMarks] = createSignal<ReadonlyMap<string, FileReviewMark>>(new Map())
  const marks = () => props.marks ?? internalMarks()
  const updateMarks = (updater: (current: ReadonlyMap<string, FileReviewMark>) => ReadonlyMap<string, FileReviewMark>) => {
    const next = updater(marks())
    if (props.onMarksChange) {
      props.onMarksChange(next)
      return
    }
    setInternalMarks(next)
  }
  const [errors, setErrors] = createSignal<ReadonlyMap<string, string>>(new Map())
  const [busyKeys, setBusyKeys] = createSignal<ReadonlySet<string>>(new Set())
  const inFlight = new Set<string>()
  let alive = true
  onCleanup(() => { alive = false })

  const entries = createMemo(() => reconcileReviewMarks(props.sessionID, props.revisionEpoch, props.files, marks()))

  const applyMark = (key: string, action: FileReviewAction) => {
    updateMarks((current) => {
      const next = new Map(current)
      if (action === "cleared") {
        next.delete(key)
        return next
      }
      next.set(key, { status: action, updatedAt: Date.now() })
      return next
    })
  }

  const setError = (key: string, message: string | undefined) => {
    setErrors((current) => {
      const next = new Map(current)
      if (message) next.set(key, message)
      else next.delete(key)
      return next
    })
  }

  const submit = async (entry: ReconciledReviewEntry, action: FileReviewAction) => {
    const key = entry.key
    if (inFlight.has(key) || !entries().includes(entry) || (action === "cleared") !== marks().has(key)) return
    inFlight.add(key)
    setBusyKeys((current) => new Set(current).add(key))
    setError(key, undefined)
    if (!props.onDecide) {
      applyMark(key, action)
      inFlight.delete(key)
      setBusyKeys((current) => {
        const next = new Set(current)
        next.delete(key)
        return next
      })
      return
    }
    await props.onDecide({ file: entry.file, status: action }).then((outcome) => {
      if (!alive) return
      const liveMatch = entries().some((candidate) => candidate.key === key)
      if (!liveMatch) return
      if (outcome.status !== "ok") {
        setError(key, outcome.message)
        return
      }
      applyMark(key, action)
    }, (reason: unknown) => {
      if (!alive || !entries().some(candidate => candidate.key === key)) return
      setError(key, reason instanceof Error ? reason.message : "Could not record review mark.")
    }).finally(() => {
      inFlight.delete(key)
      if (!alive) return
      setBusyKeys((current) => {
        const next = new Set(current)
        next.delete(key)
        return next
      })
    })
  }

  return (
    <section class="review-changes" aria-label="Review changes">
      <Show when={props.onOpenTeamReview}>
        <button type="button" class="button button--ghost button--small review-changes__team" data-action="team-review" onClick={() => props.onOpenTeamReview?.()}><Icon name="check-all" size={16} />Team review</button>
      </Show>
      <h3 class="review-changes__title">Review changes</h3>

      <Show when={entries().length > 0} fallback={<p class="review-changes__note">No changed files to review in this revision.</p>}>
        <ul class="review-changes__list" role="list">
          <For each={entries()}>{(entry) => {
            const isBusy = () => busyKeys().has(entry.key)
            const error = () => errors().get(entry.key)
            return (
              <li class="review-changes__row" data-review-file={entry.file.path}>
                <div class="review-changes__file">
                  <span>{entry.file.path}</span>
                </div>
                <Show when={entry.stale}>
                  <p class="review-changes__stale" data-review-stale="true" role="status">File changed since review · mark retired.</p>
                </Show>
                <div class="review-changes__actions">
                  <Show
                    when={entry.status}
                    fallback={
                      <>
                        <button type="button" class="button button--ghost button--small" data-action="needs-work" disabled={isBusy()} onClick={() => void submit(entry, "needs_work")}>Needs work</button>
                        <button type="button" class="button button--ghost button--small review-changes__approve" data-action="mark-reviewed" disabled={isBusy()} onClick={() => void submit(entry, "reviewed")}>Mark reviewed</button>
                      </>
                    }
                  >
                    {(status) => (
                      <>
                        <span class="review-changes__status" data-review-status={status()} role="status">{status() === "reviewed" ? "Reviewed" : "Needs work"}</span>
                        <button type="button" class="button button--ghost button--small" data-action="undo-review" disabled={isBusy()} onClick={() => void submit(entry, "cleared")}>Undo</button>
                      </>
                    )}
                  </Show>
                </div>
                <Show when={error()}>{(msg) => <p class="review-changes__alert" role="alert">{msg()}</p>}</Show>
              </li>
            )
          }}</For>
        </ul>
      </Show>
      <Show when={props.onOpenDiff && entries()[0]}>
        <button type="button" class="button button--ghost button--small review-changes__team" data-action="view-diff" onClick={() => {
          const next = entries().find(entry => entry.status !== "reviewed") ?? entries()[0]
          if (next) props.onOpenDiff?.(next.file.path, next.file.placementMessageID)
        }}><Icon name="file" size={16} />View diff</button>
      </Show>
      <Show when={props.persistence === "session-local"}>
        <details class="preferences__more"><summary>About review marks</summary><p class="review-changes__note">Review marks stay in this tab for the current revision and are not synced to the machine.</p></details>
      </Show>
    </section>
  )
}
