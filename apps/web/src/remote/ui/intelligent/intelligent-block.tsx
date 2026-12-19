import { For, Show, createEffect, createMemo, createSignal, onCleanup, untrack } from "solid-js"
import { Icon } from "../../../ui/icon"
import { blockState, seedSelection, updateBlock, type InputText, type Reading, type Saved, type SaveOutcome } from "./block-state"
import { useScenarios } from "./scenario-bridge"
import { AtelierEval, type AtelierSpec } from "@ycoding-ai/remote/atelier"
import { assign, boolOf, change, memoryFor, numberOf, reading, shown, stateFor, type Evaluation, type Spec, type State } from "./engine"
import { holdMeshes, releaseMeshes } from "./mesh-artifact"
import { dial, dialPart, type DialView } from "./dial"
import { renderScene, type Bound } from "./scene-adapter"
import { SceneView } from "./scene-view"
import { attachChip, partChip, scenarioChip } from "./answer-context"
import { replySource, seedFromSource } from "./reply-source"
import { useRemote } from "../../context"
import { Controls, Readout, type Live } from "./scenario"
import "./intelligent.css"

const KIND = { assembly: "Assembly", simulator: "Simulation", diagram: "Diagram", comparison: "Comparison", process: "Process", tool: "Tool" } as const

export type Answer = { readonly id: string; readonly revision: number; readonly state: "open" | "final" | "invalid"; readonly reason?: string; readonly issue?: string; readonly spec: Spec }

export function bound(spec: Spec, evaluation: Evaluation, state: State): ReadonlyMap<string, Bound> {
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

export function inputTexts(spec: Spec, state: State): readonly InputText[] {
  return spec.inputs.flatMap(input => {
    const control = input.control
    const value = state[input.id]
    if (control.type === "scenario" || value === undefined) return []
    if (control.type === "toggle") return [{ id: input.id, label: input.label, text: value === true ? "on" : "off" }]
    if (control.type === "segmented") return [{ id: input.id, label: input.label, text: control.options.find(option => option.value === value)?.label ?? String(value) }]
    const amount = typeof value === "number" ? AtelierEval.format(value, AtelierEval.stepDecimals(control.step)) : String(value)
    return [{ id: input.id, label: input.label, text: control.unit ? `${amount} ${control.unit}` : amount }]
  })
}

export function savedResult(entry: Saved): string {
  return entry.result ? `${entry.result.label} ${entry.result.value}` : "No saved result"
}

export function recomputed(spec: Spec, entry: Saved): { readonly reading: Reading; readonly delta?: string } | undefined {
  const next = reading(spec, entry.values)
  if (!next) return undefined
  const delta = entry.result?.amount !== undefined && next.amount !== undefined && next.id === entry.result.id ? change(spec, next.id, next.amount, entry.result.amount) : undefined
  return { reading: next, delta }
}

const SAVE_FAILURE: Readonly<Record<Exclude<SaveOutcome, "saved">, string>> = {
  count: "this answer already keeps the most saved scenarios the Session allows.",
  bytes: "it does not fit the storage budget for this answer's saved scenarios.",
  offline: "the Session is not reachable right now. Try again when it reconnects.",
  conflict: "another client changed this answer's saved scenarios first. Review them and try again.",
  stale: "the Session changed while it was saving, so nothing was kept.",
  unknown: "the Session did not confirm it. Check the saved list before trying again.",
  failed: "the Session refused it.",
}

export function IntelligentBlock(props: { readonly block: Answer; readonly scope: string; readonly origin?: { readonly messageID: string; readonly ordinal: number } }) {
  const spec = () => props.block.spec
  const memory = createMemo(() => memoryFor(spec(), props.scope))
  createEffect(() => {
    const stored = blockState(props.scope)
    const schema = memory().schema
    if (schema && (stored.schema ? JSON.stringify(stored.schema) !== JSON.stringify(schema) : Object.keys(stored.values).length > 0)) untrack(() => updateBlock(props.scope, memory(), true))
  })
  const remote = useRemote()
  const continued = createMemo(() => props.origin ? replySource(remote.state().view, props.origin.messageID, props.block.id) : undefined)
  createEffect(() => {
    const source = continued()
    untrack(() => {
      if (source) seedFromSource(props.scope, source, spec())
      const initial = spec().views.flatMap(view => view.body.type === "scene" && view.body.selected ? [view.body.selected] : []).at(0)
      if (initial) seedSelection(props.scope, initial)
    })
  })
  const scenarios = useScenarios(() => props.origin ? { messageID: props.origin.messageID, part: props.origin.ordinal, blockID: props.block.id } : undefined)
  const saved = scenarios.saved
  const viewing = createMemo(() => saved().find(entry => entry.id === memory().viewing))
  const current = (entry: Saved | undefined) => entry?.revision === props.block.revision
  const working = createMemo(() => stateFor(spec(), memory().values))
  const state = createMemo(() => current(viewing()) ? stateFor(spec(), viewing()!.values) : working())
  const [failure, setFailure] = createSignal("")
  const [comparing, setComparing] = createSignal<string>()
  const [expanded, setExpanded] = createSignal(false)
  let expander: HTMLButtonElement | undefined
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
    begin: () => { pending ??= working() },
    commit: () => {
      if (pending && !sameState(pending, working())) updateBlock(props.scope, { history: [...memory().history, pending].slice(-32) }, true)
      pending = undefined
    },
    set: (id, value, discrete) => {
      if (memory().viewing) updateBlock(props.scope, { viewing: undefined })
      if (discrete) live.begin()
      updateBlock(props.scope, { values: assign(spec(), working(), id, value) }, true)
      if (discrete) live.commit()
    },
  }
  Object.defineProperty(live, "spec", { get: spec })
  const scene = createMemo(() => spec().scene ? renderScene(spec().scene!, bound(spec(), evaluation(), state())) : undefined)
  const meshHolder = {}
  createEffect(() => holdMeshes(meshHolder, spec().scene?.parts.flatMap(part => part.shape.type === "mesh" ? [part.shape.artifact] : []) ?? []))
  onCleanup(() => releaseMeshes(meshHolder))
  const sceneView = () => spec().views.flatMap(view => view.body.type === "scene" ? [view.body] : []).at(0)
  const readouts = () => spec().views.filter(view => view.body.type === "values" || view.body.type === "chart" || view.body.type === "text" || view.body.type === "blur")
  const dialOf = (view: AtelierSpec.View): DialView | undefined => {
    const part = view.body.type === "values" ? dialPart(spec(), view.body.items) : undefined
    const shown = part && scene() ? dial(scene()!, part) : undefined
    return part && shown ? { ...shown, part, label: `${scene()!.parts.find(entry => entry.id === part)!.label} dial` } : undefined
  }
  const lead = () => readouts().find(view => view.body.type === "values" && view.body.items.length > 0)
  const extras = () => spec().views.filter(view => view.body.type === "table" || view.body.type === "diagram" || view.body.type === "steps")
  const select = (part: string | undefined) => updateBlock(props.scope, { selected: part }, true)
  const save = async () => {
    const label = `Scenario ${saved().length + 1}`
    const outcome = await scenarios.save({ label, values: working(), revision: props.block.revision, selected: memory().selected, inputs: inputTexts(spec(), working()), result: reading(spec(), working()) })
    setStatus(outcome === "saved" ? `Saved ${label} from revision ${props.block.revision}` : "")
    setFailure(outcome === "saved" ? "" : `${label} was not saved: ${SAVE_FAILURE[outcome]}`)
  }
  const comparison = (entry: Saved) => {
    const next = recomputed(spec(), entry)
    return next ? `Same inputs under revision ${props.block.revision}: ${next.reading.label} ${next.reading.value}${next.delta ? ` (${next.delta})` : ""}` : "This revision has no matching result to compare."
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

  return <section class="intelligent-block" data-block={props.block.id} data-answer-ordinal={props.origin?.ordinal} data-revision={props.block.revision} data-state={props.block.state} data-kind={spec().kind}
    data-layout={spec().layout ?? "inline"} data-expanded={expanded() || undefined} aria-label={spec().title}
    onKeyDown={event => { if (event.key === "Escape" && expanded() && !event.defaultPrevented) { event.preventDefault(); setExpanded(false); expander?.focus() } }}>
    <header class="intelligent-block__head">
      <div>
        <span class="intelligent-block__provenance">Generated by the assistant · {KIND[spec().kind]}</span>
        <h3>{spec().title}</h3>
      </div>
      <div class="intelligent-block__tools">
        <Show when={props.block.state === "open"}><span class="intelligent-block__state" role="status">Still arriving</span></Show>
        <button type="button" ref={expander} class="button button--ghost button--small" data-action="expand" aria-expanded={expanded()} aria-label={`${expanded() ? "Collapse" : "Expand"} ${spec().title}`}
          onClick={() => setExpanded(!expanded())}><Icon name="maximize" size={16} />{expanded() ? "Collapse" : "Expand"}</button>
      </div>
    </header>
    <Show when={continued()}>{source => <p class="scene-view__notice" role="status" data-reply-source={source().messageID}>Continues {source().title}, revision {source().revision}, from the earlier answer. Inputs you changed there carry over; the earlier answer is unchanged.</p>}</Show>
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
          <Show when={viewing()}>{entry => <Show when={!current(entry())} fallback={<p class="intelligent-block__viewing" role="status">Viewing {entry().label} · saved from revision {entry().revision}. Live values are unchanged.</p>}>
            <div class="intelligent-block__viewing" role="status">
              <p>Viewing {entry().label} · saved from revision {entry().revision}: {savedResult(entry())}{entry().inputs.length ? ` with ${entry().inputs.map(input => `${input.label} ${input.text}`).join(", ")}` : ""}. This answer is now revision {props.block.revision}; live values are unchanged.</p>
              <Show when={comparing() === entry().id} fallback={<button type="button" class="button button--ghost button--small" onClick={() => setComparing(entry().id)}>Compare with revision {props.block.revision}</button>}>
                <p>{comparison(entry())}</p>
              </Show>
            </div>
          </Show>}</Show>
          <Show when={lead()}>{view => <Readout part="first" dial={dialOf(view())} view={view()} live={live} scope={props.scope} select={select} selected={memory().selected} />}</Show>
          <For each={readouts()}>{view => <Readout part={view === lead() ? "rest" : undefined} view={view} live={live} scope={props.scope} select={select} selected={memory().selected} />}</For>
          <Controls live={live} scope={props.scope} />
          <div class="scenario__actions">
            <Show when={!current(viewing())} fallback={<>
              <button type="button" class="button button--secondary button--small" onClick={() => updateBlock(props.scope, { viewing: undefined })}>Return to live</button>
              <button type="button" class="button button--ghost button--small" onClick={() => { updateBlock(props.scope, { values: viewing()!.values, viewing: undefined, history: [...memory().history, working()].slice(-32) }, true); setStatus("Working copy created from the saved scenario") }}>Edit as new working copy</button>
            </>}>
              <button type="button" class="button button--ghost button--small" disabled={!!memory().baseline && sameState(stateFor(spec(), memory().baseline), working())} onClick={() => updateBlock(props.scope, { baseline: working() }, true)}>Set baseline</button>
              <Show when={memory().baseline}><button type="button" class="button button--ghost button--small" onClick={() => updateBlock(props.scope, { baseline: undefined }, true)}>Clear baseline</button></Show>
              <button type="button" class="button button--secondary button--small" data-action="save" onClick={save}>Save scenario</button>
              <Show when={source()}>{origin => <button type="button" class="button button--ghost button--small" data-ask="scenario" onClick={() => attachChip(scenarioChip(origin(), working()))}>Ask about this scenario</button>}</Show>
              <button type="button" class="button button--ghost button--small" disabled={!memory().history.length} onClick={undo}><Icon name="undo" size={16} />Undo</button>
              <button type="button" class="button button--ghost button--small" disabled={sameState(working(), AtelierEval.defaults(spec()))} onClick={() => { live.begin(); updateBlock(props.scope, { values: AtelierEval.defaults(spec()) }, true); live.commit() }}>Reset</button>
            </Show>
            <span role="status" class="scenario__note">{status()}</span>
          </div>
          <Show when={failure()}><p class="scenario__error" role="alert" data-save-error>{failure()}</p></Show>
          <Show when={saved().length}>
            <ol class="scenario__history" aria-label="Saved scenarios">
              <For each={saved()}>{entry => <li><button type="button" class="button button--ghost button--small" aria-pressed={memory().viewing === entry.id} data-saved={entry.id}
                onClick={() => { setComparing(undefined); updateBlock(props.scope, { viewing: memory().viewing === entry.id ? undefined : entry.id }) }}>{entry.label} · {savedResult(entry)} · revision {entry.revision}</button></li>}</For>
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
