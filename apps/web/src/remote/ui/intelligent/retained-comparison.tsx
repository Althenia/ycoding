import { For, Show, createMemo } from "solid-js"
import { Icon } from "../../../ui/icon"
import type { Saved, Values } from "./block-state"
import type { Spec } from "./engine"
import { compareRows, type CompareRow } from "./history"
import { recomputed } from "./intelligent-block"

export function SnapshotTable(props: {
  readonly spec: Spec
  readonly rows: readonly CompareRow[]
  readonly left: string
  readonly right: string
  readonly ratio: boolean
}) {
  return <table class="snapshot-table" data-snapshot-table>
    <thead>
      <tr>
        <th scope="col">Reading</th>
        <th scope="col">{props.left}</th>
        <th scope="col">{props.right}</th>
        <Show when={props.ratio}><th scope="col">Ratio</th></Show>
      </tr>
    </thead>
    <tbody>
      <For each={props.rows}>{row => <tr data-row={row.id} data-changed={row.changed || undefined}>
        <th scope="row">{row.label}</th>
        <td>{row.left}</td>
        <td>{row.right}</td>
        <Show when={props.ratio}><td data-ratio>{row.ratio ?? (row.changed ? "differs" : "same")}</td></Show>
      </tr>}</For>
    </tbody>
  </table>
}

export function RetainedComparison(props: {
  readonly spec: Spec
  readonly entry: Saved
  readonly liveValues: Values
  readonly liveRevision: number
  readonly expanded: boolean
  readonly onToggleExpand: () => void
  readonly onReturnLive: () => void
  readonly onClose: () => void
}) {
  const rows = createMemo(() => compareRows(props.spec, props.entry.values, props.liveValues))
  const changedCount = createMemo(() => rows().filter(row => row.changed).length)
  const crossRevision = () => props.entry.revision !== props.liveRevision
  const next = createMemo(() => crossRevision() ? recomputed(props.spec, props.entry) : undefined)
  let expandButton: HTMLButtonElement | undefined

  return <section
    class="retained-comparison"
    data-retained-comparison={props.entry.id}
    data-expanded={props.expanded ? "true" : "false"}
    aria-label={`Comparison of ${props.entry.label} with live values`}
    onKeyDown={event => {
      if (event.key === "Escape" && props.expanded && !event.defaultPrevented) {
        event.preventDefault()
        event.stopPropagation()
        props.onToggleExpand()
        expandButton?.focus()
      }
    }}
  >
    <header class="retained-comparison__head">
      <div class="retained-comparison__meta">
        <strong>{props.entry.label} vs {crossRevision() ? `revision ${props.liveRevision}` : "Live"}</strong>
        <span>
          {changedCount() === 0
            ? "Matches live values."
            : `${changedCount()} ${changedCount() === 1 ? "difference" : "differences"} · saved from revision ${props.entry.revision}`}
        </span>
        <Show when={next()}>{value => <span>Same inputs under revision {props.liveRevision}: {value().reading.label} {value().reading.value}{value().delta ? ` (${value().delta})` : ""}</span>}</Show>
      </div>
      <div class="retained-comparison__actions">
        <button
          ref={expandButton}
          type="button"
          class="button button--ghost button--small"
          data-action="expand-comparison"
          aria-expanded={props.expanded}
          onClick={props.onToggleExpand}
        >
          <Icon name="maximize" size={14} />{props.expanded ? "Collapse comparison" : "Expand comparison"}
        </button>
        <button
          type="button"
          class="button button--secondary button--small"
          data-action="return-live"
          onClick={props.onReturnLive}
        >
          Return to live
        </button>
        <button
          type="button"
          class="button button--ghost button--small"
          data-action="close-comparison"
          onClick={props.onClose}
        >
          Hide diff
        </button>
      </div>
    </header>
    <div class="retained-comparison__body">
      <SnapshotTable
        spec={props.spec}
        rows={rows()}
        left={crossRevision() ? `${props.entry.label} inputs (r${props.liveRevision})` : props.entry.label}
        right={crossRevision() ? `Live (r${props.liveRevision})` : "Live"}
        ratio
      />
    </div>
  </section>
}
