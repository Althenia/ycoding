import { describe, expect, test } from "bun:test"
import { CANVAS, allWithin, sessionChanges, boardDetail, boardLayout, boardNeighbor, boardRelations, boardSheetKey, canvasWires, filterBoard, neighborSheet, revealDelta, type CanvasInput, type Rect } from "./board-model"
import type { PromptUnit } from "./prompt-units"

const unit = (index: number, extra: Partial<PromptUnit> = {}): PromptUnit => ({
  id: `u${index}`, promptID: `u${index}`, prompt: `Prompt ${index}`, attachments: [], messageIDs: [`u${index}`, `a${index}`],
  status: "done", steps: 1, tools: 2, children: [], shells: [], recent: [], lastAssistantID: `a${index}`, ...extra,
})

const input = (units: readonly PromptUnit[], extra: Partial<CanvasInput> = {}): CanvasInput =>
  ({ units, tasks: [], changes: [], gates: [], olderHistory: false, ...extra })

const shell = { id: "sh", eventID: "shell:sh", messageID: "sh", command: "make", status: "exited", exit: 0 }

describe("Board exploration", () => {
  test("zoom changes the level of detail at the neighbouring zoom stops", () => {
    expect([0.5, 0.85, 1, 1.15, 1.3].map(boardDetail)).toEqual(["overview", "overview", "standard", "detail", "detail"])
  })

  test("filters resident groups reversibly without losing decisions or bridging hidden prompts", () => {
    const board = boardLayout(input([unit(1, { shells: [{ ...shell, exit: 1 }] }), unit(2), unit(3)], {
      changes: [{ placementMessageID: "a2", files: [{ path: "src/page.ts", additions: 1, deletions: 1 }] }],
      gates: [{ key: "live", kind: "question", title: "Question" }],
    }))
    const filtered = filterBoard(board, " FAILED ")
    expect(filtered.groups.map(group => group.id)).toEqual(["u1", "u3"])
    expect(filtered.links.some(link => link.tone === "chronology")).toBe(false)
    expect(boardNeighbor(filtered, "prompt:u1", "down")).toBe("prompt:u3")
    expect(filterBoard(board, "Page.ts").groups.map(group => group.id)).toEqual(["u2", "u3"])
    expect(filterBoard(board, "missing").groups.map(group => group.id)).toEqual(["u3"])
    expect(filterBoard(board, "")).toBe(board)
  })

  test("recorded neighbours exclude chronology, timestamp-only delegation and an unverified gate raiser", () => {
    const board = boardLayout(input([unit(1, { started: 1 }), unit(2, { started: 2, children: [{ sessionID: "named" }] })], {
      rootSessionID: "root", tasks: [{ sessionID: "timed", startedAt: 3 }],
      gates: [{ key: "q", kind: "question", title: "Question", sessionID: "outside" }],
    }))
    expect(boardRelations(board, new Set(["agent:u2"])).sheets).toEqual(new Set(["prompt:u2", "subagent:named"]))
    expect(boardRelations(board, new Set(["prompt:u2"])).sheets).toEqual(new Set(["agent:u2"]))
    expect(boardRelations(board, new Set(["gate:q"])).links.size).toBe(0)
    expect(board.groups[1]?.lanes.at(-1)?.sheets[0]?.id).toBe("gate:q")
  })

  test("paging an earlier delegation cannot transfer a selection to that earlier sheet", () => {
    const child = { children: [{ sessionID: "same" }] }
    const initial = boardLayout(input([unit(2, child)]))
    const paged = boardLayout(input([unit(1, child), unit(2, child)]))
    const key = boardSheetKey(initial.groups[0]!.lanes[1]!.sheets[1]!)
    expect(key).toBe(boardSheetKey(paged.groups[1]!.lanes[1]!.sheets[1]!))
    expect(key).not.toBe(boardSheetKey(paged.groups[0]!.lanes[1]!.sheets[1]!))
  })
})

describe("canvas composition", () => {
  test("lays the displayed unit out as role lanes: prompt, agents, artifacts, then the gate", () => {
    const canvas = boardLayout(input([unit(1, {
      children: [{ sessionID: "ses_child", agent: "zeus", description: "Write tests" }],
      shells: [shell],
    })], {
      tasks: [{ sessionID: "ses_child", state: "completed", modelLabel: "Model A" }],
      changes: [{ placementMessageID: "a1", files: [{ path: "a.ts", additions: 3, deletions: 1 }, { path: "b.ts", additions: 2, deletions: 0 }] }],
      gates: [{ key: "live:req", kind: "permission", title: "Permission · shell" }],
    }))
    expect(canvas.groups[0]!.lanes.map((lane) => [lane.id, lane.sheets.map((sheet) => sheet.kind)])).toEqual([
      ["prompt", ["prompt"]], ["agents", ["agent", "subagent"]], ["artifacts", ["diff", "shell"]], ["gate", ["gate"]],
    ])
    const diff = canvas.groups[0]!.lanes[2]!.sheets[0]!
    expect(diff.kind === "diff" && [diff.additions, diff.deletions, diff.files.length]).toEqual([5, 1, 2])
    const child = canvas.groups[0]!.lanes[1]!.sheets[1]!
    expect(child.kind === "subagent" && child.task).toEqual({ sessionID: "ses_child", agent: "zeus", description: "Write tests", state: "completed", modelLabel: "Model A" })
  })

  test("a unit cut off from its prompt still shows its prompt sheet without inventing text", () => {
    const canvas = boardLayout(input([unit(1, { promptID: undefined, prompt: undefined })]))
    const prompt = canvas.groups[0]!.lanes[0]!.sheets[0]!
    expect(prompt.kind === "prompt" && prompt.unit.prompt).toBeUndefined()
  })

  test("a unit with no Steps has no agent sheet and artifacts link from its prompt", () => {
    const canvas = boardLayout(input([unit(1, { steps: 0, shells: [shell] })]))
    expect(canvas.groups[0]!.lanes.map((lane) => lane.id)).toEqual(["prompt", "artifacts"])
    expect(canvas.links.map((link) => [link.from, link.to])).toEqual([["prompt:u1", "shell:u1"]])
  })

  test("caps subagents and says how many more exist", () => {
    const children = Array.from({ length: CANVAS.subagents + 2 }, (_, index) => ({ sessionID: `ses_${index}` }))
    const agents = boardLayout(input([unit(1, { children })])).groups[0]!.lanes[1]!.sheets
    expect(agents.filter((sheet) => sheet.kind === "subagent")).toHaveLength(CANVAS.subagents)
    const more = agents.at(-1)
    expect(more?.kind === "more" && more.count).toBe(2)
  })

  test("places pending gates only on the newest unit", () => {
    const gates = [{ key: "live:req", kind: "permission", title: "Permission · shell" }]
    const units = [unit(1), unit(2, { status: "running" })]
    expect(boardLayout(input(units, { gates })).groups.map(group => group.lanes.some(lane => lane.id === "gate"))).toEqual([false, true])
  })
})

describe("links", () => {
  test("marks only the working agents and their incoming wires, independent of their parent", () => {
    const children = [{ sessionID: "working" }, { sessionID: "waiting" }, { sessionID: "settled" }, { sessionID: "unreported" }]
    const tasks = [{ sessionID: "working", state: "running" }, { sessionID: "waiting", state: "waiting" }, { sessionID: "settled", state: "completed" }]
    const extra = { tasks, rootSessionID: "root" }
    const state = (status: PromptUnit["status"], gates: CanvasInput["gates"] = []) => {
      const board = boardLayout(input([unit(1, { status, children })], { ...extra, gates }))
      return {
        sheets: board.groups[0]?.lanes.find((lane) => lane.id === "agents")?.sheets,
        links: board.links.map(({ from, to, tone }) => [from, to, tone]),
      }
    }
    expect(state("running")).toMatchObject({
      sheets: [{ working: true }, { working: true }, { working: false }, { working: false }, { working: false }],
      links: [
        ["prompt:u1", "agent:u1", "working"],
        ["agent:u1", "subagent:working", "working"],
        ["agent:u1", "subagent:waiting", "structure"],
        ["agent:u1", "subagent:settled", "settled"],
        ["agent:u1", "subagent:unreported", "structure"],
      ],
    })
    expect(state("done").links.slice(0, 2)).toEqual([["prompt:u1", "agent:u1", "settled"], ["agent:u1", "subagent:working", "working"]])
    const childGate = { key: "child", kind: "question", title: "Question", sessionID: "working" }
    const rootGate = { key: "root", kind: "permission", title: "Permission", sessionID: "root" }
    expect(state("running", [childGate]).links.slice(0, 2)).toEqual([["prompt:u1", "agent:u1", "working"], ["agent:u1", "subagent:working", "structure"]])
    expect(state("running", [rootGate]).links.slice(0, 2)).toEqual([["prompt:u1", "agent:u1", "structure"], ["agent:u1", "subagent:working", "working"]])
    expect(state("running", [childGate, rootGate]).links.slice(-2)).toEqual([["gate:child", "subagent:working", "pending"], ["gate:root", "agent:u1", "pending"]])
  })

  test("join prompt to agent, agent to its subagents and artifacts, and the gate to whoever raised it", () => {
    const canvas = boardLayout(input([unit(1, { status: "running", children: [{ sessionID: "ses_c" }], shells: [{ ...shell, status: "running", exit: undefined }] })], {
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
    const canvas = boardLayout(input([unit(1, { children: [{ sessionID: "ses_c" }] })], { tasks: [{ sessionID: "ses_c", state: "completed" }] }))
    expect(canvas.links.map((link) => link.tone)).toEqual(["settled", "settled"])
  })

  test("wires come from measured sheets: right edge to left edge across lanes, and none for an unmeasured sheet", () => {
    const canvas = boardLayout(input([unit(1)]))
    const rects = new Map<string, Rect>([["prompt:u1", { x: 0, y: 0, width: 100, height: 60 }], ["agent:u1", { x: 160, y: 20, width: 100, height: 80 }]])
    const [wire] = canvasWires(canvas, rects)
    expect([wire?.start, wire?.end]).toEqual([{ x: 100, y: 30 }, { x: 160, y: 60 }])
    expect(canvasWires(canvas, new Map([["prompt:u1", { x: 0, y: 0, width: 100, height: 60 }]]))).toEqual([])
  })

  test("a pending wire runs from the raiser's right edge to the gate's header, flowing toward the gate", () => {
    const canvas = boardLayout(input([unit(1, { status: "running" })], { gates: [{ key: "k", kind: "permission", title: "Permission" }] }))
    const rects = new Map<string, Rect>([["agent:u1", { x: 200, y: 100, width: 100, height: 100 }], ["gate:k", { x: 400, y: 100, width: 100, height: 100 }], ["prompt:u1", { x: 0, y: 100, width: 100, height: 100 }]])
    const pending = canvasWires(canvas, rects).find((wire) => wire.tone === "pending")
    expect([pending?.start, pending?.end]).toEqual([{ x: 300, y: 140 }, { x: 400, y: 124 }])
  })
})

describe("timeline and keyboard", () => {
  test("arrow travel changes lane keeping the row and moves within a lane", () => {
    const canvas = boardLayout(input([unit(1, { children: [{ sessionID: "a" }, { sessionID: "b" }], shells: [shell] })]))
    expect(neighborSheet(canvas.groups[0]!, "prompt:u1", "right")).toBe("agent:u1")
    expect(neighborSheet(canvas.groups[0]!, "subagent:b", "right")).toBe("shell:u1")
    expect(neighborSheet(canvas.groups[0]!, "subagent:b", "left")).toBe("prompt:u1")
    expect(neighborSheet(canvas.groups[0]!, "agent:u1", "down")).toBe("subagent:a")
    expect(neighborSheet(canvas.groups[0]!, "prompt:u1", "left")).toBeUndefined()
    expect(neighborSheet(canvas.groups[0]!, "prompt:u1", "up")).toBeUndefined()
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

describe("continuous board", () => {
  const gates = [{ key: "live:req", kind: "permission", title: "Permission · shell" }]

  test("lays every resident unit out oldest first, each with its own lanes, and places gates once on the newest", () => {
    const board = boardLayout(input([unit(1), unit(2, { shells: [shell] }), unit(3, { status: "running" })], { gates }))
    expect(board.groups.map((group) => [group.id, group.latest])).toEqual([["u1", false], ["u2", false], ["u3", true]])
    expect(board.groups[1]!.lanes.map((lane) => lane.id)).toEqual(["prompt", "agents", "artifacts"])
    const gateSheets = board.groups.flatMap((group) => group.lanes.filter((lane) => lane.id === "gate").flatMap((lane) => lane.sheets.map((sheet) => sheet.id)))
    expect(gateSheets).toEqual(["gate:live:req"])
    expect(board.links.filter((link) => link.tone === "pending").map((link) => [link.from, link.to])).toEqual([["gate:live:req", "agent:u3"]])
    const ids = board.groups.flatMap((group) => group.lanes.flatMap((lane) => lane.sheets.map((sheet) => sheet.id)))
    expect(new Set(ids).size).toBe(ids.length)
  })

  test("joins each prompt to the next with a chronological link apart from the dependency links", () => {
    const board = boardLayout(input([unit(1), unit(2), unit(3)]))
    expect(board.links.filter((link) => link.tone === "chronology").map((link) => [link.from, link.to])).toEqual([["prompt:u1", "prompt:u2"], ["prompt:u2", "prompt:u3"]])
    expect(boardLayout(input([unit(1)])).links.some((link) => link.tone === "chronology")).toBe(false)
    expect(boardLayout(input([])).groups).toEqual([])
  })

  test("retains the older history affordance without numbering units", () => {
    expect(boardLayout(input([unit(1), unit(2)], { olderHistory: true })).groups[0]).not.toHaveProperty("ordinal")
    expect(boardLayout(input([unit(1), unit(2)], { olderHistory: true })).olderHistory).toBe(true)
  })

  test("gives a child Session resumed in a later unit its own sheet in that unit", () => {
    const board = boardLayout(input([unit(1, { children: [{ sessionID: "ses_c" }] }), unit(2, { children: [{ sessionID: "ses_c" }] })]))
    expect(board.groups.map((group) => group.lanes[1]!.sheets.map((sheet) => sheet.id))).toEqual([["agent:u1", "subagent:ses_c"], ["agent:u2", "subagent:u2:ses_c"]])
  })

  test("the same input lays out identically, so live updates keep every key", () => {
    const units = [unit(1), unit(2, { status: "running" })]
    expect(boardLayout(input(units, { gates }))).toEqual(boardLayout(input(units, { gates })))
  })

  test("a chronological wire drops straight down when nothing stands between the prompts and bends through the gutter otherwise", () => {
    const board = boardLayout(input([unit(1), unit(2)]))
    const clear = new Map<string, Rect>([["prompt:u1", { x: 0, y: 0, width: 200, height: 100 }], ["prompt:u2", { x: 0, y: 300, width: 200, height: 100 }], ["agent:u1", { x: 260, y: 0, width: 200, height: 260 }]])
    const straight = canvasWires(board, clear).find((wire) => wire.tone === "chronology")!
    expect([straight.start, straight.end, straight.path]).toEqual([{ x: 100, y: 100 }, { x: 100, y: 300 }, "M 100 100 L 100 300"])
    const stacked = new Map<string, Rect>([...clear, ["agent:u1", { x: 0, y: 120, width: 200, height: 150 }]])
    const bent = canvasWires(board, stacked, 16).find((wire) => wire.tone === "chronology")!
    expect([bent.start, bent.end, bent.path]).toEqual([{ x: 0, y: 40 }, { x: 0, y: 340 }, "M 0 40 C -16 40, -16 340, 0 340"])
    expect(canvasWires(board, new Map([["prompt:u1", clear.get("prompt:u1")!]])).some((wire) => wire.tone === "chronology")).toBe(false)
  })

  test("retains active and newly settled pre-compaction subagents when the launch tool is outside the resident window", () => {
    const compacted = unit(1, { promptID: undefined, prompt: undefined, status: "running", started: 2_000 })
    const tasks = [
      { sessionID: "ses_r1", agent: "zeus", description: "Worker 1", state: "running", startedAt: 400, updatedAt: 500 },
      { sessionID: "ses_r2", agent: "occam", description: "Worker 2", state: "waiting", startedAt: 410, updatedAt: 510 },
      { sessionID: "ses_done_after", agent: "zeus", description: "Settled after", state: "completed", startedAt: 420, updatedAt: 2_200 },
      { sessionID: "ses_old", agent: "zeus", description: "Old", state: "completed", startedAt: 100, updatedAt: 200 },
    ]
    const gates = [{ key: "q1", kind: "question", title: "Subagent question", sessionID: "ses_r2" }]
    const board = boardLayout(input([compacted], { tasks, gates }))
    const agents = board.groups[0]!.lanes.find((lane) => lane.id === "agents")!.sheets
    const subagents = agents.flatMap((sheet) => sheet.kind === "subagent" ? [sheet.task.sessionID] : [])
    expect(subagents).toEqual(["ses_r1", "ses_r2", "ses_done_after"])
    expect(board.links).toContainEqual({ id: "link:gate:q1->subagent:ses_r2", from: "gate:q1", to: "subagent:ses_r2", tone: "pending" })
  })

  test("arrow travel continues from one unit's lane into the neighbouring unit", () => {
    const board = boardLayout(input([unit(1, { children: [{ sessionID: "a" }] }), unit(2)]))
    expect(boardNeighbor(board, "subagent:a", "down")).toBe("agent:u2")
    expect(boardNeighbor(board, "agent:u2", "up")).toBe("subagent:a")
    expect(boardNeighbor(board, "prompt:u1", "down")).toBe("prompt:u2")
    expect(boardNeighbor(board, "prompt:u1", "up")).toBeUndefined()
    expect(boardNeighbor(board, "prompt:u2", "right")).toBe("agent:u2")
    expect(boardNeighbor(board, "missing", "down")).toBeUndefined()
  })
})

test("Board exploration matches visible model and command fallbacks without searching hidden arguments", () => {
  const board = boardLayout(input([
    unit(1, { model: "Atlas" }), unit(2, { shells: [{ ...shell, command: undefined }] }),
    unit(3, { shells: [{ ...shell, command: "bun test not-in-preview" }] }),
  ]))
  expect(filterBoard(board, "atlas").groups.map(group => group.id)).toEqual(["u1"])
  expect(filterBoard(board, "command not recorded").groups.map(group => group.id)).toEqual(["u2"])
  expect(filterBoard(board, "not-in-preview").groups).toHaveLength(0)
})

describe("Board captured changes (W174)", () => {
  const changes = [
    { placementMessageID: "a1", files: [
      { path: "src/page.ts", additions: 1, deletions: 1 },
      { path: "/repo/src/list.ts", additions: 2, deletions: 0 },
      { path: "/Users/me/.ycoding/data/tasks/ses_1/ledger.md", additions: 9, deletions: 3 },
      { path: "../scratch/notes.md", additions: 1, deletions: 0 },
      { path: "/repository/elsewhere.ts", additions: 1, deletions: 0 },
    ] },
    { placementMessageID: "a2", files: [{ path: "/tmp/scratch.txt", additions: 4, deletions: 0 }] },
  ]

  test("lists only files inside the Session directory and draws no Diff sheet when none remain", () => {
    const kept = sessionChanges(changes, "/repo")
    expect(kept).toEqual([{ placementMessageID: "a1", files: [{ path: "src/page.ts", additions: 1, deletions: 1 }, { path: "/repo/src/list.ts", additions: 2, deletions: 0 }] }])
    const board = boardLayout(input([unit(1), unit(2)], { changes: kept }))
    const diffs = board.groups.flatMap(group => group.lanes.flatMap(lane => lane.sheets)).filter(sheet => sheet.kind === "diff")
    expect(diffs.map(sheet => sheet.kind === "diff" ? [sheet.unitID, sheet.files.length, sheet.additions, sheet.deletions] : [])).toEqual([["u1", 2, 3, 1]])
  })

  test("a trailing slash on the directory and an unknown directory keep in-repository paths only", () => {
    expect(sessionChanges(changes, "/repo/")[0]?.files.map(file => file.path)).toEqual(["src/page.ts", "/repo/src/list.ts"])
    expect(sessionChanges(changes, undefined)[0]?.files.map(file => file.path)).toEqual(["src/page.ts"])
  })
})
