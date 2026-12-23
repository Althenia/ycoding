import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import { Modal } from "../../ui/modal"
import type { SkippedFile } from "../presentation/revert-report"
import { collectCopyableDiff, type DiffFileEntry } from "./diff-compare"
import "./changes-restore.css"

export type RestoreBoundary = {
  readonly sessionID: string
  readonly messageID: string
  readonly label: string
  readonly files: readonly DiffFileEntry[]
  readonly revisionEpoch?: string
}

export type StagedRestore = {
  readonly messageID: string
  readonly label: string
  readonly files: readonly string[]
  readonly skipped?: readonly SkippedFile[]
}

export type RestoreOutcome =
  | { readonly status: "ok"; readonly message?: string }
  | { readonly status: "unknown"; readonly message: string }
  | { readonly status: "error"; readonly message: string }

export function restoreBoundaryKey(boundary: RestoreBoundary): string {
  const paths = boundary.files.map(file => JSON.stringify([
    file.placementMessageID, file.path, file.additions, file.deletions, file.status,
    file.files.map(patch => [patch.path, patch.status, patch.additions, patch.deletions, patch.unavailable === true, patch.diff]),
  ])).sort()
  return JSON.stringify([boundary.sessionID, boundary.messageID, boundary.revisionEpoch ?? "", paths])
}

export function isRestoreBoundaryMatch(expected: RestoreBoundary, actual: RestoreBoundary | undefined): boolean {
  if (!actual) return false
  return restoreBoundaryKey(expected) === restoreBoundaryKey(actual)
}

export type ChangesRestoreProps = {
  readonly boundary?: RestoreBoundary
  readonly staged?: StagedRestore
  readonly availability: "available" | "unavailable"
  readonly unavailableReason?: string
  readonly onUndo?: (boundary: RestoreBoundary) => Promise<RestoreOutcome>
  readonly onRedo?: (staged: StagedRestore) => Promise<RestoreOutcome>
  readonly onBack?: () => void
  readonly children?: JSX.Element
}

export function ChangesRestore(props: ChangesRestoreProps): JSX.Element {
  const [confirmTrigger, setConfirmTrigger] = createSignal<HTMLButtonElement>()
  const [statusMessage, setStatusMessage] = createSignal<string>()
  const [errorMessage, setErrorMessage] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const [copyStatus, setCopyStatus] = createSignal<string>()
  let inFlight = false
  let alive = true
  onCleanup(() => { alive = false })

  const boundaryKey = createMemo(() => props.boundary ? restoreBoundaryKey(props.boundary) : "")
  const stagedID = createMemo(() => props.staged?.messageID)
  const availability = createMemo(() => props.availability)
  createEffect(on([boundaryKey, stagedID, availability], () => setConfirmTrigger(undefined), { defer: true }))
  createEffect(on(boundaryKey, () => {
    setStatusMessage(undefined)
    setErrorMessage(undefined)
    setCopyStatus(undefined)
  }, { defer: true }))

  const run = async (request: () => Promise<RestoreOutcome>, done: string, failed: string) => {
    inFlight = true
    setBusy(true)
    setErrorMessage(undefined)
    setStatusMessage(undefined)
    await request().then((outcome) => {
      if (!alive) return
      setConfirmTrigger(undefined)
      if (outcome.status === "ok") {
        setStatusMessage(outcome.message ?? done)
        return
      }
      setErrorMessage(outcome.message)
    }, (reason: unknown) => {
      if (!alive) return
      setConfirmTrigger(undefined)
      setErrorMessage(reason instanceof Error ? reason.message : failed)
    }).finally(() => {
      inFlight = false
      if (alive) setBusy(false)
    })
  }

  const openConfirm = (trigger: HTMLButtonElement) => {
    if (props.availability !== "available" || !props.boundary || inFlight) return
    setErrorMessage(undefined)
    setStatusMessage(undefined)
    setConfirmTrigger(trigger)
  }

  const cancelConfirm = () => {
    if (!inFlight) setConfirmTrigger(undefined)
  }

  const undo = () => {
    const target = props.boundary
    const request = props.onUndo
    if (!target || !request || !confirmTrigger() || props.availability !== "available" || inFlight) return
    void run(() => request(target), "Changes undone", "Could not undo changes.")
  }

  const redo = () => {
    const staged = props.staged
    const request = props.onRedo
    if (!staged || !request || props.availability !== "available" || inFlight) return
    void run(() => request(staged), "Changes redone", "Could not redo changes.")
  }

  const copyDiff = async () => {
    const text = collectCopyableDiff(props.boundary?.files ?? [])
    if (!text) {
      setCopyStatus("No diff available to copy.")
      return
    }
    const expectedKey = boundaryKey()
    await navigator.clipboard.writeText(text).then(
      () => { if (alive && boundaryKey() === expectedKey) setCopyStatus("Copied diff.") },
      () => { if (alive && boundaryKey() === expectedKey) setCopyStatus("Could not copy diff.") },
    )
  }

  return (
    <section class="changes-restore" aria-label="Restore changes">
      <div class="changes-restore__head">
        <h3 class="changes-restore__title">{props.staged ? `Undone from ${props.staged.label} onward` : props.boundary?.label ?? "No checked revision boundary"}</h3>
        <p class="changes-restore__desc">
          <Show when={props.staged} fallback={
            <Show when={props.boundary} fallback="No turn with captured changes to undo.">
              {(target) => <>Undo the changes from this turn and every later one · {target().files.length} {target().files.length === 1 ? "file" : "files"}.<Show when={target().revisionEpoch}> · {target().revisionEpoch}</Show></>}
            </Show>
          }>
            Redo puts these changes back. Sending a new prompt makes the undo permanent.
          </Show>
        </p>
      </div>

      {props.children}

      <Show when={props.staged} fallback={
        <Show when={props.boundary?.files.length}>
          <ul class="changes-restore__files" role="list">
            <For each={props.boundary!.files}>{(file) => (
              <li class="changes-restore__file">{file.path} · +{file.additions} −{file.deletions}</li>
            )}</For>
          </ul>
        </Show>
      }>
        {(staged) => (
          <>
            <ul class="changes-restore__files" role="list">
              <For each={staged().files}>{(path) => <li class="changes-restore__file">{path}</li>}</For>
            </ul>
            <Show when={staged().skipped?.length}>
              <p class="changes-restore__note">Not restored</p>
              <ul class="changes-restore__files" role="list">
                <For each={staged().skipped}>{(item) => <li class="changes-restore__file">{item.file} · {item.reason}</li>}</For>
              </ul>
            </Show>
          </>
        )}
      </Show>

      <Show when={props.availability === "unavailable"}>
        <p class="changes-restore__note" role="status">{props.unavailableReason ?? "Undo is unavailable right now."}</p>
      </Show>
      <Show when={statusMessage()}>{(msg) => <p class="changes-restore__status" role="status">{msg()}</p>}</Show>
      <Show when={errorMessage()}>{(msg) => <p class="changes-restore__alert" role="alert">{msg()}</p>}</Show>
      <Show when={copyStatus()}>{(msg) => <p class="changes-restore__note" role="status">{msg()}</p>}</Show>

      <div class="changes-restore__actions">
        <button type="button" class="button button--ghost button--small" data-action="copy-diff" disabled={!props.boundary?.files.length} onClick={() => void copyDiff()}>Copy diff</button>
        <Show
          when={props.staged}
          fallback={
            <button
              type="button"
              class="button button--small changes-restore__danger"
              data-action="review-restore"
              disabled={props.availability !== "available" || !props.boundary || busy()}
              onClick={(event) => openConfirm(event.currentTarget)}
            >
              Undo changes…
            </button>
          }
        >
          <button type="button" class="button button--secondary button--small" data-action="redo-restore" disabled={busy() || props.availability !== "available"} onClick={redo}>Redo</button>
        </Show>
        <Show when={props.onBack}>
          <button type="button" class="button button--secondary button--small" data-action="back-to-changes" onClick={() => props.onBack?.()}>Back to changes</button>
        </Show>
      </div>

      <Show when={confirmTrigger()}>{(trigger) => (
        <Modal class="overlay--confirm" label="Undo these changes?" returnFocus={trigger()} onClose={cancelConfirm}>
          <div class="changes-restore">
            <p class="changes-restore__desc">
              These files will return to their versions before {props.boundary?.label ?? "this revision"}. A file that cannot be restored safely is left as it is and listed with the reason.
            </p>
            <ul class="changes-restore__files" role="list">
              <For each={props.boundary?.files ?? []}>{(file) => (
                <li class="changes-restore__file">{file.path}</li>
              )}</For>
            </ul>
            <div class="changes-restore__actions">
              <button type="button" class="button button--secondary button--small" data-action="cancel-restore" disabled={busy()} onClick={cancelConfirm}>Cancel</button>
              <button type="button" class="button button--small changes-restore__danger" data-action="confirm-restore" disabled={busy() || props.availability !== "available"} onClick={undo}>Undo changes</button>
            </div>
          </div>
        </Modal>
      )}</Show>
    </section>
  )
}
