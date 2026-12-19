import { AtelierEval } from "@ycoding-ai/remote/atelier"
import { isScenarioCamera, isScenarioExplode, isScenarioHidden, isScenarioValues } from "../../scenario-sync"
import { blockState, commitBlock, type BlockState, type Saved, type Values } from "./block-state"
import { boolOf, numberOf, shown, stateFor, type Spec } from "./engine"

export type CompareRow = { readonly id: string; readonly label: string; readonly left: string; readonly right: string; readonly changed: boolean; readonly ratio?: string }

const items = (spec: Spec) => [...new Set(spec.views.flatMap(view => view.body.type === "values" ? view.body.items : []))]

export function compareRows(spec: Spec, left: Values | undefined, right: Values | undefined): readonly CompareRow[] {
  const a = stateFor(spec, left)
  const b = stateFor(spec, right)
  const first = AtelierEval.evaluate(spec, a)
  const second = AtelierEval.evaluate(spec, b)
  return items(spec).map(id => {
    const x = numberOf(first, a, id)
    const y = numberOf(second, b, id)
    const bx = boolOf(first, id) ?? (typeof a[id] === "boolean" ? a[id] : undefined)
    const by = boolOf(second, id) ?? (typeof b[id] === "boolean" ? b[id] : undefined)
    const leftText = shown(spec, a, first, id)
    const rightText = shown(spec, b, second, id)
    const changed = bx !== undefined || by !== undefined
      ? bx !== by
      : x !== undefined || y !== undefined
        ? x !== y
        : leftText !== rightText
    const ratio = x !== undefined && y !== undefined && x > 0 && y > 0 && x !== y ? `${AtelierEval.format(Math.max(x, y) / Math.min(x, y), 1)}×` : undefined
    return { id, label: spec.nodes.find(node => node.id === id)?.label ?? spec.inputs.find(input => input.id === id)?.label ?? id, left: leftText, right: rightText, changed, ratio }
  })
}

function scenePatch(before: BlockState, source: Saved): Partial<BlockState> | undefined {
  if (source.selected !== undefined && source.selected !== null && typeof source.selected !== "string") return undefined
  if (source.hidden !== undefined && !isScenarioHidden(source.hidden)) return undefined
  if (source.isolated !== undefined && typeof source.isolated !== "boolean") return undefined
  if (source.explode !== undefined && !isScenarioExplode(source.explode)) return undefined
  if (source.camera !== undefined && source.camera !== null && !isScenarioCamera(source.camera)) return undefined
  const selected = source.selected === null ? undefined : source.selected ?? before.selected
  const camera = source.camera === null
    ? undefined
    : source.camera === undefined
      ? before.camera
      : { ...source.camera, target: [...source.camera.target] as [number, number, number] }
  return {
    selected,
    hidden: source.hidden !== undefined ? [...source.hidden] : [...before.hidden],
    isolated: source.isolated !== undefined ? source.isolated : before.isolated,
    explode: source.explode !== undefined ? source.explode : before.explode,
    camera,
  }
}

export function previewScene(before: BlockState, source: Saved): Pick<BlockState, "selected" | "hidden" | "isolated" | "explode" | "camera"> | undefined {
  const patch = scenePatch(before, source)
  if (!patch) return undefined
  return {
    selected: patch.selected,
    hidden: patch.hidden ?? before.hidden,
    isolated: patch.isolated ?? before.isolated,
    explode: patch.explode ?? before.explode,
    camera: patch.camera,
  }
}

export function adoptSnapshot(scope: string, source: Saved): boolean {
  const before = blockState(scope)
  if (!isScenarioValues(source.values)) return false
  const patch = scenePatch(before, source)
  if (!patch) return false
  return commitBlock(scope, {
    values: { ...source.values },
    ...patch,
    viewing: undefined,
    history: [...before.history, before.values].slice(-32),
  })
}
