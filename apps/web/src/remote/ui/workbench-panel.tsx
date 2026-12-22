import { For, Show, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import type { ReadingRoom } from "./reading-room"
import { clamp, clampDock, clampRect, dropTarget, placePanel, resizeRect, sheetHeights, type Bounds, type DockEdge, type DropTarget, type PanelLayout, type Rect, type ResizeHandle, type WorkbenchPanel } from "./workbench-layout"

export type Workarea = Bounds & { readonly host: DOMRect }

const handles: readonly ResizeHandle[] = ["n", "s", "e", "w", "ne", "nw", "se", "sw"]
const handleCursor = (handle: ResizeHandle) => handle === "n" || handle === "s" ? "resize-y" : handle === "e" || handle === "w" ? "resize-x" : handle === "ne" || handle === "sw" ? "resize-nesw" : "resize-nwse"

export function createWorkarea() {
  const [workarea, setWorkarea] = createSignal<Workarea>()
  const area = (element: HTMLDivElement) => {
    const measure = () => { if (element.parentElement) setWorkarea(measureWorkarea(element.parentElement)) }
    const observer = new ResizeObserver(measure)
    onMount(() => {
      const host = element.parentElement
      if (!host) return
      observer.observe(host)
      const scroll = host.querySelector(":scope > .workspace__scroll")
      if (scroll) observer.observe(scroll)
      const composer = host.querySelector(".composer__body")
      if (composer) observer.observe(composer)
      window.addEventListener("resize", measure)
      measure()
    })
    onCleanup(() => {
      observer.disconnect()
      window.removeEventListener("resize", measure)
    })
  }
  return [workarea, area] as const
}

export function measureWorkarea(host: HTMLElement): Workarea {
  const bounds = host.getBoundingClientRect()
  const top = host.querySelector(":scope > .interaction-control")?.getBoundingClientRect().bottom ?? bounds.top
  const box = new DOMRect(bounds.left, top, bounds.width, Math.max(0, bounds.bottom - top))
  const composer = host.querySelector(".composer__body")?.getBoundingClientRect()
  const bottom = composer && composer.top > box.top + 160 && composer.top <= box.bottom ? composer.top - 8 : box.bottom
  return { width: box.width, height: Math.max(0, bottom - box.top), host: box }
}

function defaultFloating(bounds: Bounds): Rect {
  const width = Math.min(420, bounds.width), height = Math.round(bounds.height * 0.7)
  return clampRect({ x: Math.round((bounds.width - width) / 2), y: Math.round(bounds.height * 0.1), width, height }, bounds)
}

function edgeRect(layout: PanelLayout, side: DockEdge, bounds: Bounds, current: Rect, panel: WorkbenchPanel): Rect {
  const size = layout.sizes[side] ?? (side === "bottom" ? Math.round(bounds.height * 0.4) : current.width)
  if (side === "bottom") return { x: 0, y: bounds.height - clampDock(size, side, bounds), width: bounds.width, height: clampDock(size, side, bounds) }
  const width = clampDock(size, side, bounds, panel)
  return { x: side === "left" ? 0 : bounds.width - width, y: 0, width, height: bounds.height }
}

export function WorkbenchPanelFrame(props: {
  readonly room: ReadingRoom
  readonly side: WorkbenchPanel
  readonly workarea: () => Workarea | undefined
  readonly title?: string
  readonly heading?: string
  readonly actions?: JSX.Element
  readonly id?: string
  readonly class?: string
  readonly ref?: (element: HTMLElement) => void
  readonly inert?: boolean
  readonly onClose?: () => void
  readonly onDockSide?: (side: "left" | "right") => void
  readonly children: JSX.Element
}): JSX.Element {
  const room = props.room
  const close = () => props.onClose ? props.onClose() : room.close(props.side)
  const label = () => props.title ?? room.label(props.side)
  const heading = () => props.heading ?? label()
  const layout = () => room.panel(props.side)
  const [live, setLive] = createSignal<{ readonly rect?: Rect; readonly size?: number }>()
  const [drop, setDrop] = createSignal<{ readonly target: DropTarget; readonly rect: Rect }>()
  const [menu, setMenu] = createSignal(false)
  const [moving, setMoving] = createSignal(false)
  let element: HTMLElement | undefined
  let menuButton: HTMLButtonElement | undefined
  let gesture: { readonly cancel: () => void } | undefined
  const bounds = () => measureWorkarea(element!.parentElement!)
  const current = (): Rect => {
    const box = element?.getBoundingClientRect()
    const host = bounds().host
    return box ? { x: box.left - host.left, y: box.top - host.top, width: box.width, height: box.height } : defaultFloating(bounds())
  }
  const floating = (area: Bounds = bounds()) => clampRect(live()?.rect ?? layout().floating ?? defaultFloating(area), area)
  const dockSize = () => live()?.size ?? layout().sizes[layout().edge]
  const style = (): JSX.CSSProperties => {
    const area = props.workarea()
    if (area === undefined) return {}
    if (layout().expanded) return { left: "0px", top: "0px", width: `${area.width}px`, height: `${area.height}px` }
    if (layout().mode === "floating") {
      const rect = floating(area)
      return { left: `${rect.x}px`, top: `${rect.y}px`, width: `${rect.width}px`, ...(layout().collapsed ? {} : { height: `${rect.height}px` }) }
    }
    if (layout().edge === "bottom") {
      const size = clampDock(dockSize() ?? Math.round(area.height * 0.4), "bottom", area)
      return layout().collapsed ? { left: "0px", width: `${area.width}px`, bottom: `${area.host.height - area.height}px` }
        : { left: "0px", width: `${area.width}px`, top: `${area.height - size}px`, height: `${size}px` }
    }
    const size = dockSize() ?? (props.side === "companion" ? 358 : undefined)
    return size === undefined ? {} : { "--reader-dock-size": `${clampDock(size, layout().edge, area, props.side)}px` }
  }
  const commit = (change: (panel: PanelLayout) => PanelLayout) => {
    const before = layout()
    const after = change(before)
    room.update(props.side, () => after)
    if (props.onDockSide && after.mode === "docked" && (after.edge === "left" || after.edge === "right") && (before.mode !== "docked" || before.edge !== after.edge)) {
      props.onDockSide(after.edge)
    }
  }
  const finish = () => {
    gesture = undefined
    setMoving(false)
    setLive(undefined)
    setDrop(undefined)
  }
  const track = (event: PointerEvent, move: (dx: number, dy: number, at: PointerEvent) => void, end: (dx: number, dy: number, at: PointerEvent) => void) => {
    const startX = event.clientX, startY = event.clientY, target = event.currentTarget
    if (!(target instanceof HTMLElement)) return
    target.setPointerCapture(event.pointerId)
    const moved = (next: PointerEvent) => move(next.clientX - startX, next.clientY - startY, next)
    const ended = (next: PointerEvent) => {
      const active = gesture !== undefined
      release()
      if (active) end(next.clientX - startX, next.clientY - startY, next)
      finish()
    }
    const escape = (next: KeyboardEvent) => {
      if (next.key !== "Escape") return
      next.preventDefault()
      next.stopPropagation()
      release()
      finish()
    }
    const release = () => {
      target.removeEventListener("pointermove", moved)
      target.removeEventListener("pointerup", ended)
      target.removeEventListener("pointercancel", ended)
      window.removeEventListener("keydown", escape, true)
      if (target.hasPointerCapture(event.pointerId)) target.releasePointerCapture(event.pointerId)
    }
    gesture = { cancel: release }
    target.addEventListener("pointermove", moved)
    target.addEventListener("pointerup", ended)
    target.addEventListener("pointercancel", ended)
    window.addEventListener("keydown", escape, true)
  }
  const startMove = (event: PointerEvent) => {
    if (event.button !== 0 || event.target instanceof Element && event.target.closest("button:not(.reader-panel__grip), a, input, [role=menu]")) return
    event.preventDefault()
    const start = current()
    const size = layout().mode === "floating" ? start : layout().floating ?? defaultFloating(bounds())
    const translated = (dx: number, dy: number) => clampRect({ x: start.x + dx, y: start.y + dy, width: size.width, height: size.height }, bounds())
    setMoving(true)
    const target = (at: PointerEvent) => dropTarget({ x: at.clientX - bounds().host.left, y: at.clientY - bounds().host.top }, bounds())
    track(event, (dx, dy, at) => {
      if (Math.abs(dx) + Math.abs(dy) < 4) return
      const next = target(at)
      setDrop({ target: next, rect: next === "float" ? translated(dx, dy) : edgeRect(layout(), next, bounds(), start, props.side) })
    }, (dx, dy, at) => {
      if (Math.abs(dx) + Math.abs(dy) < 4) return
      const next = target(at)
      commit(panel => placePanel(panel, next, translated(dx, dy), bounds()))
    })
  }
  const startResize = (handle: ResizeHandle) => (event: PointerEvent) => {
    if (event.button !== 0) return
    event.preventDefault()
    event.stopPropagation()
    const start = floating()
    track(event, (dx, dy) => setLive({ rect: resizeRect(start, handle, dx, dy, bounds()) }), (dx, dy) => {
      const rect = resizeRect(start, handle, dx, dy, bounds())
      commit(panel => ({ ...panel, floating: rect }))
    })
  }
  const startDivider = (event: PointerEvent) => {
    if (event.button !== 0) return
    event.preventDefault()
    event.stopPropagation()
    const side = layout().edge
    const start = side === "bottom" ? current().height : current().width
    const size = (dx: number, dy: number) => clampDock(side === "left" ? start + dx : side === "right" ? start - dx : start - dy, side, bounds(), props.side)
    track(event, (dx, dy) => setLive({ size: size(dx, dy) }), (dx, dy) => commit(panel => ({ ...panel, sizes: { ...panel.sizes, [side]: size(dx, dy) } })))
  }
  const resizeDock = (delta: number) => {
    const side = layout().edge
    const start = side === "bottom" ? current().height : current().width
    commit(panel => ({ ...panel, sizes: { ...panel.sizes, [side]: clampDock(start + delta, side, bounds(), props.side) } }))
  }
  const keyMove = (event: KeyboardEvent) => {
    const step = props.side === "companion" && layout().mode === "docked" && layout().edge !== "bottom" ? 25 : 16
    const dx = event.key === "ArrowRight" ? step : event.key === "ArrowLeft" ? -step : 0
    const dy = event.key === "ArrowDown" ? step : event.key === "ArrowUp" ? -step : 0
    if (!dx && !dy) return
    event.preventDefault()
    if (layout().mode === "docked") {
      const side = layout().edge
      return resizeDock(side === "left" ? dx : side === "right" ? -dx : -dy)
    }
    const rect = floating()
    commit(panel => ({ ...panel, floating: event.shiftKey ? resizeRect(rect, "se", dx, dy, bounds()) : clampRect({ ...rect, x: rect.x + dx, y: rect.y + dy }, bounds()) }))
  }
  const flipTarget = () => layout().mode === "docked" && layout().edge === "left" ? "right" : "left"
  const flipSide = () => layout().mode === "docked" && (layout().edge === "left" || layout().edge === "right") ? layout().edge : undefined
  const flipLabel = () => flipSide() ? `Move panel to ${flipTarget()} side` : "Move panel to the other side"
  const flipPanel = () => commit(panel => placePanel(panel, flipTarget(), current(), bounds()))
  const commands = () => [
    ...(["left", "right", "bottom"] as const).map(side => ({ label: `Dock ${side}`, run: () => commit(panel => placePanel(panel, side, current(), bounds())) })),
    { label: "Float", run: () => commit(panel => placePanel(panel, "float", panel.floating ?? defaultFloating(bounds()), bounds())) },
    { label: layout().expanded ? "Restore size" : "Expand to work area", run: () => commit(panel => ({ ...panel, expanded: !panel.expanded, collapsed: false })) },
    { label: layout().collapsed ? "Expand panel" : "Collapse panel", run: () => commit(panel => ({ ...panel, collapsed: !panel.collapsed, expanded: false })) },
    { label: "Close panel", run: close },
    { label: "Reset workbench layout", run: room.reset },
  ]
  const closeMenu = (focus = true) => {
    setMenu(false)
    if (focus) menuButton?.focus({ preventScroll: true })
  }
  onMount(() => {
    const dismiss = (event: Event) => { if (menu() && event.target instanceof Node && !element?.querySelector(".reader-panel__menu")?.contains(event.target)) closeMenu(false) }
    document.addEventListener("pointerdown", dismiss)
    onCleanup(() => {
      document.removeEventListener("pointerdown", dismiss)
      gesture?.cancel()
    })
  })
  return <>
    <aside ref={(node) => { element = node; props.ref?.(node) }} class={props.class ? `reader-panel ${props.class}` : "reader-panel"} id={props.id ?? `reader-${props.side}`} aria-label={label()} aria-hidden={props.inert ? "true" : undefined} inert={props.inert} data-panel={props.side} data-mode={layout().mode} data-edge={layout().edge}
      data-collapsed={layout().collapsed ? "true" : "false"} data-expanded={layout().expanded ? "true" : "false"} style={style()} onKeyDown={event => {
        if (event.key !== "Escape" || event.defaultPrevented) return
        event.preventDefault()
        event.stopPropagation()
        if (menu()) return closeMenu()
        close()
      }}>
      <header class="reader-panel__bar" data-cursor={moving() ? "panning" : "pan"} onPointerDown={startMove}>
        <button type="button" class="reader-panel__grip" data-cursor={moving() ? "panning" : "pan"} aria-label={`Move ${label()} panel`} aria-description="Arrow keys move a floating panel or resize a docked panel. Shift with arrow keys resizes a floating panel." data-tooltip={`Move ${label()} panel`} onKeyDown={keyMove}><Icon name="hand" size={14} /></button>
        <h2>{heading()}</h2>
        {props.actions}
        <div class="reader-panel__menu">
          <button ref={menuButton} type="button" class="reader-panel__menu-button" aria-label={`${label()} panel layout`} data-tooltip={`${label()} panel layout`} aria-haspopup="menu" aria-expanded={menu()} onClick={() => {
            setMenu(!menu())
            if (menu()) queueMicrotask(() => element?.querySelector<HTMLElement>(".reader-panel__menu [role=menuitem]")?.focus())
          }}><Icon name="more" size={16} /></button>
          <Show when={menu()}><div class="reader-panel__options" role="menu" aria-label={`${label()} panel layout`} onKeyDown={event => {
            const items = [...event.currentTarget.querySelectorAll<HTMLElement>("[role=menuitem]")]
            const index = items.findIndex(item => item === document.activeElement)
            const next = event.key === "ArrowDown" ? items[(index + 1) % items.length] : event.key === "ArrowUp" ? items[(index - 1 + items.length) % items.length] : event.key === "Home" ? items[0] : event.key === "End" ? items.at(-1) : undefined
            if (next) { event.preventDefault(); next.focus() }
            if (event.key === "Tab") closeMenu(false)
          }}>
            <For each={commands()}>{command => <button type="button" role="menuitem" tabindex="-1" onClick={() => { closeMenu(command.label !== "Close panel" && command.label !== "Reset workbench layout"); command.run() }}>{command.label}</button>}</For>
          </div></Show>
        </div>
        <Show when={props.side === "companion"}>
          <button type="button" class="reader-panel__flip" aria-label={flipLabel()} aria-description={flipSide() ? `Currently docked ${flipSide()}.` : undefined} data-tooltip={flipLabel()} onClick={flipPanel}><Icon name="panel-left-right-dashed" size={16} /></button>
        </Show>
        <button class="reader-panel__collapse" type="button" aria-label={`Close ${label()}`} data-tooltip={`Close ${label()}`} onClick={close}><Icon name="close" size={14} /></button>
      </header>
      <div class="reader-panel__body" hidden={layout().collapsed}>{props.children}</div>
      <Show when={!layout().collapsed && !layout().expanded}>
        <Show when={layout().mode === "floating"} fallback={<div class="reader-panel__resize" data-resize="divider" data-cursor={layout().edge === "bottom" ? "resize-y" : "resize-x"} role="separator" tabindex="0" aria-label={`Resize ${label()} panel`}
          aria-orientation={layout().edge === "bottom" ? "horizontal" : "vertical"} onPointerDown={startDivider} onKeyDown={keyMove} />}>
          <For each={handles}>{handle => <div class="reader-panel__resize" data-resize={handle} data-cursor={handleCursor(handle)} aria-hidden="true" onPointerDown={startResize(handle)} />}</For>
        </Show>
      </Show>
    </aside>
    <Show when={drop()}>{preview => <div class="reader-drop" data-target={preview().target} aria-hidden="true"
      style={{ left: `${preview().rect.x}px`, top: `${preview().rect.y}px`, width: `${preview().rect.width}px`, height: `${preview().rect.height}px` }} />}</Show>
  </>
}

export function WorkbenchSheetHeader(props: { readonly room: ReadingRoom; readonly side: WorkbenchPanel; readonly onHeight: (height: number | undefined) => void }): JSX.Element {
  const room = props.room
  const label = () => room.label(props.side)
  const sheet = () => room.sheet(props.side)
  const height = () => sheet().expanded ? sheetHeights.maximum : sheet().height
  const set = (value: number) => room.updateSheet(props.side, current => ({ ...current, expanded: false, height: clamp(value, sheetHeights.minimum, sheetHeights.maximum) }))
  const viewport = () => window.visualViewport?.height ?? innerHeight
  return <div class="reader-sheet__head">
    <span class="overlay__title">{label()}</span>
    <div class="reader-sheet__grip" data-cursor="resize-y" role="separator" tabindex="0" aria-orientation="horizontal" aria-label={`Resize ${label()} sheet`}
      aria-valuemin={Math.round(sheetHeights.minimum * 100)} aria-valuemax={100} aria-valuenow={Math.round(height() * 100)}
      onKeyDown={event => {
        const delta = event.key === "ArrowUp" ? 0.1 : event.key === "ArrowDown" ? -0.1 : 0
        if (!delta) return
        event.preventDefault()
        set(height() + delta)
      }}
      onPointerDown={event => {
        const target = event.currentTarget
        target.setPointerCapture(event.pointerId)
        const fraction = (y: number) => clamp((viewport() - y) / viewport(), sheetHeights.minimum, sheetHeights.maximum)
        const move = (next: PointerEvent) => props.onHeight(fraction(next.clientY))
        const end = (next: PointerEvent) => {
          target.removeEventListener("pointermove", move)
          target.removeEventListener("pointerup", end)
          target.removeEventListener("pointercancel", end)
          props.onHeight(undefined)
          if (next.type === "pointerup") set(fraction(next.clientY))
        }
        target.addEventListener("pointermove", move)
        target.addEventListener("pointerup", end)
        target.addEventListener("pointercancel", end)
      }} />
    <button type="button" class="button button--ghost button--icon" aria-label={`${sheet().expanded ? "Collapse" : "Expand"} ${label()} sheet`} data-tooltip={`${sheet().expanded ? "Collapse" : "Expand"} ${label()} sheet`}
      onClick={() => room.updateSheet(props.side, current => ({ ...current, expanded: !current.expanded }))}><Icon name={sheet().expanded ? "chevron-down" : "chevron-up"} size={16} /></button>
  </div>
}
