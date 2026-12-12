import { describe, expect, test } from "bun:test"
import type { DockedDecision } from "../decision-dock"
import { boardGates, wiresLive } from "./board-gates"
import { GATE_HEADER, boardLayout, canvasWires, type CanvasInput, type Point, type Rect } from "./board-model"
import type { PromptUnit } from "./prompt-units"

const root = "ses_root"
const permission: DockedDecision = { key: "live:per_1", kind: "permission", source: "live", created: 1, order: 0, request: { kind: "permission", id: "per_1", action: "Run shell command", resources: ["rm -rf target"], askedAt: 1 } }
const guardrail: DockedDecision = { key: "live:grd_1", kind: "guardrail", source: "live", created: 2, order: 1, request: { kind: "guardrail", id: "grd_1", sessionID: root, action: "Run shell command", resources: ["git push"], reason: "Protected branch", askedAt: 2 } }
const question: DockedDecision = { key: "child:ses_child:qst_1", kind: "subagent_question", source: "live", created: 3, order: 2,
  task: { sessionID: "ses_child", parentID: root, description: "Audit the carrier", state: "waiting", revision: 1, updatedAt: 3 }, question: { id: "qst_1", text: "Cap at 30s?" } }

const unit: PromptUnit = {
  id: "u1", promptID: "u1", prompt: "Harden", attachments: [], messageIDs: ["u1", "a1"], status: "running", steps: 1, tools: 0, hidden: 0,
  children: [{ sessionID: "ses_child", agent: "researcher", description: "Audit the carrier" }], shells: [], recent: [], lastAssistantID: "a1",
}
const layout = (decisions: readonly DockedDecision[]) => boardLayout({ units: [unit], tasks: [], changes: [], gates: boardGates(decisions, root), olderHistory: false } satisfies CanvasInput)
const planeLayout = (width: number): ReadonlyMap<string, Rect> => {
  const gutter = 20
  const gap = Math.min(48, Math.max(24, width * 0.032))
  const track = width - 2 * gutter - 3 * gap
  const gateWidth = Math.max(320, (0.94 * track) / 4.1)
  const unit = (track - gateWidth) / 3.16
  const widths = [unit, 1.08 * unit, 1.08 * unit, gateWidth] as const
  const lefts = widths.map((_, index) => gutter + widths.slice(0, index).reduce((sum, value) => sum + value + gap, 0))
  const column = (lane: number, tops: readonly [string, number, number][], offset = 0): [string, Rect][] => {
    let y = 57 + offset
    return tops.map(([id, , height]) => { const rect = { x: lefts[lane]!, y, width: widths[lane]!, height }; y += height + 16; return [id, rect] })
  }
  return new Map<string, Rect>([
    ...column(0, [["prompt:u1", 0, 280]], 80),
    ...column(1, [["agent:u1", 0, 130], ["subagent:ses_child", 0, 110], ["subagent:ses_done", 0, 110]], 16),
    ...column(2, [["diff:u1", 0, 390], ["shell:u1", 0, 90]]),
    ...column(3, [["gate:live:per_1", 0, 160], ["gate:live:grd_1", 0, 200], ["gate:child:ses_child:qst_1", 0, 270]]),
  ])
}

const sample = (path: string, steps = 24): readonly Point[] => {
  const numbers = (path.match(/-?\d+(?:\.\d+)?/g) ?? []).map(Number)
  const points = Array.from({ length: numbers.length / 2 }, (_, index): Point => ({ x: numbers[index * 2]!, y: numbers[index * 2 + 1]! }))
  return Array.from({ length: (points.length - 1) / 3 }, (_, curve) => {
    const [from, c1, c2, to] = points.slice(curve * 3, curve * 3 + 4) as [Point, Point, Point, Point]
    return Array.from({ length: steps }, (_, step) => {
      const t = step / steps
      const u = 1 - t
      return { x: u * u * u * from.x + 3 * u * u * t * c1.x + 3 * u * t * t * c2.x + t * t * t * to.x, y: u * u * u * from.y + 3 * u * u * t * c1.y + 3 * u * t * t * c2.y + t * t * t * to.y }
    })
  }).flat()
}

describe("pending decisions on the Canvas", () => {
  test("a permission and a guardrail from the root and a question from a subagent each get a gate and a pending wire to their raiser", () => {
    const canvas = layout([permission, guardrail, question])
    expect(canvas.groups[0]!.lanes.find((lane) => lane.id === "gate")?.sheets.map((sheet) => sheet.id)).toEqual(["gate:live:per_1", "gate:live:grd_1", "gate:child:ses_child:qst_1"])
    expect(canvas.links.filter((link) => link.tone === "pending").map((link) => [link.from, link.to])).toEqual([
      ["gate:live:per_1", "agent:u1"], ["gate:live:grd_1", "agent:u1"], ["gate:child:ses_child:qst_1", "subagent:ses_child"],
    ])
    expect(canvasWires(canvas, planeLayout(1440)).filter((wire) => wire.tone === "pending")).toHaveLength(3)
  })

  test("a settled decision removes its gate and its wire and leaves the other two", () => {
    const canvas = layout([guardrail, question])
    expect(canvas.groups[0]!.lanes.find((lane) => lane.id === "gate")?.sheets).toHaveLength(2)
    expect(canvas.groups[0]!.lanes.find((lane) => lane.id === "gate")?.sheets[0]?.id).toBe("gate:live:grd_1")
    expect(canvasWires(canvas, planeLayout(1440)).filter((wire) => wire.tone === "pending").map((wire) => wire.from)).toEqual(["gate:live:grd_1", "gate:child:ses_child:qst_1"])
  })

  test("a review item is raised by the Session it names, and a question without a known child falls back to the root agent", () => {
    const review: DockedDecision = { key: "review:rev_1", kind: "recovery", source: "review", created: 4, order: 3,
      item: { itemID: "rev_1", sessionID: "ses_child", rootSessionID: root, sessionTitle: "Child", created: 4, reason: "escalated", kind: "recovery", tools: [] } }
    expect(boardGates([review], root)[0]?.sessionID).toBe("ses_child")
    expect(boardGates([permission], undefined)[0]?.sessionID).toBeUndefined()
  })
})

describe("pending wire routing", () => {
  const layout = layout3()
  function layout3() { return layoutOf([permission, guardrail, question]) }
  function layoutOf(decisions: readonly DockedDecision[]) { return boardLayout({ units: [{ ...unit, children: [{ sessionID: "ses_child", agent: "researcher", description: "Audit the carrier" }, { sessionID: "ses_done", agent: "researcher", description: "Audit the fallback" }] }], tasks: [], changes: [], gates: boardGates(decisions, root), olderHistory: false }) }
  const ends = (wire: { readonly from: string; readonly to: string }) => new Set([wire.from, wire.to])

  for (const width of [1440, 1280]) {
    test(`at ${width}px each pending wire starts on its raiser's right edge, ends on its gate's left edge at the header, and stays within the span between them`, () => {
      const rects = planeLayout(width)
      const wires = canvasWires(layout, rects).filter((wire) => wire.tone === "pending")
      expect(wires).toHaveLength(3)
      for (const wire of wires) {
        const raiser = rects.get(wire.to)!
        const gate = rects.get(wire.from)!
        expect(wire.start.x).toBe(raiser.x + raiser.width)
        expect(wire.end).toEqual({ x: gate.x, y: gate.y + GATE_HEADER })
        const line = sample(wire.path)
        expect(line[0]!.x).toBeCloseTo(wire.start.x, 0)
        expect(line[0]!.y).toBeCloseTo(wire.start.y, 0)
        const low = Math.min(wire.start.y, wire.end.y) - 20
        const high = Math.max(wire.start.y, wire.end.y) + 20
        expect(line.every((point) => point.y >= low && point.y <= high && point.x >= wire.start.x - 1 && point.x <= wire.end.x + 1)).toBe(true)
        expect(wire.outline).toStartWith("M ")
      }
    })

    test(`at ${width}px wires from one raiser share an origin, and the end points are distinct and ordered like the gates`, () => {
      const rects = planeLayout(width)
      const wires = canvasWires(layout, rects).filter((wire) => wire.tone === "pending")
      const fromAgent = wires.filter((wire) => wire.to === "agent:u1")
      expect(fromAgent).toHaveLength(2)
      expect(fromAgent[0]!.start).toEqual(fromAgent[1]!.start)
      expect(wires[2]!.start).not.toEqual(wires[0]!.start)
      expect(wires.map((wire) => wire.end.y)).toEqual([...wires.map((wire) => wire.end.y)].sort((a, b) => a - b))
      expect(new Set(wires.map((wire) => wire.end.y)).size).toBe(3)
    })
  }

  test("the subagent question's wire ends on the waiting subagent's right edge, the others on the agent's", () => {
    const rects = planeLayout(1440)
    const wires = canvasWires(layout, rects).filter((wire) => wire.tone === "pending")
    expect(wires.map((wire) => wire.to)).toEqual(["agent:u1", "agent:u1", "subagent:ses_child"])
  })

  test("each wire is its own curve, the same input gives the same curve, and the fan has no straight ruler line", () => {
    const rects = planeLayout(1440)
    const first = canvasWires(layout, rects).filter((wire) => wire.tone === "pending")
    const again = canvasWires(layout, rects).filter((wire) => wire.tone === "pending")
    expect(first.map((wire) => wire.path)).toEqual(again.map((wire) => wire.path))
    expect(new Set(first.map((wire) => wire.path)).size).toBe(3)
    expect(new Set(first.map((wire) => wire.phase)).size).toBe(3)
    expect(first.every((wire) => !wire.path.includes(" L "))).toBe(true)
  })

  test("a wire between neighbouring lanes stays in the gap between its sheets", () => {
    const rects = new Map<string, Rect>([["agent:u1", { x: 100, y: 100, width: 200, height: 100 }], ["gate:live:per_1", { x: 400, y: 150, width: 200, height: 100 }]])
    const [wire] = canvasWires(layoutOf([permission]), rects).filter((entry) => entry.tone === "pending")
    expect(sample(wire!.path).every((point) => point.x >= 300 - 1 && point.x <= 400 + 1)).toBe(true)
  })
})

describe("wire animation lifetime", () => {
  test("runs only while a pending wire exists and the window is visible", () => {
    expect(wiresLive([{ tone: "structure" }, { tone: "settled" }], true)).toBe(false)
    expect(wiresLive([], true)).toBe(false)
    expect(wiresLive([{ tone: "pending" }], true)).toBe(true)
    expect(wiresLive([{ tone: "pending" }], false)).toBe(false)
  })

  test("the Canvas shares visibility across working sheets and pending wires and releases its listener on unmount", async () => {
    const source = await Bun.file(new URL("board.tsx", import.meta.url)).text()
    const visibility = await Bun.file(new URL("visibility.ts", import.meta.url)).text()
    expect(source).toContain("const visible = createDocumentVisibility()")
    expect(source).toContain("wiresLive(wires.value, visible())")
    expect(source).toContain('data-live={live() ? "" : undefined}')
    expect(source).toContain('data-visible={visible() ? "" : undefined}')
    expect(visibility).toContain('onCleanup(() => document.removeEventListener("visibilitychange", sync))')
    expect(source).toContain("staticMotion()")
  })
})

describe("gate wiring", () => {
  test("the handler resolves each gate key to its own decision", async () => {
    const source = await Bun.file(new URL("session-board.tsx", import.meta.url)).text()
    expect(source).toContain("props.decisions.find((decision) => decision.key === key)")
    expect(source).not.toContain("props.decision?.key")
  })
})
