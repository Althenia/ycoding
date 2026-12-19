import { AtelierEval } from "@ycoding-ai/remote/atelier"
import { blockState, commitBlock, type Saved, type Values } from "./block-state"
import { numberOf, shown, stateFor, type Spec } from "./engine"

export type CompareRow = { readonly id: string; readonly label: string; readonly left: string; readonly right: string; readonly ratio?: string }

const items = (spec: Spec) => [...new Set(spec.views.flatMap(view => view.body.type === "values" ? view.body.items : []))]

export function compareRows(spec: Spec, left: Values | undefined, right: Values | undefined): readonly CompareRow[] {
  const a = stateFor(spec, left)
  const b = stateFor(spec, right)
  const first = AtelierEval.evaluate(spec, a)
  const second = AtelierEval.evaluate(spec, b)
  return items(spec).map(id => {
    const x = numberOf(first, a, id)
    const y = numberOf(second, b, id)
    const ratio = x !== undefined && y !== undefined && x > 0 && y > 0 && x !== y ? `${AtelierEval.format(Math.max(x, y) / Math.min(x, y), 1)}×` : undefined
    return { id, label: spec.nodes.find(node => node.id === id)?.label ?? spec.inputs.find(input => input.id === id)?.label ?? id, left: shown(spec, a, first, id), right: shown(spec, b, second, id), ratio }
  })
}

export function adoptSnapshot(scope: string, source: Saved) {
  const before = blockState(scope)
  commitBlock(scope, { values: source.values, selected: source.selected ?? before.selected, viewing: undefined, history: [...before.history, before.values].slice(-32) })
}
