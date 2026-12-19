import type { InteractionView } from "../interaction-control"

export type Point = { readonly x: number; readonly y: number }
export type Stroke = readonly Point[]
export type Ink = { readonly strokes: readonly Stroke[]; readonly drawing: boolean }

export const emptyInk: Ink = { strokes: [], drawing: false }
export const inkLimits = { strokes: 64, points: 512, gap: 0.002 } as const

const unit = (value: number) => Math.max(0, Math.min(1, value))

export function framePoint(clientX: number, clientY: number, box: { readonly left: number; readonly top: number; readonly width: number; readonly height: number }): Point | undefined {
  if (!(box.width > 0) || !(box.height > 0)) return undefined
  return { x: unit((clientX - box.left) / box.width), y: unit((clientY - box.top) / box.height) }
}

export const beginStroke = (ink: Ink, point: Point): Ink => ({ strokes: [...ink.strokes.slice(-(inkLimits.strokes - 1)), [point]], drawing: true })

export function extendStroke(ink: Ink, point: Point): Ink {
  const last = ink.strokes.at(-1)
  if (!ink.drawing || !last || last.length >= inkLimits.points) return ink
  const previous = last.at(-1)
  if (previous && Math.hypot(point.x - previous.x, point.y - previous.y) < inkLimits.gap) return ink
  return { strokes: [...ink.strokes.slice(0, -1), [...last, point]], drawing: true }
}

export const endStroke = (ink: Ink): Ink => ink.drawing ? { strokes: ink.strokes, drawing: false } : ink
export const undoStroke = (ink: Ink): Ink => ({ strokes: ink.strokes.slice(0, -1), drawing: false })

export function strokePath(stroke: Stroke) {
  const [first, ...rest] = stroke
  if (!first) return ""
  const to = (point: Point) => `${point.x.toFixed(4)} ${point.y.toFixed(4)}`
  return `M ${to(first)} ${(rest.length > 0 ? rest : [first]).map((point) => `L ${to(point)}`).join(" ")}`
}

export function penScope(status: InteractionView["status"], frame: { readonly width: number; readonly height: number } | undefined) {
  if (typeof status === "string" || status.state !== "active" || status.platform !== "chrome") return undefined
  return `${status.generation}|${frame ? `${String(frame.width)}x${String(frame.height)}` : "none"}`
}
