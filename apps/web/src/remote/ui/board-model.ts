import { commandPreview } from "@ycoding-ai/remote/atelier"
import type { PromptUnit, UnitShell } from "./prompt-units"
import type { BoardLive } from "../live-control"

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
  readonly startedAt?: number
  readonly updatedAt?: number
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
  readonly rootSessionID?: string
  /** The snapshot cursor still has older history that is not resident. */
  readonly olderHistory: boolean
  /** The Session's one live-control task, placed on the unit that holds its anchored prompt. */
  readonly live?: BoardLive
}

export type LaneID = "prompt" | "agents" | "artifacts" | "gate"

export type CanvasSheet =
  | { readonly id: string; readonly lane: "prompt"; readonly kind: "prompt"; readonly unit: PromptUnit }
  | { readonly id: string; readonly lane: "agents"; readonly kind: "agent"; readonly unit: PromptUnit; readonly working: boolean }
  | { readonly id: string; readonly lane: "agents"; readonly kind: "subagent"; readonly unitID: string; readonly task: BoardTask; readonly working: boolean }
  | { readonly id: string; readonly lane: "agents"; readonly kind: "more"; readonly unitID: string; readonly count: number }
  | { readonly id: string; readonly lane: "agents"; readonly kind: "live"; readonly unitID: string; readonly live: BoardLive }
  | { readonly id: string; readonly lane: "artifacts"; readonly kind: "diff"; readonly unitID: string; readonly files: BoardChanges["files"]; readonly additions: number; readonly deletions: number }
  | { readonly id: string; readonly lane: "artifacts"; readonly kind: "shell"; readonly unitID: string; readonly shells: PromptUnit["shells"] }
  | { readonly id: string; readonly lane: "gate"; readonly kind: "gate"; readonly unitID: string; readonly gate: BoardGate }

export type CanvasLane = { readonly id: LaneID; readonly sheets: readonly CanvasSheet[] }

export type LinkTone = "structure" | "working" | "pending" | "settled" | "chronology"
/** A relationship between two sheets of the displayed unit; geometry comes from where the sheets render. */
export type CanvasLink = { readonly id: string; readonly from: string; readonly to: string; readonly tone: LinkTone }

const ACTIVE_TASK_STATES = new Set([
  "running",
  "waiting",
  "starting",
  "queued",
  "pending",
  "active",
  "streaming",
  "busy",
  "supervising",
  "cancelling",
])
const activeTask = (state: string | undefined) => state !== undefined && ACTIVE_TASK_STATES.has(state)
const settledTask = (state: string | undefined) => state === "completed"
const sum = (values: readonly number[]) => values.reduce((total, value) => total + value, 0)

export function attachedUnitTasks(
  units: readonly PromptUnit[],
  tasks: readonly BoardTask[],
  index: number,
): readonly BoardTask[] {
  const unit = units[index]
  if (unit === undefined) return []
  const named = new Set(units.flatMap((entry) => entry.children.map((child) => child.sessionID)))
  const unitStart = unit.started
  const until = units[index + 1]?.started
  const seen = new Set<string>()
  return tasks.filter((task) => {
    if (named.has(task.sessionID) || seen.has(task.sessionID)) return false
    const belongs =
      unitStart !== undefined
        ? task.startedAt !== undefined &&
          ((task.startedAt >= unitStart && (until === undefined || task.startedAt < until)) ||
            (index === 0 &&
              task.startedAt < unitStart &&
              (activeTask(task.state) || (task.updatedAt !== undefined && task.updatedAt >= unitStart))))
        : index === 0 && activeTask(task.state)
    if (!belongs) return false
    seen.add(task.sessionID)
    return true
  })
}

const insideDirectory = (path: string, directory: string | undefined) => {
  if (path.startsWith("/") || path.startsWith("~")) return directory !== undefined && path.startsWith(directory.endsWith("/") ? directory : `${directory}/`)
  return path !== ".." && !path.startsWith("../")
}

export function sessionChanges(changes: readonly BoardChanges[], directory: string | undefined): readonly BoardChanges[] {
  return changes.flatMap((change) => {
    const files = change.files.filter((file) => insideDirectory(file.path, directory))
    return files.length === 0 ? [] : [{ ...change, files }]
  })
}

function unitFiles(unit: PromptUnit, changes: readonly BoardChanges[]) {
  const ids = new Set(unit.messageIDs)
  return changes.filter((change) => ids.has(change.placementMessageID)).flatMap((change) => change.files)
}

function liveUnit(input: CanvasInput): number {
  const anchor = input.live?.anchorMessageID
  const anchored = anchor === undefined ? -1 : input.units.findIndex((unit) => unit.messageIDs.includes(anchor))
  return anchored >= 0 ? anchored : input.units.length - 1
}

type UnitLayout = { readonly lanes: readonly CanvasLane[]; readonly links: readonly CanvasLink[]; readonly attached: readonly BoardTask[] }

/**
 * Deterministic composition of one prompt unit as role lanes: the prompt, then the root agent
 * with the subagents it delegated to, then the artifacts it produced, then the decision the unit
 * waits on. Links join only real relationships; nothing here is stored. `placed` holds subagent
 * Sessions an earlier unit already shows, so a resumed child keeps one sheet ID per unit.
 */
function unitLayout(input: CanvasInput, index: number, placed: ReadonlySet<string>): UnitLayout {
  const unit = input.units[index]!
  const latest = index === input.units.length - 1
  const tasks = new Map(input.tasks.map((task) => [task.sessionID, task]))
  const waiting = new Set(input.gates.map((gate) => gate.sessionID ?? input.rootSessionID))
  const links: CanvasLink[] = []
  const prompt = { id: `prompt:${unit.id}`, lane: "prompt", kind: "prompt", unit } as const
  const agent: CanvasSheet | undefined = unit.steps > 0 || unit.status === "running" ? { id: `agent:${unit.id}`, lane: "agents", kind: "agent", unit, working: unit.status === "running" && !waiting.has(input.rootSessionID) } : undefined
  const settled = unit.status === "done"
  const agents: CanvasSheet[] = agent === undefined ? [] : [agent]
  if (agent !== undefined) links.push({ id: `link:${prompt.id}->${agent.id}`, from: prompt.id, to: agent.id, tone: agent.working ? "working" : settled ? "settled" : "structure" })
  const attached = attachedUnitTasks(input.units, input.tasks, index)
  const children = [
    ...unit.children.map((child) => ({ ...child, ...tasks.get(child.sessionID), sessionID: child.sessionID })),
    ...attached,
  ]
  const shown = children.slice(0, CANVAS.subagents)
  for (const task of shown) {
    const sheet: CanvasSheet = { id: placed.has(task.sessionID) ? `subagent:${unit.id}:${task.sessionID}` : `subagent:${task.sessionID}`, lane: "agents", kind: "subagent", unitID: unit.id, task, working: task.state === "running" && !waiting.has(task.sessionID) }
    agents.push(sheet)
    if (unit.children.some(child => child.sessionID === task.sessionID)) {
      links.push({ id: `link:${(agent ?? prompt).id}->${sheet.id}`, from: (agent ?? prompt).id, to: sheet.id, tone: sheet.working ? "working" : settledTask(task.state) ? "settled" : "structure" })
    }
  }
  if (children.length > shown.length) agents.push({ id: `more:${unit.id}`, lane: "agents", kind: "more", unitID: unit.id, count: children.length - shown.length })
  if (input.live !== undefined && liveUnit(input) === index) {
    const live: CanvasSheet = { id: `live:${unit.id}`, lane: "agents", kind: "live", unitID: unit.id, live: input.live }
    agents.push(live)
    links.push({ id: `link:${(agent ?? prompt).id}->${live.id}`, from: (agent ?? prompt).id, to: live.id, tone: input.live.state === "active" ? "working" : "pending" })
  }
  const artifacts: CanvasSheet[] = []
  const files = unitFiles(unit, input.changes)
  if (files.length > 0) artifacts.push({ id: `diff:${unit.id}`, lane: "artifacts", kind: "diff", unitID: unit.id, files, additions: sum(files.map((file) => file.additions)), deletions: sum(files.map((file) => file.deletions)) })
  if (unit.shells.length > 0) artifacts.push({ id: `shell:${unit.id}`, lane: "artifacts", kind: "shell", unitID: unit.id, shells: unit.shells })
  for (const sheet of artifacts) links.push({ id: `link:${(agent ?? prompt).id}->${sheet.id}`, from: (agent ?? prompt).id, to: sheet.id, tone: settled ? "settled" : "structure" })
  const gates: CanvasSheet[] = latest ? input.gates.map((gate) => ({ id: `gate:${gate.key}`, lane: "gate", kind: "gate", unitID: unit.id, gate })) : []
  for (const sheet of gates) {
    if (sheet.kind !== "gate") continue
    const raiser = agents.find((candidate) => candidate.kind === "subagent" && candidate.task.sessionID === sheet.gate.sessionID)
      ?? (sheet.gate.sessionID === undefined || input.rootSessionID === undefined || sheet.gate.sessionID === input.rootSessionID ? agent ?? prompt : undefined)
    if (!raiser) continue
    links.push({ id: `link:${sheet.id}->${raiser.id}`, from: sheet.id, to: raiser.id, tone: "pending" })
  }
  const lanes = ([["prompt", [prompt]], ["agents", agents], ["artifacts", artifacts], ["gate", gates]] as const)
    .filter(([, sheets]) => sheets.length > 0)
    .map(([id, sheets]): CanvasLane => ({ id, sheets }))
  return { lanes, links, attached }
}

/** One prompt unit's role lanes on the continuous Board, keyed by its first resident message. */
export type BoardGroup = { readonly id: string; readonly unit: PromptUnit; readonly latest: boolean; readonly lanes: readonly CanvasLane[] }

export type Board = {
  readonly groups: readonly BoardGroup[]
  /** Dependency links inside each group, the pending wires of the newest group, then the chronological links between adjacent prompts. */
  readonly links: readonly CanvasLink[]
  readonly olderHistory: boolean
}

export const boardDetail = (zoom: number) => zoom <= 0.85 ? "overview" : zoom >= 1.15 ? "detail" : "standard"

export const boardSheetKey = (sheet: CanvasSheet) => sheet.kind === "subagent" ? JSON.stringify([sheet.unitID, sheet.task.sessionID]) : sheet.id

export const shellCommand = (shell: UnitShell) => commandPreview(shell.command) ?? (shell.command ? "Run command" : "Command not recorded")

export const shellFailed = (shell: UnitShell) => shell.status === "failed" || shell.timeout === true || shell.memoryLimit === true || shell.exit !== undefined && shell.exit !== 0

export const shellOutcome = (shell: UnitShell) => [
  shellFailed(shell) ? "Failed" : shell.exit === 0 && (shell.status === "completed" || shell.status === "exited") ? "Done" : undefined,
  shell.timeout && "timed out", shell.memoryLimit && "memory limit", shell.exit === undefined ? shellFailed(shell) ? undefined : shell.status : `exit ${shell.exit}`,
].filter(Boolean).join(" · ")

function matches(sheet: CanvasSheet, query: string): boolean {
  const has = (text?: string) => text?.toLowerCase().includes(query) === true
  if (sheet.kind === "gate") return true
  if (has(sheet.kind)) return true
  if (sheet.kind === "prompt") return has(sheet.unit.prompt) || has(sheet.unit.status) || sheet.unit.attachments.some(file => has(file.name))
  if (sheet.kind === "agent") return has(sheet.unit.agent) || has(sheet.unit.model) || has(sheet.unit.activity) || has(sheet.unit.status) || has(sheet.unit.final?.text) || has(sheet.unit.partial?.text) || has(sheet.unit.error) || sheet.unit.recent.some(tool => has(tool.summary))
  if (sheet.kind === "subagent") return has(sheet.task.agent) || has(sheet.task.modelLabel) || has(sheet.task.state ?? "Status not received") || has(sheet.task.description)
  if (sheet.kind === "diff") return sheet.files.some(file => has(file.path))
  if (sheet.kind === "shell") return has("terminal") || sheet.shells.some(shell => has(shellCommand(shell)) || has(shellOutcome(shell)))
  if (sheet.kind === "live") return has("live control") || has(sheet.live.label) || has(sheet.live.machine) || has(sheet.live.detail)
  return false
}

export function filterBoard(board: Board, search: string): Board {
  const query = search.trim().toLowerCase()
  if (!query) return board
  const groups = board.groups.filter(group => group.lanes.some(lane => lane.sheets.some(sheet => matches(sheet, query))))
  const visible = new Set(groups.flatMap(group => group.lanes.flatMap(lane => lane.sheets.map(sheet => sheet.id))))
  return { ...board, groups, links: board.links.filter(link => visible.has(link.from) && visible.has(link.to)) }
}

export function boardRelations(board: Board, active: ReadonlySet<string>) {
  const sheets = new Set<string>()
  const links = new Set<string>()
  for (const link of board.links) {
    if (link.tone === "chronology" || !active.has(link.from) && !active.has(link.to)) continue
    links.add(link.id)
    if (!active.has(link.from)) sheets.add(link.from)
    if (!active.has(link.to)) sheets.add(link.to)
  }
  return { sheets, links }
}

/**
 * Every resident prompt unit on one continuous Board, oldest first. Each unit keeps its role
 * lanes; a chronological link joins each prompt to the next one. Pending decisions belong only
 * to the newest unit, so a gate renders once. Older history appears only after an explicit read.
 */
export function boardLayout(input: CanvasInput): Board {
  const placed = new Set<string>()
  const groups = input.units.map((unit, index): BoardGroup & { readonly links: readonly CanvasLink[] } => {
    const layout = unitLayout(input, index, placed)
    for (const child of unit.children) placed.add(child.sessionID)
    for (const child of layout.attached) placed.add(child.sessionID)
    return { id: unit.id, unit, latest: index === input.units.length - 1, lanes: layout.lanes, links: layout.links }
  })
  const chronology = input.units.slice(1).map((unit, index): CanvasLink => ({ id: `chronology:${input.units[index]!.id}->${unit.id}`, from: `prompt:${input.units[index]!.id}`, to: `prompt:${unit.id}`, tone: "chronology" }))
  return {
    groups: groups.map((group): BoardGroup => ({ id: group.id, unit: group.unit, latest: group.latest, lanes: group.lanes })),
    links: [...groups.flatMap((group) => group.links), ...chronology],
    olderHistory: input.olderHistory,
  }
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

const crosses = (rect: Rect, x: number, top: number, bottom: number) => rect.x < x && rect.x + rect.width > x && rect.y < bottom && rect.y + rect.height > top

/**
 * The chronological link from one prompt to the next: a straight drop from the bottom of the
 * earlier prompt to the top of the later one when no other sheet stands in between, otherwise a
 * curve through the gutter beside both prompts.
 */
function chronologyWire(link: CanvasLink, rects: ReadonlyMap<string, Rect>, reach: number): readonly CanvasWire[] {
  const from = rects.get(link.from)
  const to = rects.get(link.to)
  if (from === undefined || to === undefined || to.y <= from.y + from.height) return []
  const x = from.x + Math.min(from.width, to.width) / 2
  const start = { x, y: from.y + from.height }
  const end = { x, y: to.y }
  const blocked = [...rects].some(([id, rect]) => id !== link.from && id !== link.to && crosses(rect, x, start.y, end.y))
  if (!blocked) return [{ ...link, start, end, path: `M ${place(start)} L ${place(end)}` }]
  const side = { x: Math.min(from.x, to.x), y: 0 }
  const leave = { x: side.x, y: from.y + anchor(from) }
  const arrive = { x: side.x, y: to.y + anchor(to) }
  return [{ ...link, start: leave, end: arrive, path: gutterPath(leave, arrive, reach) }]
}

/** Wire geometry from where the sheets rendered; a link whose sheets are not both measured has no wire. */
export function canvasWires(canvas: Pick<Board, "links">, rects: ReadonlyMap<string, Rect>, reach = 28): readonly CanvasWire[] {
  const pending = pendingWires(canvas.links.filter((link) => link.tone === "pending"), rects)
  return canvas.links.flatMap((link): readonly CanvasWire[] => {
    if (link.tone === "pending") return pending.filter((wire) => wire.id === link.id)
    if (link.tone === "chronology") return chronologyWire(link, rects, reach)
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
export function neighborSheet(canvas: Pick<BoardGroup, "lanes">, sheetID: string, direction: "left" | "right" | "up" | "down"): string | undefined {
  const lane = canvas.lanes.findIndex((entry) => entry.sheets.some((sheet) => sheet.id === sheetID))
  if (lane < 0) return undefined
  const row = canvas.lanes[lane]!.sheets.findIndex((sheet) => sheet.id === sheetID)
  if (direction === "up") return canvas.lanes[lane]!.sheets[row - 1]?.id
  if (direction === "down") return canvas.lanes[lane]!.sheets[row + 1]?.id
  const next = canvas.lanes[lane + (direction === "left" ? -1 : 1)]
  return next === undefined ? undefined : next.sheets[Math.min(row, next.sheets.length - 1)]!.id
}

/**
 * Keyboard travel on the continuous Board: inside a unit as `neighborSheet`; up from a lane's first
 * sheet and down from its last continue into the previous or next unit, in the same lane when it
 * has one and at its prompt otherwise.
 */
export function boardNeighbor(board: Pick<Board, "groups">, sheetID: string, direction: "left" | "right" | "up" | "down"): string | undefined {
  const index = board.groups.findIndex((group) => group.lanes.some((lane) => lane.sheets.some((sheet) => sheet.id === sheetID)))
  const group = board.groups[index]
  if (group === undefined) return undefined
  const inside = neighborSheet(group, sheetID, direction)
  if (inside !== undefined || direction === "left" || direction === "right") return inside
  const target = board.groups[index + (direction === "up" ? -1 : 1)]
  if (target === undefined) return undefined
  const laneID = group.lanes.find((lane) => lane.sheets.some((sheet) => sheet.id === sheetID))!.id
  const lane = target.lanes.find((entry) => entry.id === laneID) ?? target.lanes[0]!
  return (direction === "up" ? lane.sheets.at(-1) : lane.sheets[0])!.id
}

export type Band = { readonly top: number; readonly bottom: number }
export type Frame = Band & { readonly left: number; readonly right: number }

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
