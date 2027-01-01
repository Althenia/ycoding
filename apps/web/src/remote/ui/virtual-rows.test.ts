import { expect, test } from "bun:test"
import { compensatesSizeChange, nextMarginCompensation, resolveRenderedKeys, sameKeys, selectionRowIndexes, shouldReapplyAnchoredOffset, withPinnedIndex, withPinnedIndexes } from "./virtual-rows"

test("compares row keys by order and value", () => {
  expect(sameKeys(["a", "b"], ["a", "b"])).toBe(true)
  expect(sameKeys(["a", "b"], ["b", "a"])).toBe(false)
  expect(sameKeys(["a"], ["a", "b"])).toBe(false)
})

test("keeps the focused row mounted and the mounted rows in document order", () => {
  const range = { startIndex: 20, endIndex: 24, overscan: 2, count: 100 }
  expect(withPinnedIndex(range, undefined)).toEqual([18, 19, 20, 21, 22, 23, 24, 25, 26])
  expect(withPinnedIndex(range, 21)).toEqual([18, 19, 20, 21, 22, 23, 24, 25, 26])
  expect(withPinnedIndex(range, 3)).toEqual([3, 18, 19, 20, 21, 22, 23, 24, 25, 26])
  expect(withPinnedIndex(range, 90)).toEqual([18, 19, 20, 21, 22, 23, 24, 25, 26, 90])
  expect(withPinnedIndex(range, -1)).toEqual([18, 19, 20, 21, 22, 23, 24, 25, 26])
  expect(withPinnedIndex(range, 100)).toEqual([18, 19, 20, 21, 22, 23, 24, 25, 26])
  expect(withPinnedIndexes(range, [4, 21, 88, 4, -2, 120])).toEqual([4, 18, 19, 20, 21, 22, 23, 24, 25, 26, 88])
})

const row = { start: 100, end: 300, offset: 200 }

test("ordinary growth of a measured row spanning the fold leaves the reader's scroll position alone", () => {
  expect(compensatesSizeChange({ ...row, cached: true, reflow: false })).toBe(false)
})

test("a width reflow compensates every row that starts above the fold, including one spanning it", () => {
  expect(compensatesSizeChange({ ...row, cached: true, reflow: true })).toBe(true)
  expect(compensatesSizeChange({ start: 0, end: 150, offset: 200, cached: true, reflow: true })).toBe(true)
  expect(compensatesSizeChange({ start: 220, end: 400, offset: 200, cached: true, reflow: true })).toBe(false)
})

test("a measured row entirely above the fold always compensates and one below never does", () => {
  for (const reflow of [false, true]) {
    expect(compensatesSizeChange({ start: 0, end: 150, offset: 200, cached: true, reflow })).toBe(true)
    expect(compensatesSizeChange({ start: 250, end: 400, offset: 200, cached: true, reflow })).toBe(false)
  }
})

test("a first measurement compensates a row starting above the fold whatever its end", () => {
  expect(compensatesSizeChange({ ...row, cached: false, reflow: false })).toBe(true)
  expect(compensatesSizeChange({ start: 220, end: 400, offset: 200, cached: false, reflow: false })).toBe(false)
})

function selectionFixture() {
  class FakeElement {
    constructor(readonly index?: number, readonly parent: FakeElement | null = null) {}
    get dataset() { return this.index === undefined ? {} : { index: String(this.index) } }
    get parentElement() { return this.parent }
    contains(node: unknown): boolean {
      let current = node as FakeElement | null
      while (current) {
        if (current === this) return true
        current = current.parent
      }
      return false
    }
    closest(selector: string): FakeElement | null {
      if (selector !== "[data-index]") return null
      let current: FakeElement | null = this
      while (current) {
        if (current.index !== undefined) return current
        current = current.parent
      }
      return null
    }
    querySelectorAll(selector: string): FakeElement[] {
      return selector === "[data-index]" ? rows : []
    }
  }
  const previous = globalThis.HTMLElement
  Object.defineProperty(globalThis, "HTMLElement", { configurable: true, value: FakeElement })
  const list = new FakeElement()
  const rows = [0, 1, 2].map((index) => new FakeElement(index, list))
  const textIn = rows.map((row) => new FakeElement(undefined, row))
  const before = new FakeElement()
  const after = new FakeElement()
  const restore = () => {
    if (previous === undefined) Reflect.deleteProperty(globalThis, "HTMLElement")
    else Object.defineProperty(globalThis, "HTMLElement", { configurable: true, value: previous })
  }
  return { list: list as unknown as HTMLElement, rows, textIn, before, after, restore }
}

test("selectionRowIndexes preserves a range crossing the transcript from outside both endpoints", () => {
  const f = selectionFixture()
  try {
    let collapsedReads = 0
    const crossed = new Set<unknown>([f.list, f.rows[0], f.rows[1], f.rows[2]])
    const selection = {
      anchorNode: f.before,
      focusNode: f.after,
      rangeCount: 1,
      get isCollapsed() { collapsedReads += 1; return false },
      getRangeAt: () => ({
        collapsed: false,
        startContainer: f.before,
        endContainer: f.after,
        intersectsNode: (node: unknown) => crossed.has(node),
      }),
    } as unknown as Selection
    expect(selectionRowIndexes(f.list, selection)).toEqual([0, 1, 2])
    expect(collapsedReads).toBe(0)
  } finally {
    f.restore()
  }
})

test("selectionRowIndexes ignores unrelated and collapsed selections without reading isCollapsed outside the transcript", () => {
  const f = selectionFixture()
  try {
    let outsideReads = 0
    const unrelated = {
      anchorNode: f.before,
      focusNode: f.after,
      rangeCount: 1,
      get isCollapsed() { outsideReads += 1; return false },
      getRangeAt: () => ({
        collapsed: false,
        startContainer: f.before,
        endContainer: f.before,
        intersectsNode: () => false,
      }),
    } as unknown as Selection
    expect(selectionRowIndexes(f.list, unrelated)).toEqual([])
    expect(outsideReads).toBe(0)

    const empty = {
      anchorNode: null,
      focusNode: null,
      rangeCount: 0,
      get isCollapsed() { outsideReads += 1; return true },
      getRangeAt: () => { throw new Error("unexpected range read") },
    } as unknown as Selection
    expect(selectionRowIndexes(f.list, empty)).toEqual([])
    expect(outsideReads).toBe(0)

    const collapsedCrossing = {
      anchorNode: f.before,
      focusNode: f.before,
      rangeCount: 1,
      get isCollapsed() { outsideReads += 1; return true },
      getRangeAt: () => ({
        collapsed: true,
        startContainer: f.before,
        endContainer: f.before,
        intersectsNode: () => true,
      }),
    } as unknown as Selection
    expect(selectionRowIndexes(f.list, collapsedCrossing)).toEqual([])
    expect(outsideReads).toBe(0)

    const collapsedInside = {
      anchorNode: f.textIn[1],
      focusNode: f.textIn[1],
      rangeCount: 1,
      isCollapsed: true,
      getRangeAt: () => ({ collapsed: true, startContainer: f.textIn[1], endContainer: f.textIn[1], intersectsNode: () => true }),
    } as unknown as Selection
    expect(selectionRowIndexes(f.list, collapsedInside)).toEqual([])
  } finally {
    f.restore()
  }
})

test("resolveRenderedKeys advances the active window while keeping a pinned anchor mounted in document order", () => {
  const indexByKey = new Map(["m0", "m1", "m2", "m3", "m4", "m5"].map((key, index) => [key, index]))
  expect(resolveRenderedKeys({
    previous: ["m0", "m1", "m2"],
    items: ["m3", "m4", "m5"],
    indexByKey,
    retain: false,
    extras: [undefined, "m1"],
  })).toEqual(["m1", "m3", "m4", "m5"])
})

test("resolveRenderedKeys retains the previous window while inactive and drops removed keys", () => {
  const indexByKey = new Map(["m0", "m2", "m3", "m4"].map((key, index) => [key, index]))
  expect(resolveRenderedKeys({
    previous: ["m0", "m1", "m2"],
    items: ["m3", "m4"],
    indexByKey,
    retain: true,
    extras: ["m4", "m4", "missing"],
  })).toEqual(["m0", "m2", "m4"])
})

test("nextMarginCompensation marks initial zero margin measured so the first header shift compensates scrollback", () => {
  const initial = nextMarginCompensation({ measured: false, previous: 0, next: 0, scrollTop: 0, compensate: true })
  expect(initial).toEqual({ measured: true, changed: false })
  const headerAppears = nextMarginCompensation({ measured: initial.measured, previous: 0, next: 40, scrollTop: 120, compensate: true })
  expect(headerAppears).toEqual({ measured: true, changed: true, targetTop: 160 })
  const headerWhileFollowing = nextMarginCompensation({ measured: true, previous: 0, next: 40, scrollTop: 0, compensate: false })
  expect(headerWhileFollowing).toEqual({ measured: true, changed: true })
  const fallbackScrolls = nextMarginCompensation({ measured: true, previous: 0, next: 40, scrollTop: 80 })
  expect(fallbackScrolls).toEqual({ measured: true, changed: true, targetTop: 120 })
  const fallbackAtTop = nextMarginCompensation({ measured: true, previous: 0, next: 40, scrollTop: 0 })
  expect(fallbackAtTop).toEqual({ measured: true, changed: true })
})

test("shouldReapplyAnchoredOffset skips live follow mode and keeps scrolled-back and unspecified prepends anchored", () => {
  expect(shouldReapplyAnchoredOffset({ previousKeys: [], nextKeys: ["a"], compensate: true })).toBe(false)
  expect(shouldReapplyAnchoredOffset({ previousKeys: ["a", "b"], nextKeys: ["b", "c"], compensate: false })).toBe(false)
  expect(shouldReapplyAnchoredOffset({ previousKeys: ["a", "b"], nextKeys: ["a", "b", "c"], compensate: false })).toBe(false)
  expect(shouldReapplyAnchoredOffset({ previousKeys: ["a", "b"], nextKeys: ["a", "b"], compensate: true })).toBe(false)
  expect(shouldReapplyAnchoredOffset({ previousKeys: ["a", "b"], nextKeys: ["a", "b", "c"], compensate: true })).toBe(true)
  expect(shouldReapplyAnchoredOffset({ previousKeys: ["a", "b"], nextKeys: ["z", "a", "b"], compensate: true })).toBe(true)
  expect(shouldReapplyAnchoredOffset({ previousKeys: ["a", "b"], nextKeys: ["a", "b", "c"] })).toBe(false)
  expect(shouldReapplyAnchoredOffset({ previousKeys: ["a", "b"], nextKeys: ["z", "a", "b"] })).toBe(true)
})
