import { isFault, order, references, type Control, type Expr, type Fault, type Spec, type Value } from "./spec.ts"

export * as AtelierEval from "./eval.ts"

export type State = Readonly<Record<string, Value>>
export type Failure = "domain" | "upstream"
export type Outcome = { readonly value: Value } | { readonly failure: Failure }
export type Evaluation = ReadonlyMap<string, Outcome>
export type Chart = { readonly x: readonly number[]; readonly series: readonly (readonly (number | undefined)[])[] }
export type Blur = { readonly level: number | undefined; readonly alt: string }
export type Difference = { readonly absolute: number; readonly relative?: number }
export type CheckResult = { readonly id: string; readonly input: string; readonly passed: boolean; readonly message: string }

const roundHalfAway = (value: number) => Math.sign(value) * Math.round(Math.abs(value))
const clamp = (value: number, min: number, max: number) => Math.min(Math.max(value, min), max)

export const snap = (min: number, max: number, step: number, value: number) => Math.min(min + roundHalfAway((clamp(value, min, max) - min) / step) * step, max)

const initial = (control: Control): Value => control.type === "slider" ? snap(control.min, control.max, control.step, control.default) : control.default

export function defaults(spec: Spec): State {
  const state = Object.fromEntries(spec.inputs.map(item => [item.id, initial(item.control)]))
  return spec.inputs.reduce((current: State, item) => item.control.type === "scenario" ? blend(spec, current, item.control.scenarios, item.control.default) : current, state)
}

export type Change = { readonly state: State } | { readonly fault: Fault }

export function set(spec: Spec, state: State, id: string, value: Value): Change {
  const target = spec.inputs.find(item => item.id === id)
  if (!target) return { fault: { code: "reference", path: id } }
  const entry = target.control
  if (entry.type === "slider" && typeof value === "number" && Number.isFinite(value)) return { state: { ...state, [id]: snap(entry.min, entry.max, entry.step, value) } }
  if (entry.type === "toggle" && typeof value === "boolean") return { state: { ...state, [id]: value } }
  if (entry.type === "segmented" && typeof value === "number" && entry.options.some(option => option.value === value)) return { state: { ...state, [id]: value } }
  if (entry.type === "scenario" && typeof value === "number" && Number.isFinite(value)) {
    const position = clamp(value, 0, entry.scenarios.length - 1)
    return { state: blend(spec, { ...state, [id]: position }, entry.scenarios, position) }
  }
  return { fault: { code: "type", path: id } }
}

function blend(spec: Spec, state: State, scenarios: readonly string[], position: number): State {
  const lower = Math.min(Math.floor(position), scenarios.length - 2)
  const fraction = position - lower
  const from = spec.scenarios.find(item => item.id === scenarios[lower])
  const to = spec.scenarios.find(item => item.id === scenarios[lower + 1])
  if (!from || !to) return state
  const valueIn = (values: readonly (readonly [string, Value])[], id: string, control: Control) => values.find(entry => entry[0] === id)?.[1] ?? initial(control)
  const changes = spec.inputs.flatMap(item => {
    if (![from, to].some(scenario => scenario.values.some(entry => entry[0] === item.id))) return []
    const a = valueIn(from.values, item.id, item.control)
    const b = valueIn(to.values, item.id, item.control)
    const entry = item.control
    if (entry.type === "slider" && typeof a === "number" && typeof b === "number") return [[item.id, snap(entry.min, entry.max, entry.step, a + (b - a) * fraction)] as const]
    return [[item.id, fraction < 0.5 ? a : b] as const]
  })
  return { ...state, ...Object.fromEntries(changes) }
}

type Read = (name: string) => Outcome
const domain: Outcome = { failure: "domain" }
const number = (value: number): Outcome => Number.isFinite(value) ? { value } : domain
const asNumber = (outcome: Outcome) => "value" in outcome && typeof outcome.value === "number" ? outcome.value : undefined
const asBool = (outcome: Outcome) => "value" in outcome && typeof outcome.value === "boolean" ? outcome.value : undefined

export function expression(expr: Expr, read: Read): Outcome {
  if (expr.kind === "number" || expr.kind === "bool") return { value: expr.value }
  if (expr.kind === "ref") return read(expr.name)
  if (expr.kind === "interp") {
    const x = expression(expr.x, read)
    if (!("value" in x)) return x
    const at = asNumber(x)
    if (at === undefined) return domain
    const first = expr.points[0]!
    const last = expr.points[expr.points.length - 1]!
    if (at <= first[0]) return number(first[1])
    if (at >= last[0]) return number(last[1])
    const upper = expr.points.findIndex(point => point[0] >= at)
    const [x0, y0] = expr.points[upper - 1]!
    const [x1, y1] = expr.points[upper]!
    return number(y0 + (y1 - y0) * (at - x0) / (x1 - x0))
  }
  if (expr.kind === "lookup") {
    const key = expression(expr.key, read)
    if (!("value" in key)) return key
    const at = asNumber(key)
    if (at === undefined) return domain
    const entry = expr.table.find(item => item[0] === at)
    if (entry) return number(entry[1])
    return expr.fallback === undefined ? domain : { value: expr.fallback }
  }
  const args = expr.args
  if (expr.op === "if") {
    const condition = expression(args[0]!, read)
    if (!("value" in condition)) return condition
    const flag = asBool(condition)
    if (flag === undefined) return domain
    return expression(flag ? args[1]! : args[2]!, read)
  }
  if (expr.op === "and" || expr.op === "or") {
    for (const arg of args) {
      const outcome = expression(arg, read)
      if (!("value" in outcome)) return outcome
      const flag = asBool(outcome)
      if (flag === undefined) return domain
      if (flag === (expr.op === "or")) return { value: flag }
    }
    return { value: expr.op === "and" }
  }
  if (expr.op === "not") {
    const outcome = expression(args[0]!, read)
    if (!("value" in outcome)) return outcome
    const flag = asBool(outcome)
    return flag === undefined ? domain : { value: !flag }
  }
  if (expr.op === "eq" || expr.op === "ne") {
    const left = expression(args[0]!, read)
    if (!("value" in left)) return left
    const right = expression(args[1]!, read)
    if (!("value" in right)) return right
    return { value: (left.value === right.value) === (expr.op === "eq") }
  }
  const values: number[] = []
  for (const arg of args) {
    const outcome = expression(arg, read)
    if (!("value" in outcome)) return outcome
    const value = asNumber(outcome)
    if (value === undefined) return domain
    values.push(value)
  }
  const a = values[0]!
  const b = values[1] ?? 0
  const total = () => values.slice(1).reduce((sum, value) => sum + value, a)
  switch (expr.op) {
    case "add": case "sum": return number(total())
    case "mul": return number(values.slice(1).reduce((product, value) => product * value, a))
    case "sub": return number(a - b)
    case "div": return b === 0 ? domain : number(a / b)
    case "neg": return number(-a)
    case "pow": return number(Math.pow(a, b))
    case "min": return number(values.slice(1).reduce((low, value) => value < low ? value : low, a))
    case "max": return number(values.slice(1).reduce((high, value) => value > high ? value : high, a))
    case "mean": return number(total() / values.length)
    case "abs": return number(Math.abs(a))
    case "floor": return number(Math.floor(a))
    case "ceil": return number(Math.ceil(a))
    case "round": return number(roundHalfAway(a))
    case "sqrt": return a < 0 ? domain : number(Math.sqrt(a))
    case "exp": return number(Math.exp(a))
    case "ln": return a <= 0 ? domain : number(Math.log(a))
    case "log10": return a <= 0 ? domain : number(Math.log10(a))
    case "sin": return number(Math.sin(a))
    case "cos": return number(Math.cos(a))
    case "clamp": return b > values[2]! ? domain : number(Math.min(Math.max(a, b), values[2]!))
    case "lt": return { value: a < b }
    case "le": return { value: a <= b }
    case "gt": return { value: a > b }
    default: return { value: a >= b }
  }
}

const reader = (state: State, evaluation: ReadonlyMap<string, Outcome>): Read => name => {
  const found = evaluation.get(name)
  if (found) return "value" in found ? found : { failure: "upstream" }
  return Object.prototype.hasOwnProperty.call(state, name) ? { value: state[name]! } : domain
}

function compute(spec: Spec, state: State, evaluation: Map<string, Outcome>, indices: readonly number[]) {
  for (const index of indices) {
    const item = spec.nodes[index]!
    evaluation.set(item.id, expression(item.expr, reader(state, evaluation)))
  }
}

const ordered = (spec: Spec) => {
  const result = order(spec)
  return isFault(result) ? [] : result
}

export function evaluate(spec: Spec, state: State): Evaluation {
  const evaluation = new Map<string, Outcome>()
  compute(spec, state, evaluation, ordered(spec))
  return evaluation
}

export function affected(spec: Spec, changed: readonly string[]): readonly string[] {
  const dirty = new Set(changed)
  return ordered(spec).flatMap(index => {
    const item = spec.nodes[index]!
    if (!references(item.expr).some(name => dirty.has(name))) return []
    dirty.add(item.id)
    return [item.id]
  })
}

export function update(spec: Spec, state: State, previous: Evaluation, changed: readonly string[]): { readonly evaluation: Evaluation; readonly recomputed: readonly string[] } {
  const missing = spec.nodes.map(node => node.id).filter(id => !previous.has(id))
  const dirty = affected(spec, [...changed, ...missing])
  const indices = ordered(spec).filter(index => missing.includes(spec.nodes[index]!.id) || dirty.includes(spec.nodes[index]!.id))
  const recomputed = indices.map(index => spec.nodes[index]!.id)
  const evaluation = new Map(previous)
  recomputed.forEach(id => evaluation.delete(id))
  compute(spec, state, evaluation, indices)
  return { evaluation, recomputed }
}

export function chart(spec: Spec, viewID: string, state: State): Chart | undefined {
  const body = spec.views.find(item => item.id === viewID)?.body
  if (body?.type !== "chart") return undefined
  const axis = spec.inputs.find(item => item.id === body.x)?.control
  if (axis?.type !== "slider") return undefined
  const indices = order(spec)
  if (isFault(indices)) return undefined
  const x: number[] = []
  const series: (number | undefined)[][] = body.series.map(() => [])
  for (let index = 0; index < body.points; index++) {
    const at = axis.min + (axis.max - axis.min) * index / (body.points - 1)
    const evaluation = new Map<string, Outcome>()
    compute(spec, { ...state, [body.x]: at }, evaluation, indices)
    x.push(at)
    body.series.forEach((item, line) => {
      const outcome = evaluation.get(item.node)
      series[line]!.push(outcome && "value" in outcome && typeof outcome.value === "number" ? outcome.value : undefined)
    })
  }
  return { x, series }
}

export function format(value: number, decimals: number): string {
  const scaled = Math.round(Math.abs(value) * 10 ** decimals)
  const digits = BigInt(scaled).toString().padStart(decimals + 1, "0")
  const whole = digits.slice(0, digits.length - decimals)
  const fraction = digits.slice(digits.length - decimals)
  const grouped = whole.replace(/\B(?=(\d{3})+$)/g, ",")
  const sign = value < 0 && scaled !== 0 ? "-" : ""
  return fraction ? `${sign}${grouped}.${fraction}` : `${sign}${grouped}`
}

export function stepDecimals(step: number): number {
  const found = [0, 1, 2, 3, 4, 5, 6].find(decimals => {
    const scaled = step * 10 ** decimals
    return Math.abs(scaled - roundHalfAway(scaled)) < 1e-9
  })
  return found ?? 6
}

export function display(spec: Spec, state: State, evaluation: Evaluation, id: string): string | undefined {
  const withUnit = (text: string, unit: string | undefined) => unit === undefined ? text : `${text} ${unit}`
  const item = spec.nodes.find(entry => entry.id === id)
  if (item) {
    const outcome = evaluation.get(id)
    if (!outcome) return undefined
    if (!("value" in outcome)) return "unavailable"
    return typeof outcome.value === "boolean" ? (outcome.value ? "yes" : "no") : withUnit(format(outcome.value, item.round), item.unit)
  }
  const target = spec.inputs.find(entry => entry.id === id)
  if (!target || !Object.prototype.hasOwnProperty.call(state, id)) return undefined
  const value = state[id]!
  const entry = target.control
  if (entry.type === "slider" && typeof value === "number") return withUnit(format(value, stepDecimals(entry.step)), entry.unit)
  if (entry.type === "toggle" && typeof value === "boolean") return value ? "on" : "off"
  if (entry.type === "segmented" && typeof value === "number") return entry.options.find(option => option.value === value)?.label
  if (entry.type === "scenario" && typeof value === "number") {
    const nearest = entry.scenarios[Math.round(value)]
    return spec.scenarios.find(scenario => scenario.id === nearest)?.label
  }
  return undefined
}

export function text(spec: Spec, template: string, state: State, evaluation: Evaluation): string {
  const parts: string[] = []
  const cursor = { rest: template }
  for (;;) {
    const start = cursor.rest.indexOf("{")
    if (start < 0) break
    parts.push(cursor.rest.slice(0, start))
    const end = cursor.rest.indexOf("}", start)
    if (end < 0) {
      cursor.rest = cursor.rest.slice(start)
      break
    }
    parts.push(display(spec, state, evaluation, cursor.rest.slice(start + 1, end)) ?? "unavailable")
    cursor.rest = cursor.rest.slice(end + 1)
  }
  return parts.join("") + cursor.rest
}

export function checks(spec: Spec, state: State, evaluation: Evaluation): readonly CheckResult[] {
  return spec.checks.map(item => {
    const outcome = expression(item.expr, reader(state, evaluation))
    return { id: item.id, input: item.input, passed: "value" in outcome && outcome.value === true, message: item.message }
  })
}

export function blur(spec: Spec, evaluation: Evaluation, viewID: string): Blur | undefined {
  const body = spec.views.find(item => item.id === viewID)?.body
  if (body?.type !== "blur") return undefined
  const outcome = evaluation.get(body.node)
  const level = outcome && "value" in outcome && typeof outcome.value === "number" && Number.isFinite(outcome.value) ? clamp(outcome.value, 0, 1) : undefined
  return { level, alt: level === undefined ? `${body.label}: unavailable.` : `${body.label}: ${format(level * 100, 0)}% of maximum blur strength. Illustration, not a photograph.` }
}

export function difference(current: number, baseline: number): Difference {
  const absolute = current - baseline
  return baseline === 0 ? { absolute } : { absolute, relative: absolute / Math.abs(baseline) }
}
