export type WorkbenchPanel = "sessions" | "changes" | "companion"
export type DockEdge = "left" | "right" | "bottom"
export type DropTarget = DockEdge | "float"
export type ResizeHandle = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw"
export type Rect = { readonly x: number; readonly y: number; readonly width: number; readonly height: number }
export type Bounds = { readonly width: number; readonly height: number }

export type PanelLayout = {
  readonly open: Readonly<Record<string, boolean>>
  readonly collapsed: boolean
  readonly expanded: boolean
  readonly mode: "docked" | "floating"
  readonly edge: DockEdge
  readonly sizes: Readonly<Partial<Record<DockEdge, number>>>
  readonly floating?: Rect
  readonly tab?: string
}
export type SheetLayout = { readonly open: Readonly<Record<string, boolean>>; readonly height: number; readonly expanded: boolean; readonly tab?: string }
export type WorkbenchLayout = {
  readonly version: 1
  readonly wide: Readonly<Record<WorkbenchPanel, PanelLayout>>
  readonly compact: Readonly<Record<WorkbenchPanel, SheetLayout>>
}

export const minimumPanel = { width: 240, height: 160 }
export const dropMargin = 48
export const sheetHeights = { minimum: 0.3, initial: 0.6, maximum: 1 }
const composerReserve = 120

const panelDefaults: Readonly<Record<WorkbenchPanel, PanelLayout>> = {
  sessions: { open: {}, collapsed: false, expanded: false, mode: "docked", edge: "left", sizes: {} },
  changes: { open: {}, collapsed: false, expanded: false, mode: "docked", edge: "right", sizes: {} },
  companion: { open: {}, collapsed: false, expanded: false, mode: "docked", edge: "right", sizes: {} },
}
const sheetDefault: SheetLayout = { open: {}, height: sheetHeights.initial, expanded: false }

export const defaultWorkbench = (): WorkbenchLayout => ({ version: 1, wide: panelDefaults, compact: { sessions: sheetDefault, changes: sheetDefault, companion: sheetDefault } })

export const workbenchKey = (profile: string | undefined, workbench: string) => `ycoding.workbench:${profile ?? "local"}:${workbench}`

const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const finite = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value)
const flags = (value: unknown) => record(value) ? Object.fromEntries(Object.entries(value).filter((entry): entry is [string, boolean] => typeof entry[1] === "boolean")) : {}
const text = (value: unknown) => typeof value === "string" && value.length <= 64 ? value : undefined
const edge = (value: unknown, fallback: DockEdge): DockEdge => value === "left" || value === "right" || value === "bottom" ? value : fallback

function readRect(value: unknown): Rect | undefined {
  if (!record(value) || ![value.x, value.y, value.width, value.height].every(finite)) return undefined
  return { x: Number(value.x), y: Number(value.y), width: Number(value.width), height: Number(value.height) }
}

function readPanel(value: unknown, fallback: PanelLayout): PanelLayout {
  if (!record(value)) return fallback
  const stored = record(value.sizes) ? value.sizes : {}
  const sizes = Object.fromEntries((["left", "right", "bottom"] as const).flatMap((key) => finite(stored[key]) ? [[key, Number(stored[key])]] : []))
  const floating = readRect(value.floating)
  const tab = text(value.tab)
  return {
    open: flags(value.open), collapsed: value.collapsed === true, expanded: value.expanded === true,
    mode: value.mode === "floating" && floating !== undefined ? "floating" : "docked", edge: edge(value.edge, fallback.edge), sizes,
    ...(floating === undefined ? {} : { floating }), ...(tab === undefined ? {} : { tab }),
  }
}

function readSheet(value: unknown): SheetLayout {
  if (!record(value)) return sheetDefault
  const tab = text(value.tab)
  return { open: flags(value.open), height: finite(value.height) ? clamp(value.height, sheetHeights.minimum, sheetHeights.maximum) : sheetHeights.initial,
    expanded: value.expanded === true, ...(tab === undefined ? {} : { tab }) }
}

export function readWorkbench(raw: string | undefined): WorkbenchLayout | undefined {
  if (raw === undefined) return undefined
  const value = (() => { try { return JSON.parse(raw) as unknown } catch { return undefined } })()
  if (!record(value) || value.version !== 1 || !record(value.wide) || !record(value.compact)) return defaultWorkbench()
  const wide = value.wide, compact = value.compact
  return { version: 1,
    wide: { sessions: readPanel(wide.sessions, panelDefaults.sessions), changes: readPanel(wide.changes, panelDefaults.changes), companion: readPanel(wide.companion, panelDefaults.companion) },
    compact: { sessions: readSheet(compact.sessions), changes: readSheet(compact.changes), companion: readSheet(compact.companion) } }
}

export function migrateReadingPanels(legacy: string | undefined, workbench: string): WorkbenchLayout {
  const layout = defaultWorkbench()
  const split = legacy?.lastIndexOf(":") ?? -1
  if (legacy === undefined || split < 0) return layout
  const scope = (() => { try { return JSON.parse(legacy.slice(0, split)) as unknown } catch { return undefined } })()
  const intent = legacy.slice(split + 1)
  if (!Array.isArray(scope) || scope[0] !== workbench || typeof scope[2] !== "string" || scope[3] === true) return layout
  const view = scope[2]
  const opened = (panel: WorkbenchPanel) => ({ ...layout.wide[panel], open: { [view]: intent === "both" || intent === (panel === "sessions" ? "left" : "right") } })
  return { ...layout, wide: { ...layout.wide, sessions: opened("sessions"), changes: opened("changes") } }
}

export const clamp = (value: number, low: number, high: number) => Math.min(Math.max(value, low), Math.max(low, high))

export function clampRect(rect: Rect, bounds: Bounds): Rect {
  const width = clamp(rect.width, Math.min(minimumPanel.width, bounds.width), bounds.width)
  const height = clamp(rect.height, Math.min(minimumPanel.height, bounds.height), bounds.height)
  return { x: clamp(rect.x, 0, bounds.width - width), y: clamp(rect.y, 0, bounds.height - height), width, height }
}

export function clampDock(size: number, side: DockEdge, bounds: Bounds, panel?: WorkbenchPanel) {
  if (panel === "companion" && side !== "bottom") return bounds.width < 780 ? Math.min(394, bounds.width) : clamp(size, 304, Math.floor(bounds.width * 0.45))
  return side === "bottom"
    ? clamp(size, Math.min(minimumPanel.height, bounds.height), bounds.height - composerReserve)
    : clamp(size, Math.min(minimumPanel.width, bounds.width), bounds.width - minimumPanel.width)
}

export function dropTarget(point: { readonly x: number; readonly y: number }, bounds: Bounds): DropTarget {
  if (point.x <= dropMargin) return "left"
  if (point.x >= bounds.width - dropMargin) return "right"
  if (point.y >= bounds.height - dropMargin) return "bottom"
  return "float"
}

export function resizeRect(rect: Rect, handle: ResizeHandle, dx: number, dy: number, bounds: Bounds): Rect {
  const west = handle.includes("w"), east = handle.includes("e"), north = handle.startsWith("n"), south = handle.startsWith("s")
  const left = west ? clamp(rect.x + dx, 0, rect.x + rect.width - minimumPanel.width) : rect.x
  const top = north ? clamp(rect.y + dy, 0, rect.y + rect.height - minimumPanel.height) : rect.y
  const right = east ? clamp(rect.x + rect.width + dx, rect.x + minimumPanel.width, bounds.width) : rect.x + rect.width
  const bottom = south ? clamp(rect.y + rect.height + dy, rect.y + minimumPanel.height, bounds.height) : rect.y + rect.height
  return { x: left, y: top, width: right - left, height: bottom - top }
}

export function placePanel(layout: PanelLayout, target: DropTarget, rect: Rect, bounds: Bounds): PanelLayout {
  return target === "float"
    ? { ...layout, mode: "floating", expanded: false, floating: clampRect(rect, bounds) }
    : { ...layout, mode: "docked", expanded: false, edge: target }
}

export const panelOpen = (layout: PanelLayout | SheetLayout, view: string) => layout.open[view] === true
export const withOpen = <T extends PanelLayout | SheetLayout>(layout: T, view: string, open: boolean): T => ({ ...layout, open: { ...layout.open, [view]: open } })
