import type { PromptUnit, UnitStatus } from "./prompt-units"

/** How much of the displayed unit's reported state the Canvas mounts; the rest stays one control away. */
export const CANVAS = { subagents: 4, files: 3, shells: 2 } as const

export type BoardTask = {
  readonly sessionID: string
  readonly agent?: string
  readonly description?: string
  readonly state?: string
  readonly modelLabel?: string
  readonly tokens?: number
  readonly cost?: number
}

export type BoardChanges = { readonly placementMessageID: string; readonly files: readonly { readonly path: string; readonly additions: number; readonly deletions: number; readonly diff?: string; readonly unavailable?: boolean }[] }

export type BoardGate = {
  readonly key: string
  readonly kind: string
  readonly title: string
  /** The Session that raised the request: the viewed root or one of its children. */
  readonly sessionID?: string
}

export type CanvasInput = {
  readonly units: readonly PromptUnit[]
  readonly tasks: readonly BoardTask[]
  readonly changes: readonly BoardChanges[]
  readonly gates: readonly BoardGate[]
  /** The snapshot cursor still has older history that is not resident. */
  readonly olderHistory: boolean
  /** The unit the reader picked. Without one the Canvas follows the newest unit. */
  readonly picked?: number
}

export type LaneID = "prompt" | "agents" | "artifacts" | "gate"

export type CanvasSheet =
  | { readonly id: string; readonly lane: "prompt"; readonly kind: "prompt"; readonly unit: PromptUnit; readonly ordinal?: number }
  | { readonly id: string; readonly lane: "agents"; readonly kind: "agent"; readonly unit: PromptUnit }
  | { readonly id: string; readonly lane: "agents"; readonly kind: "subagent"; readonly unitID: string; readonly task: BoardTask }
  | { readonly id: string; readonly lane: "agents"; readonly kind: "more"; readonly unitID: string; readonly count: number }
  | { readonly id: string; readonly lane: "artifacts"; readonly kind: "diff"; readonly unitID: string; readonly files: BoardChanges["files"]; readonly additions: number; readonly deletions: number }
  | { readonly id: string; readonly lane: "artifacts"; readonly kind: "shell"; readonly unitID: string; readonly shells: PromptUnit["shells"] }
  | { readonly id: string; readonly lane: "gate"; readonly kind: "gate"; readonly unitID: string; readonly gate: BoardGate }

export type CanvasLane = { readonly id: LaneID; readonly sheets: readonly CanvasSheet[] }

export type LinkTone = "structure" | "pending" | "settled"
/** A relationship between two sheets of the displayed unit; geometry comes from where the sheets render. */
export type CanvasLink = { readonly id: string; readonly from: string; readonly to: string; readonly tone: LinkTone }

export type Canvas = {
  /** Position of the displayed unit among the resident units; -1 when none is resident. */
  readonly index: number
  readonly total: number
  readonly latest: boolean
  readonly unit?: PromptUnit
  /** 1-based unit number, known only while the beginning of the Session is resident. */
  readonly ordinal?: number
  readonly lanes: readonly CanvasLane[]
  readonly links: readonly CanvasLink[]
  readonly olderHistory: boolean
}

const settledTask = (state: string | undefined) => state === "completed"
const sum = (values: readonly number[]) => values.reduce((total, value) => total + value, 0)

export function clampUnit(total: number, picked: number | undefined): number {
  return total === 0 ? -1 : picked === undefined ? total - 1 : Math.min(total - 1, Math.max(0, picked))
}

function unitFiles(unit: PromptUnit, changes: readonly BoardChanges[]) {
  const ids = new Set(unit.messageIDs)
  return changes.filter((change) => ids.has(change.placementMessageID)).flatMap((change) => change.files)
}

/**
 * Deterministic composition of the displayed prompt unit as role lanes: the prompt, then the
 * root agent with the subagents it delegated to, then the artifacts it produced, then the
 * decision the unit waits on. Links join only real relationships; nothing here is stored.
 */
export function canvasLayout(input: CanvasInput): Canvas {
  const index = clampUnit(input.units.length, input.picked)
  const unit = input.units[index]
  if (unit === undefined) return { index, total: 0, latest: true, lanes: [], links: [], olderHistory: input.olderHistory }
  const latest = index === input.units.length - 1
  const tasks = new Map(input.tasks.map((task) => [task.sessionID, task]))
  const links: CanvasLink[] = []
  const prompt: CanvasSheet = { id: `prompt:${unit.id}`, lane: "prompt", kind: "prompt", unit, ...(input.olderHistory ? {} : { ordinal: index + 1 }) }
  const agent: CanvasSheet | undefined = unit.steps > 0 || unit.status === "running" ? { id: `agent:${unit.id}`, lane: "agents", kind: "agent", unit } : undefined
  const settled = unit.status === "done"
  const agents: CanvasSheet[] = agent === undefined ? [] : [agent]
  if (agent !== undefined) links.push({ id: `link:${prompt.id}->${agent.id}`, from: prompt.id, to: agent.id, tone: settled ? "settled" : "structure" })
  const children = unit.children.map((child) => ({ ...child, ...tasks.get(child.sessionID), sessionID: child.sessionID }))
  const shown = children.slice(0, CANVAS.subagents)
  for (const task of shown) {
    const sheet: CanvasSheet = { id: `subagent:${task.sessionID}`, lane: "agents", kind: "subagent", unitID: unit.id, task }
    agents.push(sheet)
    links.push({ id: `link:${(agent ?? prompt).id}->${sheet.id}`, from: (agent ?? prompt).id, to: sheet.id, tone: settledTask(task.state) ? "settled" : "structure" })
  }
  if (children.length > shown.length) agents.push({ id: `more:${unit.id}`, lane: "agents", kind: "more", unitID: unit.id, count: children.length - shown.length })
  const artifacts: CanvasSheet[] = []
  const files = unitFiles(unit, input.changes)
  if (files.length > 0) artifacts.push({ id: `diff:${unit.id}`, lane: "artifacts", kind: "diff", unitID: unit.id, files, additions: sum(files.map((file) => file.additions)), deletions: sum(files.map((file) => file.deletions)) })
  if (unit.shells.length > 0) artifacts.push({ id: `shell:${unit.id}`, lane: "artifacts", kind: "shell", unitID: unit.id, shells: unit.shells })
  for (const sheet of artifacts) links.push({ id: `link:${(agent ?? prompt).id}->${sheet.id}`, from: (agent ?? prompt).id, to: sheet.id, tone: settled ? "settled" : "structure" })
  const gates: CanvasSheet[] = latest ? input.gates.map((gate) => ({ id: `gate:${gate.key}`, lane: "gate", kind: "gate", unitID: unit.id, gate })) : []
  for (const sheet of gates) {
    if (sheet.kind !== "gate") continue
    const raiser = agents.find((candidate) => candidate.kind === "subagent" && candidate.task.sessionID === sheet.gate.sessionID) ?? agent ?? prompt
    links.push({ id: `link:${sheet.id}->${raiser.id}`, from: sheet.id, to: raiser.id, tone: "pending" })
  }
  const lanes = ([["prompt", [prompt]], ["agents", agents], ["artifacts", artifacts], ["gate", gates]] as const)
    .filter(([, sheets]) => sheets.length > 0)
    .map(([id, sheets]): CanvasLane => ({ id, sheets }))
  return { index, total: input.units.length, latest, unit, ...(prompt.kind === "prompt" && prompt.ordinal !== undefined ? { ordinal: prompt.ordinal } : {}), lanes, links, olderHistory: input.olderHistory }
}

export type Point = { readonly x: number; readonly y: number }
export type Rect = { readonly x: number; readonly y: number; readonly width: number; readonly height: number }
export type CanvasWire = CanvasLink & { readonly path: string; readonly start: Point; readonly end: Point; readonly outline?: string; readonly phase?: number }

/** A horizontal S that leaves one sheet's right edge and arrives at another sheet's left edge. */
export function bridgePath(start: Point, end: Point): string {
  const reach = (end.x - start.x) / 2
  return `M ${start.x} ${start.y} C ${start.x + reach} ${start.y}, ${end.x - reach} ${end.y}, ${end.x} ${end.y}`
}

/** A curve between two points on the same edge that bulges out into the gutter beside it. */
export function gutterPath(start: Point, end: Point, reach: number): string {
  return `M ${start.x} ${start.y} C ${start.x - reach} ${start.y}, ${end.x - reach} ${end.y}, ${end.x} ${end.y}`
}

const anchor = (rect: Rect) => Math.min(rect.height / 2, 40)

/** The offset below a gate sheet's top edge where its header sits and its wire arrives. */
export const GATE_HEADER = 24
const MIN_SPAN = 12
const BOW_SPAN = 30
const BODY_NEAR = 3.4
const BODY_FAR = 0.8
const SAMPLES = 14

type Cubic = { readonly c1: Point; readonly c2: Point; readonly to: Point }

const mix = (from: number, to: number, amount: number) => from + (to - from) * amount
const place = (point: Point) => `${Math.round(point.x * 10) / 10} ${Math.round(point.y * 10) / 10}`
const hashUnit = (key: string, salt: number) => Array.from(`${salt}:${key}`).reduce((hash, character) => Math.imul(hash ^ character.codePointAt(0)!, 16777619) >>> 0, 2166136261) / 4294967296

/** A smooth curve through the points that leaves and arrives along the given tangents, as cubic segments. */
function hermite(points: readonly Point[], tangents: readonly Point[]): readonly Cubic[] {
  return points.slice(1).map((to, index): Cubic => {
    const from = points[index]!
    const leave = tangents[index]!
    const arrive = tangents[index + 1]!
    return { c1: { x: from.x + leave.x / 3, y: from.y + leave.y / 3 }, c2: { x: to.x - arrive.x / 3, y: to.y - arrive.y / 3 }, to }
  })
}

const bezier = (from: Point, curve: Cubic, t: number): Point => {
  const u = 1 - t
  return {
    x: u * u * u * from.x + 3 * u * u * t * curve.c1.x + 3 * u * t * t * curve.c2.x + t * t * t * curve.to.x,
    y: u * u * u * from.y + 3 * u * u * t * curve.c1.y + 3 * u * t * t * curve.c2.y + t * t * t * curve.to.y,
  }
}

const spline = (start: Point, curves: readonly Cubic[]): readonly Point[] => [
  start,
  ...curves.flatMap((curve, index) => Array.from({ length: SAMPLES }, (_, step) => bezier(index === 0 ? start : curves[index - 1]!.to, curve, (step + 1) / SAMPLES))),
]

/** The curve as one filled ribbon, wide at the raiser and thinning toward the gate. */
function ribbon(line: readonly Point[]): string {
  const edges = line.map((point, index) => {
    const before = line[Math.max(index - 1, 0)]!
    const after = line[Math.min(index + 1, line.length - 1)]!
    const length = Math.hypot(after.x - before.x, after.y - before.y) || 1
    const half = mix(BODY_NEAR, BODY_FAR, index / (line.length - 1))
    const nx = (-(after.y - before.y) / length) * half
    const ny = ((after.x - before.x) / length) * half
    return { left: { x: point.x + nx, y: point.y + ny }, right: { x: point.x - nx, y: point.y - ny } }
  })
  return `M ${edges.map((edge) => place(edge.left)).join(" L ")} L ${[...edges].reverse().map((edge) => place(edge.right)).join(" L ")} Z`
}

/**
 * Each pending wire is a short direct curve from its raiser's shared origin on the right edge to the
 * gate's left edge at its header. It leaves and arrives horizontally, with a mild bow and glide from a
 * hash of its link key so the wires of one raiser fan out from one point like hand-drawn strokes.
 * Wires cross straight over the sheets between; the canvas dims them over card bodies.
 */
function pendingWires(links: readonly CanvasLink[], rects: ReadonlyMap<string, Rect>): readonly CanvasWire[] {
  return links.flatMap((link): readonly CanvasWire[] => {
    const gate = rects.get(link.from)
    const raiser = rects.get(link.to)
    if (gate === undefined || raiser === undefined) return []
    const start = { x: raiser.x + raiser.width, y: raiser.y + anchor(raiser) }
    const end = { x: gate.x, y: gate.y + GATE_HEADER }
    const span = end.x - start.x
    if (span < MIN_SPAN) return []
    const bow = hashUnit(link.id, 1)
    const glide = hashUnit(link.id, 3)
    const middle = { x: mix(start.x, end.x, 0.4 + 0.2 * glide), y: (start.y + end.y) / 2 + (bow - 0.5) * BOW_SPAN }
    const curves = hermite([start, middle, end], [{ x: span * 0.5, y: 0 }, { x: span * 0.5, y: (end.y - start.y) * 0.5 }, { x: span * 0.5, y: 0 }])
    const path = `M ${place(start)} ${curves.map((curve) => `C ${place(curve.c1)} ${place(curve.c2)} ${place(curve.to)}`).join(" ")}`
    return [{ ...link, start, end, path, outline: ribbon(spline(start, curves)), phase: hashUnit(link.id, 4) }]
  })
}

/** Wire geometry from where the sheets rendered; a link whose sheets are not both measured has no wire. */
export function canvasWires(canvas: Pick<Canvas, "links">, rects: ReadonlyMap<string, Rect>, reach = 28): readonly CanvasWire[] {
  const pending = pendingWires(canvas.links.filter((link) => link.tone === "pending"), rects)
  return canvas.links.flatMap((link): readonly CanvasWire[] => {
    if (link.tone === "pending") return pending.filter((wire) => wire.id === link.id)
    const from = rects.get(link.from)
    const to = rects.get(link.to)
    if (from === undefined || to === undefined) return []
    if (from.x + from.width <= to.x) {
      const start = { x: from.x + from.width, y: from.y + anchor(from) }
      const end = { x: to.x, y: to.y + anchor(to) }
      return [{ ...link, start, end, path: bridgePath(start, end) }]
    }
    const start = { x: from.x, y: from.y + anchor(from) }
    const end = { x: to.x, y: to.y + anchor(to) }
    return [{ ...link, start, end, path: gutterPath(start, end, reach) }]
  })
}

/** Keyboard travel between sheets: left and right change lane keeping the row when it exists, up and down move within a lane. */
export function neighborSheet(canvas: Pick<Canvas, "lanes">, sheetID: string, direction: "left" | "right" | "up" | "down"): string | undefined {
  const lane = canvas.lanes.findIndex((entry) => entry.sheets.some((sheet) => sheet.id === sheetID))
  if (lane < 0) return undefined
  const row = canvas.lanes[lane]!.sheets.findIndex((sheet) => sheet.id === sheetID)
  if (direction === "up") return canvas.lanes[lane]!.sheets[row - 1]?.id
  if (direction === "down") return canvas.lanes[lane]!.sheets[row + 1]?.id
  const next = canvas.lanes[lane + (direction === "left" ? -1 : 1)]
  return next === undefined ? undefined : next.sheets[Math.min(row, next.sheets.length - 1)]!.id
}

export type Band = { readonly top: number; readonly bottom: number }
export type Frame = Band & { readonly left: number; readonly right: number }

/** The pending-decision gate sheet of the displayed unit. */
export function gateSheet(canvas: Pick<Canvas, "lanes">): Extract<CanvasSheet, { kind: "gate" }> | undefined {
  return canvas.lanes.find((lane) => lane.id === "gate")?.sheets.find((sheet): sheet is Extract<CanvasSheet, { kind: "gate" }> => sheet.kind === "gate")
}

/** Scroll distance that lifts a box's bottom into the region, or its top into it when the box sits above. */
export function revealDelta(box: Band, region: Band): number {
  if (box.bottom > region.bottom) return box.bottom - region.bottom
  if (box.top < region.top) return box.top - region.top
  return 0
}

/** Whether every box lies inside the region the composer and the stage edges leave open. */
export function allWithin(boxes: readonly Frame[], region: Frame): boolean {
  return boxes.length > 0 && boxes.every((box) => box.top >= region.top && box.bottom <= region.bottom && box.left >= region.left && box.right <= region.right)
}
