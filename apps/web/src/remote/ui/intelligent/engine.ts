import { AtelierEval, type AtelierSpec } from "@ycoding-ai/remote/atelier"
import { blockState, type BlockState, type Schema, type Values } from "./block-state"

export type Spec = AtelierSpec.Spec
export type State = AtelierEval.State
export type Evaluation = AtelierEval.Evaluation
export type Value = AtelierSpec.Value

export function stateFor(spec: Spec, stored: Values | undefined): State {
  const presetsFirst = [...spec.inputs].sort((a, b) => Number(b.control.type === "scenario") - Number(a.control.type === "scenario"))
  return presetsFirst.reduce((state, input) => {
    const value = stored?.[input.id]
    return value === undefined || typeof value === "string" ? state : assign(spec, state, input.id, value)
  }, AtelierEval.defaults(spec))
}

export function assign(spec: Spec, state: State, id: string, value: Value): State {
  const next = AtelierEval.set(spec, state, id, value)
  return "state" in next ? next.state : state
}

export function numberOf(evaluation: Evaluation, state: State, id: string): number | undefined {
  const outcome = evaluation.get(id)
  const value = outcome ? ("value" in outcome ? outcome.value : undefined) : state[id]
  return typeof value === "number" && Number.isFinite(value) ? value : undefined
}

export function boolOf(evaluation: Evaluation, id: string): boolean | undefined {
  const outcome = evaluation.get(id)
  return outcome && "value" in outcome && typeof outcome.value === "boolean" ? outcome.value : undefined
}

export function shown(spec: Spec, state: State, evaluation: Evaluation, id: string): string {
  return AtelierEval.display(spec, state, evaluation, id) ?? "unavailable"
}

export function following(spec: Spec, state: State, scenarioInput: string): boolean {
  const position = state[scenarioInput]
  if (typeof position !== "number") return false
  const blended = assign(spec, state, scenarioInput, position)
  return spec.inputs.every(input => blended[input.id] === state[input.id])
}

export function primary(spec: Spec): string | undefined {
  return spec.views.flatMap(view => view.body.type === "values" ? view.body.items : []).at(0)
}

export function change(spec: Spec, id: string, current: number, baseline: number): string | undefined {
  const node = spec.nodes.find(entry => entry.id === id)
  const delta = AtelierEval.difference(current, baseline)
  if (delta.absolute === 0) return undefined
  const sign = (value: number) => value > 0 ? "+" : "−"
  const absolute = `${sign(delta.absolute)}${AtelierEval.format(Math.abs(delta.absolute), node?.round ?? 2)}${node?.unit ? ` ${node.unit}` : ""}`
  return delta.relative === undefined ? absolute : `${absolute} · ${sign(delta.relative)}${AtelierEval.format(Math.abs(delta.relative * 100), 0)}%`
}

export function reading(spec: Spec, stored: Values | undefined): { readonly id: string; readonly label: string; readonly value: string; readonly amount?: number } | undefined {
  const id = primary(spec)
  if (!id) return undefined
  const state = stateFor(spec, stored)
  const evaluation = AtelierEval.evaluate(spec, state)
  return { id, label: spec.nodes.find(node => node.id === id)?.label ?? id, value: shown(spec, state, evaluation, id), amount: numberOf(evaluation, state, id) }
}

export function partLabel(spec: Spec, id: string | undefined): string | undefined {
  const parts = spec.scene?.parts ?? []
  if (id === undefined) return undefined
  const exact = parts.find(part => part.id === id)
  if (exact) return exact.label
  return parts.some(part => part.group === id) ? id.slice(0, 1).toUpperCase() + id.slice(1).replace(/[-_.]/g, " ") : undefined
}

export function schemaOf(spec: Spec): Schema {
  return Object.fromEntries(spec.inputs.map(input => [input.id, input.control.type === "slider" ? `slider:${input.control.unit ?? ""}` : input.control.type]))
}

export function memoryFor(spec: Spec, scope: string): BlockState {
  const stored = blockState(scope)
  const schema = schemaOf(spec)
  const previous = stored.schema
  const keep = (values: Values) => previous ? Object.fromEntries(Object.entries(values).filter(entry => previous[entry[0]] === schema[entry[0]])) : values
  const exists = (id: string) => spec.scene?.parts.some(part => part.id === id || part.group === id)
  const selected = stored.selected && exists(stored.selected) ? stored.selected : undefined
  return {
    ...stored, schema, selected, hidden: stored.hidden.filter(exists), isolated: !!selected && stored.isolated,
    values: keep(stored.values), baseline: stored.baseline && keep(stored.baseline), history: stored.history.map(keep),
  }
}
