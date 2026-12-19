export type Anchor = { readonly x: number; readonly y: number }
export type Viewport = { readonly width: number; readonly height: number }
type PillStorage = Pick<Storage, "getItem" | "setItem" | "removeItem">

export const pillGeometry = { compact: { width: 302, height: 46 }, open: { width: 444, height: 110 }, inset: 16, gutter: 32, edge: 12, top: 7, bottom: 9, step: 16 } as const

const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value))

export const pillSize = (open: boolean, viewport: Viewport) => ({
  width: Math.min(open ? pillGeometry.open.width : pillGeometry.compact.width, viewport.width - pillGeometry.gutter),
  height: open ? pillGeometry.open.height : pillGeometry.compact.height,
})

export function placePill(anchor: Anchor | undefined, viewport: Viewport, open: boolean) {
  const size = pillSize(open, viewport)
  const x = anchor ? anchor.x * viewport.width : viewport.width / 2
  const y = anchor ? anchor.y * viewport.height : Math.min(pillGeometry.inset, viewport.height * 0.04)
  return {
    left: clamp(x, size.width / 2 + pillGeometry.edge, viewport.width - size.width / 2 - pillGeometry.edge),
    top: clamp(y, pillGeometry.top, viewport.height - size.height - pillGeometry.bottom),
  }
}

export function anchorAt(left: number, top: number, viewport: Viewport): Anchor {
  return { x: clamp(left / viewport.width, 0, 1), y: clamp(top / viewport.height, 0, 1) }
}

export function nudgePill(anchor: Anchor | undefined, key: string, viewport: Viewport, open: boolean): Anchor | undefined {
  if (key === "Home") return undefined
  const offset: Record<string, readonly [number, number]> = {
    ArrowLeft: [-pillGeometry.step, 0], ArrowRight: [pillGeometry.step, 0], ArrowUp: [0, -pillGeometry.step], ArrowDown: [0, pillGeometry.step],
  }
  const move = offset[key]
  if (!move) return anchor
  const at = placePill(anchor, viewport, open)
  const next = placePill(anchorAt(at.left + move[0], at.top + move[1], viewport), viewport, open)
  return anchorAt(next.left, next.top, viewport)
}

export const pillStorageKey = (screen: { readonly width: number; readonly height: number }) => `ycoding.live-control.anchor.v1:${String(screen.width)}x${String(screen.height)}`

export function readAnchor(storage: PillStorage | undefined, key: string): Anchor | undefined {
  const raw = storage?.getItem(key)
  if (!raw) return undefined
  const value: unknown = (() => { try { return JSON.parse(raw) } catch { return undefined } })()
  if (typeof value !== "object" || value === null) return undefined
  const x: unknown = Reflect.get(value, "x")
  const y: unknown = Reflect.get(value, "y")
  return typeof x === "number" && typeof y === "number" && Number.isFinite(x) && Number.isFinite(y) && x >= 0 && x <= 1 && y >= 0 && y <= 1 ? { x, y } : undefined
}

export function writeAnchor(storage: PillStorage | undefined, key: string, anchor: Anchor | undefined) {
  if (!storage) return false
  try {
    if (anchor) storage.setItem(key, JSON.stringify(anchor))
    else storage.removeItem(key)
    return true
  } catch {
    return false
  }
}

export function browserPillStorage(): PillStorage | undefined {
  try {
    return typeof window === "object" ? window.localStorage : undefined
  } catch {
    return undefined
  }
}
