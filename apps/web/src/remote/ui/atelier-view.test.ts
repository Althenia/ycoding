import { expect, test } from "bun:test"
import { createRoot, createSignal } from "solid-js"
import { ATELIER_VIEW_KEY, atelierShortcut, atelierTabTarget, createAtelierView, plainAtelierView, plainShortcutBlocked, runAtelierShortcut, runComposerShortcut } from "./atelier-view"

const memory = (initial: Record<string, string> = {}) => {
  const values = new Map(Object.entries(initial))
  return { getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => void values.set(key, value), removeItem: (key: string) => void values.delete(key), values }
}

test("without a stored choice every screen opens Focus, and a stored choice wins on any layout", () => createRoot((dispose) => {
  const [phone, setPhone] = createSignal(false)
  expect(createAtelierView(phone, memory()).view()).toBe("focus")
  setPhone(true)
  expect(createAtelierView(phone, memory()).view()).toBe("focus")
  expect(createAtelierView(phone, memory({ [ATELIER_VIEW_KEY]: "board" })).view()).toBe("board")
  setPhone(false)
  expect(createAtelierView(phone, memory({ [ATELIER_VIEW_KEY]: "timeline" })).view()).toBe("timeline")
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

test("an unknown stored value falls back to Focus", () => createRoot((dispose) => {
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
  const store = createAtelierView(() => false, memory({ [ATELIER_VIEW_KEY]: "board" }), (from) => left.push(from))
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

const withDocument = (reduced: boolean, run: (calls: string[]) => void, dataset: Record<string, string> = {}) => {
  const calls: string[] = []
  const root = { classList: { add: (name: string) => calls.push(`add ${name}`), remove: (name: string) => calls.push(`remove ${name}`) }, dataset }
  const globals = globalThis as Record<string, unknown>
  const saved = { document: globals.document, matchMedia: globals.matchMedia }
  globals.document = { documentElement: root, querySelector: () => null, querySelectorAll: () => [], startViewTransition: (update: () => void) => { calls.push("transition"); void update(); return { finished: Promise.resolve() } } }
  globals.matchMedia = () => ({ matches: reduced })
  try { run(calls) } finally { globals.document = saved.document; globals.matchMedia = saved.matchMedia }
}

test("changing the view runs inside one view transition and a reduced-motion setting updates at once", () => {
  withDocument(false, (calls) => createRoot((dispose) => {
    const store = createAtelierView(() => false, memory())
    store.set("timeline")
    expect(store.view()).toBe("timeline")
    expect(calls.filter((call) => call === "transition")).toHaveLength(1)
    expect(calls).toContain("add atelier-switching")
    store.set("timeline")
    expect(calls.filter((call) => call === "transition")).toHaveLength(1)
    dispose()
  }))
  withDocument(true, (calls) => createRoot((dispose) => {
    const store = createAtelierView(() => false, memory())
    store.set("focus")
    expect(store.view()).toBe("focus")
    expect(calls).toEqual([])
    dispose()
  }))
})

test("a view change skips the transition while Stop control is on screen so Stop stays clickable", () => {
  withDocument(false, (calls) => createRoot((dispose) => {
    const store = createAtelierView(() => false, memory())
    store.set("timeline")
    expect(store.view()).toBe("timeline")
    expect(calls).toEqual([])
    dispose()
  }), { liveControl: "" })
})

test("a bare 1, 2 or 3 selects a view only where the digit is free, and never when modified, repeated or composed", () => {
  const picked: string[] = []
  const event = (init: Partial<Parameters<typeof atelierShortcut>[0]> & { repeat?: boolean }) => {
    const consumed = { value: false }
    return { ...key(init), defaultPrevented: false, preventDefault: () => { consumed.value = true }, consumed }
  }
  expect(plainAtelierView(key({ code: "Digit1" }))).toBe("board")
  expect(plainAtelierView(key({ code: "Digit2" }))).toBe("focus")
  expect(plainAtelierView(key({ code: "Digit3" }))).toBe("timeline")
  expect(plainAtelierView(key({ code: "Digit4" }))).toBeUndefined()
  for (const init of [{ ctrlKey: true }, { metaKey: true }, { shiftKey: true }, { altKey: true }, { isComposing: true }, { repeat: true }]) expect(plainAtelierView({ ...key({ code: "Digit1" }), ...init })).toBeUndefined()
  const free = event({ code: "Digit3" })
  expect(runAtelierShortcut(free, "board", (view) => picked.push(view), () => false)).toBe(true)
  expect(free.consumed.value).toBe(true)
  const blocked = event({ code: "Digit2" })
  expect(runAtelierShortcut(blocked, "board", (view) => picked.push(view), () => true)).toBe(false)
  expect(blocked.consumed.value).toBe(false)
  const unguarded = event({ code: "Digit2" })
  expect(runAtelierShortcut(unguarded, "board", (view) => picked.push(view))).toBe(false)
  expect(picked).toEqual(["timeline"])
})

test("a bare digit belongs to text fields, model commands, selected text and open overlays", () => {
  class FakeElement extends EventTarget { constructor(readonly owns: boolean) { super() } closest() { return this.owns ? this : null } }
  const globals = globalThis as Record<string, unknown>
  const saved = { Element: globals.Element, document: globals.document, getSelection: globals.getSelection }
  const state = { overlay: false, selected: false }
  globals.Element = FakeElement
  globals.document = { activeElement: null, querySelector: () => (state.overlay ? {} : null) }
  globals.getSelection = () => ({ isCollapsed: !state.selected })
  try {
    expect(plainShortcutBlocked(new FakeElement(false))).toBe(false)
    expect(plainShortcutBlocked(new FakeElement(true))).toBe(true)
    state.selected = true
    expect(plainShortcutBlocked(new FakeElement(false))).toBe(true)
    state.selected = false
    state.overlay = true
    expect(plainShortcutBlocked(new FakeElement(false))).toBe(true)
  } finally { globals.Element = saved.Element; globals.document = saved.document; globals.getSelection = saved.getSelection }
})

test("the viewer carries one shared transition name across a view change and loses it when the last transition ends, even after a reversal", async () => {
  const old = { style: { viewTransitionName: "" } }
  const next = { style: { viewTransitionName: "" } }
  const mounted = { current: old }
  const finish: (() => void)[] = []
  const classes = new Set<string>()
  const globals = globalThis as Record<string, unknown>
  const saved = { document: globals.document, matchMedia: globals.matchMedia }
  globals.matchMedia = () => ({ matches: false })
  globals.document = {
    documentElement: { dataset: {}, classList: { add: (name: string) => classes.add(name), remove: (name: string) => classes.delete(name) } },
    querySelector: () => mounted.current, querySelectorAll: () => [old, next],
    startViewTransition: (update: () => Promise<void> | void) => {
      const done = Promise.resolve(update())
      return { finished: new Promise<void>(resolve => finish.push(() => void done.then(() => resolve()))) }
    },
  }
  try {
    const store = createRoot(() => createAtelierView(() => false, memory({ [ATELIER_VIEW_KEY]: "focus" })))
    expect(old.style.viewTransitionName).toBe("")
    store.set("board")
    expect(old.style.viewTransitionName).toBe("answer-viewer")
    mounted.current = next
    await Promise.resolve()
    await Promise.resolve()
    expect([old.style.viewTransitionName, next.style.viewTransitionName]).toEqual(["", "answer-viewer"])
    store.set("focus")
    finish[0]!()
    await Promise.resolve()
    await Promise.resolve()
    expect(classes.has("atelier-switching")).toBe(true)
    finish[1]!()
    await new Promise(resolve => setTimeout(resolve))
    expect(classes.has("atelier-switching")).toBe(false)
    expect([old.style.viewTransitionName, next.style.viewTransitionName]).toEqual(["", ""])
  } finally { globals.document = saved.document; globals.matchMedia = saved.matchMedia }
})

test("a bare slash focuses the composer only where the slash is free and a composer exists, so typing a slash in a field still types it", () => {
  const event = (init: { key?: string; ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean; isComposing?: boolean; repeat?: boolean; defaultPrevented?: boolean } = {}) => {
    const consumed = { value: false }
    return { key: "/", ctrlKey: false, metaKey: false, altKey: false, isComposing: false, repeat: false, defaultPrevented: false, ...init, preventDefault: () => { consumed.value = true }, consumed }
  }
  const run = (init: Parameters<typeof event>[0], blocked: boolean, composer: boolean) => {
    const slash = event(init)
    const focused = { value: false }
    const handled = runComposerShortcut(slash, () => blocked, () => { focused.value = composer; return composer })
    return { handled, consumed: slash.consumed.value, focused: focused.value }
  }
  expect(run({}, false, true)).toEqual({ handled: true, consumed: true, focused: true })
  expect(run({}, true, true)).toEqual({ handled: false, consumed: false, focused: false })
  expect(run({}, false, false)).toEqual({ handled: false, consumed: false, focused: false })
  for (const init of [{ key: "?" }, { key: "1" }, { ctrlKey: true }, { metaKey: true }, { altKey: true }, { isComposing: true }, { repeat: true }, { defaultPrevented: true }]) expect(run(init, false, true)).toEqual({ handled: false, consumed: false, focused: false })
})

const viewerWidths = (wide: boolean, widths: { old: number; next: number }) => {
  const old = { style: { viewTransitionName: "" }, getBoundingClientRect: () => ({ width: widths.old }) }
  const next = { style: { viewTransitionName: "" }, getBoundingClientRect: () => ({ width: widths.next }) }
  const mounted = { current: old }
  const globals = globalThis as Record<string, unknown>
  const saved = { document: globals.document, matchMedia: globals.matchMedia, innerWidth: globals.innerWidth }
  globals.matchMedia = () => ({ matches: false })
  globals.innerWidth = wide ? 1200 : 800
  const captured: string[] = []
  globals.document = {
    documentElement: { dataset: {}, classList: { add: () => {}, remove: () => {} } },
    querySelector: () => mounted.current, querySelectorAll: () => [old, next],
    startViewTransition: (update: () => Promise<void> | void) => {
      captured.push(old.style.viewTransitionName)
      void update()
      return { finished: new Promise<void>(() => {}) }
    },
  }
  return { old, next, mounted, captured, restore: () => { globals.document = saved.document; globals.matchMedia = saved.matchMedia; globals.innerWidth = saved.innerWidth } }
}

test("the shared viewer is not morphed in a narrow window, where the page still cross-fades", async () => {
  const scene = viewerWidths(false, { old: 300, next: 300 })
  try {
    const store = createRoot(() => createAtelierView(() => false, memory({ [ATELIER_VIEW_KEY]: "focus" })))
    store.set("board")
    scene.mounted.current = scene.next
    await new Promise(resolve => setTimeout(resolve))
    expect(scene.captured).toEqual([""])
    expect(scene.next.style.viewTransitionName).toBe("")
  } finally { scene.restore() }
})

test("the shared viewer is not morphed when its width changes by 450px or more, and is when the change is smaller", async () => {
  for (const [widths, tagged] of [[{ old: 400, next: 880 }, ""], [{ old: 400, next: 849 }, "answer-viewer"]] as const) {
    const scene = viewerWidths(true, widths)
    try {
      const store = createRoot(() => createAtelierView(() => false, memory({ [ATELIER_VIEW_KEY]: "focus" })))
      store.set("board")
      expect(scene.captured).toEqual(["answer-viewer"])
      scene.mounted.current = scene.next
      await new Promise(resolve => setTimeout(resolve))
      expect(scene.next.style.viewTransitionName).toBe(tagged)
    } finally { scene.restore() }
  }
})
