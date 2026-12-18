import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js"
import { Icon } from "../../../ui/icon"
import { blockState, updateBlock } from "./block-state"
import { entries, framing, member, partBounds, partRows, sceneBounds, scaled, shown, type Camera, type RenderScene, type Visibility } from "./geometry"
import type { Label, SceneRenderer } from "./scene-three"

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value))

const support: { webgl?: boolean } = {}

function webgl(): boolean {
  if (support.webgl !== undefined) return support.webgl
  const probe = document.createElement("canvas")
  const context = probe.getContext("webgl2") ?? probe.getContext("webgl")
  context?.getExtension("WEBGL_lose_context")?.loseContext()
  support.webgl = !!context
  return support.webgl
}

export function SceneView(props: { readonly scene: RenderScene; readonly title: string; readonly scope: string; readonly yaw?: number; readonly pitch?: number; readonly ask?: (part: string) => void }) {
  const state = () => blockState(props.scope)
  const patch = (next: Parameters<typeof updateBlock>[1], durable = false) => updateBlock(props.scope, next, durable)
  const visibility = (): Visibility => ({ selected: state().selected, hidden: state().hidden, isolated: state().isolated, explode: state().explode })
  const parts = createMemo(() => entries(props.scene))
  const selected = createMemo(() => parts().find(part => part.id === state().selected))
  const owner = (id: string) => props.scene.parts.find(part => part.id === id)?.group ?? id
  const [fallback, setFallback] = createSignal<string>()
  const [labels, setLabels] = createSignal<readonly Label[]>([])
  const [active, setActive] = createSignal(false)
  const [triangles, setTriangles] = createSignal(0)
  const [geometries, setGeometries] = createSignal(0)
  let canvas!: HTMLCanvasElement
  let stage!: HTMLDivElement
  let renderer: SceneRenderer | undefined
  let observer: ResizeObserver | undefined
  let disposed = false
  const home = () => framing(sceneBounds(props.scene, { hidden: [], isolated: false, explode: state().explode }), (props.yaw ?? 30) * Math.PI / 180, (props.pitch ?? 20) * Math.PI / 180)
  const camera = (): Camera => state().camera ?? home()
  const refresh = () => {
    if (!renderer) return
    renderer.setVisibility(visibility())
    renderer.setCamera(camera())
    setLabels(renderer.labels())
    setTriangles(renderer.triangles())
    setGeometries(renderer.geometries())
  }
  const setCamera = (next: Camera) => {
    patch({ camera: next })
    refresh()
  }
  const orbit = (dx: number, dy: number) => setCamera({ ...camera(), yaw: camera().yaw - dx * 0.01, pitch: clamp(camera().pitch + dy * 0.008, -1.45, 1.45) })
  const zoom = (factor: number) => setCamera({ ...camera(), distance: clamp(camera().distance / factor, 0.05, 2000) })
  const pan = (dx: number, dy: number) => {
    const view = camera()
    const step = view.distance * 0.0016
    const right = [Math.cos(view.yaw), 0, -Math.sin(view.yaw)] as const
    const up = [-Math.sin(view.pitch) * Math.sin(view.yaw), Math.cos(view.pitch), -Math.sin(view.pitch) * Math.cos(view.yaw)] as const
    setCamera({ ...view, target: [view.target[0] - (right[0] * dx - up[0] * dy) * step, view.target[1] - (right[1] * dx - up[1] * dy) * step, view.target[2] - (right[2] * dx - up[2] * dy) * step] })
  }
  const fit = () => {
    const only = state().selected
    const bounds = sceneBounds(props.scene, visibility(), only)
    const view = framing(bounds, camera().yaw, camera().pitch)
    setCamera(view)
  }
  const reset = () => setCamera(home())
  const select = (id: string | undefined) => patch({ selected: id, isolated: id ? state().isolated : false }, true)
  const toggleHidden = (id: string) => patch({ hidden: state().hidden.includes(id) ? state().hidden.filter(entry => entry !== id) : [...state().hidden, id], selected: state().selected === id ? undefined : state().selected, isolated: false })
  const explode = (value: number) => Number.isFinite(value) && patch({ explode: clamp(value, 0, 1) })

  onMount(() => {
    if (!webgl()) {
      setFallback("This browser cannot create a WebGL context, so the parts are drawn as a flat front view.")
      return
    }
    void import("./scene-three").then(module => {
      if (disposed) return
      renderer = module.createSceneRenderer(canvas, { lost: () => {
        renderer?.dispose()
        renderer = undefined
        setFallback("The graphics context was lost, so the parts are drawn as a flat front view.")
      } })
      renderer.setScene(props.scene)
      const resize = () => {
        const box = stage.getBoundingClientRect()
        renderer?.resize(box.width, box.height)
        refresh()
      }
      observer = new ResizeObserver(resize)
      observer.observe(stage)
      resize()
    }, () => setFallback("The 3D renderer could not load, so the parts are drawn as a flat front view."))
  })
  onCleanup(() => { disposed = true; observer?.disconnect(); renderer?.dispose() })
  createEffect(on(() => [state().selected, state().hidden, state().isolated, state().explode, state().camera], refresh, { defer: true }))
  createEffect(on(() => props.scene, scene => {
    renderer?.setScene(scene)
    refresh()
  }, { defer: true }))

  const pointers = new Map<number, { x: number; y: number }>()
  const [dragging, setDragging] = createSignal(false)
  let travel = 0
  let spread = 0
  const pointerDown = (event: PointerEvent) => {
    canvas.setPointerCapture(event.pointerId)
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
    if (travel > 4 || pointers.size) return
    const box = canvas.getBoundingClientRect()
    const hit = renderer?.pick(event.clientX - box.left, event.clientY - box.top)
    if (hit) select(owner(hit))
  }
  const wheel = (event: WheelEvent) => {
    if (!active() && !event.ctrlKey) return
    event.preventDefault()
    zoom(Math.exp(-event.deltaY * 0.0015))
  }
  const key = (event: KeyboardEvent) => {
    const step = event.shiftKey ? undefined : 12
    const moves: Record<string, () => void> = {
      ArrowLeft: () => step ? orbit(-step, 0) : pan(-24, 0), ArrowRight: () => step ? orbit(step, 0) : pan(24, 0),
      ArrowUp: () => step ? orbit(0, -step) : pan(0, -24), ArrowDown: () => step ? orbit(0, step) : pan(0, 24),
      "+": () => zoom(1.15), "=": () => zoom(1.15), "-": () => zoom(1 / 1.15), f: fit, F: fit, "0": reset, Escape: () => select(undefined),
    }
    const move = moves[event.key]
    if (!move) return
    event.preventDefault()
    move()
  }
  const selectedLabel = () => labels().find(label => label.visible && member(props.scene.parts.find(part => part.id === label.id)!, state().selected))
  const valueLabels = () => labels().flatMap(label => {
    const part = props.scene.parts.find(entry => entry.id === label.id)
    return part?.value && label.visible ? [{ ...label, text: part.value }] : []
  })
  const missing = () => props.scene.parts.filter(part => part.missing)
  const connected = () => (selected()?.connects ?? []).flatMap(id => parts().find(part => part.id === id) ?? [])
  const hiddenParts = () => parts().filter(part => state().hidden.includes(part.id))

  return <div class="scene-view" data-renderer={fallback() ? "vector" : "webgl"}>
    <div class="scene-view__parts" role="group" aria-label={`Parts of ${props.title}`}>
      <For each={parts()}>{part =>
        <button type="button" class="scene-view__part" aria-pressed={state().selected === part.id} data-part={part.id} data-hidden={state().hidden.includes(part.id) || undefined}
          onClick={() => select(state().selected === part.id ? undefined : part.id)}>{part.label}</button>}
      </For>
    </div>
    <div class="scene-view__stage" ref={stage} data-active={active() || undefined}>
      <Show when={!fallback()} fallback={<VectorView scene={props.scene} visibility={visibility()} select={select} title={props.title} />}>
        <canvas ref={canvas} tabindex="0" class="scene-view__canvas" data-cursor={dragging() ? "panning" : "pan"} data-triangles={triangles()} data-geometries={geometries()} data-yaw={camera().yaw.toFixed(4)}
          aria-label={`${props.title}. Drag to rotate, Shift-drag to pan, use the parts list to select. Arrow keys rotate, plus and minus zoom, F fits, 0 resets.`}
          aria-describedby={`${props.scope}-detail`}
          onPointerDown={pointerDown} onPointerMove={pointerMove} onPointerUp={pointerUp} onPointerCancel={event => { pointers.delete(event.pointerId); setDragging(pointers.size > 0) }}
          onContextMenu={event => event.preventDefault()} onWheel={wheel} onKeyDown={key} onFocus={() => setActive(true)} onBlur={() => setActive(false)} />
        <Show when={selectedLabel()}>{label =>
          <span class="scene-view__label" data-label={state().selected} style={{ transform: `translate(${Math.round(label().x)}px, ${Math.round(label().y)}px)` }}>{selected()?.label}</span>}
        </Show>
        <For each={valueLabels()}>{label =>
          <span class="scene-view__label scene-view__label--value" data-value-label={label.id} style={{ transform: `translate(${Math.round(label.x)}px, ${Math.round(label.y)}px)` }}>{label.text}</span>}
        </For>
        <div class="scene-view__camera" role="toolbar" aria-label="Camera">
          <button type="button" class="button button--ghost button--icon" aria-label="Zoom in" data-tooltip="Zoom in" onClick={() => zoom(1.2)}><Icon name="plus" size={16} /></button>
          <button type="button" class="button button--ghost button--icon" aria-label="Zoom out" data-tooltip="Zoom out" onClick={() => zoom(1 / 1.2)}><Icon name="minus" size={16} /></button>
          <button type="button" class="button button--ghost button--icon" aria-label={state().selected ? "Fit selected part" : "Fit assembly"} data-tooltip="Fit" onClick={fit}><Icon name="crosshair" size={16} /></button>
          <button type="button" class="button button--ghost button--icon" aria-label="Reset camera" data-tooltip="Reset camera" onClick={reset}><Icon name="reset" size={16} /></button>
        </div>
        <span class="scene-view__hint">{active() ? "Scroll to zoom · Shift-drag to pan" : "Drag to rotate · Select the scene to zoom with scroll"}</span>
      </Show>
    </div>
    <Show when={fallback()}>{reason => <>
      <p class="scene-view__notice" role="status">{reason()}</p>
      <table class="scene-view__data" data-fallback="parts" aria-label={`Parts of ${props.title} as data`}>
        <thead><tr><th scope="col">Part</th><th scope="col">Group</th><th scope="col">State</th><th scope="col">Value</th></tr></thead>
        <tbody><For each={partRows(props.scene, visibility())}>{row =>
          <tr data-part={row.id} data-selected={member(props.scene.parts.find(part => part.id === row.id)!, state().selected) || undefined}>
            <th scope="row"><button type="button" class="scene-view__link" onClick={() => select(owner(row.id))}>{row.label}</button></th><td>{row.group}</td><td>{row.state}</td><td>{row.value}</td>
          </tr>}
        </For></tbody>
      </table>
    </>}</Show>
    <For each={missing()}>{part => <p class="scene-view__notice" role="status">{part.label}: {part.missing}</p>}</For>
    <div class="scene-view__detail" id={`${props.scope}-detail`} aria-live="polite">
      <Show when={selected()} fallback={<p>{props.scene.illustrative ? "Illustrative reconstruction from the answer's description, not measured geometry. " : ""}Select a part to see what it does.</p>}>{part => <>
        <div class="scene-view__detail-head">
          <h4>{part().label}</h4>
          <button type="button" class="button button--ghost button--small" aria-pressed={state().isolated} onClick={() => patch({ isolated: !state().isolated })}>Isolate</button>
          <button type="button" class="button button--ghost button--small" onClick={() => toggleHidden(part().id)}>Hide</button>
          <Show when={props.ask}>{ask => <button type="button" class="button button--ghost button--small" data-ask="part" onClick={() => ask()(part().id)}>Ask about {part().label}</button>}</Show>
        </div>
        <p>{part().description}</p>
        <Show when={connected().length}><p class="scene-view__links">Connected to <For each={connected()}>{other => <button type="button" class="scene-view__link" onClick={() => select(other.id)}>{other.label}</button>}</For></p></Show>
      </>}</Show>
      <Show when={state().hidden.length || state().isolated}>
        <p class="scene-view__links">{hiddenParts().length ? `Hidden: ${hiddenParts().map(part => part.label).join(", ")}` : "Showing the selected part only"}
          <button type="button" class="button button--ghost button--small" onClick={() => patch({ hidden: [], isolated: false })}>Show all</button></p>
      </Show>
    </div>
    <div class="scene-view__explode">
      <label for={`${props.scope}-explode`}>Exploded view</label>
      <input id={`${props.scope}-explode`} type="range" min="0" max="100" step="1" value={Math.round(state().explode * 100)} aria-valuetext={`${Math.round(state().explode * 100)}% separated`}
        style={{ "--progress": `${Math.round(state().explode * 100)}%` }} onInput={event => explode(event.currentTarget.valueAsNumber / 100)} />
      <input type="number" class="input" min="0" max="100" step="1" aria-label="Exploded view percent" value={Math.round(state().explode * 100)}
        onChange={event => explode(event.currentTarget.valueAsNumber / 100)} />
      <span aria-hidden="true">%</span>
      <button type="button" class="button button--ghost button--small" disabled={state().explode === 0} onClick={() => patch({ explode: 0 })}>Assemble</button>
    </div>
  </div>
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
