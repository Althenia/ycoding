import { For, Show, createMemo, createSignal } from "solid-js"
import { AtelierStream } from "@ycoding-ai/remote/atelier"
import { answerBlocks, type AnswerBlock } from "./answer"
import { blockScope, updateBlock, type Saved, type SaveOutcome } from "./block-state"
import { attachChip, scenarioChip } from "./answer-context"
import { openWorkingGroup } from "./answer-workspace"
import { compareRows, type CompareRow } from "./history"
import { useScenarios } from "./scenario-bridge"
import { change, memoryFor, partLabel, reading } from "./engine"
import { answer } from "./interleaved"
import { IntelligentBlock, recomputed, savedResult } from "./intelligent-block"
import "./intelligent.css"

export function AnswerBoard(props: { readonly unit: string; readonly messageID: string; readonly ordinal: number; readonly text: string }) {
  const blocks = createMemo(() => answerBlocks(props.messageID, props.ordinal, props.text))
  return <For each={blocks()}>{block => {
    const memory = () => memoryFor(block.spec, block.scope)
    const saved = useScenarios(() => ({ messageID: props.messageID, part: props.ordinal, blockID: block.id })).saved
    const live = () => reading(block.spec, memory().values)
    return <div class="answer-summary" data-answer-summary={block.id}>
      <span class="answer-summary__title">{block.spec.title}</span>
      <Show when={partLabel(block.spec, memory().selected)}>{label => <span class="answer-summary__part">Selected <strong data-summary-part>{label()}</strong></span>}</Show>
      <Show when={live()}>{value => <span class="answer-summary__reading" data-summary-reading>{`${value().label} ${value().value}`}</span>}</Show>
      <Show when={saved().length}><span class="answer-summary__saved">{saved().length === 1 ? "1 saved scenario" : `${saved().length} saved scenarios`}</span></Show>
      <Show when={block.spec.inputs.length > 0 || block.spec.scene}><button type="button" class="button button--ghost button--small answer-summary__open" data-action="open-prompt-view" onClick={() => openWorkingGroup(props.unit)}>Open prompt view</button></Show>
    </div>
  }}</For>
}

export function SnapshotTable(props: { readonly spec: AnswerBlock["spec"]; readonly rows: readonly CompareRow[]; readonly left: string; readonly right: string; readonly ratio: boolean }) {
  return <table class="snapshot-table" data-snapshot-table>
    <thead><tr><th scope="col">Reading</th><th scope="col">{props.left}</th><th scope="col">{props.right}</th><Show when={props.ratio}><th scope="col">Ratio</th></Show></tr></thead>
    <tbody><For each={props.rows}>{row => <tr data-row={row.id}><th scope="row">{row.label}</th><td>{row.left}</td><td>{row.right}</td><Show when={props.ratio}><td data-ratio>{row.ratio ?? "same"}</td></Show></tr>}</For></tbody>
  </table>
}

function Trail(props: { readonly block: AnswerBlock; readonly messageID: string; readonly ordinal: number }) {
  const memory = () => memoryFor(props.block.spec, props.block.scope)
  const scenarios = useScenarios(() => ({ messageID: props.messageID, part: props.ordinal, blockID: props.block.id }))
  const saved = scenarios.saved
  const live = () => reading(props.block.spec, memory().values)
  const [comparing, setComparing] = createSignal<string>()
  const [status, setStatus] = createSignal("")
  const previewing = () => saved().find(entry => entry.id === memory().viewing)
  const compared = () => saved().find(entry => entry.id === comparing())
  const comparison = (entry: Saved) => {
    const saved = entry.result
    if (entry.revision !== props.block.revision) {
      const next = recomputed(props.block.spec, entry)
      return `${entry.label} · revision ${entry.revision}: ${savedResult(entry)} · same inputs under revision ${props.block.revision}: ${next ? `${next.reading.value}${next.delta ? ` (${next.delta})` : ""}` : "no matching result"}`
    }
    const current = live()
    if (!saved || !current) return undefined
    const delta = saved.amount === undefined || current.amount === undefined ? undefined : change(props.block.spec, saved.id, saved.amount, current.amount)
    return `${entry.label} vs live: ${saved.label} ${saved.value} vs ${current.value}${delta ? ` (${delta})` : " (same)"}`
  }
  const preview = (entry: Saved) => updateBlock(props.block.scope, { viewing: memory().viewing === entry.id ? undefined : entry.id })
  const back = () => { updateBlock(props.block.scope, { viewing: undefined }); setStatus("Back to live. Nothing changed.") }
  const finish = (outcome: SaveOutcome, done: string) => setStatus(outcome === "saved" ? done : `Not saved: ${outcome === "count" ? "this answer already keeps the most snapshots the Session allows." : outcome === "bytes" ? "it does not fit the storage budget." : outcome === "offline" ? "the Session is not reachable." : outcome === "conflict" ? "another client changed the snapshots first. They were reloaded." : outcome === "stale" ? "the Session changed meanwhile." : outcome === "unknown" ? "the Session did not confirm it; check the list." : "the Session refused it."}`)
  const restore = async (entry: Saved) => finish(await scenarios.restore(props.block.scope, entry), `Restored ${entry.label} as a new snapshot. ${entry.label} is kept.`)
  const fork = async (entry: Saved) => finish(await scenarios.fork(entry), `Forked ${entry.label}. Live values are unchanged.`)
  const origin = () => ({ messageID: props.messageID, ordinal: props.ordinal, blockID: props.block.id, revision: props.block.revision, spec: props.block.spec })
  return <div class="answer-trail" data-answer-trail={props.block.id} data-previewing={previewing()?.id} role="group" aria-label={`${props.block.spec.title} scenarios`}
    onKeyDown={event => { if (event.key === "Escape" && previewing()) { event.stopPropagation(); back() } }}>
    <p class="answer-trail__live" data-trail-live>Live · {live() ? `${live()!.label} ${live()!.value}` : "No reading"}</p>
    <p class="answer-trail__count" data-trail-count>{saved().length === 1 ? "1 snapshot" : `${saved().length} snapshots`}</p>
    <ol class="answer-trail__saved">
      <For each={saved()}>{entry => <li data-trail-saved={entry.id} data-action-kind={entry.action}>
        <span>{entry.label} · {savedResult(entry)} · revision {entry.revision}</span>
        <button type="button" class="button button--ghost button--small" data-action="preview" aria-pressed={memory().viewing === entry.id} onClick={() => preview(entry)}>Preview</button>
        <button type="button" class="button button--ghost button--small" data-action="compare" aria-pressed={comparing() === entry.id} onClick={() => setComparing(comparing() === entry.id ? undefined : entry.id)}>Compare</button>
        <button type="button" class="button button--ghost button--small" data-action="restore" onClick={() => restore(entry)}>Restore</button>
        <button type="button" class="button button--ghost button--small" data-action="fork" onClick={() => fork(entry)}>Fork</button>
      </li>}</For>
    </ol>
    <Show when={compared()}>{entry => <>
      <p class="answer-trail__compare" data-trail-compare role="status">{comparison(entry())}</p>
      <SnapshotTable spec={props.block.spec} rows={compareRows(props.block.spec, entry().values, memory().values)} left={entry().label} right="Live" ratio />
    </>}</Show>
    <Show when={previewing()}>{entry => <section class="snapshot-inspector" data-snapshot-inspector={entry().id} aria-label="Snapshot inspector">
      <header><strong>Previewing {entry().label}</strong> · revision {entry().revision}{entry().from ? ` · from ${entry().from}` : ""}<span data-preview-note>Live state is unchanged.</span></header>
      <SnapshotTable spec={props.block.spec} rows={compareRows(props.block.spec, entry().values, memory().values)} left={entry().label} right="Live" ratio={false} />
      <div class="snapshot-inspector__actions">
        <button type="button" class="button button--secondary button--small" data-action="back" onClick={back}>Back to live</button>
        <button type="button" class="button button--ghost button--small" data-action="ask" onClick={() => attachChip(scenarioChip(origin(), entry().values, { id: entry().id, label: entry().label, revision: entry().revision }))}>Ask about this snapshot</button>
      </div>
    </section>}</Show>
    <p class="answer-trail__status" role="status" data-trail-status>{status()}</p>
  </div>
}

export function AnswerTrail(props: { readonly messageID: string; readonly ordinal: number; readonly text: string }) {
  const blocks = createMemo(() => answerBlocks(props.messageID, props.ordinal, props.text).filter(block => block.spec.inputs.length > 0))
  return <For each={blocks()}>{block => <Trail block={block} messageID={props.messageID} ordinal={props.ordinal} />}</For>
}

export function AnswerLive(props: { readonly messageID: string; readonly ordinal: number; readonly text: string }) {
  const compiled = createMemo(() => AtelierStream.compile(props.text))
  const blocks = createMemo(() => compiled().blocks.filter(block => block.state.type !== "invalid").map(block => answer(compiled(), block)))
  return <For each={blocks()}>{block =>
    <IntelligentBlock block={block} scope={blockScope(props.messageID, props.ordinal, block.id)} origin={{ messageID: props.messageID, ordinal: props.ordinal }} />}
  </For>
}
