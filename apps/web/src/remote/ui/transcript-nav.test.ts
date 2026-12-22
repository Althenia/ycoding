import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { estimateRowHeight, isProgrammaticScrollEcho, nextRestoreSettle, rowKey } from "./transcript-nav"
import { folioSummary, followState, navigationTargets, pillClearance, promptPreview, promptTicks, promptsInView, sameSet } from "./transcript-rail"

test("Atelier Focus map gains a quiet sheet edge and emphasizes the current prompt without recoloring it on hover", async () => {
  const sheet = await readStylesheet("../remote/ui/transcript-nav.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  const focus = base(".transcript-navigation__rail:focus-within")
  expect(focus.border).toBe("var(--yc-border-width) solid var(--yc-line-divider)")
  const hover = sheet.rules.filter((rule) => rule.header === ".transcript-navigation__rail:hover" && rule.conditions.includes("@media (hover: hover)"))
  expect(hover.find((rule) => rule.conditions.length === 1)?.declarations).toEqual(focus)
  expect(hover.find((rule) => rule.conditions.includes("@media (forced-colors: active)"))?.declarations.border).toBe("1px solid CanvasText")
  expect(sheet.rules.filter((rule) => rule.header.includes(":hover")).every((rule) => rule.conditions.includes("@media (hover: hover)"))).toBe(true)
  expect(base(".transcript-navigation__tick--visible")).toMatchObject({ color: "var(--yc-accent-ink)", "font-weight": "var(--yc-weight-semibold)" })
  expect(sheet.rules.find((rule) => rule.header === ".transcript-navigation__tick:hover")?.declarations.color).toBeUndefined()
})

test("follows only near the end, yields to user scroll, and resets for another Session", () => {
  expect(followState(true, { kind: "scroll", distance: 48 })).toBe(true)
  expect(followState(true, { kind: "scroll", distance: 49 })).toBe(false)
  expect(followState(false, { kind: "content", distance: 0 })).toBe(false)
  expect(followState(false, { kind: "scroll", distance: 20 })).toBe(false)
  expect(followState(false, { kind: "scroll", distance: 1 })).toBe(true)
  expect(followState(false, { kind: "jump", distance: 400 })).toBe(true)
  expect(followState(false, { kind: "session", distance: 400 })).toBe(true)
  expect(followState(true, { kind: "top", distance: 0 })).toBe(false)
  expect(navigationTargets(0, true)).toEqual({ top: false, bottom: false })
  expect(navigationTargets(0, false)).toEqual({ top: false, bottom: true })
  expect(navigationTargets(100, false)).toEqual({ top: true, bottom: true })
  expect(navigationTargets(100, true)).toEqual({ top: true, bottom: false })
})

test("bounds prompt previews and normalizes line breaks for the rail", () => {
  expect(promptPreview("First line\nSecond line")).toBe("First line Second line")
  expect(promptPreview("  A ".repeat(30)).length).toBeLessThanOrEqual(90)
})

test("uses a grid item for cross-browser user-bubble end alignment", async () => {
  expect(await Bun.file(new URL("./transcript-nav.css", import.meta.url)).text()).toMatch(/\.transcript-navigation__item\s*\{[^}]*display:\s*grid/)
})

test("keys a compaction row by its job so the row keeps its identity when the message ID appears", () => {
  expect(rowKey({ kind: "compaction", id: "msg_compact", jobID: "cmp_1", status: "completed", created: 1 })).toBe("cmp_1")
  expect(rowKey({ kind: "compaction", id: "cmp_live", jobID: "", status: "running", created: 1 })).toBe("cmp_live")
  expect(rowKey({ kind: "user", id: "msg_1", text: "", state: "consumed", created: 1 })).toBe("msg_1")
})

test("estimates rows so the compaction divider keeps its reserved height before measurement", () => {
  expect(estimateRowHeight({ kind: "compaction", id: "cmp_live", jobID: "cmp_live", status: "running", created: 1 })).toBeGreaterThanOrEqual(196)
  expect(estimateRowHeight(undefined)).toBeGreaterThan(0)
})

test("reserves a Focus row's spacing for unmeasured prompt and reply rows", () => {
  expect(estimateRowHeight({ kind: "user", id: "u", text: "", state: "consumed", created: 1 })).toBeGreaterThanOrEqual(144)
  expect(estimateRowHeight({ kind: "assistant", id: "a", parts: [], created: 1 })).toBeGreaterThanOrEqual(192)
})

test("ticks only user prompts, in order, each holding the events up to the next prompt", () => {
  const rows = [{ id: "z", kind: "tool", text: "orphan" }, { id: "a", kind: "user", text: "first" }, { id: "b", kind: "tool", text: "done" }, { id: "c", kind: "compaction", text: "" }, { id: "e", kind: "tool", text: "failed" }, { id: "d", kind: "user", text: "second" }, { id: "f", kind: "tool", text: "running" }]
  const pick = (row: (typeof rows)[number]) => row.kind === "user" ? { id: row.id, text: row.text } : undefined
  const events = (row: (typeof rows)[number]) => row.kind === "tool" ? [row.text === "done" ? "done" as const : row.text === "failed" ? "failed" as const : "running" as const] : []
  expect(promptTicks(rows, pick, events)).toEqual([{ id: "a", text: "first", dots: ["done", "failed"] }, { id: "d", text: "second", dots: ["running"] }])
  expect(promptTicks([], pick, events)).toEqual([])
  expect(promptTicks(rows.filter((row) => row.kind !== "user"), pick, events)).toEqual([])
})

test("reply tokens retain the whole prompt rail and a tool transition changes only its own tick", () => {
  type Row = { readonly id: string; readonly prompt?: string; readonly status?: string; readonly text?: string }
  const rows: readonly Row[] = [{ id: "u1", prompt: "First" }, { id: "u2", prompt: "Next" }, { id: "tool", status: "running" }, { id: "reply", text: "One" }]
  const pick = (row: Row) => row.prompt ? { id: row.id, text: row.prompt } : undefined
  const events = (row: Row) => row.status === "running" ? ["running" as const] : row.status === "done" ? ["done" as const] : []
  const before = promptTicks(rows, pick, events)
  const changed = rows.map((row) => row.id === "reply" ? { ...row, text: "One two" } : row)
  const streamed = promptTicks(changed, pick, events, before)
  expect(streamed).toBe(before)
  const finished = promptTicks(changed.map((row) => row.id === "tool" ? { ...row, status: "done" } : row), pick, events, streamed)
  expect(finished[0]).toBe(before[0])
  expect(finished[1]).toEqual({ id: "u2", text: "Next", dots: ["done"] })
})

test("a folio summary counts running, failed and done events", () => {
  expect(folioSummary(["done", "failed", "done", "running"])).toBe("1 running · 1 failed · 2 done")
  expect(folioSummary([])).toBe("")
})

test("marks as active exactly the prompts that intersect the scroll viewport", () => {
  const viewport = { top: 100, bottom: 500 }
  const prompts = [{ id: "above", top: 0, bottom: 100 }, { id: "clipTop", top: 50, bottom: 101 }, { id: "inside", top: 200, bottom: 260 }, { id: "clipBottom", top: 499, bottom: 700 }, { id: "below", top: 500, bottom: 560 }]
  expect([...promptsInView(viewport, prompts)]).toEqual(["clipTop", "inside", "clipBottom"])
  expect(promptsInView(viewport, []).size).toBe(0)
  expect(sameSet(new Set(["a", "b"]), new Set(["b", "a"]))).toBe(true)
  expect(sameSet(new Set(["a"]), new Set(["a", "b"]))).toBe(false)
  expect(sameSet(new Set(["a", "c"]), new Set(["a", "b"]))).toBe(false)
})

test("shows the jump pill only when the transcript is scrolled or not following, and hides it when everything fits", () => {
  expect(navigationTargets(8, true)).toEqual({ top: false, bottom: false })
  expect(navigationTargets(9, true)).toEqual({ top: true, bottom: false })
  expect(navigationTargets(0, false)).toEqual({ top: false, bottom: true })
  let following = true
  for (const distance of [0, 48, 49, 20, 2, 1]) {
    following = followState(following, { kind: "scroll", distance })
  }
  expect(following).toBe(true)
  following = followState(true, { kind: "scroll", distance: 49 })
  expect(following).toBe(false)
  expect(followState(following, { kind: "scroll", distance: 48 })).toBe(false)
  expect(followState(following, { kind: "scroll", distance: 1 })).toBe(true)
})

test("lifts the jump pill above the nearest overlapping control and leaves it in place otherwise", () => {
  const pill = { left: 700, width: 80, bottom: 500, height: 44, gap: 8 }
  expect(pillClearance(pill, [])).toBe(0)
  expect(pillClearance(pill, [{ left: 0, right: 600, top: 480, bottom: 520 }])).toBe(0)
  expect(pillClearance(pill, [{ left: 650, right: 720, top: 480, bottom: 520 }])).toBe(28)
  expect(pillClearance(pill, [{ left: 650, right: 720, top: 600, bottom: 640 }])).toBe(0)
})

test("nextRestoreSettle writes when drift exceeds 1px, waits for two settled frames, and stops at the frame budget", () => {
  expect(nextRestoreSettle({ drift: 76, stable: 1, frames: 8 })).toEqual({ write: true, stable: 0, done: false })
  expect(nextRestoreSettle({ drift: 0.5, stable: 0, frames: 7 })).toEqual({ write: false, stable: 1, done: false })
  expect(nextRestoreSettle({ drift: -1, stable: 1, frames: 6 })).toEqual({ write: false, stable: 2, done: true })
  expect(nextRestoreSettle({ drift: 76, stable: 0, frames: 1 })).toEqual({ write: true, stable: 0, done: true })
})

test("isProgrammaticScrollEcho ignores delayed native scroll events at the restored offset so clamped restores stay unpinned", () => {
  expect(isProgrammaticScrollEcho(724, 724)).toBe(true)
  expect(isProgrammaticScrollEcho(724.4, 724)).toBe(true)
  expect(isProgrammaticScrollEcho(725, 724)).toBe(false)
  expect(isProgrammaticScrollEcho(724, undefined)).toBe(false)
})
