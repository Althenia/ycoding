import { createSignal } from "solid-js"
import { createStore } from "solid-js/store"
import { browserStorage, readStored, writeStored, type StorageLike } from "../../lib/storage"
import type { TranscriptPosition } from "./transcript-nav"

export const ATELIER_VIEW_KEY = "ycoding.remote.view"

export const ATELIER_VIEWS = [
  { id: "board", label: "Board", shortcut: "Alt+1", code: "Digit1" },
  { id: "focus", label: "Focus", shortcut: "Alt+2", code: "Digit2" },
  { id: "timeline", label: "Timeline", shortcut: "Alt+3", code: "Digit3" },
] as const

export type AtelierView = (typeof ATELIER_VIEWS)[number]["id"]

export const ATELIER_NEXT_SHORTCUT = "Alt+]"
export const ATELIER_PREVIOUS_SHORTCUT = "Alt+["

const parse = (raw: string): AtelierView | undefined => ATELIER_VIEWS.find((entry) => entry.id === raw)?.id

export const atelierTabID = (view: AtelierView) => `atelier-tab-${view}`
export const ATELIER_PANEL_ID = "atelier-view-panel"

/** The view one step from `current`, wrapping at both ends. */
export function nextAtelierView(current: AtelierView, step: 1 | -1): AtelierView {
  const index = ATELIER_VIEWS.findIndex((entry) => entry.id === current)
  return ATELIER_VIEWS[(index + step + ATELIER_VIEWS.length) % ATELIER_VIEWS.length]!.id
}

/** The tab a navigation key moves to from `current`; unmodified keys only, so browser history and word-jump chords pass through. */
export function atelierTabTarget(event: Pick<KeyboardEvent, "key" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey">, current: AtelierView): AtelierView | undefined {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return undefined
  if (event.key === "ArrowRight") return nextAtelierView(current, 1)
  if (event.key === "ArrowLeft") return nextAtelierView(current, -1)
  if (event.key === "Home") return ATELIER_VIEWS[0].id
  if (event.key === "End") return ATELIER_VIEWS.at(-1)!.id
  return undefined
}

export type AtelierShortcut = { readonly kind: "select"; readonly view: AtelierView } | { readonly kind: "step"; readonly step: 1 | -1 }

/** Alt+1/2/3 select a view, Alt+] and Alt+[ step through them. Matched by physical key so macOS Option characters never decide it. */
export function atelierShortcut(event: Pick<KeyboardEvent, "code" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "isComposing">): AtelierShortcut | undefined {
  if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing) return undefined
  if (event.code === "BracketRight") return { kind: "step", step: 1 }
  if (event.code === "BracketLeft") return { kind: "step", step: -1 }
  const entry = ATELIER_VIEWS.find((candidate) => candidate.code === event.code)
  return entry === undefined ? undefined : { kind: "select", view: entry.id }
}

/** A bare 1, 2 or 3 names a view; modified, repeated and composed keys never do. */
export function plainAtelierView(event: Pick<KeyboardEvent, "code" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "isComposing"> & { readonly repeat?: boolean }): AtelierView | undefined {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing || event.repeat) return undefined
  return ATELIER_VIEWS.find((candidate) => candidate.code === event.code)?.id
}

const OWN_KEYS = 'input, textarea, select, canvas, [contenteditable]:not([contenteditable="false"]), [role="textbox"], [role="combobox"], [role="slider"], [role="spinbutton"], [role="listbox"], [role="menu"], [role="menuitem"], [data-model-commands]'
const OVERLAYS = 'dialog[open], [aria-modal="true"], .overlay'

/** True when a bare digit belongs to something else: a text field, selected text, an open overlay or a focused control with its own commands. */
export function plainShortcutBlocked(target: EventTarget | null): boolean {
  if (typeof document === "undefined") return true
  const element = target instanceof Element ? target : document.activeElement
  if (element?.closest(OWN_KEYS) != null) return true
  if (document.querySelector(OVERLAYS) !== null) return true
  const selection = typeof getSelection === "function" ? getSelection() : null
  return selection !== null && !selection.isCollapsed
}

/**
 * Selects the view a shortcut names and consumes the key, so a focused composer never receives the character.
 * Bare 1, 2 and 3 select a view only when `plainBlocked` is given and reports that the digit is free.
 */
export function runAtelierShortcut(event: Pick<KeyboardEvent, "code" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "isComposing" | "defaultPrevented" | "preventDefault"> & { readonly repeat?: boolean }, current: AtelierView, select: (view: AtelierView) => void, plainBlocked?: () => boolean): boolean {
  if (event.defaultPrevented) return false
  const shortcut = atelierShortcut(event)
  if (shortcut === undefined) {
    const view = plainBlocked === undefined || plainBlocked() ? undefined : plainAtelierView(event)
    if (view === undefined) return false
    event.preventDefault()
    select(view)
    return true
  }
  event.preventDefault()
  select(shortcut.kind === "select" ? shortcut.view : nextAtelierView(current, shortcut.step))
  return true
}

/** A bare slash focuses the composer where the slash is not text, so typing a slash in any field still types it; nothing is consumed unless a composer took the focus. */
export function runComposerShortcut(
  event: Pick<KeyboardEvent, "key" | "altKey" | "ctrlKey" | "metaKey" | "isComposing" | "defaultPrevented" | "preventDefault"> & { readonly repeat?: boolean },
  blocked: () => boolean,
  focusComposer: () => boolean,
): boolean {
  if (event.defaultPrevented || event.key !== "/" || event.altKey || event.ctrlKey || event.metaKey || event.isComposing || event.repeat) return false
  if (blocked() || !focusComposer()) return false
  event.preventDefault()
  return true
}

/** What the client remembers about one Session's views, so a view that is not mounted comes back as it was left. */
export type AtelierMemory = {
  readonly zoom: number
  readonly anchor?: TranscriptPosition
  readonly scroll: { readonly board?: number; readonly timeline?: number }
  readonly origin?: { readonly view: Exclude<AtelierView, "focus">; readonly sheet: string }
}

/** A view change cross-fades inside one browser view transition unless motion is reduced or switched off, or Stop control is on screen: a transition makes the page unclickable while it runs. */
function viewTransitionAllowed() {
  if (typeof document === "undefined" || typeof document.startViewTransition !== "function") return false
  return !matchMedia("(prefers-reduced-motion: reduce)").matches && document.documentElement.dataset.animations !== "off" && document.documentElement.dataset.liveControl === undefined
}

const VIEWER = ".intelligent-block .scene-view__stage"
const VIEWER_NAME = "answer-viewer"
let switching = 0

const NARROW_WINDOW = 840
const VIEWER_SHIFT = 450

const stageWidth = (stage: HTMLElement | null) => stage?.getBoundingClientRect?.().width

function tagViewer(document: Document, before?: number) {
  untagViewers(document)
  const stage = document.querySelector<HTMLElement>(VIEWER)
  if (stage === null) return
  const after = before === undefined ? undefined : stageWidth(stage)
  if (before !== undefined && after !== undefined && Math.abs(after - before) >= VIEWER_SHIFT) return
  stage.style.viewTransitionName = VIEWER_NAME
}

function untagViewers(document: Document) {
  for (const stage of document.querySelectorAll<HTMLElement>(VIEWER)) stage.style.viewTransitionName = ""
}

export function transitionViewer(apply: () => void) {
  if (!viewTransitionAllowed()) return apply()
  const page = document
  const root = page.documentElement
  const morphs = !(typeof innerWidth === "number" && innerWidth <= NARROW_WINDOW)
  root.classList.add("atelier-switching")
  if (morphs) tagViewer(page)
  const before = morphs ? stageWidth(page.querySelector<HTMLElement>(VIEWER)) : undefined
  switching++
  void page.startViewTransition(async () => {
    apply()
    await Promise.resolve()
    if (morphs) tagViewer(page, before)
  }).finished.finally(() => {
    if (--switching > 0) return
    root.classList.remove("atelier-switching")
    untagViewers(page)
  })
}

const blank: AtelierMemory = { zoom: 1, scroll: {} }

/**
 * The Session view preference and the per-Session view memory: client view state only. Without a stored
 * choice every screen opens Focus. `leave` runs before every change of view.
 */
export function createAtelierView(_phone: () => boolean, storage: StorageLike | null | undefined = browserStorage(), leave?: (from: AtelierView) => void, activeSession?: () => string | undefined) {
  const [stored, setStored] = createSignal(readStored(storage, ATELIER_VIEW_KEY, parse))
  const [memories, setMemories] = createStore<Record<string, AtelierMemory>>({})
  const [created, setCreated] = createSignal<string>()
  const [initialFocus, setInitialFocus] = createSignal(false)
  const [viewEpoch, setViewEpoch] = createSignal(0)
  const inCreatedSession = () => created() !== undefined && activeSession?.() === created()
  const view = (): AtelierView => initialFocus() && inCreatedSession() ? "focus" : stored() ?? "focus"
  const memory = (sessionID: string | undefined): AtelierMemory => (sessionID === undefined ? undefined : memories[sessionID]) ?? blank
  const remember = (sessionID: string, patch: Partial<AtelierMemory>) => setMemories(sessionID, { ...memory(sessionID), ...patch })
  return {
    view,
    viewEpoch,
    inCreatedSession,
    focusCreated: (sessionID: string) => {
      const from = view()
      setCreated(sessionID)
      setInitialFocus(true)
      if (view() !== from) setViewEpoch(value => value + 1)
    },
    clearCreated: () => {
      const from = view()
      setCreated(undefined)
      if (view() !== from) setViewEpoch(value => value + 1)
    },
    set: (next: AtelierView, immediate = false) => {
      const from = view()
      const apply = () => {
        if (next !== from) {
          leave?.(from)
          setViewEpoch(value => value + 1)
        }
        setStored(next)
        setInitialFocus(false)
        writeStored(storage, ATELIER_VIEW_KEY, next)
      }
      if (immediate || next === from) return apply()
      transitionViewer(apply)
    },
    memory,
    remember,
    rememberScroll: (sessionID: string, from: Exclude<AtelierView, "focus">, top: number) => remember(sessionID, { scroll: { ...memory(sessionID).scroll, [from]: top } }),
  }
}

export type AtelierViewStore = ReturnType<typeof createAtelierView>
