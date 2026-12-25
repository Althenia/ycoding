import { navigateWorkspace } from "./composer-shortcuts"
import { createComputed, createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon } from "../../ui/icon"
import { createSteerField, heldStopGeneration, interactionControlVisible, interactionMachineLabel, interactionTaskLabel, interactionViewLabel, macAccessBlock, macAccessRecovery, resumableGeneration, steerLimit, type InteractionPlatform, type InteractionView } from "../interaction-control"

export function resolveInteractionScreen(screen: number): "pen" | undefined {
  return screen === 33 || screen === 43 ? "pen" : undefined
}
import { anchorAt, browserPillStorage, nudgePill, pillStorageKey, placePill, readAnchor, writeAnchor, type Anchor } from "./interaction-control-pill"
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
    <Show when={open() || ink().strokes.length > 0}><Portal>
      <svg class="interaction-control__screen-ink" data-pen={String(open() && drawing())} viewBox="0 0 1 1" preserveAspectRatio="none" aria-hidden="true" onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={up} onLostPointerCapture={up}>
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

export function InteractionControl(props: {
  readonly view: InteractionView
  readonly inlinePreview: boolean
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
  const storage = browserPillStorage()
  const storageKey = pillStorageKey(typeof window === "object" ? window.screen : { width: 0, height: 0 })
  const [anchor, setAnchor] = createSignal(readAnchor(storage, storageKey))
  const [viewport, setViewport] = createSignal(typeof window === "object" ? { width: window.innerWidth, height: window.innerHeight } : { width: 1280, height: 800 })
  const [moving, setMoving] = createSignal(false)
  const [remembered, setRemembered] = createSignal(true)
  const position = createMemo(() => placePill(anchor(), viewport(), open()))
  type Drag = { readonly id: number; readonly x: number; readonly y: number; readonly left: number; readonly top: number; readonly prior: Anchor | undefined; moved: boolean }
  let drag: Drag | undefined
  const interactive = (target: EventTarget | null) => target instanceof Element && target.closest("button, input, textarea, select, a") !== null
  const resize = () => {
    pen.clear()
    setViewport({ width: window.innerWidth, height: window.innerHeight })
  }
  const cancelDrag = (event: KeyboardEvent) => {
    const current = drag
    if (event.key !== "Escape" || !current) return
    drag = undefined
    setMoving(false)
    setAnchor(current.prior)
    event.stopPropagation()
  }
  const pen = createScreenPen()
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
    if (event.key !== "Escape") return
    if (drag) {
      cancelDrag(event)
      return
    }
    pen.escape(event)
  }
  onMount(() => {
    window.addEventListener("focus", onReturn)
    document.addEventListener("visibilitychange", onReturn)
    window.addEventListener("resize", resize)
    window.addEventListener("keydown", dismissWithEscape, true)
    window.addEventListener("ycoding-screen", onScreen)
    onCleanup(() => {
      window.removeEventListener("focus", onReturn)
      document.removeEventListener("visibilitychange", onReturn)
      window.removeEventListener("resize", resize)
      window.removeEventListener("keydown", dismissWithEscape, true)
      window.removeEventListener("ycoding-screen", onScreen)
    })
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
    const next = nudgePill(anchor(), event.key, viewport(), open())
    setAnchor(next)
    setRemembered(writeAnchor(storage, storageKey, next))
  }
  const secondary = () => [floating() ? interactionMachineLabel(props.view.status, props.machine) : undefined, interactionTaskLabel(props.view.status)].filter((part): part is string => part !== undefined).join(" · ")
  const [correction, setCorrection] = createSignal("")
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
  const submitCorrection = (event: SubmitEvent) => {
    event.preventDefault()
    if (!busy() || props.view.busy === "steer") void field.submit()
  }
  return <Show when={interactionControlVisible(props.view)}><section class="interaction-control" classList={{ "interaction-control--floating": floating(), "interaction-control--docked": !floating() }} aria-label="Interaction control" aria-describedby={floating() ? "interaction-pill-hint" : undefined}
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
      <span class="interaction-control__label" role="status" data-state={state()}>
        <Icon name="monitor" size={16} />
        <span class="interaction-control__status">{props.view.busy === "request" && !generation() ? "Requesting platform approval…" : takeover() && floating() ? `You have control · ${takeover()?.label}` : interactionViewLabel(props.view.status)}</span>
        <Show when={!floating() ? interactionMachineLabel(props.view.status, props.machine) : undefined}>{(machine) => <span class="interaction-control__machine">{machine()}</span>}</Show>
      </span>
      <Show when={floating() && state() === "active"}>
        <pen.Button />
      </Show>
      <Show when={state() === "active" && !recovery()}>
        <button type="button" class="interaction-control__button interaction-control__reveal" aria-label={props.view.revealed ? "Hide interaction preview" : "Show interaction preview"} aria-expanded={props.view.revealed} aria-disabled={busy()} aria-busy={busy()} onClick={() => { if (!busy()) props.onReveal(!props.view.revealed) }}><span class="interaction-control__text">{props.view.revealed ? "Hide preview" : "Show preview"}</span><Icon name={props.view.revealed ? "chevron-up" : "chevron-down"} size={14} /></button>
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
      <Show when={state() === "active" || state() === "paused" ? voiceIssue() : undefined}>{(issue) =>
        <button type="button" class="interaction-control__button" aria-label="Voice disabled" aria-disabled="true" data-tooltip={issue()}><Icon name="microphone-off" size={14} /> Voice disabled</button>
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
          <button type="button" class="interaction-control__button interaction-control__mic" aria-label={micLabel()} aria-pressed={voiceActive()} aria-disabled={micDisabled()} data-tooltip={micTooltip()} onClick={() => {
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
      <Show when={props.view.notice}>{(notice) => <p class="interaction-control__notice" role="status">{notice()}</p>}</Show>
      <Show when={!props.view.notice ? pillVoiceNotice() : undefined}>{(notice) => <p class="interaction-control__notice" role={notice().error ? "alert" : "status"}>{notice().text}</p>}</Show>
      <Show when={floating() && !remembered()}><p class="interaction-control__notice" role="status">Storage is off. This position lasts until you reload.</p></Show>
      <Show when={props.inlinePreview && props.view.revealed && state() === "active"}><InteractionPreview view={props.view} /></Show>
    </div>
    <pen.Layer />
  </section></Show>
}

export function IdleControlPill(props: { readonly onSend: (text: string) => Promise<boolean>; readonly onClose: () => void; readonly missingCapabilities?: readonly string[]; readonly onOpenSettings?: (url: string) => void }) {
  const blocked = () => macAccessBlock(props.missingCapabilities)
  const [text, setText] = createSignal("")
  const [note, setNote] = createSignal("")
  const [sending, setSending] = createSignal(false)
  const pen = createScreenPen()
  onMount(() => {
    window.addEventListener("keydown", pen.escape, true)
    onCleanup(() => window.removeEventListener("keydown", pen.escape, true))
  })
  const send = async (event: SubmitEvent) => {
    event.preventDefault()
    if (!text().trim() || sending()) return
    setSending(true)
    const sent = await props.onSend(text().trim())
    setSending(false)
    if (sent) setText("")
    setNote(sent ? "Sent to this Session." : "Not sent. Your text is kept.")
  }
  return <section class="interaction-idle" aria-label="Live Control">
    <Show when={blocked()}>{(access) => <div class="interaction-idle__access" role="alert">
      <span>{access().label}</span>
      <Show when={props.onOpenSettings && isAllowedSettingsUrl(access().settingsUrl)}>
        <button type="button" class="interaction-control__button" onClick={() => props.onOpenSettings?.(access().settingsUrl)}>Open Settings</button>
      </Show>
    </div>}</Show>
    <form class="interaction-control__steer" onSubmit={(event) => void send(event)}>
      <input class="interaction-control__field" type="text" aria-label="Ask YCoding" placeholder="Ask YCoding…" autocomplete="off" maxLength={steerLimit} value={text()} onInput={(event) => setText(event.currentTarget.value)} />
      <pen.Button />
      <button type="button" class="interaction-control__button" aria-label={connectedVoiceBusy() ? "Stop talking to YCoding" : "Talk to YCoding"} aria-pressed={connectedVoiceBusy()} onClick={() => setNote(invokeConnectedVoice()?.text ?? "")}><Icon name="microphone" size={14} /></button>
      <button type="submit" class="interaction-control__button" aria-label="Send to this Session" disabled={sending() || !text().trim()}><Icon name="arrow-up" size={14} /></button>
      <button type="button" class="interaction-control__button" aria-label="Close Live Control" onClick={props.onClose}><Icon name="close" size={14} /></button>
    </form>
    <span class="interaction-idle__note" role="status">{note()}</span>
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
      if (event.key !== "Escape") return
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
