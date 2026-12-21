import { For, Show, createMemo, createSignal, createUniqueId, type JSX } from "solid-js"
import { copyText } from "./clipboard"
import { Icon } from "../../ui/icon"
import { filePathParts, parseUnifiedPatch, summarizeFileChanges, type DiffCell, type DiffLine } from "../file-change-diff"
import type { RemoteCapturedChangesPage } from "@ycoding-ai/remote"
import "./file-change-card.css"

type CapturedFile = RemoteCapturedChangesPage["data"][number]

export function FileChangeCard(props: { readonly files: () => readonly CapturedFile[]; readonly inCompanion?: boolean; readonly previewFirst?: boolean; readonly onOpenChanges?: (path?: string) => void }): JSX.Element {
  const [open, setOpen] = createSignal(props.inCompanion === true)
  const filesID = createUniqueId()
  const totals = createMemo(() => summarizeFileChanges(props.files()))
  const byPlacement = createMemo(() => new Map(props.files().map(file => [JSON.stringify([file.placementMessageID, file.path]), file] as const)))
  return (
    <section class="file-change-card" classList={{ "file-change-card--transcript": !props.inCompanion }} data-open={open() ? "true" : undefined} aria-label="Captured file changes">
      <button type="button" class="file-change-card__summary" aria-expanded={open()} aria-controls={filesID} onClick={() => setOpen(!open())}>
        <span class="file-change-card__icon" aria-hidden="true"><Icon name="file" size={16} /></span>
        <strong class="file-change-card__title">{totals().files} {totals().files === 1 ? "file" : "files"} changed</strong>
        <span class="file-change-card__totals" aria-label={`${totals().additions} additions, ${totals().deletions} deletions`}>
          <span class="file-change-card__added">+{totals().additions}</span>{" "}<span class="file-change-card__removed">−{totals().deletions}</span>
        </span>
        <span class="file-change-card__chevron" aria-hidden="true"><Icon name="chevron-down" size={16} /></span>
      </button>
      <Show when={!props.inCompanion}><button type="button" class="file-change-card__view" onClick={() => props.onOpenChanges ? props.onOpenChanges(props.files()[0]?.path) : window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "changes" }))}>View changes</button></Show>
      <ul class="file-change-card__files" id={filesID} hidden={!open()}><For each={Array.from(byPlacement().keys())}>{(placement, index) => <FileChangeRow preview={props.previewFirst && index() === 0} file={() => byPlacement().get(placement)!} />}</For></ul>
    </section>
  )
}

export function FileChangeRow(props: { readonly file: () => CapturedFile; readonly preview?: boolean; readonly selection?: { readonly open: boolean; readonly toggle: () => void } }): JSX.Element {
  const [local, setLocal] = createSignal(props.preview === true)
  const [copied, setCopied] = createSignal<{ readonly patch: CapturedFile["files"][number]; readonly status: string }>()
  const expanded = () => props.selection?.open ?? local()
  const id = createUniqueId()
  const path = createMemo(() => filePathParts(props.file().path))
  const copyFileDiff = async (event: MouseEvent, patch: CapturedFile["files"][number]) => {
    event.stopPropagation()
    if (patch.unavailable || !patch.diff || !props.file().files.includes(patch)) return
    const success = await copyText(patch.diff).catch(() => false)
    setCopied({ patch, status: success ? "Copied." : "Copy failed." })
  }
  return (
    <li class="file-change-card__file">
      <button type="button" class="file-change-card__file-toggle" aria-expanded={expanded()} aria-controls={id} onClick={() => props.selection ? props.selection.toggle() : setLocal(!local())}>
        <span class="file-change-card__path" data-tooltip={props.file().path}><span class="file-change-card__directory">{path().directory}</span><span class="file-change-card__basename">{path().basename}</span></span>
        <span class="file-change-card__file-counts"><span class="file-change-card__added">+{props.file().additions}</span><span class="file-change-card__removed">−{props.file().deletions}</span></span>
        <span class="file-change-card__chevron" aria-hidden="true"><Icon name="chevron-down" size={16} /></span>
      </button>
      <div class="file-change-card__diff" id={id} role="region" aria-label={`${props.file().files.length === 1 ? "Latest change" : "Recorded changes"} in ${props.file().path}`} hidden={!expanded()} tabindex="0">
        <Show when={expanded()}>
          <Show when={props.selection && !props.file().files.length}><p class="file-change-card__unavailable">Empty patch.</p></Show>
          <For each={props.file().files}>{(patch, index) => <div class="file-change-card__patch">
            <div class="file-change-card__diff-label">
              <span>{props.file().files.length === 1 ? "Latest change" : `Change ${index() + 1}`}</span>
              <Show when={!patch.unavailable && patch.diff}>
                <button type="button" class="file-change-card__copy" data-action="copy-file-diff" onClick={event => void copyFileDiff(event, patch)}>Copy</button>
              </Show>
              <Show when={copied()?.patch === patch}><span role="status" class="file-change-card__copy-status">{copied()?.status}</span></Show>
            </div>
            <Show when={!patch.unavailable && parseUnifiedPatch(patch.diff)} fallback={<Show when={props.selection && !patch.unavailable && patch.diff} fallback={<p class="file-change-card__unavailable">{props.selection && !patch.unavailable ? "Empty patch." : "Diff unavailable for this file."}</p>}><pre>{patch.diff}</pre></Show>}>
              {(diff) => <>
              <div class="file-change-card__split" aria-label="Side-by-side diff">
                <div class="file-change-card__pane-heading">Old</div><div class="file-change-card__pane-heading">New</div>
                <For each={diff().split}>{(row) => row.kind === "hunk"
                  ? <div class="file-change-card__hunk">{row.text}</div>
                  : <>
                      <DiffCellView cell={row.old} />
                      <DiffCellView cell={row.new} />
                    </>}</For>
              </div>
              <div class="file-change-card__unified" aria-label="Unified diff">
                <For each={diff().unified}>{(line) => line.kind === "hunk"
                  ? <div class="file-change-card__hunk">{line.text}</div>
                  : <UnifiedLine line={line} />}</For>
              </div>
              </>}
            </Show>
          </div>}</For>
        </Show>
      </div>
    </li>
  )
}

function DiffCellView(props: { readonly cell?: DiffCell }): JSX.Element {
  return (
    <div class={`file-change-card__line${props.cell ? ` file-change-card__line--${props.cell.kind}` : " file-change-card__line--empty"}`}>
      <span class="file-change-card__number">{props.cell?.number ?? ""}</span><span class="file-change-card__code">{props.cell?.text ?? ""}</span>
    </div>
  )
}

function UnifiedLine(props: { readonly line: Exclude<DiffLine, { readonly kind: "hunk" }> }): JSX.Element {
  return (
    <div class={`file-change-card__line file-change-card__line--${props.line.kind}`}>
      <span class="file-change-card__number">{props.line.oldNumber ?? ""}</span><span class="file-change-card__number">{props.line.newNumber ?? ""}</span>
      <span class="file-change-card__prefix" aria-hidden="true">{props.line.kind === "added" ? "+" : props.line.kind === "removed" ? "−" : " "}</span>
      <span class="file-change-card__code">{props.line.text}</span>
    </div>
  )
}
