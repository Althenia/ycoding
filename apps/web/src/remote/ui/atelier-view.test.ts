import { expect, test } from "bun:test"
import { createRoot, createSignal } from "solid-js"
import { ATELIER_VIEW_KEY, atelierShortcut, atelierTabTarget, createAtelierView, runAtelierShortcut } from "./atelier-view"

const memory = (initial: Record<string, string> = {}) => {
  const values = new Map(Object.entries(initial))
  return { getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => void values.set(key, value), removeItem: (key: string) => void values.delete(key), values }
}

test("without a stored choice wide screens open the Board and phones open Focus, following the layout", () => createRoot((dispose) => {
  const [phone, setPhone] = createSignal(false)
  const view = createAtelierView(phone, memory())
  expect(view.view()).toBe("board")
  setPhone(true)
  expect(view.view()).toBe("focus")
  dispose()
}))

test("a newly created Session starts in Focus without replacing the stored preference", () => createRoot((dispose) => {
  const storage = memory({ [ATELIER_VIEW_KEY]: "timeline" })
  const [session, setSession] = createSignal("old")
  const left: string[] = []
  const store = createAtelierView(() => false, storage, (from) => left.push(from), session)
  expect(store.view()).toBe("timeline")
  setSession("created")
  store.focusCreated("created")
  expect(store.view()).toBe("focus")
  expect(storage.getItem(ATELIER_VIEW_KEY)).toBe("timeline")
  setSession("old")
  expect(store.view()).toBe("timeline")
  setSession("another")
  store.focusCreated("another")
  store.set("board")
  expect(left).toEqual(["focus"])
  expect(store.view()).toBe("board")
  expect(storage.getItem(ATELIER_VIEW_KEY)).toBe("board")
  dispose()
}))

test("a chosen view is stored per browser and wins at every width", () => createRoot((dispose) => {
  const storage = memory()
  const [phone, setPhone] = createSignal(false)
  createAtelierView(phone, storage).set("timeline")
  expect(storage.values.get(ATELIER_VIEW_KEY)).toBe("timeline")
  const restored = createAtelierView(phone, storage)
  expect(restored.view()).toBe("timeline")
  setPhone(true)
  expect(restored.view()).toBe("timeline")
  dispose()
}))

test("an unknown stored value falls back to the width default", () => createRoot((dispose) => {
  expect(createAtelierView(() => true, memory({ [ATELIER_VIEW_KEY]: "office" })).view()).toBe("focus")
  dispose()
}))

const key = (init: Partial<Parameters<typeof atelierShortcut>[0]>) => ({ code: "", altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, isComposing: false, ...init })
const arrow = (name: string, init: Partial<Parameters<typeof atelierTabTarget>[0]> = {}) => ({ key: name, altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, ...init })

test("tab navigation keys wrap through Board, Focus and Timeline and Home/End jump to the ends", () => {
  expect(atelierTabTarget(arrow("ArrowRight"), "board")).toBe("focus")
  expect(atelierTabTarget(arrow("ArrowRight"), "timeline")).toBe("board")
  expect(atelierTabTarget(arrow("ArrowLeft"), "board")).toBe("timeline")
  expect(atelierTabTarget(arrow("Home"), "timeline")).toBe("board")
  expect(atelierTabTarget(arrow("End"), "board")).toBe("timeline")
  expect(atelierTabTarget(arrow("ArrowDown"), "board")).toBeUndefined()
  expect(atelierTabTarget(arrow("ArrowLeft", { altKey: true }), "focus")).toBeUndefined()
})

test("Alt+1/2/3 select a view and Alt+] and Alt+[ step, by physical key", () => {
  expect(atelierShortcut(key({ altKey: true, code: "Digit1" }))).toEqual({ kind: "select", view: "board" })
  expect(atelierShortcut(key({ altKey: true, code: "Digit2" }))).toEqual({ kind: "select", view: "focus" })
  expect(atelierShortcut(key({ altKey: true, code: "Digit3" }))).toEqual({ kind: "select", view: "timeline" })
  expect(atelierShortcut(key({ altKey: true, code: "BracketRight" }))).toEqual({ kind: "step", step: 1 })
  expect(atelierShortcut(key({ altKey: true, code: "BracketLeft" }))).toEqual({ kind: "step", step: -1 })
})

test("other chords are not Atelier shortcuts", () => {
  expect(atelierShortcut(key({ code: "Digit1" }))).toBeUndefined()
  expect(atelierShortcut(key({ altKey: true, ctrlKey: true, code: "Digit1" }))).toBeUndefined()
  expect(atelierShortcut(key({ altKey: true, metaKey: true, code: "BracketRight" }))).toBeUndefined()
  expect(atelierShortcut(key({ altKey: true, shiftKey: true, code: "Digit2" }))).toBeUndefined()
  expect(atelierShortcut(key({ altKey: true, isComposing: true, code: "Digit2" }))).toBeUndefined()
  expect(atelierShortcut(key({ altKey: true, code: "Digit4" }))).toBeUndefined()
})

test("a shortcut selects its view and consumes the key so the focused draft never receives the character", () => {
  const picked: string[] = []
  const event = (init: Partial<Parameters<typeof atelierShortcut>[0]>) => {
    const consumed = { value: false }
    return { ...key(init), defaultPrevented: false, preventDefault: () => { consumed.value = true }, consumed }
  }
  const select = event({ altKey: true, code: "Digit3" })
  expect(runAtelierShortcut(select, "board", (view) => picked.push(view))).toBe(true)
  expect(select.consumed.value).toBe(true)
  const step = event({ altKey: true, code: "BracketLeft" })
  expect(runAtelierShortcut(step, "board", (view) => picked.push(view))).toBe(true)
  expect(picked).toEqual(["timeline", "timeline"])
  const typed = event({ code: "KeyA" })
  expect(runAtelierShortcut(typed, "board", (view) => picked.push(view))).toBe(false)
  expect(typed.consumed.value).toBe(false)
  const handled = { ...event({ altKey: true, code: "Digit1" }), defaultPrevented: true }
  expect(runAtelierShortcut(handled, "focus", (view) => picked.push(view))).toBe(false)
  expect(picked).toHaveLength(2)
})

test("view memory is kept per Session and survives switching views", () => createRoot((dispose) => {
  const left: string[] = []
  const store = createAtelierView(() => false, memory(), (from) => left.push(from))
  expect(store.memory("ses_a")).toEqual({ zoom: 1, scroll: {} })
  store.remember("ses_a", { zoom: 1.3, anchor: { top: 40, key: "msg_9", offset: 12 }, origin: { view: "board", sheet: "agent:1" } })
  store.rememberScroll("ses_a", "board", 320)
  store.rememberScroll("ses_a", "timeline", 90)
  store.set("focus")
  store.set("focus")
  store.set("timeline")
  expect(left).toEqual(["board", "focus"])
  expect(store.memory("ses_a")).toMatchObject({ zoom: 1.3, anchor: { key: "msg_9" }, scroll: { board: 320, timeline: 90 }, origin: { sheet: "agent:1" } })
  expect(store.memory("ses_b")).toEqual({ zoom: 1, scroll: {} })
  store.remember("ses_a", { anchor: undefined })
  expect(store.memory("ses_a").anchor).toBeUndefined()
  expect(store.memory("ses_a").zoom).toBe(1.3)
  dispose()
}))
