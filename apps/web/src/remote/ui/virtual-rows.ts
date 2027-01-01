import { createEffect, createMemo, createSignal, onCleanup, onMount, untrack } from "solid-js"
import { createVirtualizer, defaultRangeExtractor, elementScroll, measureElement, type Range, type Virtualizer } from "@tanstack/solid-virtual"

export function sameKeys(previous: readonly string[], next: readonly string[]): boolean {
  return previous.length === next.length && previous.every((key, index) => key === next[index])
}

export function withPinnedIndexes(range: Range, pinned: readonly number[]): number[] {
  const indexes = defaultRangeExtractor(range)
  const extra = pinned.filter((index) => index >= 0 && index < range.count && !indexes.includes(index))
  if (extra.length === 0) return indexes
  return [...new Set([...indexes, ...extra])].sort((left, right) => left - right)
}

export function withPinnedIndex(range: Range, pinned: number | undefined): number[] {
  return withPinnedIndexes(range, pinned === undefined ? [] : [pinned])
}

function rowIndexOfNode(list: HTMLElement, node: Node | null): number | undefined {
  if (node === null || !list.contains(node)) return undefined
  const element = node instanceof HTMLElement ? node : node.parentElement
  const row = element?.closest<HTMLElement>("[data-index]")
  if (!row || !list.contains(row)) return undefined
  const parsed = Number(row.dataset.index)
  return Number.isInteger(parsed) && parsed >= 0 ? parsed : undefined
}

export function selectionRowIndexes(list: HTMLElement | undefined, selection: Selection | null): readonly number[] {
  if (!list || !selection) return []
  const anchor = rowIndexOfNode(list, selection.anchorNode)
  const focus = rowIndexOfNode(list, selection.focusNode)
  const found = new Set<number>()
  if (anchor === undefined && focus === undefined) {
    if (selection.rangeCount === 0) return []
    const range = selection.getRangeAt(0)
    if (range.collapsed || !range.intersectsNode(list)) return []
    for (const row of list.querySelectorAll<HTMLElement>("[data-index]")) {
      if (!range.intersectsNode(row)) continue
      const parsed = Number(row.dataset.index)
      if (Number.isInteger(parsed) && parsed >= 0) found.add(parsed)
    }
    return [...found].sort((left, right) => left - right)
  }
  if (selection.isCollapsed) return []
  if (anchor !== undefined && focus !== undefined) {
    for (let index = Math.min(anchor, focus); index <= Math.max(anchor, focus); index += 1) found.add(index)
  } else if (anchor !== undefined) found.add(anchor)
  else if (focus !== undefined) found.add(focus)
  return [...found].sort((left, right) => left - right)
}

export function scrollParent(element: HTMLElement): HTMLElement | undefined {
  for (let parent = element.parentElement; parent; parent = parent.parentElement)
    if (/auto|scroll|overlay/.test(getComputedStyle(parent).overflowY)) return parent
  return document.scrollingElement instanceof HTMLElement ? document.scrollingElement : undefined
}

export function compensatesSizeChange(change: { readonly cached: boolean; readonly start: number; readonly end: number; readonly offset: number; readonly reflow: boolean }): boolean {
  return change.reflow || !change.cached ? change.start < change.offset : change.end <= change.offset
}

export function nextMarginCompensation(state: {
  readonly measured: boolean
  readonly previous: number
  readonly next: number
  readonly scrollTop: number
  readonly compensate?: boolean
}): { readonly measured: true; readonly changed: boolean; readonly targetTop?: number } {
  if (state.next === state.previous) return { measured: true, changed: false }
  const shouldShift = state.measured && (state.compensate ?? state.scrollTop > state.previous)
  if (!shouldShift) return { measured: true, changed: true }
  return { measured: true, changed: true, targetTop: state.scrollTop + state.next - state.previous }
}

export function shouldReapplyAnchoredOffset(input: {
  readonly previousKeys: readonly string[]
  readonly nextKeys: readonly string[]
  readonly compensate?: boolean
}): boolean {
  if (input.previousKeys.length === 0 || input.compensate === false) return false
  if (input.previousKeys[0] === input.nextKeys[0] && (input.previousKeys.length === input.nextKeys.length || input.compensate !== true)) return false
  return true
}

export function resolveRenderedKeys(input: {
  readonly previous: readonly string[]
  readonly items: readonly string[]
  readonly indexByKey: ReadonlyMap<string, number>
  readonly retain: boolean
  readonly extras: readonly (string | undefined)[]
}): readonly string[] {
  const held = input.previous.length > 0 && input.retain || input.items.length === 0 && input.indexByKey.size > 0
  const windowed = (held ? input.previous : input.items).filter((key) => input.indexByKey.has(key))
  const missing = input.extras.filter((key): key is string => key !== undefined && input.indexByKey.has(key) && !windowed.includes(key))
  if (missing.length === 0) return windowed
  return [...new Set([...windowed, ...missing])].sort((left, right) => input.indexByKey.get(left)! - input.indexByKey.get(right)!)
}

export type RowVirtualizerInput = {
  readonly list: () => HTMLElement | undefined
  readonly scroller: () => HTMLElement | undefined
  readonly keys: () => readonly string[]
  readonly estimate: (index: number) => number
  /** Rows of one list share a height, so unmeasured rows take the latest measured one and the total stays put as rows mount. */
  readonly typicalSize?: boolean
  readonly overscan: number
  readonly scrollPaddingStart?: number
  readonly scrollEndThreshold?: number
  readonly useScrollendEvent?: boolean
  readonly layout?: () => unknown
  readonly compensate?: () => boolean
  readonly retainWindow?: () => boolean
  readonly pinnedKey?: () => string | undefined
  readonly onChange?: (instance: Virtualizer<HTMLElement, HTMLElement>) => void
}

/**
 * Windows one keyed list inside its nearest scroller. Keys, not indexes, own row identity and
 * measurements, so a prepend, trim or reorder keeps mounted rows and their sizes.
 */
export function createRowVirtualizer(input: RowVirtualizerInput) {
  const [margin, setMargin] = createSignal(0)
  const [gap, setGap] = createSignal(0)
  const [revealed, setRevealed] = createSignal<string>()
  const [thaws, setThaws] = createSignal(0)
  const [selectionPinned, setSelectionPinned] = createSignal<readonly number[]>([])
  const indexByKey = createMemo(() => new Map(input.keys().map((key, index) => [key, index])))
  const keyAt = createMemo(() => {
    const keys = input.keys()
    return (index: number) => keys[index] ?? index
  })
  let measuredMargin = false
  let wasFrozen = false
  let typical: number | undefined
  let writing = false
  let attached: HTMLElement | undefined

  // The virtualizer writes its offset when it first sees a scroller, so it must start from the real one.
  const scroller = () => {
    const root = input.scroller()
    if (root !== undefined && root !== attached) {
      attached = root
      virtualizer.scrollOffset = null
    }
    return root
  }

  // The virtualizer learns the scroll offset from scroll events, which arrive a frame later. Its own
  // size corrections write from that stale offset, so a write made here is announced synchronously.
  const write = (root: HTMLElement, top: number) => {
    if (Math.abs(root.scrollTop - top) < 0.5) return
    root.scrollTop = top
    writing = true
    root.dispatchEvent(new Event("scroll"))
    writing = false
  }

  const focusedIndex = () => {
    const active = document.activeElement
    if (!(active instanceof HTMLElement) || !input.list()?.contains(active)) return undefined
    const row = active.closest<HTMLElement>("[data-index]")
    return row ? Number(row.dataset.index) : undefined
  }

  const pinnedIndexes = (selected: readonly number[]) => {
    const focused = focusedIndex()
    const liveSelected = typeof window === "undefined" ? [] : selectionRowIndexes(input.list(), window.getSelection())
    return [...(focused === undefined ? [] : [focused]), ...selected, ...liveSelected]
  }

  const frozen = () => input.list()?.offsetParent === null || input.list()?.closest("[inert]") != null

  const virtualizer = createVirtualizer<HTMLElement, HTMLElement>({
    get count() { return input.keys().length },
    get getItemKey() { return keyAt() },
    get scrollMargin() { return margin() },
    get gap() { return gap() },
    getScrollElement: () => scroller() ?? null,
    scrollToFn: (offset, options, instance) => { if (!frozen()) elementScroll(offset, options, instance) },
    initialOffset: () => input.scroller()?.scrollTop ?? 0,
    estimateSize: (index) => typical ?? input.estimate(index),
    overscan: input.overscan,
    scrollPaddingStart: input.scrollPaddingStart ?? 0,
    get scrollEndThreshold() { return !frozen() && input.compensate?.() === false ? input.scrollEndThreshold ?? 1 : -1 },
    useScrollendEvent: input.useScrollendEvent === true && typeof HTMLElement !== "undefined" && "onscrollend" in HTMLElement.prototype,
    anchorTo: "end",
    useAnimationFrameWithResizeObserver: true,
    get rangeExtractor() {
      const selected = selectionPinned()
      return (range: Range) => withPinnedIndexes(range, pinnedIndexes(selected))
    },
    measureElement: (element, entry, instance) => {
      if (element.offsetParent !== null) {
        const size = measureElement(element, entry, instance)
        if (input.typicalSize) typical = size
        return size
      }
      const index = instance.indexFromElement(element)
      return instance.itemSizeCache.get(instance.options.getItemKey(index)) ?? instance.measurementsCache[index]?.size ?? typical ?? input.estimate(index)
    },
    onChange: (instance) => input.onChange?.(instance),
  })

  let settledWidth: number | undefined
  let observedWidth: number | undefined
  let settleFrame: number | undefined
  const trackWidth = () => {
    const width = input.list()?.offsetWidth
    if (width === settledWidth) {
      observedWidth = width
      if (settleFrame !== undefined) { cancelAnimationFrame(settleFrame); settleFrame = undefined }
      return
    }
    if (width === observedWidth && settleFrame !== undefined) return
    observedWidth = width
    if (settleFrame !== undefined) cancelAnimationFrame(settleFrame)
    settleFrame = requestAnimationFrame(() => {
      settleFrame = requestAnimationFrame(() => {
        settleFrame = undefined
        settledWidth = input.list()?.offsetWidth
        observedWidth = settledWidth
      })
    })
  }
  const reflowing = () => {
    trackWidth()
    return input.list()?.offsetWidth !== settledWidth
  }
  onCleanup(() => { if (settleFrame !== undefined) cancelAnimationFrame(settleFrame) })

  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = (item, _delta, instance) => {
    if (frozen() || input.compensate?.() === false) return false
    const offset = input.scroller()?.scrollTop ?? instance.scrollOffset ?? 0
    if (item.start < offset && item.end > offset) {
      const focused = focusedIndex()
      if (focused !== undefined && item.index < focused && instance.range && focused <= instance.range.endIndex) return true
    }
    return compensatesSizeChange({ cached: instance.itemSizeCache.has(item.key), start: item.start, end: item.end, offset, reflow: reflowing() })
  }

  const measureLayout = () => {
    const list = input.list()
    const root = input.scroller()
    if (!list || !root) return
    const inert = frozen()
    if (inert !== wasFrozen) {
      wasFrozen = inert
      setThaws((count) => count + 1)
    }
    if (inert) return
    const rowGap = Number.parseFloat(getComputedStyle(list).rowGap)
    setGap(Number.isFinite(rowGap) ? rowGap : 0)
    const next = Math.round(list.getBoundingClientRect().top - root.getBoundingClientRect().top + root.scrollTop)
    const previous = untrack(margin)
    const step = nextMarginCompensation({
      measured: measuredMargin,
      previous,
      next,
      scrollTop: root.scrollTop,
      compensate: input.compensate?.(),
    })
    measuredMargin = step.measured
    if (!step.changed) return
    setMargin(next)
    if (step.targetTop !== undefined) write(root, step.targetTop)
  }

  onMount(() => {
    const list = input.list()
    const root = input.scroller()
    if (!list || !root) return
    virtualizer._willUpdate()
    settledWidth = list.offsetWidth
    measureLayout()
    let scheduled: number | undefined
    const observer = new ResizeObserver(() => {
      trackWidth()
      if (scheduled !== undefined) return
      scheduled = requestAnimationFrame(() => {
        scheduled = undefined
        measureLayout()
      })
    })
    observer.observe(list)
    observer.observe(root)
    if (list.parentElement) observer.observe(list.parentElement)
    const onSelectionChange = () => {
      const next = selectionRowIndexes(input.list(), window.getSelection())
      setSelectionPinned((previous) => previous.length === next.length && previous.every((value, index) => value === next[index]) ? previous : next)
    }
    document.addEventListener("selectionchange", onSelectionChange)
    onCleanup(() => {
      observer.disconnect()
      document.removeEventListener("selectionchange", onSelectionChange)
      if (scheduled !== undefined) cancelAnimationFrame(scheduled)
    })
  })

  createEffect(() => {
    input.layout?.()
    measureLayout()
  })

  // The virtualizer anchors an inserted row before the list's new height reaches the DOM, where the
  // browser clamps the write; repeat it once the DOM has caught up.
  let previousKeys = untrack(input.keys)
  createEffect(() => {
    const next = input.keys()
    const previous = previousKeys
    previousKeys = next
    const root = input.scroller()
    const anchored = untrack(() => virtualizer.scrollOffset)
    if (!root || frozen() || anchored === null) return
    if (!shouldReapplyAnchoredOffset({ previousKeys: previous, nextKeys: next, compensate: input.compensate?.() })) return
    write(root, anchored)
  })

  const rendered = createMemo<readonly string[]>((previous) => {
    thaws()
    const items = virtualizer.getVirtualItems().map((item) => String(item.key))
    return resolveRenderedKeys({
      previous,
      items,
      indexByKey: indexByKey(),
      retain: frozen() || input.retainWindow?.() === true,
      extras: [revealed(), input.pinnedKey?.()],
    })
  }, [], { equals: sameKeys })

  createEffect(() => {
    const extra = revealed()
    if (extra !== undefined && virtualizer.getVirtualItems().some((item) => item.key === extra)) setRevealed(undefined)
  })

  return {
    virtualizer,
    rendered,
    indexByKey,
    margin,
    measureLayout,
    write,
    writing: () => writing,
    reveal: setRevealed,
    release: (key: string) => setRevealed((current) => current === key ? undefined : current),
    row(key: string) {
      const index = createMemo(() => indexByKey().get(key) ?? -1)
      const top = createMemo((previous: number) => {
        const item = virtualizer.getVirtualItems().find((entry) => entry.key === key) ?? virtualizer.measurementsCache[index()]
        return item === undefined ? previous : item.start - margin()
      }, 0)
      onCleanup(() => virtualizer.measureElement(null))
      const measure = (element: HTMLElement) => createEffect(() => {
        index()
        virtualizer.measureElement(element)
      })
      return { index, top, measure }
    },
  }
}
