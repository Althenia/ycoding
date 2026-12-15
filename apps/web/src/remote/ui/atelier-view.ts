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

/** Selects the view a shortcut names and consumes the key, so a focused composer never receives the character. */
export function runAtelierShortcut(event: Pick<KeyboardEvent, "code" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "isComposing" | "defaultPrevented" | "preventDefault">, current: AtelierView, select: (view: AtelierView) => void): boolean {
  if (event.defaultPrevented) return false
  const shortcut = atelierShortcut(event)
  if (shortcut === undefined) return false
  event.preventDefault()
  select(shortcut.kind === "select" ? shortcut.view : nextAtelierView(current, shortcut.step))
  return true
}

/** What the client remembers about one Session's views, so a view that is not mounted comes back as it was left. */
export type AtelierMemory = {
  readonly zoom: number
  readonly anchor?: TranscriptPosition
  readonly scroll: { readonly board?: number; readonly timeline?: number }
  readonly origin?: { readonly view: Exclude<AtelierView, "focus">; readonly sheet: string }
}

const blank: AtelierMemory = { zoom: 1, scroll: {} }

/**
 * The Session view preference and the per-Session view memory: client view state only. Without a stored
 * choice, phones open Focus and wider screens the Canvas. `leave` runs before every change of view.
 */
export function createAtelierView(phone: () => boolean, storage: StorageLike | null | undefined = browserStorage(), leave?: (from: AtelierView) => void, activeSession?: () => string | undefined) {
  const [stored, setStored] = createSignal(readStored(storage, ATELIER_VIEW_KEY, parse))
  const [memories, setMemories] = createStore<Record<string, AtelierMemory>>({})
  const [created, setCreated] = createSignal<string>()
  const [initialFocus, setInitialFocus] = createSignal(false)
  const [viewEpoch, setViewEpoch] = createSignal(0)
  const inCreatedSession = () => created() !== undefined && activeSession?.() === created()
  const view = (): AtelierView => initialFocus() && inCreatedSession() ? "focus" : stored() ?? (phone() ? "focus" : "board")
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
    set: (next: AtelierView) => {
      const from = view()
      if (next !== from) {
        leave?.(from)
        setViewEpoch(value => value + 1)
      }
      setStored(next)
      setInitialFocus(false)
      writeStored(storage, ATELIER_VIEW_KEY, next)
    },
    memory,
    remember,
    rememberScroll: (sessionID: string, from: Exclude<AtelierView, "focus">, top: number) => remember(sessionID, { scroll: { ...memory(sessionID).scroll, [from]: top } }),
  }
}

export type AtelierViewStore = ReturnType<typeof createAtelierView>
