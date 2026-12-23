import { For, Show, createMemo, createSignal } from "solid-js"
import { AtelierEval, AtelierStream } from "@ycoding-ai/remote/atelier"
import { Icon } from "../../../ui/icon"
import { transitionViewer } from "../atelier-view"
import { answerProse } from "./answer"
import { SnapshotTable } from "./continuity"
import { blockScope, updateBlock, type Saved } from "./block-state"
import { memoryFor, numberOf, stateFor, type Spec } from "./engine"
import { compareRows } from "./history"
import { answer } from "./interleaved"
import { IntelligentBlock, savedResult } from "./intelligent-block"
import { useScenarios } from "./scenario-bridge"
import type { ScenarioKey } from "../../scenario-sync"
import "./intelligent.css"

const [target, setTarget] = createSignal<string>()

export const workingGroup = target
export const openWorkingGroup = (unitID: string) => transitionViewer(() => setTarget(unitID))
export const closeWorkingGroup = () => transitionViewer(() => setTarget(undefined))

export type WorkingAnswer = { readonly unitID: string; readonly prompt?: string; readonly messageID: string; readonly ordinal: number; readonly text: string }

export const hasTypedAnswer = (text: string | undefined) => !!text?.includes("```ycoding-ui") && AtelierStream.compile(text).blocks.some(block => block.state.type !== "invalid")

function Thumbnail(props: { readonly spec: Spec; readonly entry: Saved; readonly peers: readonly Saved[] }) {
  const chart = () => props.spec.views.find(view => view.body.type === "chart")
  const shape = createMemo(() => {
    const view = chart()
    if (!view || view.body.type !== "chart") return undefined
    const state = stateFor(props.spec, props.entry.values)
    const curve = AtelierEval.chart(props.spec, view.id, state)
    const series = curve?.series[0]
    if (!curve || !series) return undefined
    const finite = series.filter((value): value is number => value !== undefined && Number.isFinite(value))
    if (finite.length < 2) return undefined
    const low = Math.min(...finite)
    const high = Math.max(...finite)
    const x = (index: number) => 3 + index / Math.max(1, series.length - 1) * 90
    const y = (value: number) => 3 + (1 - (value - low) / (high - low || 1)) * 38
    const at = numberOf(AtelierEval.evaluate(props.spec, state), state, view.body.x) ?? curve.x[0]!
    const marker = curve.x.reduce((best, value, index) => Math.abs(value - at) < Math.abs(curve.x[best]! - at) ? index : best, 0)
    return { path: series.map((value, index) => value === undefined ? "" : `${index === 0 || series[index - 1] === undefined ? "M" : "L"}${x(index).toFixed(1)},${y(value).toFixed(1)}`).join(" "), cx: x(marker), cy: series[marker] === undefined ? 22 : y(series[marker]!) }
  })
  const amount = () => props.entry.result?.amount
  const peak = () => Math.max(1e-9, ...props.peers.map(peer => Math.abs(peer.result?.amount ?? 0)))
  return <svg class="variant__thumb" viewBox="0 0 96 44" role="img" aria-label={`Thumbnail of ${props.entry.label}: ${savedResult(props.entry)}`} data-thumb={shape() ? "curve" : "bar"}>
    <Show when={shape()} fallback={<rect class="variant__bar" x="3" y="16" width={Math.max(2, Math.abs(amount() ?? 0) / peak() * 90)} height="12" rx="3" />}>{value => <>
      <path class="variant__curve" d={value().path} /><circle class="variant__dot" cx={value().cx} cy={value().cy} r="3.5" />
    </>}</Show>
  </svg>
}

function Variants(props: { readonly spec: Spec; readonly scope: string; readonly at: ScenarioKey; readonly pinned: readonly string[]; readonly onPin: (id: string) => void }) {
  const memory = () => memoryFor(props.spec, props.scope)
  const saved = useScenarios(() => props.at).saved
  return <section class="prompt-view__lane prompt-view__lane--variants" data-lane="variants" aria-label="Saved variants">
    <header class="prompt-view__lane-head"><span>Saved variants</span><span data-variant-count>{saved().length}</span></header>
    <Show when={saved().length} fallback={<p class="prompt-view__empty">Save a scenario in the result to keep a variant here.</p>}>
      <ol class="variants">
        <For each={saved()}>{entry => <li class="variant" data-variant={entry.id} data-pinned={props.pinned.includes(entry.id) ? "" : undefined} data-viewing={memory().viewing === entry.id ? "" : undefined}>
          <Thumbnail spec={props.spec} entry={entry} peers={saved()} />
          <div class="variant__text"><strong>{entry.label}</strong><span>{savedResult(entry)} · revision {entry.revision}</span></div>
          <div class="variant__actions">
            <button type="button" class="button button--ghost button--small" data-action="open" aria-pressed={memory().viewing === entry.id}
              onClick={() => updateBlock(props.scope, { viewing: memory().viewing === entry.id ? undefined : entry.id })}>{memory().viewing === entry.id ? "Back to live" : "Open"}</button>
            <button type="button" class="button button--ghost button--small" data-action="pin" aria-pressed={props.pinned.includes(entry.id)} onClick={() => props.onPin(entry.id)}><Icon name="pin" size={14} />{props.pinned.includes(entry.id) ? "Pinned" : "Pin"}</button>
          </div>
        </li>}</For>
      </ol>
    </Show>
  </section>
}

function Comparison(props: { readonly spec: Spec; readonly at: ScenarioKey; readonly pinned: readonly string[]; readonly onClear: () => void }) {
  const saved = useScenarios(() => props.at).saved
  const left = () => saved().find(entry => entry.id === props.pinned[0])
  const right = () => saved().find(entry => entry.id === props.pinned[1])
  return <Show when={left() && right()}>
    <section class="prompt-view__compare" data-compare aria-label="Side by side comparison">
      <header><strong>Side by side</strong><button type="button" class="button button--ghost button--small" data-action="close-compare" onClick={props.onClear}>Close comparison</button></header>
      <div class="prompt-view__cards">
        <For each={[left()!, right()!]}>{entry => <article class="prompt-view__card" data-compare-card={entry.id}>
          <h4>{entry.label}</h4>
          <p>{entry.inputs.map(input => `${input.label} ${input.text}`).join(" · ")}</p>
          <p class="prompt-view__card-result">{savedResult(entry)}</p>
        </article>}</For>
      </div>
      <SnapshotTable spec={props.spec} rows={compareRows(props.spec, left()!.values, right()!.values)} left={left()!.label} right={right()!.label} ratio />
    </section>
  </Show>
}

/**
 * One prompt group in three lanes: the conversation on the left, the working result in the centre
 * and the saved variants on the right. The result is the same block, with the same scoped state, that
 * Focus and Timeline show, so a manipulation, a selection or a saved variant here is the same one there.
 */
export function GroupWorkspace(props: { readonly answer: WorkingAnswer; readonly onBack: () => void }) {
  const compiled = createMemo(() => AtelierStream.compile(props.answer.text))
  const blocks = createMemo(() => compiled().blocks.map(block => answer(compiled(), block)))
  const lead = () => blocks().find(block => block.spec.inputs.length > 0) ?? blocks()[0]
  const [pinned, setPinned] = createSignal<readonly string[]>([])
  const pin = (id: string) => setPinned(current => current.includes(id) ? current.filter(entry => entry !== id) : [...current, id].slice(-2))
  const keyOf = (id: string): ScenarioKey => ({ messageID: props.answer.messageID, part: props.answer.ordinal, blockID: id })
  const scopeOf = (id: string) => blockScope(props.answer.messageID, props.answer.ordinal, id)
  return <div class="prompt-view" data-workspace={props.answer.unitID} role="region" aria-label="Prompt view">
    <header class="prompt-view__bar">
      <button type="button" class="button button--ghost button--small" data-action="project-board" onClick={props.onBack}><Icon name="arrow-left" size={16} />Project board</button>
      <span class="prompt-view__title">{lead()?.spec.title ?? "Prompt"}</span>
    </header>
    <div class="prompt-view__lanes">
      <section class="prompt-view__lane prompt-view__lane--chat" data-lane="chat" aria-label="Conversation">
        <header class="prompt-view__lane-head"><span>Conversation</span></header>
        <Show when={props.answer.prompt}>{prompt => <p class="prompt-view__user" data-workspace-prompt>{prompt()}</p>}</Show>
        <div class="prompt-view__assistant" data-workspace-prose>{answerProse(props.answer.text, true)}</div>
        <p class="prompt-view__hint">Ask a follow-up below. The answer in the middle updates in place.</p>
      </section>
      <section class="prompt-view__lane prompt-view__lane--result" data-lane="result" aria-label="Working result">
        <header class="prompt-view__lane-head"><span>Working result</span></header>
        <Show when={lead() ? pinned().length === 2 ? lead() : undefined : undefined}>{block => <Comparison spec={block().spec} at={keyOf(block().id)} pinned={pinned()} onClear={() => setPinned([])} />}</Show>
        <For each={blocks()}>{block => <IntelligentBlock block={block} scope={scopeOf(block.id)} origin={{ messageID: props.answer.messageID, ordinal: props.answer.ordinal }} />}</For>
      </section>
      <Show when={lead()}>{block => <Variants spec={block().spec} scope={scopeOf(block().id)} at={keyOf(block().id)} pinned={pinned()} onPin={pin} />}</Show>
    </div>
  </div>
}
