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
import { adoptSnapshot, previewScene } from "./history"
import { RolloutPanel } from "./rollout-panel"
import { detectRolloutInputs } from "./rollout-schedule"
import { RetainedComparison } from "./retained-comparison"
import { answerText } from "./answer"
import "./intelligent.css"

const KIND = { assembly: "Assembly", simulator: "Simulation", diagram: "Diagram", comparison: "Comparison", process: "Process", tool: "Tool" } as const

function BookmarkPlusIcon() {
  return <svg style={{ "flex-shrink": 0 }} width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M19 21l-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16z" />
    <path d="M12 7v6M9 10h6" />
  </svg>
}

function MinimizeIcon() {
  return <svg style={{ "flex-shrink": 0 }} width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7" />
  </svg>
}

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

export function UpdateWarning(props: { readonly issue: string; readonly origin?: { readonly messageID: string; readonly ordinal: number } }) {
  const remote = useRemote()
  const [retrying, setRetrying] = createSignal(false)
  const [notice, setNotice] = createSignal("")
  const retry = async () => {
    if (retrying()) return
    const state = remote.state()
    const origin = props.origin
    if (!origin || !state.view || state.view.id !== state.activeSessionID || state.transport.kind !== "open" ||
      answerText(state.view, origin.messageID, origin.ordinal) === undefined) {
      setNotice("Reconnect to the original Session to retry.")
      return
    }
    setRetrying(true)
    setNotice("")
    await remote.store.reloadMessages().then(
      () => setNotice("The update is still unavailable."),
      () => setNotice("Could not reload this answer. Try again.")
    )
    setRetrying(false)
  }
  return <div class="intelligent-block__warning" role="alert" data-interrupted-update="true">
    <div class="intelligent-block__warning-copy">
      <strong>Update failed. Your last view is still here.</strong>
      <span>{props.issue}.</span>
      <Show when={notice()}>{message => <span role="status">{message()}</span>}</Show>
    </div>
    <button type="button" class="button button--secondary button--small" data-action="retry-update" disabled={retrying()} onClick={() => void retry()}>
      <Icon name="refresh" size={14} />{retrying() ? "Retrying…" : "Retry"}
    </button>
  </div>
}

export function IntelligentBlock(props: { readonly block: Answer; readonly scope: string; readonly origin?: { readonly messageID: string; readonly ordinal: number }; readonly streaming?: boolean }) {
  const spec = () => props.block.spec
  const memory = createMemo(() => memoryFor(spec(), props.scope))
  createEffect(() => {
    const stored = blockState(props.scope)
    const next = memory()
    const schemaChanged = stored.schema ? JSON.stringify(stored.schema) !== JSON.stringify(next.schema) : Object.keys(stored.values).length > 0
    if (schemaChanged || stored.selected !== next.selected || stored.hidden.length !== next.hidden.length || stored.isolated !== next.isolated) {
      untrack(() => updateBlock(props.scope, next, true))
    }
  })
  const remote = useRemote()
  const continued = createMemo(() => props.origin ? replySource(remote.state().view, props.origin.messageID, props.block.id) : undefined)
  const scenarios = useScenarios(() => props.origin ? { messageID: props.origin.messageID, part: props.origin.ordinal, blockID: props.block.id } : undefined)
  const saved = scenarios.saved
  const viewing = createMemo(() => saved().find(entry => entry.id === memory().viewing))
  const current = (entry: Saved | undefined) => entry?.revision === props.block.revision
  const working = createMemo(() => stateFor(spec(), memory().values))
  const state = createMemo(() => current(viewing()) ? stateFor(spec(), viewing()!.values) : working())
  const [failure, setFailure] = createSignal("")
  const [comparing, setComparing] = createSignal<string>()
  const [comparisonExpanded, setComparisonExpanded] = createSignal(false)
  const [expanded, setExpanded] = createSignal(false)
  let root: HTMLElement | undefined
  let expander: HTMLButtonElement | undefined
  let resetScene: (() => void) | undefined
  const arriving = () => props.block.state === "open" && Boolean(props.streaming)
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
  const hasScene = () => !!(scene() && sceneView())
  const scenePreview = createMemo(() => current(viewing()) && hasScene() ? previewScene(memory(), viewing()!) : undefined)
  const readouts = () => spec().views.filter(view => view.body.type === "values" || view.body.type === "chart" || view.body.type === "text" || view.body.type === "blur")
  const assemblyMode = () => hasScene() && !spec().inputs.length && !readouts().length
  createEffect(() => {
    const source = continued()
    const scope = props.scope
    const model = spec()
    untrack(() => {
      if (source) seedFromSource(scope, source, model)
      const view = sceneView()
      if (view) seedSelection(scope, view.selected, assemblyMode())
    })
  })
  const [inlineHeight, setInlineHeight] = createSignal(0)
  const [returned, setReturned] = createSignal(false)
  const toggleAssembly = () => {
    if (root && !expanded()) setInlineHeight(root.getBoundingClientRect().height)
    setReturned(expanded())
    setExpanded(!expanded())
  }
  createEffect(() => {
    const card = root
    if (!card || !expanded() || !assemblyMode()) return
    card.popover = "manual"
    card.showPopover()
    expander?.focus({ preventScroll: true })
    onCleanup(() => {
      if (card.matches(":popover-open")) card.hidePopover()
      card.removeAttribute("popover")
    })
  })
  const variantLabel = (entry: Saved) => {
    const part = entry.selected ? scene()?.parts.find(item => item.id === entry.selected)?.label : undefined
    const pct = entry.explode !== undefined ? `${Math.round(entry.explode * 100)}%` : undefined
    if (part && pct) return `${part} · ${pct}`
    return part ?? (pct ? `${entry.label} · ${pct}` : entry.label)
  }
  const dialOf = (view: AtelierSpec.View): DialView | undefined => {
    const part = view.body.type === "values" ? dialPart(spec(), view.body.items) : undefined
    const shown = part && scene() ? dial(scene()!, part) : undefined
    return part && shown ? { ...shown, part, label: `${scene()!.parts.find(entry => entry.id === part)!.label} dial` } : undefined
  }
  const visibleReadouts = () => rollout() ? readouts().filter(view => view.body.type !== "values") : readouts()
  const lead = () => rollout() ? undefined : visibleReadouts().find(view => view.body.type === "values" && view.body.items.length > 0)
  const extras = () => spec().views.filter(view => view.body.type === "table" || view.body.type === "diagram" || view.body.type === "steps")
  const select = (part: string | undefined) => updateBlock(props.scope, { selected: part }, true)
  const save = async () => {
    const label = `Scenario ${saved().length + 1}`
    const entry = hasScene()
      ? {
        label,
        values: working(),
        revision: props.block.revision,
        selected: memory().selected ?? null,
        hidden: [...memory().hidden],
        isolated: memory().isolated,
        explode: memory().explode,
        camera: memory().camera ? { ...memory().camera!, target: [...memory().camera!.target] as [number, number, number] } : null,
        inputs: inputTexts(spec(), working()),
        result: reading(spec(), working()),
      }
      : { label, values: working(), revision: props.block.revision, selected: memory().selected, inputs: inputTexts(spec(), working()), result: reading(spec(), working()) }
    const outcome = await scenarios.save(entry)
    setStatus(outcome === "saved" ? `Saved ${label} from revision ${props.block.revision}` : "")
    setFailure(outcome === "saved" ? "" : `${label} was not saved: ${SAVE_FAILURE[outcome]}`)
  }
  const rollout = createMemo(() => {
    const keys = detectRolloutInputs(spec())
    if (!keys) return undefined
    const people = state()[keys.peopleID]
    const days = state()[keys.daysID]
    return typeof people === "number" && typeof days === "number" ? { people, days } : undefined
  })
  const undo = () => {
    const last = memory().history.at(-1)
    if (last) updateBlock(props.scope, { values: last, history: memory().history.slice(0, -1) }, true)
  }
  const source = () => props.origin ? { ...props.origin, blockID: props.block.id, revision: props.block.revision, spec: spec() } : undefined
  const recovery = () => <Show when={props.block.issue}>{issue => <UpdateWarning issue={issue()} origin={props.origin} />}</Show>
  const askPart = (part: string) => {
    const origin = source()
    if (expanded() && assemblyMode()) toggleAssembly()
    if (origin) attachChip(partChip(origin, part))
    const input = typeof document === "undefined" ? null : (document.querySelector(".composer-resident:not([inert]) .composer__input") ?? document.querySelector(".composer__input"))
    if (input instanceof HTMLElement) input.focus({ preventScroll: true })
  }

  return <>
    <Show when={expanded() && assemblyMode()}><div aria-hidden="true" style={{ "block-size": `${inlineHeight()}px` }} /></Show>
    <section ref={root} class="intelligent-block" data-block={props.block.id} data-answer-ordinal={props.origin?.ordinal} data-revision={props.block.revision} data-state={props.block.state} data-arriving={arriving() || undefined} data-kind={spec().kind}
    data-layout={spec().layout ?? "inline"} data-assembly-view={assemblyMode() ? "true" : undefined} data-rollout={rollout() ? "true" : undefined} data-expanded={expanded() || undefined} data-returned={returned() || undefined} aria-label={spec().title}
    onKeyDown={event => { if (event.key === "Escape" && expanded() && !event.defaultPrevented) { event.preventDefault(); event.stopPropagation(); toggleAssembly(); expander?.focus({ preventScroll: true }) } }}>
    <Show when={!assemblyMode()} fallback={<header class="intelligent-block__head">
      <h3>{spec().title}</h3>
      <div class="intelligent-block__tools">
        <Show when={arriving()}><span class="intelligent-block__state" role="status">Still arriving</span></Show>
        <button type="button" class="button button--ghost button--icon" data-action="save" aria-label="Save this view" title="Save this view" onClick={save}><BookmarkPlusIcon /></button>
        <button type="button" class="button button--ghost button--icon" aria-label="Reset camera" title="Reset view" onClick={() => resetScene?.()}><Icon name="reset" size={16} /></button>
        <button type="button" ref={expander} class="button button--ghost button--icon" data-action="expand" aria-expanded={expanded()} aria-label={expanded() ? "Return to answer" : "Expand viewer"} title={expanded() ? "Return to answer" : "Expand viewer"}
          onClick={toggleAssembly}>{expanded() ? <MinimizeIcon /> : <Icon name="maximize" size={16} />}</button>
      </div>
    </header>}>
      <header class="intelligent-block__head">
        <div>
          <Show when={!rollout()}><span class="intelligent-block__provenance">Generated by the assistant · {KIND[spec().kind]}</span></Show>
          <h3>{spec().title}</h3>
        </div>
        <div class="intelligent-block__tools">
          <Show when={arriving()}><span class="intelligent-block__state" role="status">Still arriving</span></Show>
          <Show when={rollout() && !current(viewing())}>
            <button type="button" class="button button--ghost button--small" data-action="reset-rollout" disabled={sameState(working(), AtelierEval.defaults(spec()))} onClick={() => { live.begin(); updateBlock(props.scope, { values: AtelierEval.defaults(spec()) }, true); live.commit() }}>Reset</button>
          </Show>
          <button type="button" ref={expander} class="button button--ghost button--small" data-action="expand" aria-expanded={expanded()} aria-label={`${expanded() ? "Collapse" : "Expand"} ${spec().title}`}
            onClick={() => setExpanded(!expanded())}><Icon name="maximize" size={16} />{expanded() ? "Collapse" : "Expand"}</button>
        </div>
      </header>
    </Show>
    <Show when={continued()}>{source => <p class="scene-view__notice" role="status" data-reply-source={source().messageID}>Continues {source().title}, revision {source().revision}, from the earlier answer. Inputs you changed there carry over; the earlier answer is unchanged.</p>}</Show>
    <Show when={!assemblyMode()}>{recovery()}</Show>
    <Show when={props.block.state === "invalid"}>
      <p class="scene-view__notice" role="status">This block was withdrawn: {props.block.reason ?? "the answer replaced it"}. The text version stays below.</p>
    </Show>
    <div class="intelligent-block__body">
      <Show when={scene() && sceneView()}>
        <SceneView scene={scene()!} title={spec().title} scope={props.scope} yaw={sceneView()!.yaw} pitch={sceneView()!.pitch} preview={scenePreview()} compact={assemblyMode()} initialPart={sceneView()!.selected} expanded={expanded()} recovery={assemblyMode() ? recovery() : undefined} registerReset={assemblyMode() ? fn => { resetScene = fn } : undefined} ask={props.origin ? askPart : undefined} />
      </Show>
      <Show when={assemblyMode()}>
        <Show when={current(viewing()) || status() || failure() || saved().length}>
          <div class="intelligent-block__assembly-foot">
            <Show when={viewing()}>{entry => <Show when={current(entry())}>
              <div class="intelligent-block__viewing" role="status">
                <p>Viewing {entry().label} · saved from revision {entry().revision}. Live view is unchanged.</p>
                <div class="retained-comparison__actions">
                  <button type="button" class="button button--secondary button--small" data-action="return-live" onClick={() => updateBlock(props.scope, { viewing: undefined })}>Return to live</button>
                  <button type="button" class="button button--ghost button--small" onClick={() => { if (adoptSnapshot(props.scope, entry())) { setStatus("Working copy created from the saved scenario"); setFailure("") } else setFailure("Could not apply the saved scenario.") }}>Edit as new working copy</button>
                </div>
              </div>
            </Show>}</Show>
            <Show when={status()}><p role="status" class="scenario__note">{status()}</p></Show>
            <Show when={failure()}><p class="scenario__error" role="alert" data-save-error>{failure()}</p></Show>
            <Show when={saved().length}>
              <div class="scene-view__variants" role="group" aria-label="Saved views">
                <For each={saved()}>{entry => <button type="button" class="button button--ghost button--small" aria-pressed={memory().viewing === entry.id} data-saved={entry.id}
                  onClick={() => { setComparing(undefined); updateBlock(props.scope, { viewing: memory().viewing === entry.id ? undefined : entry.id }) }}><Icon name="bookmark" size={14} />{variantLabel(entry)}</button>}</For>
              </div>
            </Show>
          </div>
        </Show>
      </Show>
      <Show when={spec().inputs.length || readouts().length}>
        <div class="intelligent-block__panel">
          <Show when={viewing()}>{entry => <Show when={!current(entry())} fallback={<div class="intelligent-block__viewing" role="status">
            <p>Viewing {entry().label} · saved from revision {entry().revision}. Live values are unchanged.</p>
            <Show when={comparing() === entry().id} fallback={<div class="retained-comparison__actions">
              <button type="button" class="button button--ghost button--small" data-action="compare-live" onClick={() => setComparing(entry().id)}>Compare with live</button>
              <button type="button" class="button button--secondary button--small" data-action="return-live" onClick={() => { setComparing(undefined); setComparisonExpanded(false); updateBlock(props.scope, { viewing: undefined }) }}>Return to live</button>
            </div>}>
              <RetainedComparison
                spec={spec()}
                entry={entry()}
                liveValues={working()}
                liveRevision={props.block.revision}
                expanded={comparisonExpanded()}
                onToggleExpand={() => setComparisonExpanded(open => !open)}
                onReturnLive={() => { setComparing(undefined); setComparisonExpanded(false); updateBlock(props.scope, { viewing: undefined }) }}
                onClose={() => { setComparing(undefined); setComparisonExpanded(false) }}
              />
            </Show>
          </div>}>
            <div class="intelligent-block__viewing" role="status">
              <p>Viewing {entry().label} · saved from revision {entry().revision}: {savedResult(entry())}{entry().inputs.length ? ` with ${entry().inputs.map(input => `${input.label} ${input.text}`).join(", ")}` : ""}. This answer is now revision {props.block.revision}; live values are unchanged.</p>
              <Show when={comparing() === entry().id} fallback={<div class="retained-comparison__actions">
                <button type="button" class="button button--ghost button--small" data-action="compare-live" onClick={() => setComparing(entry().id)}>Compare with revision {props.block.revision}</button>
                <button type="button" class="button button--secondary button--small" data-action="return-live" onClick={() => { setComparing(undefined); setComparisonExpanded(false); updateBlock(props.scope, { viewing: undefined }) }}>Return to live</button>
              </div>}>
                <RetainedComparison
                  spec={spec()}
                  entry={entry()}
                  liveValues={working()}
                  liveRevision={props.block.revision}
                  expanded={comparisonExpanded()}
                  onToggleExpand={() => setComparisonExpanded(open => !open)}
                  onReturnLive={() => { setComparing(undefined); setComparisonExpanded(false); updateBlock(props.scope, { viewing: undefined }) }}
                  onClose={() => { setComparing(undefined); setComparisonExpanded(false) }}
                />
              </Show>
            </div>
          </Show>}</Show>
          <Show when={rollout()}>{plan => <RolloutPanel people={plan().people} days={plan().days} />}</Show>
          <Show when={lead()}>{view => <Readout part="first" dial={dialOf(view())} view={view()} live={live} scope={props.scope} select={select} selected={memory().selected} />}</Show>
          <For each={visibleReadouts()}>{view => <Readout part={view === lead() ? "rest" : undefined} view={view} live={live} scope={props.scope} select={select} selected={memory().selected} />}</For>
          <Controls live={live} scope={props.scope} />
          <div class="scenario__actions">
            <Show when={!current(viewing())} fallback={<>
              <button type="button" class="button button--secondary button--small" onClick={() => updateBlock(props.scope, { viewing: undefined })}>Return to live</button>
              <button type="button" class="button button--ghost button--small" onClick={() => { if (adoptSnapshot(props.scope, viewing()!)) { setStatus("Working copy created from the saved scenario"); setFailure("") } else setFailure("Could not apply the saved scenario.") }}>Edit as new working copy</button>
            </>}>
              <Show when={rollout()}><span class="rollout-panel__footer-note">Simulation only</span></Show>
              <button type="button" class="button button--secondary button--small" data-action="save" onClick={save}>Save scenario</button>
              <details class="scenario__more" classList={{ "scenario__more--inline": !rollout() }} open={!rollout() || undefined}><summary>More</summary>
              <button type="button" class="button button--ghost button--small" disabled={!!memory().baseline && sameState(stateFor(spec(), memory().baseline), working())} onClick={() => updateBlock(props.scope, { baseline: working() }, true)}>Set baseline</button>
              <Show when={memory().baseline}><button type="button" class="button button--ghost button--small" onClick={() => updateBlock(props.scope, { baseline: undefined }, true)}>Clear baseline</button></Show>
              <Show when={source()}>{origin => <button type="button" class="button button--ghost button--small" data-ask="scenario" onClick={() => attachChip(scenarioChip(origin(), working()))}>Ask about this scenario</button>}</Show>
              <button type="button" class="button button--ghost button--small" disabled={!memory().history.length} onClick={undo}><Icon name="undo" size={16} />Undo</button>
              </details>
              <Show when={!rollout()}><button type="button" class="button button--ghost button--small" disabled={sameState(working(), AtelierEval.defaults(spec()))} onClick={() => { live.begin(); updateBlock(props.scope, { values: AtelierEval.defaults(spec()) }, true); live.commit() }}>Reset</button></Show>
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
      <summary>{assemblyMode() ? "More" : "Generated by the assistant · illustrative, not a measurement · text version"}</summary>
      <Show when={assemblyMode()}><p>Generated by the assistant · illustrative, not a measurement</p></Show>
      <p>{spec().fallback}</p>
    </details>
    </section>
  </>
}
