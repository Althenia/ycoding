import { navigateWorkspace } from "./composer-shortcuts"
import { createComputed, createEffect, createMemo, createSignal, createUniqueId, For, on, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { appUpdate } from "../../pwa/update"
import { Icon } from "../../ui/icon"
import { createSteerField, heldStopGeneration, interactionControlVisible, interactionMachineLabel, interactionTaskLabel, interactionViewLabel, macAccessBlock, macAccessRecovery, resumableGeneration, steerLimit, type InteractionPlatform, type InteractionView } from "../interaction-control"

export function resolveInteractionScreen(screen: number): "pen" | undefined {
  return screen === 33 || screen === 43 ? "pen" : undefined
}
import { anchorAt, browserPillStorage, nudgePill, pillGeometry, pillStorageKey, placePill, readAnchor, writeAnchor, type Anchor, type IdlePillBounds } from "./interaction-control-pill"
import { beginStroke, emptyInk, endStroke, extendStroke, framePoint, penScope, strokePath, undoStroke } from "./interaction-control-pen"
import { voiceGate, voiceReadiness, type VoiceReadiness } from "../voice-preference"
import { connectedVoiceAvailable, connectedVoiceBusy, invokeConnectedVoice, type VoiceStatus } from "./voice-control"
import "./interaction-control.css"

export function isAllowedSettingsUrl(url: string) {
  return /^x-apple\.systempreferences:com\.apple\.preference\.security(?:\?Privacy_(?:Accessibility|ScreenCapture|Microphone))?$/.test(url)
}

type Frame = NonNullable<InteractionView["frame"]>
type DocumentPiP = { requestWindow(options: { disallowReturnToOpener: boolean }): Promise<Window> }

function createDetachedPreview(window: Window, style: CSSStyleDeclaration, onClose: () => void) {
  const document = window.document
  const policy = document.createElement("meta")
  policy.httpEquiv = "Content-Security-Policy"
  policy.content = "default-src 'none'; img-src blob:; form-action 'none'; base-uri 'none'"
  document.head.append(policy)
  document.title = "Interaction preview"
  document.documentElement.lang = "en"
  Object.assign(document.body.style, {
    display: "grid", placeItems: "center", margin: "0", blockSize: "100vh", overflow: "hidden",
    backgroundColor: style.backgroundColor, color: style.color, fontSize: style.fontSize, fontFamily: "system-ui",
  })
  let release: (() => void) | undefined
  window.addEventListener("pagehide", onClose, { once: true })
  return {
    render(frame: Frame) {
      release?.()
      const image = document.createElement("img")
      image.alt = "Current authorized frame"
      image.draggable = false
      Object.assign(image.style, { display: "block", maxInlineSize: "100vw", maxBlockSize: "100vh", objectFit: "contain" })
      image.oncontextmenu = (event) => event.preventDefault()
      const source = URL.createObjectURL(new Blob([frame.bytes], { type: frame.mimeType }))
      release = () => {
        image.onerror = null
        image.removeAttribute("src")
        image.remove()
        URL.revokeObjectURL(source)
      }
      image.onerror = () => {
        release?.()
        release = undefined
        const notice = document.createElement("p")
        notice.setAttribute("role", "status")
        notice.textContent = "Preview withheld"
        document.body.replaceChildren(notice)
      }
      image.src = source
      document.body.replaceChildren(image)
    },
    close() {
      window.removeEventListener("pagehide", onClose)
      release?.()
      release = undefined
      document.body.replaceChildren()
      window.close()
    },
  }
}

function interactionPictureInPicture(view: () => InteractionView) {
  type OpenPreview = { readonly generation: string; frame?: Frame; surface?: ReturnType<typeof createDetachedPreview> }
  const api = typeof window === "object" ? (window as Window & { documentPictureInPicture?: DocumentPiP }).documentPictureInPicture : undefined
  const supported = typeof api?.requestWindow === "function"
  const [phase, setPhase] = createSignal<"idle" | "opening" | "open" | "denied">("idle")
  const grant = () => {
    const { status, revealed, busy } = view()
    return revealed && !busy && typeof status !== "string" && status.state === "active" ? status.generation : undefined
  }
  const frame = () => grant() ? view().frame : undefined
  let owner: OpenPreview | undefined

  const close = () => {
    const current = owner
    owner = undefined
    if (!current) return
    current.frame = undefined
    if (current.surface) {
      current.surface.close()
      setPhase("idle")
    }
  }

  if (supported) {
    createComputed(() => {
      const generation = grant()
      const next = frame()
      const current = owner
      if (!next) {
        close()
        setPhase((phase) => phase === "denied" ? "idle" : phase)
      } else if (current && (generation !== current.generation || (!current.surface && current.frame !== next))) {
        close()
      } else if (current?.surface && current.frame !== next) {
        current.frame = next
        current.surface.render(next)
      }
    })
    window.addEventListener("pagehide", close)
    onCleanup(() => {
      window.removeEventListener("pagehide", close)
      close()
    })
  }

  const open = async (button: HTMLButtonElement) => {
    const generation = grant()
    const initial = frame()
    if (!api || !generation || !initial || phase() === "opening" || owner) return
    const current: OpenPreview = { generation, frame: initial }
    owner = current
    setPhase("opening")
    let pip: Window | undefined
    try {
      pip = await api.requestWindow({ disallowReturnToOpener: true })
      const next = frame()
      if (pip.closed || owner !== current || grant() !== generation || !next || next !== current.frame) {
        close()
        pip.close()
        setPhase("idle")
        return
      }
      current.surface = createDetachedPreview(pip, getComputedStyle(button), close)
      current.surface.render(next)
      setPhase("open")
    } catch {
      const denied = owner === current
      close()
      pip?.close()
      setPhase(denied ? "denied" : "idle")
    }
  }

  return { supported, phase, disabled: () => !frame() || phase() === "opening" || phase() === "open", open }
}

function createScreenPen() {
  const [open, setOpen] = createSignal(false)
  const [drawing, setDrawing] = createSignal(true)
  const [ink, setInk] = createSignal(emptyInk)
  let opener: HTMLButtonElement | undefined
  const focus = () => opener?.focus({ preventScroll: true })
  const close = () => {
    setInk(endStroke)
    setOpen(false)
    focus()
  }
  const clear = () => {
    setInk(emptyInk)
    setOpen(false)
  }
  const escape = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || !open()) return
    event.stopPropagation()
    close()
  }
  const point = (event: PointerEvent & { currentTarget: SVGSVGElement }) =>
    framePoint(event.clientX, event.clientY, event.currentTarget.getBoundingClientRect())
  const down = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    const start = point(event)
    if (!open() || !drawing() || event.button !== 0 || !event.isPrimary || !start) return
    event.currentTarget.setPointerCapture(event.pointerId)
    event.preventDefault()
    setInk((current) => beginStroke(current, start))
  }
  const move = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    const next = ink().drawing && event.currentTarget.hasPointerCapture(event.pointerId) ? point(event) : undefined
    if (next) setInk((current) => extendStroke(current, next))
  }
  const up = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId)
    setInk(endStroke)
  }
  const Button = () => <button ref={opener} type="button" class="interaction-control__button interaction-control__draw" aria-label="Draw on this page" aria-pressed={open()} onClick={() => {
    if (open()) return close()
    setDrawing(true)
    setOpen(true)
  }}><Icon name="edit" size={14} /></button>
  const Layer = () => <>
    <Show when={open() || ink().strokes.length > 0}><Portal mount={opener?.closest<HTMLElement>("main.phone") ?? document.body}>
      <svg class="interaction-control__screen-ink" data-native-pan="" data-pen={String(open() && drawing())} viewBox="0 0 1 1" preserveAspectRatio="none" aria-hidden="true" onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={up} onLostPointerCapture={up}>
        <For each={ink().strokes}>{(stroke) => <path d={strokePath(stroke)} />}</For>
      </svg>
    </Portal></Show>
    <Show when={open()}><Portal>
      <div class="interaction-draw-tools" role="toolbar" aria-label="Drawing tools">
        <button type="button" class="interaction-control__button" aria-label="Toggle pen" aria-pressed={drawing()} onClick={() => { setInk(endStroke); setDrawing(!drawing()) }}>Pen</button>
        <button type="button" class="interaction-control__button" aria-label="Undo stroke" data-tooltip="Undo" aria-disabled={ink().strokes.length === 0} onClick={() => { if (ink().strokes.length > 0) setInk(undoStroke) }}><Icon name="undo" size={14} /></button>
        <button type="button" class="interaction-control__button" aria-label="Clear annotations" data-tooltip="Clear" aria-disabled={ink().strokes.length === 0} onClick={() => { if (ink().strokes.length > 0) setInk(emptyInk) }}><Icon name="eraser" size={14} /></button>
        <button type="button" class="interaction-control__button" aria-label="Done drawing" onClick={close}>Done</button>
      </div>
    </Portal></Show>
  </>
  return { Button, Layer, clear, escape, focus }
}

function createPillPlacement(floating: () => boolean, open: () => boolean, idle?: () => IdlePillBounds | undefined) {
  const storage = browserPillStorage()
  const storageKey = pillStorageKey(typeof window === "object" ? window.screen : { width: 0, height: 0 })
  const [anchor, setAnchor] = createSignal(readAnchor(storage, storageKey))
  const [viewport, setViewport] = createSignal(typeof window === "object" ? { width: window.innerWidth, height: window.innerHeight } : { width: 1280, height: 800 })
  const [moving, setMoving] = createSignal(false)
  const [remembered, setRemembered] = createSignal(true)
  const position = createMemo(() => placePill(anchor(), viewport(), open(), idle?.()))
  type Drag = { readonly id: number; readonly x: number; readonly y: number; readonly left: number; readonly top: number; readonly prior: Anchor | undefined; moved: boolean }
  let drag: Drag | undefined
  const interactive = (target: EventTarget | null) => target instanceof Element && target.closest("button, input, textarea, select, a, .interaction-pill__dock") !== null
  const resize = () => {
    setViewport({ width: window.innerWidth, height: window.innerHeight })
  }
  const cancelDrag = () => {
    const current = drag
    if (!current) return false
    drag = undefined
    setMoving(false)
    setAnchor(current.prior)
    return true
  }
  onMount(() => {
    window.addEventListener("resize", resize)
    onCleanup(() => window.removeEventListener("resize", resize))
  })
  const pointerDown = (event: PointerEvent & { currentTarget: HTMLElement }) => {
    if (!floating() || event.button !== 0 || !event.isPrimary || interactive(event.target)) return
    const at = position()
    drag = { id: event.pointerId, x: event.clientX, y: event.clientY, left: at.left, top: at.top, prior: anchor(), moved: false }
    event.currentTarget.setPointerCapture(event.pointerId)
    event.preventDefault()
  }
  const pointerMove = (event: PointerEvent) => {
    const current = drag
    if (!current || current.id !== event.pointerId) return
    const dx = event.clientX - current.x
    const dy = event.clientY - current.y
    if (!current.moved && Math.hypot(dx, dy) < 4) return
    current.moved = true
    setMoving(true)
    setAnchor(anchorAt(current.left + dx, current.top + dy, viewport()))
  }
  const pointerEnd = (event: PointerEvent & { currentTarget: HTMLElement }) => {
    const current = drag
    if (!current || current.id !== event.pointerId) return
    drag = undefined
    setMoving(false)
    if (event.currentTarget.hasPointerCapture(current.id)) event.currentTarget.releasePointerCapture(current.id)
    if (event.type === "pointercancel" || event.type === "lostpointercapture") setAnchor(current.prior)
    else if (current.moved) setRemembered(writeAnchor(storage, storageKey, anchor()))
  }
  const resetPill = (event: MouseEvent) => {
    if (!floating() || interactive(event.target)) return
    setAnchor(undefined)
    setRemembered(writeAnchor(storage, storageKey, undefined))
  }
  const keyDown = (event: KeyboardEvent) => {
    if (!floating()) return
    const field = event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement
    if (!event.altKey || !event.shiftKey || field || !["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home"].includes(event.key)) return
    event.preventDefault()
    const next = nudgePill(anchor(), event.key, viewport(), open(), idle?.())
    setAnchor(next)
    setRemembered(writeAnchor(storage, storageKey, next))
  }
  return { position, moving, remembered, cancelDrag, pointerDown, pointerMove, pointerEnd, resetPill, keyDown }
}

export function InteractionControl(props: {
  readonly view: InteractionView
  readonly inlinePreview: boolean
  readonly phone?: { readonly covered: boolean }
  readonly onReveal: (revealed: boolean) => void
  readonly onStop: (generation: string) => void
  readonly onResume?: (generation: string) => void
  readonly onRefresh: () => void
  readonly onRefreshAccess?: () => void
  readonly onRequest?: (platform: InteractionPlatform) => void
  readonly machine?: string
  readonly onSteer?: (generation: string, text: string) => Promise<boolean>
  readonly onPause?: (generation: string) => void
  readonly onStopAction?: (generation: string) => void
  readonly onSpeak?: (generation: string) => void
  readonly missingCapabilities?: readonly string[]
  readonly onOpenSettings?: (url: string) => void
  readonly voiceReadiness?: VoiceReadiness
}) {
  const currentVoice = () => props.voiceReadiness ?? voiceReadiness()
  const voiceIssue = () => voiceGate(currentVoice())
  const recovery = () => macAccessRecovery(props.view.status, props.missingCapabilities)
  const takeover = () => {
    const status = props.view.status
    if (typeof status === "string" || status.state !== "paused" || status.reason !== "user_takeover") return undefined
    return status
  }
  const state = () => typeof props.view.status === "string" ? props.view.status : props.view.status.state
  const busy = () => props.view.busy !== undefined
  const stopping = () => props.view.busy === "stop"
  const priorityLocked = (kind: "pause" | "stop_action") => stopping() || props.view.busy === kind
  const resumeBusy = () => props.view.busy === "resume" || stopping()
  const resumeDisabled = () => busy() || !!recovery() || !props.onResume
  const recheck = () => {
    props.onRefreshAccess?.()
    props.onRefresh()
  }
  const onReturn = () => {
    if (platform() === "macos" && document.visibilityState === "visible") props.onRefreshAccess?.()
  }
  const generation = () => heldStopGeneration(props.view)
  const detailsID = createUniqueId()
  const [details, setDetails] = createSignal(false)
  let disclosure: HTMLButtonElement | undefined
  const resumeGeneration = () => resumableGeneration(props.view.status)
  const pip = interactionPictureInPicture(() => props.view)
  createEffect(() => {
    if (generation() === undefined) return
    document.documentElement.dataset.liveControl = ""
    onCleanup(() => { delete document.documentElement.dataset.liveControl })
  })
  const steerable = () => {
    const status = props.view.status
    return typeof status !== "string" && (status.state === "active" || status.state === "paused") && status.control !== undefined ? status.generation : undefined
  }
  const platform = () => typeof props.view.status === "string" || !("platform" in props.view.status) ? undefined : props.view.status.platform
  const floating = () => platform() === "chrome" && (state() === "pending" || state() === "active" || state() === "paused")
  const open = () => state() === "active" || state() === "paused"
  const { position, moving, remembered, cancelDrag, pointerDown, pointerMove, pointerEnd, resetPill, keyDown } = createPillPlacement(floating, open)
  const pen = createScreenPen()
  const suspend = () => {
    cancelDrag()
    pen.clear()
    setDetails(false)
    if (props.view.revealed) props.onReveal(false)
  }
  createEffect(() => { if (props.phone?.covered) suspend() })
  createEffect(on(generation, () => setDetails(false), { defer: true }))
  createEffect(on(() => [generation(), state()] as const, ([nextGen, nextState], previous) => {
    if (nextState !== "active" || stopping() || recovery() || (previous && previous[0] !== nextGen)) {
      pen.clear()
    }
  }, { defer: true }))
  const onScreen = (event: Event) => {
    if (!(event instanceof CustomEvent)) return
    const detail: unknown = event.detail
    const screen = typeof detail === "number" ? detail : (typeof detail === "object" && detail !== null ? Reflect.get(detail, "screen") : undefined)
    if (typeof screen !== "number" || !Number.isInteger(screen) || screen < 1 || screen > 135) return
    if (resolveInteractionScreen(screen) === "pen" && state() === "active" && floating()) {
      pen.focus()
      return
    }
    pen.clear()
  }
  const dismissWithEscape = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || document.querySelector("dialog[open]")) return
    if (cancelDrag()) {
      event.stopPropagation()
      return
    }
    if (details()) {
      event.stopPropagation()
      setDetails(false)
      disclosure?.focus({ preventScroll: true })
      return
    }
    pen.escape(event)
  }
  onMount(() => {
    if (props.phone) {
      const cover = (event: Event) => {
        if (event.target instanceof HTMLDialogElement && !event.target.open) suspend()
      }
      document.addEventListener("beforetoggle", cover, true)
      onCleanup(() => document.removeEventListener("beforetoggle", cover, true))
    }
    window.addEventListener("focus", onReturn)
    document.addEventListener("visibilitychange", onReturn)
    window.addEventListener("resize", pen.clear)
    window.addEventListener("keydown", dismissWithEscape, true)
    window.addEventListener("ycoding-screen", onScreen)
    onCleanup(() => {
      window.removeEventListener("focus", onReturn)
      document.removeEventListener("visibilitychange", onReturn)
      window.removeEventListener("resize", pen.clear)
      window.removeEventListener("keydown", dismissWithEscape, true)
      window.removeEventListener("ycoding-screen", onScreen)
    })
  })
  const label = () => props.view.busy === "request" && !generation() ? "Requesting platform approval…" : takeover() && floating() ? `You have control · ${takeover()?.label}` : interactionViewLabel(props.view.status)
  const secondary = () => [floating() || props.phone ? interactionMachineLabel(props.view.status, props.machine) : undefined, interactionTaskLabel(props.view.status)].filter((part): part is string => part !== undefined).join(" · ")
  const [correction, setCorrection] = createSignal("")
  onCleanup(appUpdate.holdWhile(() => !!correction().trim()))
  const [pillVoiceNotice, setPillVoiceNotice] = createSignal<VoiceStatus | undefined>()
  createEffect(on(steerable, () => setPillVoiceNotice(undefined), { defer: true }))
  const voiceActive = () => !props.onSpeak && connectedVoiceBusy()
  const micAvailable = () => props.onSpeak !== undefined || connectedVoiceAvailable()
  const micDisabled = () => voiceActive() ? false : (voiceIssue() !== undefined || busy() || !micAvailable())
  const micLabel = () => voiceActive() ? "End voice chat" : "Try a spoken command"
  const micTooltip = () => voiceActive() ? "End voice chat" : (voiceIssue() ?? (!micAvailable() ? "Connect to this Session to start voice chat." : undefined))
  const field = createSteerField({
    current: () => {
      const generation = steerable()
      return generation && !recovery() && props.onSteer ? { generation, scope: `${props.machine ?? ""}:${generation}` } : undefined
    },
    send: (generation, text) => props.onSteer?.(generation, text) ?? Promise.resolve(false),
    show: setCorrection,
  })
  createEffect(on(generation, (next, previous) => {
    if (next !== previous && field.text()) field.input("")
  }, { defer: true }))
  const submitCorrection = (event: SubmitEvent) => {
    event.preventDefault()
    if (!busy() && !props.phone?.covered) void field.submit()
  }
  return <Show when={interactionControlVisible(props.view)}><section class="interaction-control" classList={{ "interaction-control--floating": floating(), "interaction-control--docked": !floating() }} aria-label="Interaction control" aria-describedby={floating() ? "interaction-pill-hint" : undefined}
    inert={props.phone?.covered} data-native-pan={props.phone ? "" : undefined}
    data-open={floating() ? String(open() || takeover() !== undefined) : undefined} data-paused={floating() ? String(state() === "paused") : undefined} data-moving={floating() ? String(moving()) : undefined} data-blocked={recovery() ? "true" : undefined} data-takeover={takeover() ? "true" : undefined}
    style={floating() ? { "--pill-left": `${String(position().left)}px`, "--pill-top": `${String(position().top)}px` } : undefined}
    onPointerDown={pointerDown} onPointerMove={pointerMove} onPointerUp={pointerEnd} onPointerCancel={pointerEnd} onLostPointerCapture={pointerEnd} onDblClick={resetPill} onKeyDown={keyDown}>
    <Show when={floating()}>
      <span class="interaction-pill__radiance" aria-hidden="true" /><span class="interaction-pill__rim" aria-hidden="true" /><span class="interaction-pill__skin" aria-hidden="true" />
      <span class="interaction-pill__grip" aria-hidden="true" />
      <span id="interaction-pill-hint" class="visually-hidden">Drag the pill to move it. With a control focused, Alt+Shift+Arrow keys move it by 16 pixels and Alt+Shift+Home returns it to the top centre. Escape cancels a drag.</span>
    </Show>
    <div class="interaction-pill__body">
    <div class={takeover() && !floating() ? "interaction-control__takeover" : "interaction-control__bar"}>
      <Show when={takeover() && !floating()}><span class="interaction-control__machine">{takeover()?.label} · Paused</span><strong>You have control</strong><button type="button" class="interaction-control__button" onClick={() => navigateWorkspace(115)}>Mac setup</button></Show>
      <Show when={props.phone && (open() || state() === "pending")} fallback={<span class="interaction-control__label" role="status" data-state={state()}>
        <Icon name="monitor" size={16} />
        <span class="interaction-control__status">{label()}</span>
        <Show when={!floating() && !props.phone ? interactionMachineLabel(props.view.status, props.machine) : undefined}>{(machine) => <span class="interaction-control__machine">{machine()}</span>}</Show>
      </span>}>
        <button type="button" ref={disclosure} class="interaction-control__label" data-state={state()} aria-label="Live control details" aria-description={label()} aria-controls={details() ? detailsID : undefined} aria-expanded={details()} onClick={() => {
          if (props.view.revealed) props.onReveal(false)
          setDetails(!details())
        }}><span role="status" class="interaction-control__status">{label()}</span><Icon name={details() ? "chevron-up" : "chevron-down"} size={14}/></button>
      </Show>
      <Show when={floating() && state() === "active"}>
        <pen.Button />
      </Show>
      <Show when={state() === "active" && !recovery()}>
        <button type="button" class="interaction-control__button interaction-control__reveal" aria-label={props.view.revealed ? "Hide interaction preview" : "Show interaction preview"} aria-expanded={props.view.revealed} aria-disabled={busy()} aria-busy={busy()} onClick={() => {
          if (busy()) return
          setDetails(false)
          props.onReveal(!props.view.revealed)
        }}><span class="interaction-control__text">{props.view.revealed ? "Hide preview" : "Show preview"}</span><Icon name={props.phone ? "monitor" : props.view.revealed ? "chevron-up" : "chevron-down"} size={14} /></button>
        <Show when={pip.supported}>
          <button type="button" class="interaction-control__button interaction-control__pip" aria-label={pip.phase() === "denied" ? "Picture-in-picture unavailable" : "Open picture-in-picture"} disabled={pip.disabled()} onClick={(event) => void pip.open(event.currentTarget)}>
            <span class="interaction-control__pip-label" data-denied={pip.phase() === "denied"}>
              <span>Picture-in-picture</span><span>Blocked by the browser</span>
            </span><Icon name="external" size={14} />
          </button>
          <span class="visually-hidden" role="status">{pip.phase() === "denied" ? "Picture-in-picture unavailable" : ""}</span>
        </Show>
      </Show>
      <Show when={resumeGeneration()} keyed>{(current) =>
        <button type="button" class="interaction-control__button interaction-control__resume" aria-label="Resume interaction" aria-disabled={resumeDisabled()} aria-busy={resumeBusy()} onClick={() => { if (!resumeDisabled() && resumeGeneration() === current) props.onResume?.(current) }}>{props.view.busy === "resume" ? "Resuming…" : "Resume"}</button>
      }</Show>
      <Show when={open() && !(props.phone && floating() && steerable()) ? voiceIssue() : undefined}>{(issue) =>
        <button type="button" class="interaction-control__button interaction-control__voice" aria-label="Voice disabled" aria-disabled="true" data-tooltip={issue()}><Icon name="microphone-off" size={14} /><span class="interaction-control__voice-label">Voice disabled</span></button>
      }</Show>
      <Show when={state() === "active" ? steerable() : undefined} keyed>{(current) =>
        <button type="button" class="interaction-control__button interaction-control__pause" aria-label="Pause control" aria-disabled={priorityLocked("pause")} aria-busy={props.view.busy === "pause"} onClick={() => { if (!priorityLocked("pause")) props.onPause?.(current) }}>{props.view.busy === "pause" ? "Pausing…" : "Pause"}</button>
      }</Show>
      <Show when={steerable()} keyed>{(current) =>
        <button type="button" class="interaction-control__button interaction-control__stop-action" aria-label="Stop action" aria-disabled={priorityLocked("stop_action")} aria-busy={props.view.busy === "stop_action"} onClick={() => { if (!priorityLocked("stop_action")) props.onStopAction?.(current) }}>{props.view.busy === "stop_action" ? "Stopping action…" : "Stop action"}</button>
      }</Show>
      <Show when={generation()} keyed>{(current) =>
        <button type="button" class="interaction-control__button interaction-control__stop" aria-label="Stop control" aria-disabled={stopping()} aria-busy={stopping()} onClick={() => { if (!stopping()) { pen.clear(); props.onStop(current) } }}><Icon name="stop" size={14} /><span class="interaction-control__text">{stopping() ? "Stopping…" : "Stop control"}</span></button>
      }</Show>
      <Show when={props.onRequest && (state() === "unavailable" || state() === "stopped") && props.view.busy === undefined}>
        <button type="button" class="interaction-control__button" onClick={() => props.onRequest?.("chrome")}>Request Chrome control</button>
        <button type="button" class="interaction-control__button" onClick={() => props.onRequest?.("macos")}>Request macOS control</button>
      </Show>
      <Show when={state() === "error"}><button type="button" class="interaction-control__button" onClick={props.onRefresh}>Refresh interaction status</button></Show>
    </div>
    <Show when={secondary() !== "" ? secondary() : undefined}>{(task) => <p class="interaction-control__task">{task()}</p>}</Show>
    <Show when={props.onSteer && steerable() && !recovery()}>
      <form class="interaction-control__steer" onSubmit={submitCorrection}>
        <input class="interaction-control__field" type="text" aria-label="Correction" placeholder="Add an instruction…" autocomplete="off" maxLength={steerLimit} value={correction()} onInput={(event) => field.input(event.currentTarget.value)} />
        <Show when={!floating() || correction().trim().length > 0 || props.view.busy === "steer"} fallback={
          <button type="button" class="interaction-control__button interaction-control__mic" aria-label={props.phone && voiceIssue() ? "Voice disabled" : micLabel()} aria-pressed={voiceActive()} aria-disabled={micDisabled()} data-tooltip={micTooltip()} onClick={() => {
            const current = steerable()
            if (!current) return
            if (props.onSpeak) {
              if (!voiceIssue() && !busy()) props.onSpeak(current)
              return
            }
            if (voiceActive() || (!voiceIssue() && !busy() && connectedVoiceAvailable())) {
              setPillVoiceNotice(invokeConnectedVoice())
            }
          }}><Icon name={voiceActive() ? "stop" : voiceIssue() ? "microphone-off" : "microphone"} size={14} /></button>
        }>
          <button type="submit" class="interaction-control__button interaction-control__send" aria-label="Send correction" aria-disabled={busy()} aria-busy={props.view.busy === "steer"}>{props.view.busy === "steer" ? "Sending…" : "Send"}</button>
        </Show>
      </form>
    </Show>
    <Show when={recovery()}>{(blocked) =>
      <div class="interaction-control__recovery" role="alert">
        <span class="interaction-control__recovery-note">{blocked().label}. Last uncertain action is not replayed.</span>
        <Show when={props.onOpenSettings && isAllowedSettingsUrl(blocked().settingsUrl)}>
          <button type="button" class="interaction-control__button" onClick={() => {
            const url = blocked().settingsUrl
            if (isAllowedSettingsUrl(url)) props.onOpenSettings?.(url)
          }}>Open Settings</button>
        </Show>
        <button type="button" class="interaction-control__button" onClick={recheck}>Recheck access</button>
      </div>
    }</Show>
    </div>
    <div class="interaction-pill__dock">
      <Show when={details()}><div class="interaction-control__details" id={detailsID}>
        <strong>{interactionViewLabel(props.view.status)}</strong>
        <Show when={secondary()}>{value => <p>{value()}</p>}</Show>
        <Show when={voiceIssue()}>{issue => <p>{issue()}</p>}</Show>
      </div></Show>
      <Show when={props.view.notice}>{(notice) => <p class="interaction-control__notice" role="status">{notice()}</p>}</Show>
      <Show when={!props.view.notice ? pillVoiceNotice() : undefined}>{(notice) => <p class="interaction-control__notice" role={notice().error ? "alert" : "status"}>{notice().text}</p>}</Show>
      <Show when={floating() && !remembered()}><p class="interaction-control__notice" role="status">Storage is off. This position lasts until you reload.</p></Show>
      <Show when={props.inlinePreview && props.view.revealed && state() === "active" && !props.phone?.covered && !recovery()}><InteractionPreview view={props.view} /></Show>
    </div>
    <pen.Layer />
  </section></Show>
}

export function IdleControlPill(props: {
  readonly onSend: (text: string, id: string) => Promise<boolean>
  readonly receipt: (id: string) => "sending" | "failed" | "unknown" | "sent" | "removed"
  readonly onClose: () => void
  readonly missingCapabilities?: readonly string[]
  readonly onOpenSettings?: (url: string) => void
}) {
  const blocked = () => macAccessBlock(props.missingCapabilities)
  const [text, setText] = createSignal("")
  const [note, setNote] = createSignal("")
  const [submitting, setSubmitting] = createSignal(false)
  const [attempt, setAttempt] = createSignal<{ readonly id: string; readonly text: string }>()
  const receipt = createMemo(() => {
    const current = attempt()
    return current && props.receipt(current.id)
  })
  const sending = () => submitting() || receipt() === "sending"
  const disabled = () => !text().trim() || sending() || attempt()?.text === text().trim()
  const message = () => {
    if (sending()) return "Sending…"
    if (receipt() === "unknown") return "Outcome unknown. Check this Session before retrying."
    if (receipt() === "failed") return "Not sent. Your text is kept."
    return note()
  }
  createEffect(() => {
    const current = attempt()
    if (!current) return
    const result = receipt()
    if (result !== "sent" && result !== "removed") return
    if (result === "sent" && current.text === text().trim()) setText("")
    setNote(result === "sent" ? "Sent to this Session." : "Not sent. Your text is kept.")
    setAttempt(undefined)
  })
  onCleanup(appUpdate.holdWhile(() => !!text().trim() || sending()))
  let pill: HTMLElement | undefined
  const [bounds, setBounds] = createSignal<IdlePillBounds>()
  const placement = createPillPlacement(() => true, () => false, bounds)
  const pen = createScreenPen()
  onMount(() => {
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing || event.defaultPrevented || document.querySelector("dialog[open]")) return
      if (placement.cancelDrag()) return event.stopPropagation()
      pen.escape(event)
    }
    const main = pill?.closest(".workspace__main")
    const scroll = main?.querySelector(":scope > .workspace__scroll")
    const composer = main?.querySelector(":scope > .composer-resident")
    let observedCompanion: Element | null = null
    const observer = new ResizeObserver(() => measure())
    const measure = () => {
      if (!pill || !scroll) return
      const companion = document.querySelector("#session-companion-panel")
      if (companion !== observedCompanion) {
        if (observedCompanion) observer.unobserve(observedCompanion)
        if (companion) observer.observe(companion)
        observedCompanion = companion
      }
      const docked = document.querySelector('#session-companion-panel:not([inert])[data-mode="docked"][data-expanded="false"][data-collapsed="false"]')
      const edge = docked?.getAttribute("data-edge")
      const mainRect = main?.getBoundingClientRect()
      const left = docked instanceof HTMLElement && mainRect && edge === "left" ? Math.ceil(mainRect.left + docked.offsetWidth) : undefined
      const right = docked instanceof HTMLElement && mainRect && edge === "right" ? Math.floor(mainRect.right - docked.offsetWidth) : undefined
      const rect = scroll.getBoundingClientRect()
      const field = composer?.getBoundingClientRect()
      const top = Math.max(0, Math.ceil(rect.top))
      const bottom = Math.floor(Math.min(window.innerHeight, rect.bottom, field?.height ? field.top : window.innerHeight))
      setBounds({ top, bottom, width: pill.offsetWidth, height: pill.offsetHeight, left, right })
    }
    const mutations = new MutationObserver(measure)
    if (main) mutations.observe(main, { childList: true, subtree: true, attributes: true, attributeFilter: ["inert", "data-mode", "data-expanded", "data-collapsed", "data-edge"] })
    for (const node of [pill, main, scroll, composer]) if (node) observer.observe(node)
    measure()
    window.addEventListener("keydown", escape, true)
    window.addEventListener("resize", measure)
    main?.addEventListener("animationend", measure, true)
    onCleanup(() => {
      mutations.disconnect()
      observer.disconnect()
      window.removeEventListener("keydown", escape, true)
      window.removeEventListener("resize", measure)
      main?.removeEventListener("animationend", measure, true)
    })
  })
  const span = () => {
    const current = bounds()
    if (!current || (current.left === undefined && current.right === undefined)) return undefined
    const min = current.left !== undefined ? current.left + pillGeometry.dockGap : pillGeometry.edge
    const max = current.right !== undefined ? current.right - pillGeometry.dockGap : window.innerWidth - pillGeometry.edge
    return `${Math.max(0, max - min)}px`
  }
  const send = async (event: SubmitEvent) => {
    event.preventDefault()
    if (disabled()) return
    const input = { id: `msg_${crypto.randomUUID().replaceAll("-", "")}`, text: text().trim() }
    setSubmitting(true)
    const accepted = await props.onSend(input.text, input.id)
    setAttempt(accepted ? input : undefined)
    setNote(accepted ? "" : "Not sent. Your text is kept.")
    setSubmitting(false)
  }
  return <section ref={pill} class="interaction-idle" aria-label="Live Control" aria-describedby="interaction-idle-hint"
    data-cursor={placement.moving() ? "panning" : "pan"}
    style={{ "--pill-left": `${placement.position().left}px`, "--pill-top": `${placement.position().top}px`, "--pill-available": bounds() ? `${bounds()!.bottom - bounds()!.top}px` : undefined, "--pill-span": span() }}
    onPointerDown={placement.pointerDown} onPointerMove={placement.pointerMove} onPointerUp={placement.pointerEnd} onPointerCancel={placement.pointerEnd} onLostPointerCapture={placement.pointerEnd} onDblClick={placement.resetPill} onKeyDown={placement.keyDown}>
    <span class="interaction-pill__skin" aria-hidden="true" />
    <span class="visually-hidden" id="interaction-idle-hint">Drag to move. On a button, Alt+Shift+Arrow moves the pill and Alt+Shift+Home resets it. Escape cancels a drag.</span>
    <Show when={blocked()}>{(access) => <div class="interaction-idle__access" role="alert">
      <span>{access().label}</span>
      <Show when={props.onOpenSettings && isAllowedSettingsUrl(access().settingsUrl)}>
        <button type="button" class="interaction-control__button" onClick={() => props.onOpenSettings?.(access().settingsUrl)}>Open Settings</button>
      </Show>
    </div>}</Show>
    <form class="interaction-control__steer" onSubmit={(event) => void send(event)}>
      <span class="interaction-idle__grip" aria-hidden="true" />
      <input class="interaction-control__field" type="text" aria-label="Ask YCoding" placeholder="Ask YCoding…" autocomplete="off" maxLength={steerLimit} value={text()} onInput={event => { setText(event.currentTarget.value); setNote("") }} />
      <pen.Button />
      <button type="button" class="interaction-control__button" aria-label={connectedVoiceBusy() ? "Stop talking to YCoding" : "Talk to YCoding"} aria-pressed={connectedVoiceBusy()} onClick={() => setNote(invokeConnectedVoice()?.text ?? "")}><Icon name="microphone" size={14} /></button>
      <button type="submit" class="interaction-control__button" aria-label="Send to this Session" aria-busy={sending()} disabled={disabled()}><Icon name="arrow-up" size={14} /></button>
      <button type="button" class="interaction-control__button" aria-label="Close Live Control" onClick={props.onClose}><Icon name="close" size={14} /></button>
    </form>
    <span class="interaction-idle__note" role="status">{message()}</span>
    <Show when={!placement.remembered()}><span class="interaction-idle__note">Storage is off. This position lasts until you reload.</span></Show>
    <pen.Layer />
  </section>
}

export function InteractionPreview(props: { readonly view: InteractionView }) {
  const scope = () => penScope(props.view.status, props.view.frame)
  const [ink, setInk] = createSignal(emptyInk)
  const [pen, setPen] = createSignal(false)
  createEffect(on(scope, (next, previous) => {
    if (next === previous) return
    setInk(emptyInk)
    if (next === undefined) setPen(false)
  }, { defer: true }))
  createEffect(() => {
    if (!pen()) return
    const putAway = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || document.querySelector("dialog[open]")) return
      event.stopPropagation()
      setInk(endStroke)
      setPen(false)
    }
    window.addEventListener("keydown", putAway, true)
    onCleanup(() => window.removeEventListener("keydown", putAway, true))
  })
  const point = (event: PointerEvent & { currentTarget: SVGSVGElement }) => framePoint(event.clientX, event.clientY, event.currentTarget.getBoundingClientRect())
  const down = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    const start = point(event)
    if (!pen() || event.button !== 0 || !event.isPrimary || !start) return
    event.currentTarget.setPointerCapture(event.pointerId)
    event.preventDefault()
    setInk((current) => beginStroke(current, start))
  }
  const move = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    const next = ink().drawing && event.currentTarget.hasPointerCapture(event.pointerId) ? point(event) : undefined
    if (next) setInk((current) => extendStroke(current, next))
  }
  const up = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId)
    setInk(endStroke)
  }
  let preview!: HTMLElement
  onMount(() => preview.scrollIntoView({ block: "nearest" }))
  return <figure ref={preview} class="interaction-preview" aria-label="Interaction preview">
    <figcaption>
      <span>Interaction preview</span>
      <Show when={scope() !== undefined}>
        <span class="interaction-preview__tools">
          <button type="button" class="interaction-control__button" aria-label="Draw on preview" aria-pressed={pen()} onClick={() => { setInk(endStroke); setPen(!pen()) }}>Pen</button>
          <button type="button" class="interaction-control__button" aria-label="Undo last stroke" aria-disabled={ink().strokes.length === 0} onClick={() => { if (ink().strokes.length > 0) setInk(undoStroke) }}>Undo</button>
          <button type="button" class="interaction-control__button" aria-label="Clear drawing" aria-disabled={ink().strokes.length === 0 && !pen()} onClick={() => { if (ink().strokes.length === 0 && !pen()) return; setInk(emptyInk); setPen(false) }}>Clear</button>
          <Show when={pen()}>
            <button type="button" class="interaction-control__button" aria-label="Done drawing" onClick={() => { setInk(endStroke); setPen(false) }}>Done</button>
          </Show>
        </span>
        <span class="visually-hidden" role="status">{pen() ? "Pen on. Drag on the preview to draw. Press Escape to put the pen away." : ""}</span>
      </Show>
    </figcaption>
    <Show when={scope() !== undefined && pen()}><Portal>
      <div class="interaction-draw-tools" role="toolbar" aria-label="Drawing tools">
        <button type="button" class="interaction-control__button" aria-label="Toggle pen" aria-pressed="true" onClick={() => { setInk(endStroke); setPen(false) }}>Pen</button>
        <button type="button" class="interaction-control__button" aria-label="Undo stroke" aria-disabled={ink().strokes.length === 0} onClick={() => { if (ink().strokes.length > 0) setInk(undoStroke) }}>Undo</button>
        <button type="button" class="interaction-control__button" aria-label="Clear annotations" aria-disabled={ink().strokes.length === 0} onClick={() => { if (ink().strokes.length > 0) setInk(emptyInk) }}>Clear</button>
        <button type="button" class="interaction-control__button" aria-label="Done drawing" onClick={() => { setInk(endStroke); setPen(false) }}>Done</button>
      </div>
    </Portal></Show>
    <div class="interaction-preview__frame">
      <Show when={props.view.frame} keyed fallback={<p role="status">{props.view.readingFrame ? "Reading preview…" : "Preview withheld"}</p>}>
        {(frame) => {
          const [failed, setFailed] = createSignal(false)
          const source = URL.createObjectURL(new Blob([frame.bytes], { type: frame.mimeType }))
          const release = () => URL.revokeObjectURL(source)
          onCleanup(release)
          return <Show when={!failed()} fallback={<p role="status">Preview withheld</p>}>
            <div class="interaction-preview__canvas">
              <img src={source} width={frame.width} height={frame.height} alt="Current authorized target" draggable={false} onError={() => { release(); setFailed(true) }} onContextMenu={(event) => event.preventDefault()} />
              <Show when={scope() !== undefined}>
                <svg class="interaction-preview__ink" data-pen={String(pen())} viewBox="0 0 1 1" preserveAspectRatio="none" aria-hidden="true" onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={up} onLostPointerCapture={up}>
                  <For each={ink().strokes}>{(stroke) => <path d={strokePath(stroke)} />}</For>
                </svg>
              </Show>
            </div>
          </Show>
        }}
      </Show>
    </div>
  </figure>
}
