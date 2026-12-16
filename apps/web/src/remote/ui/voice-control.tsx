import type { VoiceOptions, VoiceStream } from "@ycoding-ai/remote"
import { createEffect, createMemo, createSignal, createUniqueId, For, on, onCleanup, onMount } from "solid-js"
import { Icon } from "../../ui/icon"
import { openVoiceAudio } from "../voice-audio"
import { createVoiceSession, type VoiceChoice, type VoiceSessionState } from "../voice-session"
import { openRemoteVoice, remoteVoiceError } from "../voice-remote"
import "./voice-control.css"

const providers = [{ id: "geminiLive", name: "Gemini Live" }, { id: "openaiRealtime", name: "OpenAI Realtime" }] as const

export function VoiceControl(props: { readonly sessionID?: string; readonly owner?: string; readonly suspended?: boolean; readonly start: (input: VoiceOptions) => Promise<VoiceStream> }) {
  const id = `voice-${createUniqueId()}`
  const [provider, chooseProvider] = createSignal<VoiceChoice>()
  const [state, setState] = createSignal<VoiceSessionState>({ kind: "idle" })
  const [expanded, expand] = createSignal(false)
  let trigger!: HTMLButtonElement
  let panel!: HTMLDivElement
  const voice = createVoiceSession({
    onState: setState,
    openAudio: (events, signal) => openVoiceAudio(events.frame, events.lost, events.playback, signal),
    openStream: (input, receive, signal) => openRemoteVoice(props.start, input, receive, signal),
    streamError: remoteVoiceError,
  })
  const busy = () => { const kind = state().kind; return kind === "live" || kind === "connecting" || kind === "permission" }
  const connected = () => props.owner !== undefined && props.sessionID !== undefined && !props.suspended
  const status = () => {
    const current = state()
    if (current.kind === "error") return current.message
    if (current.kind === "permission") return "Waiting for microphone permission…"
    if (current.kind === "connecting") return "Connecting voice chat…"
    if (current.kind === "live") {
      if (current.muted) return current.playing ? "Playing reply · muted" : "Microphone muted"
      return current.playing ? "Playing reply" : current.thinking ? "Preparing reply…" : "Listening"
    }
    return connected() ? "Voice chat is off. Choose a provider, then Start voice chat." : "Connect to this Session to start voice chat."
  }
  const position = () => {
    const anchor = trigger.getBoundingClientRect()
    const viewport = window.visualViewport
    const right = (viewport?.offsetLeft ?? 0) + (viewport?.width ?? innerWidth)
    const top = viewport?.offsetTop ?? 0
    panel.style.setProperty("--voice-anchor", `${anchor.right}px`)
    panel.style.setProperty("--voice-left", `${viewport?.offsetLeft ?? 0}px`)
    panel.style.setProperty("--voice-right", `${right}px`)
    panel.style.setProperty("--voice-bottom", `${Math.max(0, innerHeight - anchor.top)}px`)
    panel.style.setProperty("--voice-room", `${Math.max(0, anchor.top - top)}px`)
    panel.style.setProperty("--voice-viewport", `${viewport?.width ?? innerWidth}px`)
  }
  const identity = createMemo(() => JSON.stringify([props.sessionID, props.owner, props.suspended === true]))
  createEffect(on(identity, () => {
    voice.stop()
    if (panel?.matches(":popover-open")) panel.hidePopover()
  }, { defer: true }))
  onMount(() => {
    const reposition = () => { if (panel.matches(":popover-open")) position() }
    window.addEventListener("pagehide", voice.stop)
    window.addEventListener("resize", reposition)
    window.visualViewport?.addEventListener("resize", reposition)
    window.visualViewport?.addEventListener("scroll", reposition)
    onCleanup(() => {
      voice.stop()
      window.removeEventListener("pagehide", voice.stop)
      window.removeEventListener("resize", reposition)
      window.visualViewport?.removeEventListener("resize", reposition)
      window.visualViewport?.removeEventListener("scroll", reposition)
    })
  })
  return <>
    <button ref={trigger} type="button" class="composer__voice" data-voice={state().kind} aria-label="Voice chat" aria-description={status()} aria-controls={id} aria-expanded={expanded()} aria-haspopup="dialog" popovertarget={id} onClick={position} data-tooltip="Voice chat"><Icon name="microphone" size={16} /></button>
    <div ref={panel} id={id} popover="auto" class="voice-panel" role="dialog" aria-label="Voice chat" on:toggle={() => expand(panel.matches(":popover-open"))}>
      <div class="voice-panel__content">
        <strong>Voice chat</strong>
        <div class="voice-panel__providers" role="group" aria-label="Choose a provider">
          <For each={providers}>{(choice) => <button type="button" class="button button--secondary" data-provider={choice.id} aria-disabled={busy()} aria-pressed={provider() === choice.id} onClick={() => { if (!busy()) chooseProvider(choice.id) }}>{choice.name}</button>}</For>
        </div>
        <p class="voice-panel__status" data-state={state().kind} role="status">{status()}</p>
        <div class="voice-panel__actions">
          <button type="button" class="button button--primary" aria-disabled={!connected() || !provider() || busy()} onClick={() => {
            const selected = provider()
            if (connected() && props.sessionID && selected && !busy()) void voice.start(props.sessionID, selected)
          }}>Start voice chat</button>
          <button type="button" class="button button--secondary" aria-disabled={state().kind !== "live" || isMuted(state())} onClick={() => {
            if (state().kind === "live" && !isMuted(state())) voice.mute(true)
          }}>Mute microphone</button>
          <button type="button" class="button button--secondary" aria-disabled={!isMuted(state())} onClick={() => {
            if (isMuted(state())) voice.mute(false)
          }}>Unmute microphone</button>
          <button type="button" class="button button--secondary" aria-disabled={!isPlaying(state())} onClick={voice.interrupt}>Interrupt playback</button>
          <button type="button" class="button button--danger" aria-disabled={!busy()} onClick={() => { if (busy()) voice.stop() }}>End voice chat</button>
        </div>
      </div>
    </div>
  </>
}

const isPlaying = (state: VoiceSessionState) => state.kind === "live" && state.playing
const isMuted = (state: VoiceSessionState) => state.kind === "live" && state.muted
