import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import type { InteractionView } from "../interaction-control"
import { beginStroke, emptyInk, endStroke, extendStroke, framePoint, inkLimits, penScope, strokePath, undoStroke } from "./interaction-control-pen"

const generation = "cf3aa01e-85ca-42fd-af3a-dd706075cb34"
const status = (state: string, platform: string): InteractionView["status"] => ({ state, platform, generation, label: "Selected Chrome tab" }) as InteractionView["status"]
const draw = (points: ReadonlyArray<readonly [number, number]>) => points.slice(1).reduce((ink, [x, y]) => extendStroke(ink, { x, y }), beginStroke(emptyInk, { x: points[0]![0], y: points[0]![1] }))

test("a pointer position becomes a point inside the frame, clamped at its edges", () => {
  const box = { left: 100, top: 50, width: 200, height: 100 }
  expect(framePoint(200, 100, box)).toEqual({ x: 0.5, y: 0.5 })
  expect(framePoint(0, 900, box)).toEqual({ x: 0, y: 1 })
  expect(framePoint(10, 10, { ...box, width: 0 })).toBeUndefined()
})

test("drawing adds points to one stroke and a new press always starts a fresh stroke", () => {
  const first = endStroke(draw([[0.1, 0.1], [0.2, 0.2], [0.3, 0.2]]))
  expect(first).toMatchObject({ drawing: false, strokes: [[{ x: 0.1, y: 0.1 }, { x: 0.2, y: 0.2 }, { x: 0.3, y: 0.2 }]] })
  const stuck = draw([[0.5, 0.5], [0.6, 0.6]])
  const restarted = beginStroke(stuck, { x: 0.9, y: 0.9 })
  expect(restarted.strokes).toHaveLength(2)
  expect(restarted.strokes[1]).toEqual([{ x: 0.9, y: 0.9 }])
  expect(restarted.drawing).toBe(true)
})

test("a click draws a dot, jitter below the gap adds no point and moves after release are ignored", () => {
  const dot = endStroke(beginStroke(emptyInk, { x: 0.4, y: 0.4 }))
  expect(strokePath(dot.strokes[0]!)).toBe("M 0.4000 0.4000 L 0.4000 0.4000")
  expect(extendStroke(beginStroke(emptyInk, { x: 0.4, y: 0.4 }), { x: 0.4005, y: 0.4 }).strokes[0]).toHaveLength(1)
  expect(extendStroke(dot, { x: 0.8, y: 0.8 })).toBe(dot)
})

test("undo removes the last stroke and clear is an empty sheet, both leaving no stroke in progress", () => {
  const two = endStroke(beginStroke(endStroke(draw([[0.1, 0.1], [0.2, 0.2]])), { x: 0.7, y: 0.7 }))
  expect(undoStroke(two)).toMatchObject({ drawing: false, strokes: [[{ x: 0.1, y: 0.1 }, { x: 0.2, y: 0.2 }]] })
  expect(undoStroke(undoStroke(two))).toEqual(emptyInk)
  expect(undoStroke(emptyInk)).toEqual(emptyInk)
})

test("ink stays bounded in strokes and points", () => {
  const many = Array.from({ length: inkLimits.strokes + 5 }).reduce<typeof emptyInk>((ink, _, index) => endStroke(beginStroke(ink, { x: index / 100, y: 0 })), emptyInk)
  expect(many.strokes).toHaveLength(inkLimits.strokes)
  const long = Array.from({ length: inkLimits.points + 20 }).reduce<typeof emptyInk>((ink, _, index) => extendStroke(ink, { x: index / 100, y: 0.5 }), beginStroke(emptyInk, { x: 0, y: 0.5 }))
  expect(long.strokes[0]).toHaveLength(inkLimits.points)
})

test("the pen belongs only to an active Chrome grant and its frame, so pause, stop, another grant or another frame start clean", () => {
  const frame = { width: 640, height: 400 }
  const scope = penScope(status("active", "chrome"), frame)
  expect(scope).toBe(`${generation}|640x400`)
  expect(penScope(status("active", "chrome"), { ...frame })).toBe(scope)
  expect(penScope(status("active", "chrome"), { width: 320, height: 200 })).not.toBe(scope)
  expect(penScope({ ...(status("active", "chrome") as object), generation: "b6559809-6be6-4483-a5a1-5c6046cdfd7b" } as InteractionView["status"], frame)).not.toBe(scope)
  for (const closed of [status("paused", "chrome"), status("stopped", "chrome"), status("pending", "chrome"), status("active", "macos"), "checking" as const, "error" as const]) expect(penScope(closed, frame)).toBeUndefined()
})

test("the pen layer only takes the pointer while the pen is on and draws with the pill tokens", async () => {
  const sheet = await readStylesheet("../remote/ui/interaction-control.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".interaction-preview__ink")["pointer-events"]).toBe("none")
  expect(base('.interaction-preview__ink[data-pen="true"]')).toMatchObject({ "pointer-events": "auto", "touch-action": "none" })
  expect(base('.interaction-preview__ink[data-pen="true"]').cursor).toBeUndefined()
  const foundation = await readStylesheet("base.css")
  for (const selector of ['.interaction-preview__ink[data-pen="true"]', '.interaction-control__screen-ink[data-pen="true"]']) {
    expect(declarationsWhere(foundation, rule => rule.header.split(",").some(part => part.trim() === selector)).cursor).toBe("var(--yc-cursor-draw)")
  }
  expect(base(".interaction-preview__ink path")).toMatchObject({ stroke: "var(--yc-pill-warn)", "vector-effect": "non-scaling-stroke" })
})
