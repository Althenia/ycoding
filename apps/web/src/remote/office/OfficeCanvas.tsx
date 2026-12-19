import { Show, createEffect, createSignal, onCleanup, onMount } from "solid-js"
import { Icon } from "../../ui/icon"
import { LoadingPlaceholder } from "../ui/loading"
import { officeHydrating } from "./model"
import type { OfficePreferences, OfficeRoomID, OfficeSnapshot } from "./types"
import type { OfficeHandle } from "./create-game"
import "./office.css"

export function OfficeCanvas(props: {
  readonly snapshot: OfficeSnapshot
  readonly preferences: OfficePreferences
  readonly onSelectSession: (id: string) => void
  readonly onNormalView: () => void
  readonly onLocations: (locations: Readonly<Record<string, OfficeRoomID | undefined>>) => void
  readonly onInspectEntity?: (id: string) => void
  readonly onEntityClaims?: (claims: ReadonlyMap<string, readonly string[]>) => void
  readonly focusRequest?: { readonly actorID: string; readonly revision: number }
}) {
  let host!: HTMLDivElement
  let handle: OfficeHandle | undefined
  let disposed = false
  const [error, setError] = createSignal<string>()
  const [loading, setLoading] = createSignal(true)
  const [placed, setPlaced] = createSignal(0)
  const hydrating = () => officeHydrating(props.snapshot, placed())
  const [hydratingNamed, setHydratingNamed] = createSignal(false)
  const loadingLabel = () => loading() ? "Loading the office renderer…" : "Loading the office…"
  createEffect(() => {
    if (loading() || !hydrating()) {
      setHydratingNamed(false)
      return
    }
    const timer = setTimeout(() => setHydratingNamed(true), 140)
    onCleanup(() => clearTimeout(timer))
  })
  const query = typeof window === "undefined" ? undefined : window.matchMedia("(prefers-reduced-motion: reduce)")
  const [systemReduced, setSystemReduced] = createSignal(query?.matches ?? false)
  const change = (event: MediaQueryListEvent) => setSystemReduced(event.matches)
  query?.addEventListener("change", change)
  const input = () => ({ snapshot: props.snapshot, preferences: props.preferences, systemReduced: systemReduced() })
  createEffect(() => {
    const current = input()
    handle?.update(current)
  })
  createEffect(() => {
    const request = props.focusRequest
    if (request) handle?.focus(request.actorID)
  })
  onMount(() => {
    const style = getComputedStyle(host)
    const fonts = Promise.all(["--yc-font-sans", "--yc-font-mono"].map((token) => document.fonts.load(`400 13px ${style.getPropertyValue(token).trim()}`, "YCoding"))).catch(() => [])
    const ready = new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, 1500)
      void fonts.then(() => { clearTimeout(timer); resolve() })
      onCleanup(() => { clearTimeout(timer); resolve() })
    })
    void Promise.all([import("./create-game"), ready]).then(([{ mountOffice }]) => {
      if (disposed) return
      handle = mountOffice(host, input(), props.onSelectSession, setError, (locations) => {
        setPlaced(Object.keys(locations).length)
        props.onLocations(locations)
      }, (id) => props.onInspectEntity?.(id), (claims) => props.onEntityClaims?.(claims))
      handle.update(input())
      if (props.focusRequest) handle.focus(props.focusRequest.actorID)
      setLoading(false)
    }).catch(() => {
      if (!disposed) { setError("The office could not start. Your normal workspace is still available."); setLoading(false) }
    })
  })
  onCleanup(() => {
    disposed = true
    query?.removeEventListener("change", change)
    handle?.destroy()
    handle = undefined
  })
  return <section class="office-stage" aria-label="Office visualization">
    <div class="office-camera-controls" aria-label="Office camera">
      <p class="office-camera-hint" id="office-camera-hint">Drag / scroll · Arrow keys</p>
      <button type="button" onClick={() => handle?.zoomBy(1.25)} aria-label="Zoom in" data-tooltip="Zoom in"><Icon name="plus" size={24} /></button>
      <button type="button" onClick={() => handle?.zoomBy(0.8)} aria-label="Zoom out" data-tooltip="Zoom out"><Icon name="minus" size={24} /></button>
      <button type="button" onClick={() => handle?.fit()} aria-label="Fit office" data-tooltip="Fit office"><Icon name="maximize" size={24} /></button>
      <button type="button" onClick={() => handle?.follow()} aria-label="Follow selected" data-tooltip="Follow selected"><Icon name="crosshair" size={24} /></button>
      <button type="button" onClick={props.onNormalView} aria-label="Back to conversation" data-tooltip="Back to conversation"><Icon name="chat" size={24} /></button>
    </div>
    <Show when={loading() || hydrating()}>
      <LoadingPlaceholder kind="office" label={loadingLabel()} announce={false} />
      <Show when={loading() || hydratingNamed()}><p class="office-notice" role="status">{loadingLabel()}</p></Show>
    </Show>
    <Show when={error()}>{(message) => <p class="office-notice" role="alert">{message()} <button type="button" onClick={props.onNormalView}>Use normal view</button></p>}</Show>
    <div ref={host} class="office-canvas-host" role="region" aria-label="Office floor" aria-describedby="office-camera-hint" tabindex="0" onKeyDown={(event) => {
      if (event.altKey || event.ctrlKey || event.metaKey) return
      const x = event.key === "ArrowLeft" ? -64 : event.key === "ArrowRight" ? 64 : 0
      const y = event.key === "ArrowUp" ? -64 : event.key === "ArrowDown" ? 64 : 0
      if (!x && !y) return
      event.preventDefault()
      handle?.panBy(x, y)
    }} />
  </section>
}
