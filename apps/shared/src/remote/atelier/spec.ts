export * as AtelierSpec from "./spec.ts"

export const limits = {
  recordBytes: 48 * 1024,
  records: 64,
  totalBytes: 192 * 1024,
  blocks: 16,
  nesting: 32,
  inputs: 24,
  nodes: 128,
  checks: 24,
  views: 12,
  scenarios: 8,
  bindings: 64,
  parts: 128,
  expressionDepth: 12,
  nodeTerms: 256,
  totalTerms: 2048,
  chartPoints: 241,
  series: 6,
  evaluationWork: 1_000_000,
  triangles: 200_000,
  instances: 64,
  pathPoints: 64,
  meshReferences: 8,
  sliderSteps: 100_000,
  coordinate: 100_000,
} as const

export type IssueCode = "partial" | "malformed" | "unsupported" | "limit" | "duplicate" | "revision" | "transition" | "reference" | "cycle" | "type" | "unit"

export const messages: Readonly<Record<IssueCode, string>> = {
  partial: "Partial UI composition",
  malformed: "Malformed UI component",
  unsupported: "Unsupported UI component",
  limit: "UI composition limit exceeded",
  duplicate: "Duplicate UI block",
  revision: "Stale UI block revision",
  transition: "UI block can no longer change",
  reference: "UI block references something missing",
  cycle: "UI block has a circular dependency",
  type: "UI block mixes incompatible values",
  unit: "UI block mixes incompatible units",
}

export type Fault = { readonly code: IssueCode; readonly path: string }
export type Kind = "assembly" | "simulator" | "diagram" | "comparison" | "process" | "tool"
export type Layout = "inline" | "wide" | "split"
export type Value = number | boolean
export type Vector = readonly [number, number, number]

export type Control =
  | { readonly type: "slider"; readonly min: number; readonly max: number; readonly step: number; readonly default: number; readonly unit?: string }
  | { readonly type: "toggle"; readonly default: boolean }
  | { readonly type: "segmented"; readonly options: readonly { readonly value: number; readonly label: string }[]; readonly default: number }
  | { readonly type: "scenario"; readonly scenarios: readonly string[]; readonly default: number }

export type Input = { readonly id: string; readonly label: string; readonly control: Control }
export type Scenario = { readonly id: string; readonly label: string; readonly values: readonly (readonly [string, Value])[] }

export type Op =
  | "add" | "sub" | "mul" | "div" | "neg" | "pow" | "min" | "max" | "sum" | "mean" | "abs" | "floor" | "ceil" | "round"
  | "sqrt" | "exp" | "ln" | "log10" | "sin" | "cos" | "clamp" | "lt" | "le" | "gt" | "ge" | "eq" | "ne" | "and" | "or" | "not" | "if"

export type Expr =
  | { readonly kind: "number"; readonly value: number }
  | { readonly kind: "bool"; readonly value: boolean }
  | { readonly kind: "ref"; readonly name: string }
  | { readonly kind: "apply"; readonly op: Op; readonly args: readonly Expr[] }
  | { readonly kind: "interp"; readonly x: Expr; readonly points: readonly (readonly [number, number])[] }
  | { readonly kind: "lookup"; readonly key: Expr; readonly table: readonly (readonly [number, number])[]; readonly fallback?: number }

export type Node = { readonly id: string; readonly label: string; readonly unit?: string; readonly round: number; readonly expr: Expr }
export type Check = { readonly id: string; readonly input: string; readonly expr: Expr; readonly message: string }

export type ViewBody =
  | { readonly type: "scene"; readonly yaw: number; readonly pitch: number; readonly selected?: string }
  | { readonly type: "chart"; readonly x: string; readonly points: number; readonly series: readonly { readonly node: string; readonly label?: string }[] }
  | { readonly type: "values"; readonly items: readonly string[] }
  | { readonly type: "text"; readonly template: string }
  | { readonly type: "table"; readonly columns: readonly string[]; readonly rows: readonly (readonly string[])[] }
  | { readonly type: "diagram"; readonly nodes: readonly { readonly id: string; readonly label: string; readonly part?: string }[]; readonly edges: readonly { readonly from: string; readonly to: string; readonly label?: string }[] }
  | { readonly type: "steps"; readonly steps: readonly { readonly id: string; readonly title: string; readonly text: string; readonly parts: readonly string[] }[] }
  | { readonly type: "blur"; readonly node: string; readonly label: string }

export const blurLabel = "Background blur · illustration"

export type View = { readonly id: string; readonly title?: string; readonly body: ViewBody }
export type Units = "mm" | "cm" | "m"
export type Tone = "frame" | "metal" | "rubber" | "accent" | "muted" | "glass" | "warm" | "cool"
export type Axis = "x" | "y" | "z"

export type Shape =
  | { readonly type: "box"; readonly size: Vector }
  | { readonly type: "cylinder"; readonly radius: number; readonly height: number }
  | { readonly type: "cone"; readonly radius: number; readonly height: number }
  | { readonly type: "sphere"; readonly radius: number }
  | { readonly type: "torus"; readonly radius: number; readonly tube: number }
  | { readonly type: "tube"; readonly points: readonly Vector[]; readonly radius: number; readonly closed: boolean }
  | { readonly type: "extrude"; readonly outline: readonly (readonly [number, number])[]; readonly depth: number }
  | { readonly type: "mesh"; readonly artifact: string }

export type Instances =
  | { readonly type: "single" }
  | { readonly type: "radial"; readonly count: number; readonly radius: number; readonly axis: Axis }
  | { readonly type: "offsets"; readonly offsets: readonly Vector[] }

export type Part = {
  readonly id: string
  readonly label: string
  readonly group?: string
  readonly parent?: string
  readonly shape: Shape
  readonly tone: Tone
  readonly position: Vector
  readonly rotation: Vector
  readonly scale: Vector
  readonly pivot: Vector
  readonly axis: Vector
  readonly explode: Vector
  readonly anchor: Vector
  readonly text?: string
  readonly connects: readonly string[]
  readonly instances: Instances
}

export type Scene = { readonly units: Units; readonly parts: readonly Part[] }
export type Property = "highlight" | "visible" | "rotation" | "spin" | "label"
export type Binding = { readonly part: string; readonly property: Property; readonly node: string }

export type Spec = {
  readonly kind: Kind
  readonly title: string
  readonly fallback: string
  readonly layout: Layout
  readonly inputs: readonly Input[]
  readonly nodes: readonly Node[]
  readonly checks: readonly Check[]
  readonly views: readonly View[]
  readonly scenarios: readonly Scenario[]
  readonly scene?: Scene
  readonly bindings: readonly Binding[]
}

export type Patch = {
  readonly title?: string
  readonly fallback?: string
  readonly layout?: Layout
  readonly inputs: readonly Input[]
  readonly nodes: readonly Node[]
  readonly checks: readonly Check[]
  readonly views: readonly View[]
  readonly scenarios: readonly Scenario[]
  readonly units?: Units
  readonly parts: readonly Part[]
  readonly bindings?: readonly Binding[]
  readonly remove: readonly string[]
}

export type UiRecord =
  | { readonly op: "create"; readonly id: string; readonly spec: Spec }
  | { readonly op: "patch"; readonly id: string; readonly base: number; readonly patch: Patch }
  | { readonly op: "finalize"; readonly id: string; readonly base: number }
  | { readonly op: "invalidate"; readonly id: string; readonly base: number; readonly reason: string }

class Failure {
  constructor(readonly fault: Fault) {}
}

const fail = (code: IssueCode, path: string): never => {
  throw new Failure({ code, path })
}

type Json = unknown
type JsonObject = { readonly [key: string]: Json }

const utf8 = new TextEncoder()
const bytes = (text: string) => utf8.encode(text).length
const isObject = (value: Json): value is JsonObject => !!value && typeof value === "object" && !Array.isArray(value)
const has = (map: JsonObject, key: string) => Object.prototype.hasOwnProperty.call(map, key)
const control = /[\x00-\x08\x0a-\x1f\x7f-\x9f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u
const controlLine = /[\x00-\x08\x0b-\x1f\x7f-\x9f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u
const loneSurrogate = /[\ud800-\udfff]/u
const blank = /^[\t\n\v\f\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]*$/

export const identifier = (text: string) => /^[A-Za-z0-9._-]{1,64}$/.test(text)

const finite = (value: Json, path: string): number => typeof value === "number" && Number.isFinite(value) ? value : fail("malformed", path)

function textValue(value: Json, path: string, max: number, multiline: boolean): string {
  if (typeof value !== "string" || loneSurrogate.test(value)) return fail("malformed", path)
  if (blank.test(value) || bytes(value) > max || (multiline ? controlLine : control).test(value)) return fail("malformed", path)
  if (!multiline && /\t/.test(value)) return fail("malformed", path)
  return value
}

function idValue(value: Json, path: string): string {
  const text = textValue(value, path, 64, false)
  return identifier(text) ? text : fail("malformed", path)
}

function list(value: Json, path: string, min: number, max: number): readonly Json[] {
  if (!Array.isArray(value)) return fail("malformed", path)
  if (value.length < min) return fail("malformed", path)
  if (value.length > max) return fail("limit", path)
  return value
}

function tag<T extends string>(value: Json, path: string, table: readonly T[]): T {
  if (typeof value !== "string") return fail("malformed", path)
  const found = table.find(name => name === value)
  return found ?? fail("unsupported", path)
}

function vector(value: Json, path: string): Vector {
  const values = list(value, path, 3, 3)
  const result = values.map(item => {
    const number = finite(item, path)
    if (Math.abs(number) > limits.coordinate) fail("limit", path)
    return number
  })
  return [result[0]!, result[1]!, result[2]!]
}

function plane(value: Json, path: string): readonly [number, number] {
  const values = list(value, path, 2, 2)
  const x = finite(values[0], path)
  const y = finite(values[1], path)
  if (Math.abs(x) > limits.coordinate || Math.abs(y) > limits.coordinate) fail("limit", path)
  return [x, y]
}

const each = <T>(values: readonly Json[], path: string, decode: (value: Json, path: string) => T): T[] => values.map((value, index) => decode(value, `${path}[${index}]`))

class Fields {
  constructor(readonly map: JsonObject, readonly path: string) {}
  at(key: string) {
    return `${this.path}.${key}`
  }
  get(key: string): Json {
    return has(this.map, key) ? this.map[key] : undefined
  }
  present(key: string) {
    return has(this.map, key)
  }
  required(key: string): Json {
    return this.present(key) ? this.map[key] : fail("malformed", this.at(key))
  }
  text(key: string, max: number) {
    return textValue(this.required(key), this.at(key), max, false)
  }
  prose(key: string, max: number) {
    return textValue(this.required(key), this.at(key), max, true)
  }
  optionalText(key: string, max: number) {
    return this.present(key) ? textValue(this.get(key), this.at(key), max, false) : undefined
  }
  optionalProse(key: string, max: number) {
    return this.present(key) ? textValue(this.get(key), this.at(key), max, true) : undefined
  }
  id(key: string) {
    return idValue(this.required(key), this.at(key))
  }
  optionalId(key: string) {
    return this.present(key) ? idValue(this.get(key), this.at(key)) : undefined
  }
  number(key: string) {
    return finite(this.required(key), this.at(key))
  }
  optionalNumber(key: string) {
    return this.present(key) ? finite(this.get(key), this.at(key)) : undefined
  }
  positive(key: string) {
    const value = this.number(key)
    return value <= 0 || value > limits.coordinate ? fail("malformed", this.at(key)) : value
  }
  integer(key: string, min: number, max: number) {
    const value = this.number(key)
    return !Number.isInteger(value) || value < min || value > max ? fail("malformed", this.at(key)) : value
  }
  boolean(key: string): boolean | undefined {
    if (!this.present(key)) return undefined
    const value = this.get(key)
    return typeof value === "boolean" ? value : fail("malformed", this.at(key))
  }
  list(key: string, min: number, max: number) {
    return list(this.required(key), this.at(key), min, max)
  }
  optionalList(key: string, max: number): readonly Json[] {
    return this.present(key) ? list(this.get(key), this.at(key), 0, max) : []
  }
  tag<T extends string>(key: string, table: readonly T[]) {
    return tag(this.required(key), this.at(key), table)
  }
  optionalTag<T extends string>(key: string, table: readonly T[]) {
    return this.present(key) ? tag(this.get(key), this.at(key), table) : undefined
  }
  vector(key: string, fallback: Vector) {
    return this.present(key) ? vector(this.get(key), this.at(key)) : fallback
  }
  ids(key: string, max: number) {
    return each(this.optionalList(key, max), this.at(key), idValue)
  }
}

function fields(value: Json, path: string, allowed: readonly string[]): Fields {
  if (!isObject(value)) return fail("malformed", path)
  if (Object.keys(value).some(key => !allowed.includes(key))) return fail("malformed", path)
  return new Fields(value, path)
}

const kinds: readonly Kind[] = ["assembly", "simulator", "diagram", "comparison", "process", "tool"]
const layouts: readonly Layout[] = ["inline", "wide", "split"]
const unitNames: readonly Units[] = ["mm", "cm", "m"]
const tones: readonly Tone[] = ["frame", "metal", "rubber", "accent", "muted", "glass", "warm", "cool"]
const axes: readonly Axis[] = ["x", "y", "z"]
const properties: readonly Property[] = ["highlight", "visible", "rotation", "spin", "label"]
const sections = ["inputs", "nodes", "checks", "views", "scenarios", "scene", "bindings", "layout"]
const ops: readonly (readonly [Op, number, number])[] = [
  ["add", 2, 16], ["sub", 2, 2], ["mul", 2, 16], ["div", 2, 2], ["neg", 1, 1], ["pow", 2, 2], ["min", 1, 16], ["max", 1, 16],
  ["sum", 1, 64], ["mean", 1, 64], ["abs", 1, 1], ["floor", 1, 1], ["ceil", 1, 1], ["round", 1, 1], ["sqrt", 1, 1], ["exp", 1, 1],
  ["ln", 1, 1], ["log10", 1, 1], ["sin", 1, 1], ["cos", 1, 1], ["clamp", 3, 3], ["lt", 2, 2], ["le", 2, 2], ["gt", 2, 2],
  ["ge", 2, 2], ["eq", 2, 2], ["ne", 2, 2], ["and", 2, 16], ["or", 2, 16], ["not", 1, 1], ["if", 3, 3],
]

export function record(value: Json): UiRecord | Fault {
  try {
    return decodeRecord(value)
  } catch (error) {
    if (error instanceof Failure) return error.fault
    throw error
  }
}

export const isFault = (value: unknown): value is Fault => !!value && typeof value === "object" && !Array.isArray(value) && "code" in value && "path" in value

function decodeRecord(value: Json): UiRecord {
  if (!isObject(value)) return fail("malformed", "$")
  const op = has(value, "op") ? value.op : undefined
  const allowed = op === "create" ? ["v", "op", "id", "kind", "title", "fallback", ...sections]
    : op === "patch" ? ["v", "op", "id", "base", "title", "fallback", "remove", ...sections]
    : op === "finalize" ? ["v", "op", "id", "base"]
    : op === "invalidate" ? ["v", "op", "id", "base", "reason"]
    : typeof op === "string" && !loneSurrogate.test(op) ? fail("unsupported", "$.op") : fail("malformed", "$.op")
  const head = fields(value, "$", allowed)
  if (head.number("v") !== 2) fail("unsupported", "$.v")
  const id = head.id("id")
  const base = () => head.integer("base", 1, 4294967295)
  if (op === "create") return { op, id, spec: create(head) }
  if (op === "patch") {
    const revision = base()
    return { op, id, base: revision, patch: patch(head) }
  }
  if (op === "finalize") return { op, id, base: base() }
  const revision = base()
  return { op: "invalidate", id, base: revision, reason: head.prose("reason", 512) }
}

function create(head: Fields): Spec {
  const scene = head.present("scene") ? decodeScene(head.get("scene"), head.at("scene"), true) : undefined
  const kind = head.tag("kind", kinds)
  const title = head.text("title", 160)
  const fallback = head.prose("fallback", 2048)
  const layout = head.optionalTag("layout", layouts) ?? "inline"
  const inputs = each(head.optionalList("inputs", limits.inputs), head.at("inputs"), input)
  const nodes = each(head.optionalList("nodes", limits.nodes), head.at("nodes"), node)
  const checks = each(head.optionalList("checks", limits.checks), head.at("checks"), check)
  const views = each(head.optionalList("views", limits.views), head.at("views"), view)
  const scenarios = each(head.optionalList("scenarios", limits.scenarios), head.at("scenarios"), scenario)
  const bindings = each(head.optionalList("bindings", limits.bindings), head.at("bindings"), binding)
  return {
    kind, title, fallback, layout, inputs, nodes, checks, views, scenarios, bindings,
    ...(scene ? { scene: { units: scene.units ?? "m", parts: scene.parts } } : {}),
  }
}

function patch(head: Fields): Patch {
  const scene = head.present("scene") ? decodeScene(head.get("scene"), head.at("scene"), false) : { units: undefined, parts: [] }
  const title = head.optionalText("title", 160)
  const fallback = head.optionalProse("fallback", 2048)
  const layout = head.optionalTag("layout", layouts)
  const inputs = each(head.optionalList("inputs", limits.inputs), head.at("inputs"), input)
  const nodes = each(head.optionalList("nodes", limits.nodes), head.at("nodes"), node)
  const checks = each(head.optionalList("checks", limits.checks), head.at("checks"), check)
  const views = each(head.optionalList("views", limits.views), head.at("views"), view)
  const scenarios = each(head.optionalList("scenarios", limits.scenarios), head.at("scenarios"), scenario)
  const bindings = head.present("bindings") ? each(list(head.get("bindings"), head.at("bindings"), 0, limits.bindings), head.at("bindings"), binding) : undefined
  const remove = head.ids("remove", 64)
  return {
    inputs, nodes, checks, views, scenarios, parts: scene.parts, remove,
    ...(title === undefined ? {} : { title }),
    ...(fallback === undefined ? {} : { fallback }),
    ...(layout === undefined ? {} : { layout }),
    ...(scene.units === undefined ? {} : { units: scene.units }),
    ...(bindings === undefined ? {} : { bindings }),
  }
}

function typed(value: Json, path: string): Json {
  return isObject(value) && has(value, "type") ? value.type : fail("malformed", path)
}

function input(value: Json, path: string): Input {
  const type = tag(typed(value, path), `${path}.type`, ["slider", "toggle", "segmented", "scenario"] as const)
  const allowed = type === "slider" ? ["id", "type", "label", "min", "max", "step", "default", "unit"]
    : type === "toggle" ? ["id", "type", "label", "default"]
    : type === "segmented" ? ["id", "type", "label", "options", "default"]
    : ["id", "type", "label", "scenarios", "default"]
  const head = fields(value, path, allowed)
  const decodeControl = (): Control => {
    if (type === "slider") {
      const min = head.number("min")
      const max = head.number("max")
      const step = head.number("step")
      const initial = head.number("default")
      const unit = head.optionalText("unit", 16)
      return { type, min, max, step, default: initial, ...(unit === undefined ? {} : { unit }) }
    }
    if (type === "toggle") return { type, default: head.boolean("default") ?? fail("malformed", head.at("default")) }
    if (type === "segmented") {
      const options = each(head.list("options", 2, 12), head.at("options"), (item, at) => {
        const option = fields(item, at, ["value", "label"])
        const optionValue = option.number("value")
        return { value: optionValue, label: option.text("label", 80) }
      })
      return { type, options, default: head.number("default") }
    }
    const scenarios = each(head.list("scenarios", 2, limits.scenarios), head.at("scenarios"), idValue)
    return { type, scenarios, default: head.number("default") }
  }
  const decoded = decodeControl()
  const id = head.id("id")
  return { id, label: head.text("label", 80), control: decoded }
}

function scenario(value: Json, path: string): Scenario {
  const head = fields(value, path, ["id", "label", "values"])
  const map = head.required("values")
  if (!isObject(map)) return fail("malformed", head.at("values"))
  if (Object.keys(map).length > limits.inputs) return fail("limit", head.at("values"))
  const values = Object.entries(map).map(([key, item]): readonly [string, Value] => {
    if (!identifier(key)) return fail("malformed", head.at("values"))
    return [key, typeof item === "boolean" ? item : finite(item, head.at("values"))]
  })
  const id = head.id("id")
  return { id, label: head.text("label", 80), values }
}

function node(value: Json, path: string): Node {
  const head = fields(value, path, ["id", "label", "unit", "round", "expr"])
  const id = head.id("id")
  const label = head.text("label", 80)
  const unit = head.optionalText("unit", 16)
  const round = head.present("round") ? head.integer("round", 0, 6) : 2
  return { id, label, round, expr: expression(head.required("expr"), head.at("expr"), 1), ...(unit === undefined ? {} : { unit }) }
}

function check(value: Json, path: string): Check {
  const head = fields(value, path, ["id", "input", "expr", "message"])
  const id = head.id("id")
  const target = head.id("input")
  const expr = expression(head.required("expr"), head.at("expr"), 1)
  return { id, input: target, expr, message: head.text("message", 160) }
}

function expression(value: Json, path: string, depth: number): Expr {
  if (depth > limits.expressionDepth) return fail("limit", path)
  if (typeof value === "number") return { kind: "number", value: finite(value, path) }
  if (typeof value === "boolean") return { kind: "bool", value }
  if (!isObject(value)) return fail("malformed", path)
  if (has(value, "ref")) return { kind: "ref", name: fields(value, path, ["ref"]).id("ref") }
  const name = has(value, "op") ? value.op : undefined
  if (typeof name !== "string") return fail("malformed", path)
  const table = (head: Fields, key: string) => each(head.list(key, 1, 64), head.at(key), plane)
  if (name === "interp") {
    const head = fields(value, path, ["op", "x", "points"])
    const points = table(head, "points")
    if (points.length < 2 || points.some((point, index) => index > 0 && point[0] <= points[index - 1]![0])) return fail("malformed", head.at("points"))
    return { kind: "interp", x: expression(head.required("x"), head.at("x"), depth + 1), points }
  }
  if (name === "lookup") {
    const head = fields(value, path, ["op", "key", "table", "default"])
    const entries = table(head, "table")
    if (new Set(entries.map(entry => entry[0])).size !== entries.length) return fail("duplicate", head.at("table"))
    const key = expression(head.required("key"), head.at("key"), depth + 1)
    const fallback = head.optionalNumber("default")
    return { kind: "lookup", key, table: entries, ...(fallback === undefined ? {} : { fallback }) }
  }
  const head = fields(value, path, ["op", "args"])
  const entry = ops.find(item => item[0] === name) ?? fail("unsupported", head.at("op"))
  const args = list(head.required("args"), head.at("args"), 0, 64)
  if (args.length < entry[1] || args.length > entry[2]) return fail("malformed", head.at("args"))
  return { kind: "apply", op: entry[0], args: each(args, head.at("args"), (item, at) => expression(item, at, depth + 1)) }
}

function view(value: Json, path: string): View {
  const type = tag(typed(value, path), `${path}.type`, ["scene", "chart", "values", "text", "table", "diagram", "steps", "blur"] as const)
  const extra: Readonly<Record<typeof type, readonly string[]>> = {
    scene: ["yaw", "pitch", "selected"], chart: ["x", "points", "series"], values: ["items"], text: ["template"], table: ["columns", "rows"], diagram: ["nodes", "edges"], steps: ["steps"], blur: ["node", "label"],
  }
  const head = fields(value, path, ["id", "type", "title", ...extra[type]])
  const decodeBody = (): ViewBody => {
    if (type === "scene") {
      const yaw = head.optionalNumber("yaw") ?? 30
      const pitch = head.optionalNumber("pitch") ?? 20
      const selected = head.optionalId("selected")
      return { type, yaw, pitch, ...(selected === undefined ? {} : { selected }) }
    }
    if (type === "chart") {
      const x = head.id("x")
      const points = head.integer("points", 2, limits.chartPoints)
      const series = each(head.list("series", 1, limits.series), head.at("series"), (item, at) => {
        const entry = fields(item, at, ["node", "label"])
        const target = entry.id("node")
        const label = entry.optionalText("label", 80)
        return { node: target, ...(label === undefined ? {} : { label }) }
      })
      return { type, x, points, series }
    }
    if (type === "values") return { type, items: each(head.list("items", 1, 16), head.at("items"), idValue) }
    if (type === "text") return { type, template: head.prose("template", 1024) }
    if (type === "table") {
      const columns = each(head.list("columns", 1, 8), head.at("columns"), (item, at) => textValue(item, at, 80, false))
      const rows = each(head.list("rows", 1, 64), head.at("rows"), (item, at) => each(list(item, at, columns.length, columns.length), at, (cell, cellAt) => cell === "" ? "" : textValue(cell, cellAt, 256, false)))
      return { type, columns, rows }
    }
    if (type === "diagram") {
      const nodes = each(head.list("nodes", 1, 64), head.at("nodes"), (item, at) => {
        const entry = fields(item, at, ["id", "label", "part"])
        const id = entry.id("id")
        const label = entry.text("label", 80)
        const part = entry.optionalId("part")
        return { id, label, ...(part === undefined ? {} : { part }) }
      })
      const edges = each(head.optionalList("edges", 128), head.at("edges"), (item, at) => {
        const entry = fields(item, at, ["from", "to", "label"])
        const from = entry.id("from")
        const to = entry.id("to")
        const label = entry.optionalText("label", 80)
        return { from, to, ...(label === undefined ? {} : { label }) }
      })
      return { type, nodes, edges }
    }
    if (type === "blur") return { type, node: head.id("node"), label: head.optionalText("label", 80) ?? blurLabel }
    return {
      type: "steps",
      steps: each(head.list("steps", 1, 32), head.at("steps"), (item, at) => {
        const entry = fields(item, at, ["id", "title", "text", "parts"])
        const id = entry.id("id")
        const title = entry.text("title", 160)
        const text = entry.prose("text", 1024)
        return { id, title, text, parts: entry.ids("parts", 16) }
      }),
    }
  }
  const body = decodeBody()
  const id = head.id("id")
  const title = head.optionalText("title", 160)
  return { id, body, ...(title === undefined ? {} : { title }) }
}

function decodeScene(value: Json, path: string, creating: boolean): { readonly units: Units | undefined; readonly parts: readonly Part[] } {
  const head = fields(value, path, ["units", "parts"])
  const parts = creating ? head.list("parts", 1, limits.parts) : head.optionalList("parts", limits.parts)
  const units = head.optionalTag("units", unitNames)
  return { units, parts: each(parts, head.at("parts"), part) }
}

function part(value: Json, path: string): Part {
  const head = fields(value, path, ["id", "label", "group", "parent", "shape", "tone", "position", "rotation", "scale", "pivot", "axis", "explode", "anchor", "text", "connects", "instances"])
  const scale = head.vector("scale", [1, 1, 1])
  if (scale.some(item => item <= 0)) fail("malformed", head.at("scale"))
  const axis = head.vector("axis", [0, 1, 0])
  if (axis.every(item => item === 0)) fail("malformed", head.at("axis"))
  const id = head.id("id")
  const label = head.text("label", 80)
  const group = head.optionalId("group")
  const parent = head.optionalId("parent")
  const decodedShape = shape(head.required("shape"), head.at("shape"))
  const tone = head.optionalTag("tone", tones) ?? "metal"
  const position = head.vector("position", [0, 0, 0])
  const rotation = head.vector("rotation", [0, 0, 0])
  const pivot = head.vector("pivot", [0, 0, 0])
  const explode = head.vector("explode", [0, 0, 0])
  const anchor = head.vector("anchor", [0, 0, 0])
  const text = head.optionalProse("text", 1024)
  const connects = head.ids("connects", 16)
  const decodedInstances = head.present("instances") ? instances(head.get("instances"), head.at("instances")) : { type: "single" as const }
  return {
    id, label, shape: decodedShape, tone, position, rotation, scale, pivot, axis, explode, anchor, connects, instances: decodedInstances,
    ...(group === undefined ? {} : { group }),
    ...(parent === undefined ? {} : { parent }),
    ...(text === undefined ? {} : { text }),
  }
}

function instances(value: Json, path: string): Instances {
  const head = fields(value, path, ["count", "radius", "axis", "offsets"])
  if (head.present("offsets")) {
    if (head.present("count") || head.present("radius") || head.present("axis")) return fail("malformed", path)
    return { type: "offsets", offsets: each(head.list("offsets", 1, limits.instances), head.at("offsets"), vector) }
  }
  const count = head.integer("count", 1, limits.instances)
  const radius = head.positive("radius")
  return { type: "radial", count, radius, axis: head.optionalTag("axis", axes) ?? "z" }
}

function shape(value: Json, path: string): Shape {
  const type = tag(typed(value, path), `${path}.type`, ["box", "cylinder", "cone", "sphere", "torus", "tube", "extrude", "mesh"] as const)
  const extra: Readonly<Record<typeof type, readonly string[]>> = {
    box: ["size"], cylinder: ["radius", "height"], cone: ["radius", "height"], sphere: ["radius"], torus: ["radius", "tube"], tube: ["points", "radius", "closed"], extrude: ["outline", "depth"], mesh: ["artifact"],
  }
  const head = fields(value, path, ["type", ...extra[type]])
  if (type === "box") {
    const size = vector(head.required("size"), head.at("size"))
    return size.some(item => item <= 0) ? fail("malformed", head.at("size")) : { type, size }
  }
  if (type === "cylinder" || type === "cone") {
    const radius = head.positive("radius")
    return { type, radius, height: head.positive("height") }
  }
  if (type === "sphere") return { type, radius: head.positive("radius") }
  if (type === "torus") {
    const radius = head.positive("radius")
    return { type, radius, tube: head.positive("tube") }
  }
  if (type === "tube") {
    const points = each(head.list("points", 2, limits.pathPoints), head.at("points"), vector)
    const radius = head.positive("radius")
    return { type, points, radius, closed: head.boolean("closed") ?? false }
  }
  if (type === "extrude") {
    const outline = each(head.list("outline", 3, limits.pathPoints), head.at("outline"), plane)
    return { type, outline, depth: head.positive("depth") }
  }
  const artifact = head.text("artifact", 128)
  return /^[A-Za-z0-9_-]+$/.test(artifact) ? { type: "mesh", artifact } : fail("malformed", head.at("artifact"))
}

function binding(value: Json, path: string): Binding {
  const head = fields(value, path, ["part", "property", "node"])
  const target = head.id("part")
  const property = head.tag("property", properties)
  return { part: target, property, node: head.id("node") }
}

const upsert = <T extends { readonly id: string }>(items: readonly T[], updates: readonly T[]) =>
  updates.reduce((current: readonly T[], update) => current.some(item => item.id === update.id) ? current.map(item => item.id === update.id ? update : item) : [...current, update], items)

export function apply(spec: Spec, change: Patch): Spec {
  const removed = (item: { readonly id: string }) => !change.remove.includes(item.id)
  const touched = change.units !== undefined || change.parts.length > 0
  const sceneBase = spec.scene ?? (touched ? { units: "m" as const, parts: [] } : undefined)
  const scene = sceneBase && { units: change.units ?? sceneBase.units, parts: upsert(sceneBase.parts, change.parts).filter(removed) }
  return {
    kind: spec.kind,
    title: change.title ?? spec.title,
    fallback: change.fallback ?? spec.fallback,
    layout: change.layout ?? spec.layout,
    inputs: upsert(spec.inputs, change.inputs).filter(removed),
    nodes: upsert(spec.nodes, change.nodes).filter(removed),
    checks: upsert(spec.checks, change.checks).filter(removed),
    views: upsert(spec.views, change.views).filter(removed),
    scenarios: upsert(spec.scenarios, change.scenarios).filter(removed),
    bindings: change.bindings ?? spec.bindings,
    ...(scene ? { scene } : {}),
  }
}

type Type = "number" | "bool"
type Dimension = { readonly kind: "any" } | { readonly kind: "known"; readonly unit: string } | { readonly kind: "derived" }
type Types = Map<string, readonly [Type, Dimension]>
const anyUnit: Dimension = { kind: "any" }
const derived: Dimension = { kind: "derived" }

export function validate(spec: Spec): Fault | undefined {
  try {
    validateSpec(spec)
    return undefined
  } catch (error) {
    if (error instanceof Failure) return error.fault
    throw error
  }
}

function unique(ids: readonly string[]) {
  const seen = new Set<string>()
  for (const id of ids) {
    if (seen.has(id)) fail("duplicate", id)
    seen.add(id)
  }
}

function validateSpec(spec: Spec) {
  const parts = spec.scene?.parts ?? []
  const bounded: readonly (readonly [number, number, string])[] = [
    [spec.inputs.length, limits.inputs, "inputs"], [spec.nodes.length, limits.nodes, "nodes"], [spec.checks.length, limits.checks, "checks"],
    [spec.views.length, limits.views, "views"], [spec.scenarios.length, limits.scenarios, "scenarios"], [spec.bindings.length, limits.bindings, "bindings"],
    [parts.length, limits.parts, "scene.parts"],
  ]
  for (const [count, max, path] of bounded) if (count > max) fail("limit", path)
  unique([...spec.inputs.map(item => item.id), ...spec.nodes.map(item => item.id)])
  unique(spec.checks.map(item => item.id))
  unique(spec.views.map(item => item.id))
  unique(spec.scenarios.map(item => item.id))
  unique(parts.map(item => item.id))
  validateInputs(spec)
  const types = graph(spec)
  for (const item of spec.checks) {
    const target = spec.inputs.find(entry => entry.id === item.input)
    if (!target || target.control.type === "scenario") fail("reference", item.id)
    if (infer(types, item.expr, { terms: 0 }, item.id)[0] !== "bool") fail("type", item.id)
  }
  assembly(spec)
  validateViews(spec, types)
  for (const item of spec.bindings) {
    if (!parts.some(entry => entry.id === item.part)) fail("reference", item.part)
    const wanted: Type = item.property === "highlight" || item.property === "visible" ? "bool" : "number"
    const found = types.get(item.node)
    if (!found) fail("reference", item.node)
    if (found && found[0] !== wanted) fail("type", item.node)
  }
}

function validateInputs(spec: Spec) {
  for (const item of spec.inputs) {
    const entry = item.control
    if (entry.type === "slider") {
      if (entry.min >= entry.max || entry.step <= 0 || entry.default < entry.min || entry.default > entry.max) fail("malformed", item.id)
      if ((entry.max - entry.min) / entry.step > limits.sliderSteps) fail("limit", item.id)
    }
    if (entry.type === "segmented") {
      if (new Set(entry.options.map(option => option.value)).size !== entry.options.length) fail("duplicate", item.id)
      if (!entry.options.some(option => option.value === entry.default)) fail("malformed", item.id)
    }
    if (entry.type === "scenario") {
      if (new Set(entry.scenarios).size !== entry.scenarios.length) fail("duplicate", item.id)
      if (entry.scenarios.some(id => !spec.scenarios.some(found => found.id === id))) fail("reference", item.id)
      if (entry.default < 0 || entry.default > entry.scenarios.length - 1) fail("malformed", item.id)
    }
  }
  for (const item of spec.scenarios) {
    for (const [id, value] of item.values) {
      const target = spec.inputs.find(entry => entry.id === id) ?? fail("reference", item.id)
      const entry = target.control
      const fits = entry.type === "slider" ? typeof value === "number" && value >= entry.min && value <= entry.max
        : entry.type === "segmented" ? typeof value === "number" && entry.options.some(option => option.value === value)
        : entry.type === "toggle" ? typeof value === "boolean" : false
      if (!fits) fail("type", item.id)
    }
  }
}

function graph(spec: Spec): Types {
  const types: Types = new Map()
  for (const item of spec.inputs) {
    const entry = item.control
    if (entry.type === "slider") types.set(item.id, ["number", entry.unit === undefined ? anyUnit : { kind: "known", unit: entry.unit }])
    if (entry.type === "segmented") types.set(item.id, ["number", anyUnit])
    if (entry.type === "toggle") types.set(item.id, ["bool", anyUnit])
  }
  const counter = { total: 0 }
  for (const index of orderOrFail(spec)) {
    const item = spec.nodes[index]!
    const terms = { terms: 0 }
    const [kind, found] = infer(types, item.expr, terms, item.id)
    if (terms.terms > limits.nodeTerms) fail("limit", item.id)
    counter.total += terms.terms
    if (item.unit !== undefined && found.kind === "known" && found.unit !== item.unit) fail("unit", item.id)
    types.set(item.id, [kind, item.unit === undefined ? found : { kind: "known", unit: item.unit }])
  }
  if (counter.total > limits.totalTerms) fail("limit", "nodes")
  return types
}

export function order(spec: Spec): readonly number[] | Fault {
  try {
    return orderOrFail(spec)
  } catch (error) {
    if (error instanceof Failure) return error.fault
    throw error
  }
}

function orderOrFail(spec: Spec): readonly number[] {
  const index = new Map(spec.nodes.map((item, position) => [item.id, position]))
  const state = spec.nodes.map(() => 0)
  const result: number[] = []
  const visit = (at: number) => {
    if (state[at] === 2) return
    if (state[at] === 1) fail("cycle", spec.nodes[at]!.id)
    state[at] = 1
    for (const name of references(spec.nodes[at]!.expr)) {
      const next = index.get(name)
      if (next !== undefined) visit(next)
      if (next === undefined && !spec.inputs.some(item => item.id === name && item.control.type !== "scenario")) fail("reference", name)
    }
    state[at] = 2
    result.push(at)
  }
  spec.nodes.forEach((_, at) => visit(at))
  return result
}

export function references(expr: Expr): readonly string[] {
  if (expr.kind === "ref") return [expr.name]
  if (expr.kind === "apply") return expr.args.flatMap(references)
  if (expr.kind === "interp") return references(expr.x)
  if (expr.kind === "lookup") return references(expr.key)
  return []
}

export function countTerms(expr: Expr): number {
  if (expr.kind === "apply") return 1 + expr.args.reduce((total, arg) => total + countTerms(arg), 0)
  if (expr.kind === "interp") return 1 + countTerms(expr.x)
  if (expr.kind === "lookup") return 1 + countTerms(expr.key)
  return 1
}

function same(items: readonly (readonly [Type, Dimension])[], owner: string): Dimension {
  return items.reduce((result: Dimension, [, dimension]): Dimension => {
    if (result.kind === "known" && dimension.kind === "known" && result.unit !== dimension.unit) fail("unit", owner)
    if (result.kind === "known") return result
    if (dimension.kind === "known") return dimension
    if (result.kind === "derived" || dimension.kind === "derived") return derived
    return anyUnit
  }, anyUnit)
}

function infer(types: Types, expr: Expr, counter: { terms: number }, owner: string): readonly [Type, Dimension] {
  counter.terms += 1
  if (expr.kind === "number") return ["number", anyUnit]
  if (expr.kind === "bool") return ["bool", anyUnit]
  if (expr.kind === "ref") return types.get(expr.name) ?? fail("reference", owner)
  if (expr.kind === "interp" || expr.kind === "lookup") {
    if (infer(types, expr.kind === "interp" ? expr.x : expr.key, counter, owner)[0] !== "number") fail("type", owner)
    return ["number", derived]
  }
  const found = expr.args.map(arg => infer(types, arg, counter, owner))
  const numbers = found.every(item => item[0] === "number")
  switch (expr.op) {
    case "add": case "sub": case "min": case "max": case "sum": case "mean": case "clamp":
      if (!numbers) fail("type", owner)
      return ["number", same(found, owner)]
    case "neg": case "abs": case "floor": case "ceil": case "round":
      if (!numbers) fail("type", owner)
      return ["number", found[0]![1]]
    case "mul": case "div": case "pow": case "sqrt": case "exp": case "ln": case "log10": case "sin": case "cos":
      if (!numbers) fail("type", owner)
      return ["number", found.every(item => item[1].kind === "any") ? anyUnit : derived]
    case "lt": case "le": case "gt": case "ge":
      if (!numbers) fail("type", owner)
      same(found, owner)
      return ["bool", anyUnit]
    case "eq": case "ne":
      if (found[0]![0] !== found[1]![0]) fail("type", owner)
      same(found, owner)
      return ["bool", anyUnit]
    case "and": case "or": case "not":
      if (found.some(item => item[0] !== "bool")) fail("type", owner)
      return ["bool", anyUnit]
    default:
      if (found[0]![0] !== "bool" || found[1]![0] !== found[2]![0]) fail("type", owner)
      return [found[1]![0], same(found.slice(1), owner)]
  }
}

export function triangleEstimate(value: Shape): number {
  switch (value.type) {
    case "box": return 12
    case "cylinder": return 96
    case "cone": return 48
    case "sphere": return 768
    case "torus": return 1152
    case "tube": return 32 * (value.points.length - 1) + 32
    case "extrude": return 4 * value.outline.length
    default: return 0
  }
}

function assembly(spec: Spec) {
  const scene = spec.scene
  if (!scene) return
  const find = (id: string) => scene.parts.findIndex(item => item.id === id)
  const totals = { triangles: 0, meshes: 0 }
  for (const item of scene.parts) {
    const seen = new Set([item.id])
    const walk = (id: string | undefined): void => {
      if (id === undefined) return
      const at = find(id)
      if (at < 0) fail("reference", item.id)
      if (seen.has(id)) fail("cycle", item.id)
      seen.add(id)
      walk(scene.parts[at]!.parent)
    }
    walk(item.parent)
    if (item.connects.some(id => find(id) < 0)) fail("reference", item.id)
    const count = item.instances.type === "single" ? 1 : item.instances.type === "radial" ? item.instances.count : item.instances.offsets.length
    totals.meshes += item.shape.type === "mesh" ? 1 : 0
    totals.triangles += count * triangleEstimate(item.shape)
  }
  if (totals.triangles > limits.triangles || totals.meshes > limits.meshReferences) fail("limit", "scene")
}

export function placeholders(template: string): readonly string[] | undefined {
  const names: string[] = []
  const state = { rest: template }
  for (;;) {
    const start = state.rest.search(/[{}]/)
    if (start < 0) return names
    if (state.rest[start] === "}") return undefined
    const tail = state.rest.slice(start + 1)
    const end = tail.indexOf("}")
    if (end < 0) return undefined
    const name = tail.slice(0, end)
    if (!identifier(name)) return undefined
    names.push(name)
    state.rest = tail.slice(end + 1)
  }
}

function validateViews(spec: Spec, types: Types) {
  const parts = spec.scene?.parts ?? []
  const totalTerms = spec.nodes.reduce((total, item) => total + countTerms(item.expr), 0)
  const work = { total: 0 }
  for (const item of spec.views) {
    const body = item.body
    const missing = () => fail("reference", item.id)
    const part = (id: string) => parts.some(entry => entry.id === id) || missing()
    if (body.type === "scene" && !spec.scene) missing()
    if (body.type === "scene" && body.selected !== undefined) part(body.selected)
    if (body.type === "chart") {
      if (!spec.inputs.some(entry => entry.id === body.x && entry.control.type === "slider")) missing()
      for (const series of body.series) {
        const found = types.get(series.node)
        if (found && found[0] !== "number") fail("type", item.id)
        if (!found) missing()
      }
      work.total += body.points * Math.max(totalTerms, 1)
    }
    if (body.type === "values" && body.items.some(id => !types.has(id))) missing()
    if (body.type === "text") {
      const names = placeholders(body.template) ?? fail("malformed", item.id)
      for (const name of names) if (!spec.inputs.some(entry => entry.id === name) && !types.has(name)) missing()
    }
    if (body.type === "diagram") {
      const seen = new Set<string>()
      for (const entry of body.nodes) {
        if (seen.has(entry.id)) fail("duplicate", item.id)
        seen.add(entry.id)
        if (entry.part !== undefined) part(entry.part)
      }
      if (body.edges.some(edge => !seen.has(edge.from) || !seen.has(edge.to))) missing()
    }
    if (body.type === "blur") {
      if (!spec.nodes.some(entry => entry.id === body.node)) missing()
      if (types.get(body.node)?.[0] !== "number") fail("type", item.id)
    }
    if (body.type === "steps") {
      const seen = new Set<string>()
      for (const step of body.steps) {
        if (seen.has(step.id)) fail("duplicate", item.id)
        seen.add(step.id)
        step.parts.forEach(part)
      }
    }
  }
  if (work.total > limits.evaluationWork) fail("limit", "views")
}
