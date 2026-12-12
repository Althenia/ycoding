import { describe, expect, test } from "bun:test"
import { CANVAS, allWithin, canvasLayout, canvasWires, clampUnit, gateSheet, neighborSheet, revealDelta, type CanvasInput, type Rect } from "./board-model"
import type { PromptUnit } from "./prompt-units"

const unit = (index: number, extra: Partial<PromptUnit> = {}): PromptUnit => ({
  id: `u${index}`, promptID: `u${index}`, prompt: `Prompt ${index}`, attachments: [], messageIDs: [`u${index}`, `a${index}`],
  status: "done", steps: 1, tools: 2, hidden: 1, children: [], shells: [], recent: [], lastAssistantID: `a${index}`, ...extra,
})

const input = (units: readonly PromptUnit[], extra: Partial<CanvasInput> = {}): CanvasInput =>
  ({ units, tasks: [], changes: [], gates: [], olderHistory: false, ...extra })

describe("canvas composition", () => {
  test("lays the displayed unit out as role lanes: prompt, agents, artifacts, then the gate", () => {
    const canvas = canvasLayout(input([unit(1, {
      children: [{ sessionID: "ses_child", agent: "zeus", description: "Write tests" }],
      shells: [{ id: "sh", command: "make", status: "exited", exit: 0 }],
    })], {
      tasks: [{ sessionID: "ses_child", state: "completed", modelLabel: "Model A" }],
      changes: [{ placementMessageID: "a1", files: [{ path: "a.ts", additions: 3, deletions: 1 }, { path: "b.ts", additions: 2, deletions: 0 }] }],
      gates: [{ key: "live:req", kind: "permission", title: "Permission · shell" }],
    }))
    expect(canvas.lanes.map((lane) => [lane.id, lane.sheets.map((sheet) => sheet.kind)])).toEqual([
      ["prompt", ["prompt"]], ["agents", ["agent", "subagent"]], ["artifacts", ["diff", "shell"]], ["gate", ["gate"]],
    ])
    const diff = canvas.lanes[2]!.sheets[0]!
    expect(diff.kind === "diff" && [diff.additions, diff.deletions, diff.files.length]).toEqual([5, 1, 2])
    const child = canvas.lanes[1]!.sheets[1]!
    expect(child.kind === "subagent" && child.task).toEqual({ sessionID: "ses_child", agent: "zeus", description: "Write tests", state: "completed", modelLabel: "Model A" })
  })

  test("shows the newest unit until the reader picks another, and clamps a stale pick", () => {
    const units = [unit(1), unit(2), unit(3)]
    expect(canvasLayout(input(units)).unit?.id).toBe("u3")
    expect(canvasLayout(input(units, { picked: 0 })).unit?.id).toBe("u1")
    expect(canvasLayout(input(units, { picked: 9 })).unit?.id).toBe("u3")
    expect(clampUnit(0, 2)).toBe(-1)
    expect(canvasLayout(input([])).lanes).toEqual([])
  })

  test("carries the unit number only while the beginning of the Session is resident", () => {
    expect(canvasLayout(input([unit(1), unit(2)], { picked: 1 })).ordinal).toBe(2)
    expect(canvasLayout(input([unit(1), unit(2)], { picked: 1, olderHistory: true })).ordinal).toBeUndefined()
  })

  test("a unit cut off from its prompt still shows its prompt sheet without inventing text", () => {
    const canvas = canvasLayout(input([unit(1, { promptID: undefined, prompt: undefined })]))
    const prompt = canvas.lanes[0]!.sheets[0]!
    expect(prompt.kind === "prompt" && prompt.unit.prompt).toBeUndefined()
  })

  test("a unit with no Steps has no agent sheet and artifacts link from its prompt", () => {
    const canvas = canvasLayout(input([unit(1, { steps: 0, shells: [{ id: "sh", command: "make", status: "exited", exit: 0 }] })]))
    expect(canvas.lanes.map((lane) => lane.id)).toEqual(["prompt", "artifacts"])
    expect(canvas.links.map((link) => [link.from, link.to])).toEqual([["prompt:u1", "shell:u1"]])
  })

  test("caps subagents and says how many more exist", () => {
    const children = Array.from({ length: CANVAS.subagents + 2 }, (_, index) => ({ sessionID: `ses_${index}` }))
    const agents = canvasLayout(input([unit(1, { children })])).lanes[1]!.sheets
    expect(agents.filter((sheet) => sheet.kind === "subagent")).toHaveLength(CANVAS.subagents)
    const more = agents.at(-1)
    expect(more?.kind === "more" && more.count).toBe(2)
  })

  test("places pending gates only on the newest unit", () => {
    const gates = [{ key: "live:req", kind: "permission", title: "Permission · shell" }]
    const units = [unit(1), unit(2, { status: "running" })]
    expect(gateSheet(canvasLayout(input(units, { gates })))?.gate.key).toBe("live:req")
    expect(gateSheet(canvasLayout(input(units, { gates, picked: 0 })))).toBeUndefined()
  })
})

describe("links", () => {
  test("join prompt to agent, agent to its subagents and artifacts, and the gate to whoever raised it", () => {
    const canvas = canvasLayout(input([unit(1, { status: "running", children: [{ sessionID: "ses_c" }], shells: [{ id: "sh", command: "make", status: "running" }] })], {
      gates: [{ key: "k", kind: "permission", title: "Permission", sessionID: "ses_c" }, { key: "j", kind: "permission", title: "Permission" }],
    }))
    expect(canvas.links.map((link) => [link.from, link.to, link.tone])).toEqual([
      ["prompt:u1", "agent:u1", "structure"],
      ["agent:u1", "subagent:ses_c", "structure"],
      ["agent:u1", "shell:u1", "structure"],
      ["gate:k", "subagent:ses_c", "pending"],
      ["gate:j", "agent:u1", "pending"],
    ])
  })

  test("a settled unit and a completed subagent draw settled links", () => {
    const canvas = canvasLayout(input([unit(1, { children: [{ sessionID: "ses_c" }] })], { tasks: [{ sessionID: "ses_c", state: "completed" }] }))
    expect(canvas.links.map((link) => link.tone)).toEqual(["settled", "settled"])
  })

  test("wires come from measured sheets: right edge to left edge across lanes, and none for an unmeasured sheet", () => {
    const canvas = canvasLayout(input([unit(1)]))
    const rects = new Map<string, Rect>([["prompt:u1", { x: 0, y: 0, width: 100, height: 60 }], ["agent:u1", { x: 160, y: 20, width: 100, height: 80 }]])
    const [wire] = canvasWires(canvas, rects)
    expect([wire?.start, wire?.end]).toEqual([{ x: 100, y: 30 }, { x: 160, y: 60 }])
    expect(canvasWires(canvas, new Map([["prompt:u1", { x: 0, y: 0, width: 100, height: 60 }]]))).toEqual([])
  })

  test("a pending wire runs from the raiser's right edge to the gate's header, flowing toward the gate", () => {
    const canvas = canvasLayout(input([unit(1, { status: "running" })], { gates: [{ key: "k", kind: "permission", title: "Permission" }] }))
    const rects = new Map<string, Rect>([["agent:u1", { x: 200, y: 100, width: 100, height: 100 }], ["gate:k", { x: 400, y: 100, width: 100, height: 100 }], ["prompt:u1", { x: 0, y: 100, width: 100, height: 100 }]])
    const pending = canvasWires(canvas, rects).find((wire) => wire.tone === "pending")
    expect([pending?.start, pending?.end]).toEqual([{ x: 300, y: 140 }, { x: 400, y: 124 }])
  })
})

describe("timeline and keyboard", () => {
  test("arrow travel changes lane keeping the row and moves within a lane", () => {
    const canvas = canvasLayout(input([unit(1, { children: [{ sessionID: "a" }, { sessionID: "b" }], shells: [{ id: "sh", command: "make", status: "exited", exit: 0 }] })]))
    expect(neighborSheet(canvas, "prompt:u1", "right")).toBe("agent:u1")
    expect(neighborSheet(canvas, "subagent:b", "right")).toBe("shell:u1")
    expect(neighborSheet(canvas, "subagent:b", "left")).toBe("prompt:u1")
    expect(neighborSheet(canvas, "agent:u1", "down")).toBe("subagent:a")
    expect(neighborSheet(canvas, "prompt:u1", "left")).toBeUndefined()
    expect(neighborSheet(canvas, "prompt:u1", "up")).toBeUndefined()
  })
})

describe("pending decision reach", () => {
  test("reveal distance lifts a box that sits below the open region and lowers one above it", () => {
    const region = { top: 100, bottom: 500 }
    expect(revealDelta({ top: 450, bottom: 560 }, region)).toBe(60)
    expect(revealDelta({ top: 40, bottom: 120 }, region)).toBe(-60)
    expect(revealDelta({ top: 150, bottom: 300 }, region)).toBe(0)
  })

  test("every action must be inside the region, and no action is not reachable", () => {
    const region = { top: 0, bottom: 100, left: 0, right: 100 }
    expect(allWithin([{ top: 10, bottom: 40, left: 10, right: 90 }], region)).toBe(true)
    expect(allWithin([{ top: 10, bottom: 40, left: 10, right: 90 }, { top: 90, bottom: 120, left: 10, right: 90 }], region)).toBe(false)
    expect(allWithin([], region)).toBe(false)
  })
})
