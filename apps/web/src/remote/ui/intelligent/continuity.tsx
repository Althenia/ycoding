import { For, Show, createMemo, createSignal } from "solid-js"
import { answerBlocks, type AnswerBlock } from "./answer"
import { updateBlock, type Saved } from "./block-state"
import { change, memoryFor, partLabel, reading, stateFor } from "./engine"
import { recomputed, savedResult } from "./intelligent-block"
import "./intelligent.css"

export function AnswerBoard(props: { readonly messageID: string; readonly ordinal: number; readonly text: string }) {
  const blocks = createMemo(() => answerBlocks(props.messageID, props.ordinal, props.text))
  return <For each={blocks()}>{block => {
    const memory = () => memoryFor(block.spec, block.scope)
    const live = () => reading(block.spec, memory().values)
    return <div class="answer-summary" data-answer-summary={block.id}>
      <span class="answer-summary__title">{block.spec.title}</span>
      <Show when={partLabel(block.spec, memory().selected)}>{label => <span class="answer-summary__part">Selected <strong data-summary-part>{label()}</strong></span>}</Show>
      <Show when={live()}>{value => <span class="answer-summary__reading" data-summary-reading>{`${value().label} ${value().value}`}</span>}</Show>
      <Show when={memory().saved.length}><span class="answer-summary__saved">{memory().saved.length === 1 ? "1 saved scenario" : `${memory().saved.length} saved scenarios`}</span></Show>
    </div>
  }}</For>
}

function Trail(props: { readonly block: AnswerBlock }) {
  const memory = () => memoryFor(props.block.spec, props.block.scope)
  const live = () => reading(props.block.spec, memory().values)
  const [comparing, setComparing] = createSignal<string>()
  const compared = () => memory().saved.find(entry => entry.id === comparing())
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
  const restore = (entry: Saved) => {
    const values = stateFor(props.block.spec, memory().values)
    updateBlock(props.block.scope, { schema: memory().schema, values: entry.values, selected: entry.selected ?? memory().selected, viewing: undefined, history: [...memory().history, values].slice(-32) }, true)
  }
  return <div class="answer-trail" data-answer-trail={props.block.id} role="group" aria-label={`${props.block.spec.title} scenarios`}>
    <p class="answer-trail__live" data-trail-live>Live · {live() ? `${live()!.label} ${live()!.value}` : "No reading"}</p>
    <ol class="answer-trail__saved">
      <For each={memory().saved}>{entry => <li data-trail-saved={entry.id}>
        <span>{entry.label} · {savedResult(entry)} · revision {entry.revision}</span>
        <button type="button" class="button button--ghost button--small" data-action="compare" aria-pressed={comparing() === entry.id} onClick={() => setComparing(comparing() === entry.id ? undefined : entry.id)}>Compare</button>
        <button type="button" class="button button--ghost button--small" data-action="restore" onClick={() => restore(entry)}>Restore as copy</button>
      </li>}</For>
    </ol>
    <Show when={compared()}>{entry => <p class="answer-trail__compare" data-trail-compare role="status">{comparison(entry())}</p>}</Show>
  </div>
}

export function AnswerTrail(props: { readonly messageID: string; readonly ordinal: number; readonly text: string }) {
  const blocks = createMemo(() => answerBlocks(props.messageID, props.ordinal, props.text).filter(block => block.spec.inputs.length > 0))
  return <For each={blocks()}>{block => <Trail block={block} />}</For>
}
