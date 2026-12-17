import { expect, test } from "bun:test"
import { clampDock, clampRect, defaultWorkbench, dropTarget, migrateReadingPanels, placePanel, readWorkbench, resizeRect, workbenchKey } from "./workbench-layout"

const bounds = { width: 1200, height: 800 }

test("preferences are scoped to the signed-in profile and workbench", () => {
  expect(workbenchKey("usr_a", "dev_1")).toBe("ycoding.workbench:usr_a:dev_1")
  expect(workbenchKey(undefined, "dev_1")).toBe("ycoding.workbench:local:dev_1")
})

test("a versioned entry round-trips and corrupt or unknown entries fall back to the default layout", () => {
  const layout = { ...defaultWorkbench(), wide: { ...defaultWorkbench().wide, sessions: { ...defaultWorkbench().wide.sessions, mode: "floating" as const, floating: { x: 10, y: 20, width: 300, height: 400 }, tab: "Context" } } }
  expect(readWorkbench(JSON.stringify(layout))).toEqual(layout)
  expect(readWorkbench("{bad")).toEqual(defaultWorkbench())
  expect(readWorkbench(JSON.stringify({ version: 2, wide: {} }))).toEqual(defaultWorkbench())
  expect(readWorkbench(JSON.stringify({ ...layout, wide: { sessions: { mode: "floating" } } }))?.wide.sessions.mode).toBe("docked")
  expect(readWorkbench(JSON.stringify({ ...layout, compact: { sessions: { height: 7 } } }))?.compact.sessions.height).toBe(1)
  expect(readWorkbench(undefined)).toBeUndefined()
})

test("the session-only panel intent migrates for its own wide workbench only", () => {
  const legacy = (device: string, intent: string, phone = false) => `${JSON.stringify([device, "ses_a", "focus", phone])}:${intent}`
  const both = migrateReadingPanels(legacy("dev_1", "both"), "dev_1")
  expect([both.wide.sessions.open, both.wide.changes.open]).toEqual([{ focus: true }, { focus: true }])
  expect(migrateReadingPanels(legacy("dev_1", "right"), "dev_1").wide.sessions.open).toEqual({ focus: false })
  expect(migrateReadingPanels(legacy("dev_2", "both"), "dev_1")).toEqual(defaultWorkbench())
  expect(migrateReadingPanels(legacy("dev_1", "both", true), "dev_1")).toEqual(defaultWorkbench())
  expect(migrateReadingPanels("garbage", "dev_1")).toEqual(defaultWorkbench())
})

test("drop targets, floating rectangles and dock sizes stay inside the workbench", () => {
  expect([dropTarget({ x: 10, y: 400 }, bounds), dropTarget({ x: 1190, y: 400 }, bounds), dropTarget({ x: 600, y: 790 }, bounds), dropTarget({ x: 600, y: 400 }, bounds)]).toEqual(["left", "right", "bottom", "float"])
  expect(clampRect({ x: 1100, y: -40, width: 400, height: 2000 }, bounds)).toEqual({ x: 800, y: 0, width: 400, height: 800 })
  expect(clampRect({ x: 0, y: 0, width: 400, height: 300 }, { width: 200, height: 100 })).toEqual({ x: 0, y: 0, width: 200, height: 100 })
  expect([clampDock(50, "left", bounds), clampDock(5000, "right", bounds), clampDock(5000, "bottom", bounds)]).toEqual([240, 960, 680])
})

test("each edge and corner resizes the floating rectangle from its own side", () => {
  const rect = { x: 100, y: 100, width: 400, height: 300 }
  expect(resizeRect(rect, "e", 40, 0, bounds)).toEqual({ ...rect, width: 440 })
  expect(resizeRect(rect, "w", -30, 0, bounds)).toEqual({ ...rect, x: 70, width: 430 })
  expect(resizeRect(rect, "n", 0, 20, bounds)).toEqual({ ...rect, y: 120, height: 280 })
  expect(resizeRect(rect, "s", 0, -20, bounds)).toEqual({ ...rect, height: 280 })
  expect(resizeRect(rect, "nw", 500, 500, bounds)).toEqual({ x: 260, y: 240, width: 240, height: 160 })
  expect(resizeRect(rect, "se", 2000, 2000, bounds)).toEqual({ ...rect, width: 1100, height: 700 })
})

test("placing a panel docks it or floats it within bounds and leaves expansion", () => {
  const panel = { ...defaultWorkbench().wide.changes, expanded: true }
  expect(placePanel(panel, "bottom", { x: 0, y: 0, width: 1, height: 1 }, bounds)).toMatchObject({ mode: "docked", edge: "bottom", expanded: false })
  expect(placePanel(panel, "float", { x: 1100, y: 700, width: 300, height: 300 }, bounds)).toMatchObject({ mode: "floating", floating: { x: 900, y: 500, width: 300, height: 300 } })
})

test("the Session companion is a workbench panel docked right by default and a saved layout without it still loads (W173)", () => {
  expect(defaultWorkbench().wide.companion).toEqual({ open: {}, collapsed: false, expanded: false, mode: "docked", edge: "right", sizes: {} })
  const legacy = { version: 1, wide: { sessions: defaultWorkbench().wide.sessions, changes: defaultWorkbench().wide.changes }, compact: defaultWorkbench().compact }
  expect(readWorkbench(JSON.stringify(legacy))?.wide.companion).toEqual(defaultWorkbench().wide.companion)
  const floating = { ...defaultWorkbench(), wide: { ...defaultWorkbench().wide, companion: placePanel(defaultWorkbench().wide.companion, "float", { x: 40, y: 30, width: 380, height: 500 }, bounds) } }
  expect(readWorkbench(JSON.stringify(floating))?.wide.companion).toMatchObject({ mode: "floating", floating: { x: 40, y: 30, width: 380, height: 500 } })
})
