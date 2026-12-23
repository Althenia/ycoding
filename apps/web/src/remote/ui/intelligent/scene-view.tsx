import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from "solid-js"
import { Icon } from "../../../ui/icon"
import { blockState, updateBlock, type BlockState } from "./block-state"
import { entries, framing, member, partBounds, partRows, sceneBoxes, scaled, shown, spreadRows, type Camera, type RenderScene, type Viewport, type Visibility } from "./geometry"
import type { Label, SceneRenderer } from "./scene-three"
import { ASSEMBLE_MS, MODEL_MS, motionAllowed, settle } from "./settle"

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value))

const LABEL_TOP = 36
const HINT = 28
const LEADER_EDGE = 8
const LEADER_ROW = 32
const LEADERS_MIN_WIDTH = 480

const leaderWidth = (width: number) => Math.round(clamp(width * 0.18, 72, 112))

const support: { webgl?: boolean } = {}

function webgl(): boolean {
  if (support.webgl !== undefined) return support.webgl
  const probe = document.createElement("canvas")
  const context = probe.getContext("webgl2") ?? probe.getContext("webgl")
  context?.getExtension("WEBGL_lose_context")?.loseContext()
  support.webgl = !!context
  return support.webgl
}

const OWNER_ATTRS = ["tabindex", "data-cursor", "data-assembly-glide", "data-camera-glide", "data-triangles", "data-extent", "data-geometries", "data-yaw", "aria-label", "aria-describedby"] as const
const setFlag = (el: HTMLElement, key: string, on: boolean) => {
  if (on) {
    el.dataset[key] = "true"
    return
  }
  delete el.dataset[key]
}

function EyeIcon(props: { readonly hidden: boolean }) {
  return <svg style={{ "flex-shrink": 0 }} width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7z" />
    <circle cx="12" cy="12" r="3" />
    <Show when={props.hidden}><path d="M3 3l18 18" /></Show>
  </svg>
}

export type ScenePreview = Pick<BlockState, "selected" | "hidden" | "isolated" | "explode" | "camera">

export function SceneView(props: { readonly scene: RenderScene; readonly title: string; readonly scope: string; readonly yaw?: number; readonly pitch?: number; readonly preview?: ScenePreview; readonly compact?: boolean; readonly initialPart?: string; readonly expanded?: boolean; readonly recovery?: JSX.Element; readonly registerReset?: (fn: (() => void) | undefined) => void; readonly ask?: (part: string) => void }) {
  const state = () => blockState(props.scope)
  const viewState = (): BlockState => props.preview ? { ...state(), ...props.preview } : state()
  const patch = (next: Parameters<typeof updateBlock>[1], durable = false) => updateBlock(props.scope, state().viewing ? { ...next, viewing: undefined } : next, durable)
  const visibility = (): Visibility => ({ selected: viewState().selected, hidden: viewState().hidden, isolated: viewState().isolated, explode: viewState().explode })
  const parts = createMemo(() => entries(props.scene))
  const selected = createMemo(() => parts().find(part => part.id === viewState().selected))
  const owner = (id: string) => props.scene.parts.find(part => part.id === id)?.group ?? id
  const [fallback, setFallback] = createSignal<string>()
  const [labels, setLabels] = createSignal<readonly Label[]>([])
  const [active, setActive] = createSignal(false)
  const [size, setSize] = createSignal({ width: 0, height: 0 })
  const [extent, setExtent] = createSignal<string>()
  const [triangles, setTriangles] = createSignal(0)
  const [geometries, setGeometries] = createSignal(0)
  const [surface, setSurface] = createSignal<HTMLCanvasElement>()
  let canvas: HTMLCanvasElement | undefined
  let stage!: HTMLDivElement
  let renderer: SceneRenderer | undefined
  let observer: ResizeObserver | undefined
  let disposed = false
  const leading = () => viewState().explode >= 0.05 && size().width >= LEADERS_MIN_WIDTH
  const viewport = (): Viewport => {
    const { width, height } = size()
    const ease = Math.min(1, viewState().explode * 3)
    return { width, height, left: 12, right: 12, top: 10 + (width < LEADERS_MIN_WIDTH ? 0 : ease * (LABEL_TOP - 10)), bottom: HINT + (width < LEADERS_MIN_WIDTH ? 0 : ease * LEADER_ROW) }
  }
  const frame = (bounds: ReturnType<typeof sceneBoxes>, yaw: number, pitch: number) => framing(bounds, yaw, pitch, viewport().width ? viewport() : undefined)
  const home = () => frame(sceneBoxes(props.scene, { hidden: [], isolated: false, explode: viewState().explode }), (props.yaw ?? 30) * Math.PI / 180, (props.pitch ?? 20) * Math.PI / 180)
  const camera = (): Camera => viewState().camera ?? home()
  const refresh = () => {
    if (!renderer) return
    renderer.setVisibility(visibility())
    renderer.setCamera(camera())
    setLabels(renderer.labels())
    setExtent(renderer.extent()?.map(Math.round).join(","))
    setTriangles(renderer.triangles())
    setGeometries(renderer.geometries())
  }
  const setCamera = (next: Camera, durable = false) => {
    patch({ camera: next }, durable)
    refresh()
  }
  const [flying, setFlying] = createSignal(false)
  let flight: number | undefined
  const stopFlight = () => {
    if (flight !== undefined) cancelAnimationFrame(flight)
    flight = undefined
    setFlying(false)
  }
  const fly = (to: Camera) => {
    stopFlight()
    const from = camera()
    if (!motionAllowed()) return setCamera(to, true)
    const start = performance.now()
    setFlying(true)
    const step = (now: number) => {
      const elapsed = motionAllowed() ? now - start : MODEL_MS
      const along = (a: number, b: number) => settle(a, b, elapsed, MODEL_MS)
      setCamera(elapsed >= MODEL_MS ? to : { yaw: along(from.yaw, to.yaw), pitch: along(from.pitch, to.pitch), distance: along(from.distance, to.distance), target: [along(from.target[0], to.target[0]), along(from.target[1], to.target[1]), along(from.target[2], to.target[2])] }, elapsed >= MODEL_MS)
      if (elapsed >= MODEL_MS) return stopFlight()
      flight = requestAnimationFrame(step)
    }
    flight = requestAnimationFrame(step)
  }
  onCleanup(stopFlight)
  const orbit = (dx: number, dy: number) => {
    stopFlight()
    setCamera({ ...camera(), yaw: camera().yaw - dx * 0.01, pitch: clamp(camera().pitch + dy * 0.008, -1.45, 1.45) }, true)
  }
  const zoom = (factor: number) => {
    stopFlight()
    setCamera({ ...camera(), distance: clamp(camera().distance / factor, 0.05, 2000) }, true)
  }
  const pan = (dx: number, dy: number) => {
    stopFlight()
    const view = camera()
    const step = view.distance * 0.0016
    const right = [Math.cos(view.yaw), 0, -Math.sin(view.yaw)] as const
    const up = [-Math.sin(view.pitch) * Math.sin(view.yaw), Math.cos(view.pitch), -Math.sin(view.pitch) * Math.cos(view.yaw)] as const
    setCamera({ ...view, target: [view.target[0] - (right[0] * dx - up[0] * dy) * step, view.target[1] - (right[1] * dx - up[1] * dy) * step, view.target[2] - (right[2] * dx - up[2] * dy) * step] }, true)
  }
  const fit = () => {
    const only = viewState().selected
    const bounds = sceneBoxes(props.scene, visibility(), only)
    fly(frame(bounds, camera().yaw, camera().pitch))
  }
  const reset = () => fly(home())
  createEffect(() => {
    const register = props.registerReset
    if (!register) return
    register(() => {
      patch({ selected: props.initialPart, hidden: [], isolated: false }, true)
      move(0)
      reset()
    })
    onCleanup(() => register(undefined))
  })
  const select = (id: string | undefined) => patch({ selected: id, hidden: state().hidden.filter(part => part !== id), isolated: id ? state().isolated : false }, true)
  const toggleHidden = (id: string) => patch({ hidden: state().hidden.includes(id) ? state().hidden.filter(entry => entry !== id) : [...state().hidden, id], selected: state().selected === id ? undefined : state().selected, isolated: false }, true)
  let glide: number | undefined
  const stopGlide = () => {
    if (glide !== undefined) cancelAnimationFrame(glide)
    glide = undefined
    setAssembling(false)
  }
  const explode = (value: number) => {
    stopGlide()
    return Number.isFinite(value) && patch({ explode: clamp(value, 0, 1) }, true)
  }
  const [assembling, setAssembling] = createSignal(false)
  const move = (target: number) => {
    stopGlide()
    const from = viewState().explode
    if (from === target) return
    if (!motionAllowed()) return patch({ explode: target }, true)
    const start = performance.now()
    setAssembling(true)
    const step = (now: number) => {
      const value = motionAllowed() ? settle(from, target, now - start, ASSEMBLE_MS) : target
      patch({ explode: value }, value === target)
      glide = value === target ? undefined : requestAnimationFrame(step)
      if (glide === undefined) setAssembling(false)
    }
    glide = requestAnimationFrame(step)
  }
  onCleanup(stopGlide)

  const pointers = new Map<number, { x: number; y: number }>()
  const [dragging, setDragging] = createSignal(false)
  let travel = 0
  let spread = 0
  const pointerDown = (event: PointerEvent) => {
    const el = canvas
    if (!el) return
    el.setPointerCapture(event.pointerId)
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY })
    setDragging(true)
    travel = 0
    if (pointers.size === 2) {
      const [a, b] = [...pointers.values()]
      spread = Math.hypot(a!.x - b!.x, a!.y - b!.y)
    }
  }
  const pointerMove = (event: PointerEvent) => {
    const last = pointers.get(event.pointerId)
    if (!last) return
    const dx = event.clientX - last.x
    const dy = event.clientY - last.y
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY })
    travel += Math.abs(dx) + Math.abs(dy)
    if (pointers.size === 2) {
      const [a, b] = [...pointers.values()]
      const next = Math.hypot(a!.x - b!.x, a!.y - b!.y)
      if (spread > 0) zoom(next / spread)
      spread = next
      return
    }
    if (event.shiftKey || event.buttons === 2 || event.buttons === 4) pan(dx, dy)
    else orbit(dx, dy)
  }
  const pointerUp = (event: PointerEvent) => {
    pointers.delete(event.pointerId)
    setDragging(pointers.size > 0)
    const el = canvas
    if (!el || travel > 4 || pointers.size) return
    const box = el.getBoundingClientRect()
    const hit = renderer?.pick(event.clientX - box.left, event.clientY - box.top)
    if (hit) select(owner(hit))
  }
  const pointerCancel = (event: PointerEvent) => {
    pointers.delete(event.pointerId)
    setDragging(pointers.size > 0)
  }
  const preventContext = (event: MouseEvent) => event.preventDefault()
  const handleFocus = () => setActive(true)
  const handleBlur = () => setActive(false)
  const wheel = (event: WheelEvent) => {
    if (!active() && !event.ctrlKey) return
    event.preventDefault()
    zoom(Math.exp(-event.deltaY * 0.0015))
  }
  const cycle = (delta: number) => {
    const all = parts()
    if (!all.length) return
    const at = all.findIndex(part => part.id === viewState().selected)
    select(all[((at < 0 ? (delta > 0 ? -1 : 0) : at) + delta + all.length) % all.length]!.id)
  }
  const key = (event: KeyboardEvent) => {
    if (event.altKey || event.ctrlKey || event.metaKey || (event.key === "Escape" && props.expanded)) return
    const digit = /^[1-9]$/.test(event.key) ? parts()[Number(event.key) - 1] : undefined
    if (digit) {
      event.preventDefault()
      select(digit.id)
      return
    }
    const step = event.shiftKey ? undefined : 12
    const moves: Record<string, () => void> = {
      ArrowLeft: () => step ? orbit(-step, 0) : pan(-24, 0), ArrowRight: () => step ? orbit(step, 0) : pan(24, 0),
      ArrowUp: () => step ? orbit(0, -step) : pan(0, -24), ArrowDown: () => step ? orbit(0, step) : pan(0, 24),
      "+": () => zoom(1.15), "=": () => zoom(1.15), "-": () => zoom(1 / 1.15), f: fit, F: fit, "0": reset, Escape: () => select(undefined), "]": () => cycle(1), "[": () => cycle(-1), e: () => move(viewState().explode < 0.5 ? 1 : 0), E: () => move(viewState().explode < 0.5 ? 1 : 0),
    }
    const run = moves[event.key]
    if (!run) return
    event.preventDefault()
    run()
  }
  const attachCanvas = (el: HTMLCanvasElement) => {
    canvas = el
    el.addEventListener("pointerdown", pointerDown)
    el.addEventListener("pointermove", pointerMove)
    el.addEventListener("pointerup", pointerUp)
    el.addEventListener("pointercancel", pointerCancel)
    el.addEventListener("contextmenu", preventContext)
    el.addEventListener("wheel", wheel, { passive: false })
    el.addEventListener("keydown", key)
    el.addEventListener("focus", handleFocus)
    el.addEventListener("blur", handleBlur)
    if (el.parentNode !== stage) stage.prepend(el)
    setSurface(el)
  }
  const detachCanvas = () => {
    const el = canvas
    if (!el) return
    canvas = undefined
    el.removeEventListener("pointerdown", pointerDown)
    el.removeEventListener("pointermove", pointerMove)
    el.removeEventListener("pointerup", pointerUp)
    el.removeEventListener("pointercancel", pointerCancel)
    el.removeEventListener("contextmenu", preventContext)
    el.removeEventListener("wheel", wheel)
    el.removeEventListener("keydown", key)
    el.removeEventListener("focus", handleFocus)
    el.removeEventListener("blur", handleBlur)
    pointers.clear()
    setDragging(false)
    setActive(false)
    el.className = ""
    for (const name of OWNER_ATTRS) el.removeAttribute(name)
    el.remove()
    setSurface(undefined)
  }
  createEffect(() => {
    const el = surface()
    if (!el) return
    el.tabIndex = 0
    el.className = "scene-view__canvas"
    el.dataset.cursor = dragging() ? "panning" : "pan"
    setFlag(el, "assemblyGlide", assembling())
    setFlag(el, "cameraGlide", flying())
    el.dataset.triangles = String(triangles())
    const nextExtent = extent()
    if (nextExtent !== undefined) el.dataset.extent = nextExtent
    if (nextExtent === undefined) delete el.dataset.extent
    el.dataset.geometries = String(geometries())
    el.dataset.yaw = camera().yaw.toFixed(4)
    el.setAttribute("aria-label", `${props.title}. Drag to rotate, Shift-drag to pan, use the parts list to select. Arrow keys rotate, plus and minus zoom, F fits, 0 resets, [ and ] or 1 to 9 select a part, E explodes or assembles.`)
    el.setAttribute("aria-describedby", `${props.scope}-detail`)
  })
  onMount(() => {
    if (!webgl()) {
      setFallback("This browser cannot create a WebGL context, so the parts are drawn as a flat front view.")
      return
    }
    void import("./scene-three").then(module => {
      if (disposed) return
      const handle = module.acquireSceneRenderer({
        reflections: true,
        host: stage,
        lost: () => {
          observer?.disconnect()
          observer = undefined
          detachCanvas()
          handle.dispose()
          renderer = undefined
          setFallback("The graphics context was lost, so the parts are drawn as a flat front view.")
        },
      })
      renderer = handle
      attachCanvas(handle.canvas)
      handle.setScene(props.scene)
      let measured = false
      let lastWidth = -1
      let lastHeight = -1
      const resize = () => {
        const el = canvas
        if (!el || !renderer) return
        const box = el.getBoundingClientRect()
        if (measured && box.width === lastWidth && box.height === lastHeight) return
        measured = true
        lastWidth = box.width
        lastHeight = box.height
        renderer.resize(box.width, box.height)
        setSize({ width: box.width, height: box.height })
        refresh()
      }
      observer = new ResizeObserver(resize)
      observer.observe(handle.canvas)
      resize()
    }).catch(() => {
      if (disposed) return
      observer?.disconnect()
      observer = undefined
      detachCanvas()
      renderer?.dispose()
      renderer = undefined
      setFallback("The 3D renderer could not load, so the parts are drawn as a flat front view.")
    })
  })
  onCleanup(() => {
    disposed = true
    observer?.disconnect()
    observer = undefined
    detachCanvas()
    renderer?.dispose()
    renderer = undefined
  })
  createEffect(on(() => [viewState().selected, viewState().hidden, viewState().isolated, viewState().explode, viewState().camera], refresh, { defer: true }))
  createEffect(on(() => props.scene, scene => {
    renderer?.setScene(scene)
    refresh()
  }, { defer: true }))
  const selectedLabel = () => labels().find(label => {
    if (!label.visible) return false
    const part = props.scene.parts.find(entry => entry.id === label.id)
    return part !== undefined && member(part, viewState().selected)
  })
  const valueLabels = () => labels().flatMap(label => {
    const part = props.scene.parts.find(entry => entry.id === label.id)
    return part?.value && label.visible ? [{ ...label, text: part.value }] : []
  })
  const leaders = createMemo(() => {
    if (!leading()) return []
    const { width, height } = size()
    const slot = leaderWidth(width)
    const pitch = slot + 4
    const rows = {
      top: { limit: width - LEADER_EDGE, y: 24, taken: [] as { id: string; text: string; x: number; y: number }[] },
      bottom: { limit: width - LEADER_EDGE, y: height - HINT - 20, taken: [] as { id: string; text: string; x: number; y: number }[] },
    }
    const placed = parts().flatMap(entry => {
      const label = labels().find(item => item.visible && entry.members.some(member => member.id === item.id))
      return label ? [{ id: entry.id, text: entry.label, x: label.x, y: label.y }] : []
    }).sort((a, b) => a.x - b.x)
    placed.forEach((item, index) => {
      const order = index % 2 === 0 ? ["top", "bottom"] as const : ["bottom", "top"] as const
      const row = order.map(name => rows[name]).find(entry => (entry.limit - LEADER_EDGE) / pitch >= entry.taken.length + 1)
      row?.taken.push(item)
    })
    return (["top", "bottom"] as const).flatMap(name => {
      const row = rows[name]
      const lefts = spreadRows(row.taken.map(item => item.x - slot / 2), LEADER_EDGE, row.limit - slot, pitch)
      return row.taken.map((item, index) => ({ ...item, row: name, left: lefts[index]!, ty: row.y, joinX: lefts[index]! + slot / 2, joinY: name === "top" ? row.y + 10 : row.y - 10 }))
    })
  })
  const inside = (label: { readonly x: number; readonly y: number }) => {
    const x = clamp(label.x, 48, Math.max(48, size().width - 48))
    return { x, y: clamp(label.y, 30, Math.max(30, size().height - 34)) }
  }
  const missing = () => props.scene.parts.filter(part => part.missing)
  const connected = () => (selected()?.connects ?? []).flatMap(id => parts().find(part => part.id === id) ?? [])
  const hiddenParts = () => parts().filter(part => viewState().hidden.includes(part.id))

  const stageContent = () => <Show when={!fallback()} fallback={<VectorView scene={props.scene} visibility={visibility()} select={select} title={props.title} />}>
    <Show when={selectedLabel()}>{label =>
      <span class="scene-view__label" data-label={viewState().selected} style={{ transform: `translate(${Math.round(inside(label()).x)}px, ${Math.round(inside(label()).y)}px)` }}>{selected()?.label}</span>}
    </Show>
    <Show when={leaders().length}>
      <svg class="scene-view__leaders" aria-hidden="true"><For each={leaders()}>{item => <polyline data-leader={item.id} points={`${Math.round(item.x)},${Math.round(item.y)} ${Math.round(item.joinX)},${Math.round(item.joinY)}`} />}</For></svg>
      <For each={leaders()}>{item => <button type="button" class="scene-view__leader" data-row={item.row} data-leader-label={item.id} tabindex="-1" style={{ transform: `translate(${Math.round(item.left)}px, ${Math.round(item.ty)}px)`, "inline-size": `${leaderWidth(size().width)}px` }}
        onClick={() => select(item.id)}>{item.text}</button>}</For>
    </Show>
    <For each={valueLabels()}>{label =>
      <span class="scene-view__label scene-view__label--value" data-value-label={label.id} style={{ transform: `translate(${Math.round(inside(label).x)}px, ${Math.round(inside(label).y)}px)` }}>{label.text}</span>}
    </For>
    <span class="scene-view__hint">{props.compact ? "Drag to rotate" : (active() ? "Scroll to zoom · Shift-drag to pan" : "Drag to rotate · Select the scene to zoom with scroll")}</span>
    <Show when={props.compact}>
      <div class="scene-view__camera-tools" role="toolbar" aria-label="Zoom controls">
        <button type="button" class="button button--ghost button--icon" aria-label="Zoom out" title="Zoom out" onClick={() => zoom(1 / 1.2)}><Icon name="minus" size={16} /></button>
        <button type="button" class="button button--ghost button--icon" aria-label="Zoom in" title="Zoom in" onClick={() => zoom(1.2)}><Icon name="plus" size={16} /></button>
      </div>
    </Show>
  </Show>

  const fallbackBlock = () => <Show when={fallback()}>{reason => <>
    <p class="scene-view__notice" role="status">{reason()}</p>
    <table class="scene-view__data" data-fallback="parts" aria-label={`Parts of ${props.title} as data`}>
      <thead><tr><th scope="col">Part</th><th scope="col">Group</th><th scope="col">State</th><th scope="col">Value</th></tr></thead>
      <tbody><For each={partRows(props.scene, visibility())}>{row =>
        <tr data-part={row.id} data-selected={member(props.scene.parts.find(part => part.id === row.id)!, viewState().selected) || undefined}>
          <th scope="row"><button type="button" class="scene-view__link" onClick={() => select(owner(row.id))}>{row.label}</button></th><td>{row.group}</td><td>{row.state}</td><td>{row.value}</td>
        </tr>}
      </For></tbody>
    </table>
  </>}</Show>

  const hiddenRecovery = () => <Show when={viewState().hidden.length || viewState().isolated}>
    <p class="scene-view__links">{hiddenParts().length ? <>Hidden: <For each={hiddenParts()}>{hiddenPart => <button type="button" class="button button--ghost button--small" data-action="show-part" data-part={hiddenPart.id} onClick={() => toggleHidden(hiddenPart.id)}>Show {hiddenPart.label}</button>}</For></> : "Showing the selected part only"}
      <button type="button" class="button button--ghost button--small" onClick={() => patch({ hidden: [], isolated: false }, true)}>Show all</button></p>
  </Show>

  return <Show when={!props.compact} fallback={<div class="scene-view scene-view--compact" data-renderer={fallback() ? "vector" : "webgl"}>
    <div class="scene-view__layout">
      <div class="scene-view__stage" ref={stage} data-active={active() || undefined}>
        {stageContent()}
      </div>
      <aside class="scene-view__inspector" aria-label={`${props.title} controls`}>
        <div class="scene-view__explode">
          <div class="scene-view__explode-head">
            <label for={`${props.scope}-explode`}>Explode</label>
            <span class="scene-view__explode-value">{Math.round(viewState().explode * 100)}%</span>
          </div>
          <input id={`${props.scope}-explode`} type="range" min="0" max="100" step="1" aria-label="Explode assembly"
            value={Math.round(viewState().explode * 100)} aria-valuetext={`${Math.round(viewState().explode * 100)}% separated`}
            style={{ "--progress": `${Math.round(viewState().explode * 100)}%` }} onInput={event => explode(event.currentTarget.valueAsNumber / 100)} />
        </div>
        <div class="scene-view__parts-list" role="group" aria-label={`Parts of ${props.title}`}>
          <For each={parts()}>{part => {
            const isHidden = () => viewState().hidden.includes(part.id)
            return <div class="scene-view__part-row">
              <button type="button" class="scene-view__part" aria-pressed={viewState().selected === part.id} data-part={part.id} data-hidden={isHidden() || undefined}
                onClick={() => select(viewState().selected === part.id ? undefined : part.id)}>{part.label}</button>
              <button type="button" class="button button--ghost button--icon scene-view__visibility" data-action="toggle-visibility" data-part={part.id}
                aria-pressed={isHidden()} aria-label={`${isHidden() ? "Show" : "Hide"} ${part.label}`} title={`${isHidden() ? "Show" : "Hide"} ${part.label}`}
                onClick={() => toggleHidden(part.id)}><EyeIcon hidden={isHidden()} /></button>
            </div>
          }}</For>
        </div>
      </aside>
    </div>
    {props.recovery}
    {fallbackBlock()}
    <For each={missing()}>{part => <p class="scene-view__notice" role="status">{part.label}: {part.missing}</p>}</For>
    <div class="scene-view__detail" id={`${props.scope}-detail`} aria-live="polite">
      <div class="scene-view__detail-copy">
        <Show when={selected()} fallback={<p>{props.scene.illustrative ? "Illustrative reconstruction from the answer's description, not measured geometry. " : ""}Select a part to see what it does.</p>}>{part => <>
          <h4>{part().label}</h4>
          <p>{part().description}</p>
          <Show when={connected().length}><p class="scene-view__links">Connected to <For each={connected()}>{other => <button type="button" class="scene-view__link" onClick={() => select(other.id)}>{other.label}</button>}</For></p></Show>
        </>}</Show>
        {hiddenRecovery()}
      </div>
      <Show when={selected()}>{part => <div class="scene-view__detail-actions">
        <details class="scene-view__more"><summary>More</summary><button type="button" class="button button--ghost button--small" aria-pressed={viewState().isolated} onClick={() => patch({ isolated: !viewState().isolated }, true)}>Isolate</button></details>
        <Show when={props.ask}>{ask => <button type="button" class="button button--secondary button--small" data-ask="part" aria-label={`Ask about ${part().label}`} onClick={() => ask()(part().id)}>Ask about this</button>}</Show>
      </div>}</Show>
    </div>
  </div>}>
    <div class="scene-view" data-renderer={fallback() ? "vector" : "webgl"}>
      <div class="scene-view__bar">
        <div class="scene-view__parts" role="group" aria-label={`Parts of ${props.title}`}>
          <For each={parts()}>{part =>
            <button type="button" class="scene-view__part" aria-pressed={viewState().selected === part.id} data-part={part.id} data-hidden={viewState().hidden.includes(part.id) || undefined}
              onClick={() => select(viewState().selected === part.id ? undefined : part.id)}>{part.label}</button>}
          </For>
        </div>
        <div class="scene-view__camera" role="toolbar" aria-label="Model">
          <div class="scene-view__pose" role="group" aria-label="Pose">
            <button type="button" class="scene-view__pose-option" data-action="explode" aria-pressed={viewState().explode === 1} onClick={() => move(1)}>Exploded</button>
            <button type="button" class="scene-view__pose-option" data-action="assemble" aria-pressed={viewState().explode === 0} onClick={() => move(0)}>Assembled</button>
          </div>
          <Show when={!fallback()}>
            <button type="button" class="button button--ghost button--icon" aria-label="Zoom in" data-tooltip="Zoom in" onClick={() => zoom(1.2)}><Icon name="plus" size={16} /></button>
            <button type="button" class="button button--ghost button--icon" aria-label="Zoom out" data-tooltip="Zoom out" onClick={() => zoom(1 / 1.2)}><Icon name="minus" size={16} /></button>
            <button type="button" class="button button--ghost button--icon" aria-label={viewState().selected ? "Fit selected part" : "Fit assembly"} data-tooltip="Fit" onClick={fit}><Icon name="crosshair" size={16} /></button>
            <button type="button" class="button button--ghost button--icon" aria-label="Reset camera" data-tooltip="Reset camera" onClick={reset}><Icon name="reset" size={16} /></button>
          </Show>
        </div>
      </div>
      <div class="scene-view__stage" ref={stage} data-active={active() || undefined}>
        {stageContent()}
      </div>
      {fallbackBlock()}
      <For each={missing()}>{part => <p class="scene-view__notice" role="status">{part.label}: {part.missing}</p>}</For>
      <div class="scene-view__detail" id={`${props.scope}-detail`} aria-live="polite">
        <Show when={selected()} fallback={<p>{props.scene.illustrative ? "Illustrative reconstruction from the answer's description, not measured geometry. " : ""}Select a part to see what it does.</p>}>{part => <>
          <div class="scene-view__detail-head">
            <h4>{part().label}</h4>
            <details class="scene-view__more"><summary>More</summary><button type="button" class="button button--ghost button--small" aria-pressed={viewState().isolated} onClick={() => patch({ isolated: !viewState().isolated }, true)}>Isolate</button></details>
            <button type="button" class="button button--ghost button--small" aria-pressed={viewState().hidden.includes(part().id)} onClick={() => toggleHidden(part().id)}>{viewState().hidden.includes(part().id) ? "Show" : "Hide"}</button>
            <Show when={props.ask}>{ask => <button type="button" class="button button--ghost button--small" data-ask="part" onClick={() => ask()(part().id)}>Ask about {part().label}</button>}</Show>
          </div>
          <p>{part().description}</p>
          <Show when={connected().length}><p class="scene-view__links">Connected to <For each={connected()}>{other => <button type="button" class="scene-view__link" onClick={() => select(other.id)}>{other.label}</button>}</For></p></Show>
        </>}</Show>
        {hiddenRecovery()}
      </div>
      <div class="scene-view__explode">
        <label for={`${props.scope}-explode`}>Exploded view</label>
        <input id={`${props.scope}-explode`} type="range" min="0" max="100" step="1" value={Math.round(viewState().explode * 100)} aria-valuetext={`${Math.round(viewState().explode * 100)}% separated`}
          style={{ "--progress": `${Math.round(viewState().explode * 100)}%` }} onInput={event => explode(event.currentTarget.valueAsNumber / 100)} />
        <input type="number" class="input" min="0" max="100" step="1" aria-label="Exploded view percent" value={Math.round(viewState().explode * 100)}
          onChange={event => explode(event.currentTarget.valueAsNumber / 100)} />
        <span aria-hidden="true">%</span>
      </div>
    </div>
  </Show>
}

function VectorView(props: { readonly scene: RenderScene; readonly visibility: Visibility; readonly select: (id: string) => void; readonly title: string }) {
  const boxes = createMemo(() => props.scene.parts.flatMap(part => {
    const bounds = shown(part, props.visibility) ? partBounds(part, scaled(part.explode, props.visibility.explode)) : undefined
    return bounds ? [{ part, bounds }] : []
  }).sort((a, b) => a.bounds.max[2] - b.bounds.max[2]))
  const frame = createMemo(() => {
    const all = boxes().map(entry => entry.bounds)
    const minX = Math.min(...all.map(entry => entry.min[0])), maxX = Math.max(...all.map(entry => entry.max[0]))
    const minY = Math.min(...all.map(entry => entry.min[1])), maxY = Math.max(...all.map(entry => entry.max[1]))
    const pad = Math.max(maxX - minX, maxY - minY) * 0.06
    return `${minX - pad} ${-maxY - pad} ${maxX - minX + pad * 2} ${maxY - minY + pad * 2}`
  })
  return <svg class="scene-view__vector" viewBox={boxes().length ? frame() : "0 0 1 1"} role="img" aria-label={`${props.title}, front view`}>
    <For each={boxes()}>{entry =>
      <rect x={entry.bounds.min[0]} y={-entry.bounds.max[1]} width={entry.bounds.max[0] - entry.bounds.min[0]} height={entry.bounds.max[1] - entry.bounds.min[1]}
        fill={entry.part.meshes[0]?.color ?? "currentColor"} data-part={entry.part.id} data-cursor="action" data-selected={props.visibility.selected === entry.part.id || undefined}
        opacity={!props.visibility.selected || props.visibility.selected === entry.part.id ? 0.9 : 0.25} onClick={() => props.select(entry.part.id)}>
        <title>{entry.part.label}</title>
      </rect>}
    </For>
  </svg>
}
