import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { anchorAt, nudgePill, pillSize, placePill, readAnchor, writeAnchor } from "./interaction-control-pill"

const wide = { width: 1280, height: 800 }

test("the pill is 302 by 46 compact and 444 by 110 open, narrowed to keep a 16px gutter", () => {
  expect(pillSize(false, wide)).toEqual({ width: 302, height: 46 })
  expect(pillSize(true, wide)).toEqual({ width: 444, height: 110 })
  expect(pillSize(true, { width: 360, height: 640 })).toEqual({ width: 328, height: 110 })
})

test("with no saved position the pill sits top centre, 16px from the top", () => {
  expect(placePill(undefined, wide, false)).toEqual({ left: 640, top: 16 })
  expect(placePill(undefined, wide, true)).toEqual({ left: 640, top: 16 })
})

test("a saved position is clamped inside the viewport so a smaller window never hides the pill", () => {
  expect(placePill({ x: 0, y: 0 }, wide, true)).toEqual({ left: 234, top: 7 })
  expect(placePill({ x: 1, y: 1 }, wide, false)).toEqual({ left: 1117, top: 745 })
  expect(placePill(anchorAt(1200, 700, wide), { width: 600, height: 400 }, true)).toEqual({ left: 366, top: 281 })
})

test("the idle pill follows the wide 815px boundary and clamps to its measured content and workspace", () => {
  const workspace = { top: 30, bottom: 699, width: 302, height: 46 }
  expect(placePill(undefined, wide, false, workspace)).toEqual({ left: 640, top: 48 })
  expect(placePill(undefined, { width: 815, height: 816 }, false, workspace)).toEqual({ left: 407.5, top: 81 })
  expect(placePill(undefined, { width: 816, height: 816 }, false, workspace)).toEqual({ left: 408, top: 48 })
  const narrow = { ...workspace, top: 217, width: 395, height: 88 }
  expect(placePill(undefined, wide, false, narrow)).toEqual({ left: 640, top: 217 })
  expect(placePill({ x: 0, y: 1 }, wide, false, narrow)).toEqual({ left: 209.5, top: 611 })
  const moved = nudgePill(undefined, "ArrowDown", wide, false, narrow)
  expect(placePill(moved, wide, false, narrow).top).toBeCloseTo(233)
  expect(nudgePill(moved, "Home", wide, false, narrow)).toBeUndefined()
  const docked = { top: 287, bottom: 770, width: 302, height: 46 }
  expect(placePill(undefined, { width: 950, height: 816 }, false, docked)).toEqual({ left: 475, top: 287 })
  expect(placePill({ x: 1, y: 0 }, { width: 950, height: 816 }, false, docked)).toEqual({ left: 787, top: 287 })
  const docked1363 = { top: 252, bottom: 890, width: 302, height: 46 }
  expect(placePill(undefined, { width: 1363, height: 936 }, false, docked1363)).toEqual({ left: 681.5, top: 252 })
  const tight = { top: 301, bottom: 674, width: 453, height: 46 }
  expect(placePill({ x: 1, y: 0 }, { width: 816, height: 720 }, false, tight)).toEqual({ left: 577.5, top: 301 })
})

test("idle placement keeps the companion handle clear at measured dock boundaries", () => {
  const pill = { top: 287, bottom: 770, width: 302, height: 46, right: 592 }
  const viewport = { width: 950, height: 816 }
  expect(placePill(undefined, viewport, false, pill)).toEqual({ left: 433, top: 287 })
  expect(placePill(undefined, { ...viewport, width: 815 }, false, { ...pill, right: 457 }).left).toBe(298)
  expect(placePill(undefined, { ...viewport, width: 1363 }, false, { ...pill, right: 1005 }).left).toBe(681.5)
  expect(placePill(undefined, viewport, false, { ...pill, left: 358, right: 950 }).left).toBe(517)
  const tight = { top: 444, bottom: 482, width: 438, height: 38, right: 458 }
  expect(placePill({ x: 1, y: 1 }, { width: 816, height: 720 }, false, tight)).toEqual({ left: 231, top: 444 })
})

test("Shift+Alt arrows move the pill by 16px inside the clamp and Home returns to top centre", () => {
  const moved = nudgePill(undefined, "ArrowDown", wide, false)
  expect(placePill(moved, wide, false).top).toBeCloseTo(32)
  const edge = nudgePill({ x: 0, y: 0 }, "ArrowUp", wide, true)
  expect(placePill(edge, wide, true).top).toBeCloseTo(7)
  expect(nudgePill(moved, "Home", wide, false)).toBeUndefined()
  expect(nudgePill(moved, "Enter", wide, false)).toBe(moved)
})

test("a saved anchor is read only when both coordinates are finite and normalised", () => {
  const store = (value: string | null) => ({ getItem: () => value, setItem: () => {}, removeItem: () => {} })
  expect(readAnchor(store('{"x":0.25,"y":0.5}'), "key")).toEqual({ x: 0.25, y: 0.5 })
  for (const bad of ['{"x":2,"y":0.5}', '{"x":"a","y":0}', "nope", "null", null]) expect(readAnchor(store(bad), "key")).toBeUndefined()
  expect(readAnchor(undefined, "key")).toBeUndefined()
})

test("a blocked store reports that the position will not persist and a reset removes it", () => {
  const calls: string[] = []
  const store = { getItem: () => null, setItem: (key: string) => { calls.push(`set ${key}`) }, removeItem: (key: string) => { calls.push(`remove ${key}`) } }
  expect(writeAnchor(store, "key", { x: 0.1, y: 0.2 })).toBe(true)
  expect(writeAnchor(store, "key", undefined)).toBe(true)
  expect(calls).toEqual(["set key", "remove key"])
  expect(writeAnchor({ ...store, setItem: () => { throw new Error("blocked") } }, "key", { x: 0, y: 0 })).toBe(false)
})

const reducedMotion = "@media (prefers-reduced-motion: reduce)"
const orbit = '.interaction-control--floating[data-open="true"] :is(.interaction-pill__rim, .interaction-pill__radiance)::before'

test("the pill stylesheet carries the approved size, radius, rim width, orbit, bloom and expansion timing", async () => {
  const sheet = await readStylesheet("../remote/ui/interaction-control.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".interaction-control--floating")).toMatchObject({ position: "fixed", width: "var(--pill-width)", height: "46px", "border-radius": "24px", "--pill-ease": "var(--yc-dur-pill-expand) var(--yc-ease-pill-expand)", "--pill-width": "min(302px, calc(100vw - 32px))" })
  expect(base(".interaction-control--floating").transition).toContain("var(--pill-ease)")
  expect(base('.interaction-control--floating[data-open="true"]')).toMatchObject({ height: "110px", "border-radius": "31px", "--pill-width": "min(444px, calc(100vw - 32px))" })
  expect(base('.interaction-control--floating[data-open="true"] .interaction-pill__skin').inset).toBe("1.85px")
  expect(base('.interaction-control--floating[data-open="true"] .interaction-pill__body')).toMatchObject({ "grid-template-rows": "auto auto minmax(auto, 1fr)", overflow: "clip" })
  expect(base(orbit).animation).toBe("interaction-pill-orbit var(--yc-dur-pill-orbit) var(--yc-ease-linear) infinite")
  expect(base('.interaction-control--floating[data-open="true"] .interaction-pill__radiance').animation).toBe("interaction-pill-bloom var(--yc-dur-breathe) ease-in-out infinite alternate")
})

test("a paused pill stops the orbit and dims the rim and bloom without moving", async () => {
  const sheet = await readStylesheet("../remote/ui/interaction-control.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base('.interaction-control--floating[data-paused="true"] :is(.interaction-pill__rim, .interaction-pill__radiance)::before')["animation-play-state"]).toBe("paused")
  expect(base('.interaction-control--floating[data-paused="true"] .interaction-pill__radiance')).toMatchObject({ opacity: ".28", animation: "none" })
})

test("reduced motion removes the orbit, the bloom and the spatial transitions", async () => {
  const sheet = await readStylesheet("../remote/ui/interaction-control.css")
  const reduced = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.includes(reducedMotion))
  expect(reduced(orbit).animation).toBe("none")
  expect(reduced('.interaction-control--floating[data-open="true"] .interaction-pill__radiance').animation).toBe("none")
  expect(reduced(":is(.interaction-control--floating, .interaction-pill__skin, .interaction-pill__rim, .interaction-pill__radiance)").transition).toBe("opacity var(--yc-dur-quick)")
})

test("the pill motion tokens carry the approved 430ms expansion, 4.4s orbit and curve", async () => {
  const tokens = declarationsWhere(await readStylesheet("tokens.css"), (rule) => rule.header === ":root" && rule.conditions.length === 0)
  expect(tokens).toMatchObject({ "--yc-dur-pill-expand": "430ms", "--yc-dur-pill-orbit": "4400ms", "--yc-ease-pill-expand": "cubic-bezier(0.22, 0.85, 0.25, 1)" })
})

test("the floating pill takes its grab, grabbing and dock cursors from the shared foundation", async () => {
  const foundation = await readStylesheet("base.css")
  const base = (header: string) => declarationsWhere(foundation, (rule) => rule.header === header && rule.conditions.length === 0).cursor
  expect(base(".interaction-control--floating")).toBe("var(--yc-cursor-pan)")
  expect(base('.interaction-control--floating[data-moving="true"]')).toBe("var(--yc-cursor-panning)")
  expect(base(".interaction-control--floating .interaction-pill__dock")).toBe("var(--yc-cursor-surface)")
})

test("the pill defines blocked and drawing toolbar styles for screens 43 and 48", async () => {
  const sheet = await readStylesheet("../remote/ui/interaction-control.css")
  const blocked = declarationsWhere(sheet, (rule) => rule.header === '.interaction-control--floating[data-blocked="true"]' && rule.conditions.length === 0)
  expect(blocked.background).toBeDefined()
  const tools = declarationsWhere(sheet, (rule) => rule.header === ".interaction-draw-tools" && rule.conditions.length === 0)
  expect(tools.position).toBe("fixed")
  expect(tools["border-radius"]).toBe("25px")
  const sendOrMic = declarationsWhere(sheet, (rule) => rule.header === '.interaction-control--floating[data-open="true"] :is(.interaction-control__send, .interaction-control__mic)' && rule.conditions.length === 0)
  expect(sendOrMic["grid-area"]).toBe("3 / 6")
  const screenInk = declarationsWhere(sheet, (rule) => rule.header === ".interaction-control__screen-ink" && rule.conditions.length === 0)
  expect(screenInk["pointer-events"]).toBe("none")
  const screenInkOn = declarationsWhere(sheet, (rule) => rule.header === '.interaction-control__screen-ink[data-pen="true"]' && rule.conditions.length === 0)
  expect(screenInkOn["pointer-events"]).toBe("auto")
})
