import { expect, mock, test } from "bun:test"

const realSolid = { ...(await import("solid-js")) }
const realSolidWeb = { ...(await import("solid-js/web")) }

type Listener = (event: Event) => void

class FakeNode {
  parent: FakeNode | null = null
  contains(other: unknown): boolean {
    let cur = other instanceof FakeNode ? other : null
    while (cur) {
      if (cur === this) return true
      cur = cur.parent
    }
    return false
  }
}

class FakeElement extends FakeNode {
  dataset: Record<string, string> = {}
  attrs = new Map<string, string>()
  matchesSelector = ""
  isConnected = true
  constructor(
    public tagName: string,
    opts?: { tooltip?: string; focusVisible?: boolean; dialogOpen?: boolean; modalOpening?: boolean },
  ) {
    super()
    if (opts?.tooltip !== undefined) this.dataset.tooltip = opts.tooltip
    if (opts?.focusVisible) this.matchesSelector = ":focus-visible"
    if (opts?.dialogOpen) this.attrs.set("open", "")
    if (opts?.modalOpening) this.attrs.set("data-modal-opening", "")
  }
  getAttribute(name: string) {
    return this.attrs.get(name) ?? null
  }
  setAttribute(name: string, value: string) {
    this.attrs.set(name, value)
  }
  removeAttribute(name: string) {
    this.attrs.delete(name)
  }
  matches(selector: string) {
    if (selector === ":focus-visible") return this.matchesSelector === ":focus-visible"
    if (selector === "[data-tooltip]") return this.dataset.tooltip !== undefined
    if (selector === "dialog[data-modal-opening]") return this.tagName === "DIALOG" && this.attrs.has("data-modal-opening")
    if (selector === "dialog[open]") return this.tagName === "DIALOG" && this.attrs.has("open")
    return false
  }
  closest(selector: string): FakeElement | null {
    let cur: FakeNode | null = this
    while (cur) {
      if (cur instanceof FakeElement && cur.matches(selector)) return cur
      cur = cur.parent
    }
    return null
  }
  focus() {
    currentActive = this
  }
}

let currentActive: FakeElement | null = null

async function mountTooltips() {
  const docListeners = new Map<string, Array<{ fn: Listener; capture: boolean }>>()
  const winListeners = new Map<string, Array<{ fn: Listener; capture: boolean }>>()
  let openDialogs: FakeElement[] = []
  const cleanups: Array<() => void> = []
  const prevGlobals = {
    document: globalThis.document,
    window: globalThis.window,
    Element: globalThis.Element,
    Node: globalThis.Node,
    FocusEvent: globalThis.FocusEvent,
    PointerEvent: globalThis.PointerEvent,
    requestAnimationFrame: globalThis.requestAnimationFrame,
    cancelAnimationFrame: globalThis.cancelAnimationFrame,
  }
  const add = (map: Map<string, Array<{ fn: Listener; capture: boolean }>>, type: string, fn: Listener, capture = false) => {
    const list = map.get(type) ?? []
    list.push({ fn, capture })
    map.set(type, list)
  }
  const remove = (map: Map<string, Array<{ fn: Listener; capture: boolean }>>, type: string, fn: Listener, capture = false) => {
    const list = map.get(type) ?? []
    map.set(type, list.filter((entry) => entry.fn !== fn || entry.capture !== capture))
  }
  const dispatch = (map: Map<string, Array<{ fn: Listener; capture: boolean }>>, type: string, event: Event) => {
    for (const entry of [...(map.get(type) ?? [])]) {
      entry.fn(event)
      if ((event as { __immediateStopped?: boolean }).__immediateStopped) break
    }
  }
  const fakeDocument = {
    body: new FakeElement("BODY"),
    get activeElement() {
      return currentActive
    },
    addEventListener: (type: string, fn: Listener, capture?: boolean) => add(docListeners, type, fn, Boolean(capture)),
    removeEventListener: (type: string, fn: Listener, capture?: boolean) => remove(docListeners, type, fn, Boolean(capture)),
    querySelector: (selector: string) => (selector === "dialog[open]" ? openDialogs[0] ?? null : null),
    querySelectorAll: (selector: string) => (selector === "dialog[open]" ? openDialogs : []),
  }
  const fakeWindow = {
    addEventListener: (type: string, fn: Listener, capture?: boolean) => add(winListeners, type, fn, Boolean(capture)),
    removeEventListener: (type: string, fn: Listener, capture?: boolean) => remove(winListeners, type, fn, Boolean(capture)),
  }

  Object.assign(globalThis, {
    document: fakeDocument,
    window: fakeWindow,
    Element: FakeElement,
    Node: FakeNode,
    FocusEvent: class FakeFocusEvent {},
    PointerEvent: class FakePointerEvent {},
    requestAnimationFrame: () => 1,
    cancelAnimationFrame: () => {},
  })

  let targetGetter: (() => FakeElement | undefined) | undefined
  const mounted: Array<() => void> = []
  await mock.module("solid-js", () => ({
    Show: () => null,
    createUniqueId: () => "test",
    createSignal: <T,>(initial?: T) => {
      let value = initial
      const get = () => value
      const set = (next: T) => { value = next; return value }
      if (!targetGetter) targetGetter = get as unknown as () => FakeElement | undefined
      return [get, set]
    },
    onMount: (fn: () => void) => { mounted.push(fn) },
    onCleanup: (fn: () => void) => { cleanups.push(fn) },
  }))
  await mock.module("solid-js/web", () => ({
    Portal: () => null,
    ssr: () => "",
    ssrElement: () => "",
    ssrHydrationKey: () => "",
    ssrStyleProperty: () => "",
    ssrAttribute: () => "",
    createComponent: (fn: (props: unknown) => unknown, props: unknown) => fn(props),
    escape: (v: unknown) => String(v),
    memo: (fn: () => unknown) => fn,
    use: () => {},
  }))

  const { Tooltips } = await import("./tooltip.tsx")
  Tooltips()
  for (const fn of mounted) fn()

  const makeKeyEvent = (key: string, target: FakeElement) => {
    const event = {
      key,
      target,
      defaultPrevented: false,
      __immediateStopped: false,
      preventDefault() { this.defaultPrevented = true },
      stopImmediatePropagation() { this.__immediateStopped = true },
    }
    return event
  }

  return {
    getTooltipTarget: () => targetGetter?.(),
    setOpenDialog: (dialog: FakeElement | null) => { openDialogs = dialog ? [dialog] : [] },
    setOpenDialogs: (dialogs: FakeElement[]) => { openDialogs = dialogs },
    pointerOver: (target: FakeElement) => {
      dispatch(docListeners, "pointerover", { type: "pointerover", target } as unknown as Event)
    },
    focusIn: (target: FakeElement) => {
      dispatch(docListeners, "focusin", { type: "focusin", target } as unknown as Event)
    },
    pressEscape: (target: FakeElement | null) => {
      const event = makeKeyEvent("Escape", target as FakeElement)
      dispatch(docListeners, "keydown", event as unknown as Event)
      return event
    },
    cleanup: async () => {
      for (const fn of cleanups) fn()
      Object.assign(globalThis, prevGlobals)
      mock.restore()
      await mock.module("solid-js", () => realSolid)
      await mock.module("solid-js/web", () => realSolidWeb)
    },
  }
}

test("#133 Escape closes a dialog and returns focus to its opener when a background tooltip was open", async () => {
  const h = await mountTooltips()
  try {
    const bgButton = new FakeElement("BUTTON", { tooltip: "Background tip" })
    const opener = new FakeElement("BUTTON")
    const dialog = new FakeElement("DIALOG", { dialogOpen: true })
    const insideButton = new FakeElement("BUTTON")
    insideButton.parent = dialog

    h.pointerOver(bgButton)
    expect(h.getTooltipTarget()).toBe(bgButton)

    h.setOpenDialog(dialog)
    insideButton.focus()
    let dialogClosed = false
    const escape = h.pressEscape(insideButton)
    if (!escape.defaultPrevented && !escape.__immediateStopped) {
      dialogClosed = true
      h.setOpenDialog(null)
      opener.focus()
    }

    expect(h.getTooltipTarget()).toBeUndefined()
    expect(escape.defaultPrevented).toBe(false)
    expect(escape.__immediateStopped).toBe(false)
    expect(dialogClosed).toBe(true)
    expect(currentActive).toBe(opener)
  } finally {
    await h.cleanup()
  }
})

test("#133 Escape still dismisses only the tooltip when no dialog is open", async () => {
  const h = await mountTooltips()
  try {
    const bgButton = new FakeElement("BUTTON", { tooltip: "Background tip", focusVisible: true })
    h.focusIn(bgButton)
    expect(h.getTooltipTarget()).toBe(bgButton)

    const escape = h.pressEscape(bgButton)
    expect(h.getTooltipTarget()).toBeUndefined()
    expect(escape.defaultPrevented).toBe(true)
    expect(escape.__immediateStopped).toBe(true)
  } finally {
    await h.cleanup()
  }
})

test("#133 Escape still dismisses only the tooltip when the tooltip belongs to the open dialog", async () => {
  const h = await mountTooltips()
  try {
    const dialog = new FakeElement("DIALOG", { dialogOpen: true })
    const closeButton = new FakeElement("BUTTON", { tooltip: "Close Sessions", focusVisible: true })
    closeButton.parent = dialog
    h.setOpenDialog(dialog)
    h.focusIn(closeButton)
    expect(h.getTooltipTarget()).toBe(closeButton)

    let dialogClosed = false
    const escape = h.pressEscape(closeButton)
    if (!escape.defaultPrevented && !escape.__immediateStopped) {
      dialogClosed = true
    }

    expect(h.getTooltipTarget()).toBeUndefined()
    expect(escape.defaultPrevented).toBe(true)
    expect(escape.__immediateStopped).toBe(true)
    expect(dialogClosed).toBe(false)
  } finally {
    await h.cleanup()
  }
})

test("#133 Escape yields when top-layer inner dialog precedes outer dialog in DOM order", async () => {
  const h = await mountTooltips()
  try {
    const innerDialog = new FakeElement("DIALOG", { dialogOpen: true })
    const innerButton = new FakeElement("BUTTON")
    innerButton.parent = innerDialog

    const outerDialog = new FakeElement("DIALOG", { dialogOpen: true })
    const outerTooltipButton = new FakeElement("BUTTON", { tooltip: "Outer action", focusVisible: true })
    outerTooltipButton.parent = outerDialog

    h.setOpenDialogs([outerDialog])
    h.focusIn(outerTooltipButton)
    expect(h.getTooltipTarget()).toBe(outerTooltipButton)

    h.setOpenDialogs([innerDialog, outerDialog])
    innerButton.focus()
    const escape = h.pressEscape(innerButton)
    expect(h.getTooltipTarget()).toBeUndefined()
    expect(escape.defaultPrevented).toBe(false)
    expect(escape.__immediateStopped).toBe(false)
  } finally {
    await h.cleanup()
  }
})

test("#133 Escape falls back to activeElement when event target is not an Element", async () => {
  const h = await mountTooltips()
  try {
    const innerDialog = new FakeElement("DIALOG", { dialogOpen: true })
    const innerButton = new FakeElement("BUTTON")
    innerButton.parent = innerDialog

    const outerDialog = new FakeElement("DIALOG", { dialogOpen: true })
    const outerTooltipButton = new FakeElement("BUTTON", { tooltip: "Outer action", focusVisible: true })
    outerTooltipButton.parent = outerDialog

    h.setOpenDialogs([outerDialog])
    h.focusIn(outerTooltipButton)
    h.setOpenDialogs([innerDialog, outerDialog])
    innerButton.focus()
    const escape = h.pressEscape(null)
    expect(h.getTooltipTarget()).toBeUndefined()
    expect(escape.defaultPrevented).toBe(false)
    expect(escape.__immediateStopped).toBe(false)
  } finally {
    await h.cleanup()
  }
})

test("#133 Escape yields for non-dialog focus when tooltip owner is inside a dialog", async () => {
  const h = await mountTooltips()
  try {
    const outerDialog = new FakeElement("DIALOG", { dialogOpen: true })
    const outerTooltipButton = new FakeElement("BUTTON", { tooltip: "Outer action", focusVisible: true })
    outerTooltipButton.parent = outerDialog
    const outsideButton = new FakeElement("BUTTON")

    h.setOpenDialogs([outerDialog])
    h.focusIn(outerTooltipButton)
    outsideButton.focus()
    const escape = h.pressEscape(outsideButton)
    expect(h.getTooltipTarget()).toBeUndefined()
    expect(escape.defaultPrevented).toBe(false)
    expect(escape.__immediateStopped).toBe(false)
  } finally {
    await h.cleanup()
  }
})

test("#133 Escape yields when tooltip owner is disconnected", async () => {
  const h = await mountTooltips()
  try {
    const button = new FakeElement("BUTTON", { tooltip: "Detached action", focusVisible: true })
    h.focusIn(button)
    expect(h.getTooltipTarget()).toBe(button)
    button.isConnected = false
    const escape = h.pressEscape(button)
    expect(h.getTooltipTarget()).toBeUndefined()
    expect(escape.defaultPrevented).toBe(false)
    expect(escape.__immediateStopped).toBe(false)
  } finally {
    await h.cleanup()
  }
})
