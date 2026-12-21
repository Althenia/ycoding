import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { Modal } from "../../ui/modal"
import { collectCopyableDiff, type DiffFileEntry } from "./diff-compare"
import "./changes-restore.css"

export type RestoreBoundary = {
  readonly sessionID: string
  readonly messageID: string
  readonly label: string
  readonly files: readonly DiffFileEntry[]
  readonly revisionEpoch?: string
  readonly staged?: boolean
  readonly revertToken?: string
}

export type RestoreOutcome =
  | { readonly status: "ok"; readonly message?: string; readonly canRedo?: boolean; readonly boundary?: RestoreBoundary }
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
  readonly availability: "available" | "unavailable"
  readonly unavailableReason?: string
  readonly onStage?: (boundary: RestoreBoundary) => Promise<RestoreOutcome>
  readonly onCommit?: (boundary: RestoreBoundary) => Promise<RestoreOutcome>
  readonly onClear?: (boundary: RestoreBoundary) => Promise<RestoreOutcome>
  readonly onRedo?: (boundary: RestoreBoundary) => Promise<RestoreOutcome>
  readonly onBack?: () => void
}

export function ChangesRestore(props: ChangesRestoreProps): JSX.Element {
  const [confirmTrigger, setConfirmTrigger] = createSignal<HTMLButtonElement>()
  const [stagedBoundary, setStagedBoundary] = createSignal<RestoreBoundary>()
  const [statusMessage, setStatusMessage] = createSignal<string>()
  const [errorMessage, setErrorMessage] = createSignal<string>()
  const [canRedo, setCanRedo] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  const [copyStatus, setCopyStatus] = createSignal<string>()
  let inFlight = false
  let alive = true
  onCleanup(() => { alive = false })

  const boundaryKey = createMemo(() => props.boundary ? restoreBoundaryKey(props.boundary) : "")
  const activeKey = createMemo(() => props.availability === "available" ? boundaryKey() : `unavailable:${boundaryKey()}`)
  let lastKey = activeKey()
  createEffect(() => {
    const next = activeKey()
    if (next === lastKey) return
    lastKey = next
    setConfirmTrigger(undefined)
    setStagedBoundary(undefined)
    setStatusMessage(undefined)
    setErrorMessage(undefined)
    setCanRedo(false)
    setCopyStatus(undefined)
  })

  const unavailableText = () => props.unavailableReason ?? "Restoring files requires a local client connection (session.revert is local-only)."

  const openConfirm = async (trigger: HTMLButtonElement) => {
    const target = props.boundary
    if (props.availability !== "available" || !target || inFlight) return
    const expectedKey = restoreBoundaryKey(target)
    setErrorMessage(undefined)
    setStatusMessage(undefined)
    if (!props.onStage) {
      setStagedBoundary(target)
      setConfirmTrigger(trigger)
      return
    }
    inFlight = true
    setBusy(true)
    await props.onStage(target).then((outcome) => {
      if (!alive || activeKey() !== expectedKey) return
      if (outcome.status !== "ok") {
        setErrorMessage(outcome.message)
        return
      }
      const next = outcome.boundary ?? target
      if (!isRestoreBoundaryMatch(target, next)) {
        setErrorMessage("Restore boundary changed while staging. Re-open changes before restoring.")
        return
      }
      setStagedBoundary(next)
      setConfirmTrigger(trigger)
    }, (reason: unknown) => {
      if (!alive || activeKey() !== expectedKey) return
      setErrorMessage(reason instanceof Error ? reason.message : "Could not stage restore.")
    }).finally(() => {
      inFlight = false
      if (alive) setBusy(false)
    })
  }

  const cancelConfirm = () => {
    if (inFlight) return
    const staged = stagedBoundary()
    setConfirmTrigger(undefined)
    setStagedBoundary(undefined)
    if (!staged?.staged || !props.onClear || props.availability !== "available" || !isRestoreBoundaryMatch(staged, props.boundary)) return
    const expectedKey = activeKey()
    inFlight = true
    setBusy(true)
    void props.onClear(staged).then(outcome => {
      if (alive && activeKey() === expectedKey && outcome.status !== "ok") setErrorMessage(outcome.message)
    }, (reason: unknown) => {
      if (alive && activeKey() === expectedKey) setErrorMessage(reason instanceof Error ? reason.message : "Could not clear the staged restore.")
    }).finally(() => {
      inFlight = false
      if (alive) setBusy(false)
    })
  }

  const commitRestore = async () => {
    const target = stagedBoundary()
    if (!target || !confirmTrigger() || props.availability !== "available" || !props.onCommit || inFlight) return
    const expectedKey = restoreBoundaryKey(target)
    if (!isRestoreBoundaryMatch(target, props.boundary)) {
      setErrorMessage("Restore boundary no longer matches the active revision.")
      setConfirmTrigger(undefined)
      return
    }
    inFlight = true
    setBusy(true)
    setErrorMessage(undefined)
    await props.onCommit(target).then((outcome) => {
      if (!alive || activeKey() !== expectedKey) return
      setConfirmTrigger(undefined)
      if (outcome.status === "ok") {
        if (outcome.boundary && !isRestoreBoundaryMatch(target, outcome.boundary)) {
          setErrorMessage("The confirmed restore refers to another revision. Refresh changes before continuing.")
          return
        }
        setStagedBoundary(outcome.boundary ?? target)
        setStatusMessage(outcome.message ?? "Changes restored")
        setCanRedo(outcome.canRedo === true)
        return
      }
      setErrorMessage(outcome.message)
    }, (reason: unknown) => {
      if (!alive || activeKey() !== expectedKey) return
      setConfirmTrigger(undefined)
      setErrorMessage(reason instanceof Error ? reason.message : "Could not restore changes.")
    }).finally(() => {
      inFlight = false
      if (alive) setBusy(false)
    })
  }

  const runRedo = async () => {
    const target = stagedBoundary()
    if (!target || !canRedo() || props.availability !== "available" || !isRestoreBoundaryMatch(target, props.boundary) || !props.onRedo || inFlight) return
    const expectedKey = restoreBoundaryKey(target)
    inFlight = true
    setBusy(true)
    setErrorMessage(undefined)
    await props.onRedo(target).then((outcome) => {
      if (!alive || activeKey() !== expectedKey) return
      if (outcome.status === "ok") {
        setStatusMessage(outcome.message ?? "Changes reapplied")
        setCanRedo(false)
        return
      }
      setErrorMessage(outcome.message)
    }, (reason: unknown) => {
      if (!alive || activeKey() !== expectedKey) return
      setErrorMessage(reason instanceof Error ? reason.message : "Could not redo changes.")
    }).finally(() => {
      inFlight = false
      if (alive) setBusy(false)
    })
  }

  const copyDiff = async () => {
    const text = collectCopyableDiff(props.boundary?.files ?? [])
    if (!text) {
      setCopyStatus("No diff available to copy.")
      return
    }
    const expectedKey = activeKey()
    await navigator.clipboard.writeText(text).then(
      () => { if (alive && activeKey() === expectedKey) setCopyStatus("Copied diff.") },
      () => { if (alive && activeKey() === expectedKey) setCopyStatus("Could not copy diff.") },
    )
  }

  return (
    <section class="changes-restore" aria-label="Restore changes">
      <div class="changes-restore__head">
        <h3 class="changes-restore__title">{props.boundary?.label ?? "No checked revision boundary"}</h3>
        <p class="changes-restore__desc">
          <Show when={props.boundary} fallback="Select a captured revision boundary before restoring files.">
            {(target) => <>Restore only the captured changes for {target().files.length} {target().files.length === 1 ? "file" : "files"}.<Show when={target().revisionEpoch}> · {target().revisionEpoch}</Show></>}
          </Show>
        </p>
      </div>

      <Show when={props.boundary?.files.length}>
        <ul class="changes-restore__files" role="list">
          <For each={props.boundary!.files}>{(file) => (
            <li class="changes-restore__file">{file.path} · +{file.additions} −{file.deletions}</li>
          )}</For>
        </ul>
      </Show>

      <Show when={props.availability === "unavailable"}>
        <p class="changes-restore__note" role="status">{unavailableText()}</p>
      </Show>
      <Show when={statusMessage()}>{(msg) => <p class="changes-restore__status" role="status">{msg()}</p>}</Show>
      <Show when={errorMessage()}>{(msg) => <p class="changes-restore__alert" role="alert">{msg()}</p>}</Show>
      <Show when={copyStatus()}>{(msg) => <p class="changes-restore__note" role="status">{msg()}</p>}</Show>

      <div class="changes-restore__actions">
        <button type="button" class="button button--ghost button--small" data-action="copy-diff" disabled={!props.boundary?.files.length} onClick={() => void copyDiff()}>Copy diff</button>
        <Show
          when={canRedo() && props.onRedo}
          fallback={
            <button
              type="button"
              class="button button--small changes-restore__danger"
              data-action="review-restore"
              disabled={props.availability !== "available" || !props.boundary || busy()}
              onClick={(event) => void openConfirm(event.currentTarget)}
            >
              Review restore
            </button>
          }
        >
          <button type="button" class="button button--secondary button--small" data-action="redo-restore" disabled={busy() || props.availability !== "available"} onClick={() => void runRedo()}>Redo</button>
        </Show>
        <Show when={props.onBack}>
          <button type="button" class="button button--secondary button--small" data-action="back-to-changes" onClick={() => props.onBack?.()}>Back to changes</button>
        </Show>
      </div>

      <Show when={confirmTrigger()}>{(trigger) => (
        <Modal class="overlay--dialog" label="Restore these files?" returnFocus={trigger()} onClose={cancelConfirm}>
          <div class="changes-restore">
            <p class="changes-restore__desc">
              These files will return to their versions before {props.boundary?.label ?? "this revision"}:
            </p>
            <ul class="changes-restore__files" role="list">
              <For each={(stagedBoundary() ?? props.boundary)?.files ?? []}>{(file) => (
                <li class="changes-restore__file">{file.path}</li>
              )}</For>
            </ul>
            <div class="changes-restore__actions">
              <button type="button" class="button button--secondary button--small" data-action="cancel-restore" disabled={busy()} onClick={cancelConfirm}>Cancel</button>
              <button type="button" class="button button--small changes-restore__danger" data-action="confirm-restore" disabled={busy() || props.availability !== "available"} onClick={() => void commitRestore()}>Restore</button>
            </div>
          </div>
        </Modal>
      )}</Show>
    </section>
  )
}
