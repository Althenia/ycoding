import { createSignal } from "solid-js"
import type { FileReviewMark } from "./review-changes-panel"
import type { RevisionKind } from "./diff-compare"
import type { RemoteStoreState } from "../store"

export type ChangesSection = "changes" | "compare" | "review" | "restore"

export type ChangesView = ReturnType<typeof createChangesView>

export function changesIdentity(state: Pick<RemoteStoreState, "generation" | "activeDeviceID" | "activeSessionID">) {
  return JSON.stringify([state.generation, state.activeDeviceID, state.activeSessionID])
}

function createChangesView() {
  return {
    section: createSignal<ChangesSection>("changes"),
    scope: createSignal(""),
    mode: createSignal("Automatic"),
    selected: createSignal<string>(),
    wrap: createSignal(false),
    tree: createSignal(true),
    only: createSignal(false),
    filesOpen: createSignal(false),
    inspectPath: createSignal<string>(),
    compared: createSignal<RevisionKind>("captured"),
    restoreTurn: createSignal(""),
    reviewMarks: createSignal<ReadonlyMap<string, FileReviewMark>>(new Map()),
  }
}

export function createChangesViews() {
  let held: { readonly identity: string; readonly view: ChangesView } | undefined
  return (identity: string) => {
    if (held?.identity !== identity) held = { identity, view: createChangesView() }
    return held.view
  }
}
