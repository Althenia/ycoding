import { For, Show, createEffect, createMemo, createSignal, untrack } from "solid-js"
import { Icon } from "../../../ui/icon"
import { blockState, updateBlock, type Values } from "./block-state"
import { AtelierEval } from "@ycoding-ai/remote/atelier"
import { assign, boolOf, memoryFor, numberOf, reading, shown, stateFor, type Evaluation, type Spec, type State } from "./engine"
import { renderScene, type Bound } from "./scene-adapter"
import { SceneView } from "./scene-view"
import { attachChip, partChip, scenarioChip } from "./answer-context"
import { Controls, Readout, type Live } from "./scenario"
import "./intelligent.css"

const KIND = { assembly: "Assembly", simulator: "Simulation", diagram: "Diagram", comparison: "Comparison", process: "Process", tool: "Tool" } as const

export type Answer = { readonly id: string; readonly revision: number; readonly state: "open" | "final" | "invalid"; readonly reason?: string; readonly issue?: string; readonly spec: Spec }

function bound(spec: Spec, evaluation: Evaluation, state: State): ReadonlyMap<string, Bound> {
  const result = new Map<string, Bound>()
  for (const binding of spec.bindings) {
    const prior = result.get(binding.part) ?? {}
    const flag = boolOf(evaluation, binding.node)
    const amount = numberOf(evaluation, state, binding.node)
    if (binding.property === "highlight" && flag !== undefined) result.set(binding.part, { ...prior, highlight: flag })
    if (binding.property === "visible" && flag !== undefined) result.set(binding.part, { ...prior, visible: flag })
    if (binding.property === "rotation" && amount !== undefined) result.set(binding.part, { ...prior, rotation: amount })
    if (binding.property === "label" || binding.property === "spin") result.set(binding.part, { ...prior, label: shown(spec, state, evaluation, binding.node) })
  }
  return result
}

export function IntelligentBlock(props: { readonly block: Answer; readonly scope: string; readonly origin?: { readonly messageID: string; readonly ordinal: number } }) {
  const spec = () => props.block.spec
  const memory = createMemo(() => memoryFor(spec(), props.scope))
  createEffect(() => {
    const stored = blockState(props.scope)
    const schema = memory().schema
    if (schema && (stored.schema ? JSON.stringify(stored.schema) !== JSON.stringify(schema) : Object.keys(stored.values).length > 0)) untrack(() => updateBlock(props.scope, memory(), true))
  })
  const viewing = createMemo(() => memory().saved.find(entry => entry.id === memory().viewing))
  const working = createMemo(() => stateFor(spec(), memory().values))
  const state = createMemo(() => viewing() ? stateFor(spec(), viewing()!.values) : working())
  const computed = createMemo<{ readonly spec: Spec; readonly state: State; readonly evaluation: Evaluation }>(previous => {
    const next = state()
    if (!previous || previous.spec !== spec()) return { spec: spec(), state: next, evaluation: AtelierEval.evaluate(spec(), next) }
    const changed = spec().inputs.map(input => input.id).filter(id => previous.state[id] !== next[id])
    return { spec: spec(), state: next, evaluation: changed.length ? AtelierEval.update(spec(), next, previous.evaluation, changed).evaluation : previous.evaluation }
  })
  const evaluation = () => computed().evaluation
  const [status, setStatus] = createSignal("")
  let pending: State | undefined
  const sameState = (left: State, right: State) => spec().inputs.every(input => left[input.id] === right[input.id])
  const live: Live = {
    spec: undefined!,
    state,
    evaluation,
    baseline: () => memory().baseline ? stateFor(spec(), memory().baseline) : undefined,
    frozen: () => !!viewing(),
    begin: () => { pending ??= working() },
    commit: () => {
      if (pending && !sameState(pending, working())) updateBlock(props.scope, { history: [...memory().history, pending].slice(-32) }, true)
      pending = undefined
    },
    set: (id, value, discrete) => {
      if (viewing()) return
      if (discrete) live.begin()
      updateBlock(props.scope, { values: assign(spec(), working(), id, value) }, true)
      if (discrete) live.commit()
    },
  }
  Object.defineProperty(live, "spec", { get: spec })
  const scene = createMemo(() => spec().scene ? renderScene(spec().scene!, bound(spec(), evaluation(), state())) : undefined)
  const sceneView = () => spec().views.flatMap(view => view.body.type === "scene" ? [view.body] : []).at(0)
  const readouts = () => spec().views.filter(view => view.body.type === "values" || view.body.type === "chart" || view.body.type === "text")
  const extras = () => spec().views.filter(view => view.body.type === "table" || view.body.type === "diagram" || view.body.type === "steps")
  const select = (part: string | undefined) => updateBlock(props.scope, { selected: part }, true)
  const save = () => {
    const count = memory().saved.length + 1
    const label = `Scenario ${count}`
    updateBlock(props.scope, { saved: [...memory().saved, { id: `${props.block.id}#${count}`, label, values: working(), revision: props.block.revision, selected: memory().selected }] }, true)
    setStatus(`Saved ${label} from revision ${props.block.revision}`)
  }
  const undo = () => {
    const last = memory().history.at(-1)
    if (last) updateBlock(props.scope, { values: last, history: memory().history.slice(0, -1) }, true)
  }
  const source = () => props.origin ? { ...props.origin, blockID: props.block.id, revision: props.block.revision, spec: spec() } : undefined
  const askPart = (part: string) => {
    const origin = source()
    if (origin) attachChip(partChip(origin, part))
  }
  const savedValue = (values: Values) => reading(spec(), values)?.value ?? ""

  return <section class="intelligent-block" data-block={props.block.id} data-answer-ordinal={props.origin?.ordinal} data-revision={props.block.revision} data-state={props.block.state} data-kind={spec().kind}
    data-layout={spec().layout ?? "inline"} aria-label={spec().title}>
    <header class="intelligent-block__head">
      <div>
        <span class="intelligent-block__provenance">Generated by the assistant · {KIND[spec().kind]}</span>
        <h3>{spec().title}</h3>
      </div>
      <Show when={props.block.state === "open"}><span class="intelligent-block__state" role="status">Still arriving</span></Show>
    </header>
    <Show when={props.block.issue}>{issue => <p class="scene-view__notice" role="status">{issue()}. Showing the last valid revision.</p>}</Show>
    <Show when={props.block.state === "invalid"}>
      <p class="scene-view__notice" role="status">This block was withdrawn: {props.block.reason ?? "the answer replaced it"}. The text version stays below.</p>
    </Show>
    <div class="intelligent-block__body">
      <Show when={scene() && sceneView()}>
        <SceneView scene={scene()!} title={spec().title} scope={props.scope} yaw={sceneView()!.yaw} pitch={sceneView()!.pitch} ask={props.origin ? askPart : undefined} />
      </Show>
      <Show when={spec().inputs.length || readouts().length}>
        <div class="intelligent-block__panel">
          <Show when={viewing()}>{entry => <p class="intelligent-block__viewing" role="status">Viewing {entry().label} · saved from revision {entry().revision}. Live values are unchanged.</p>}</Show>
          <For each={readouts()}>{view => <Readout view={view} live={live} scope={props.scope} select={select} selected={memory().selected} />}</For>
          <Controls live={live} scope={props.scope} />
          <div class="scenario__actions">
            <Show when={!viewing()} fallback={<>
              <button type="button" class="button button--secondary button--small" onClick={() => updateBlock(props.scope, { viewing: undefined })}>Return to live</button>
              <button type="button" class="button button--ghost button--small" onClick={() => { updateBlock(props.scope, { values: viewing()!.values, viewing: undefined, history: [...memory().history, working()].slice(-32) }, true); setStatus("Working copy created from the saved scenario") }}>Edit as new working copy</button>
            </>}>
              <button type="button" class="button button--ghost button--small" disabled={!!memory().baseline && sameState(stateFor(spec(), memory().baseline), working())} onClick={() => updateBlock(props.scope, { baseline: working() }, true)}>Set baseline</button>
              <Show when={memory().baseline}><button type="button" class="button button--ghost button--small" onClick={() => updateBlock(props.scope, { baseline: undefined }, true)}>Clear baseline</button></Show>
              <button type="button" class="button button--ghost button--small" onClick={save}>Save scenario</button>
              <Show when={source()}>{origin => <button type="button" class="button button--ghost button--small" data-ask="scenario" onClick={() => attachChip(scenarioChip(origin(), working()))}>Ask about this scenario</button>}</Show>
              <button type="button" class="button button--ghost button--small" disabled={!memory().history.length} onClick={undo}><Icon name="undo" size={16} />Undo</button>
              <button type="button" class="button button--ghost button--small" disabled={sameState(working(), AtelierEval.defaults(spec()))} onClick={() => { live.begin(); updateBlock(props.scope, { values: AtelierEval.defaults(spec()) }, true); live.commit() }}>Reset</button>
            </Show>
            <span role="status" class="scenario__note">{status()}</span>
          </div>
          <Show when={memory().saved.length}>
            <ol class="scenario__history" aria-label="Saved scenarios">
              <For each={memory().saved}>{entry => <li><button type="button" class="button button--ghost button--small" aria-pressed={memory().viewing === entry.id} data-saved={entry.id}
                onClick={() => updateBlock(props.scope, { viewing: memory().viewing === entry.id ? undefined : entry.id })}>{entry.label} · {savedValue(entry.values)} · revision {entry.revision}</button></li>}</For>
            </ol>
          </Show>
        </div>
      </Show>
    </div>
    <For each={extras()}>{view => <Readout view={view} live={live} scope={props.scope} select={select} selected={memory().selected} />}</For>
    <details class="intelligent-block__fallback">
      <summary>Generated by the assistant · illustrative, not a measurement · text version</summary>
      <p>{spec().fallback}</p>
    </details>
  </section>
}
