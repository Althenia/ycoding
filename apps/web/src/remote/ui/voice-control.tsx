import type { VoiceOptions, VoiceStream } from "@ycoding-ai/remote"
import { createEffect, createMemo, createSignal, on, onCleanup, onMount, Show } from "solid-js"
import { Icon } from "../../ui/icon"
import { openVoiceAudio } from "../voice-audio"
import { playCue } from "../voice-audition"
import { setVoiceBusy, setVoicePreviewRoute, setVoiceSettingsOpen, voicePreferences, voiceProfileDirectory, voiceProfileProblem, voiceProvider, voiceSelection } from "../voice-preference"
import { createVoiceSession, type VoiceSessionState } from "../voice-session"
import { openRemoteVoice, remoteVoiceError } from "../voice-remote"
import "./voice-control.css"

export function VoiceControl(props: { readonly sessionID?: string; readonly owner?: string; readonly suspended?: boolean; readonly start: (input: VoiceOptions) => Promise<VoiceStream>; readonly onStatus?: (status: VoiceStatus | undefined) => void }) {
  const [state, setState] = createSignal<VoiceSessionState>({ kind: "idle" })
  const voice = createVoiceSession({
    onState: setState,
    openAudio: (events, signal) => openVoiceAudio(events.frame, events.lost, events.playback, signal),
    openStream: (input, receive, signal) => openRemoteVoice(props.start, input, receive, signal),
    streamError: remoteVoiceError,
    refuse: (provider, selection) => voiceProfileProblem(voiceProfileDirectory(), provider, selection.profile),
  })
  const busy = () => { const kind = state().kind; return kind === "live" || kind === "connecting" || kind === "permission" }
  const connected = () => props.owner !== undefined && props.sessionID !== undefined && !props.suspended
  const live = () => { const current = state(); return current.kind === "live" ? current : undefined }
  const toggle = () => {
    if (busy()) return voice.stop()
    if (connected() && props.sessionID) void voice.start(props.sessionID, voiceProvider(), voiceSelection(voicePreferences()))
  }
  createEffect(() => props.onStatus?.(voiceStatus(state())))
  createEffect(() => setVoiceBusy(busy()))
  onCleanup(() => setVoiceBusy(false))
  createEffect(() => {
    const sessionID = props.sessionID
    if (!connected() || sessionID === undefined) return
    const route = { sessionID, start: props.start }
    setVoicePreviewRoute(route)
    onCleanup(() => setVoicePreviewRoute((current) => current === route ? undefined : current))
  })
  createEffect(on(() => state().kind, (kind, previous) => {
    if (kind === "live" && previous === "connecting") playCue(voicePreferences().cue, "listen")
    if (kind === "idle" && previous === "live") playCue(voicePreferences().cue, "done")
  }, { defer: true }))
  const identity = createMemo(() => JSON.stringify([props.sessionID, props.owner, props.suspended === true]))
  createEffect(on(() => live()?.muted, (muted, previous) => {
    if (muted === true && previous === false) playCue(voicePreferences().cue, "pause")
  }, { defer: true }))
  createEffect(on(identity, () => voice.stop(), { defer: true }))
  onMount(() => {
    window.addEventListener("pagehide", voice.stop)
    onCleanup(() => {
      voice.stop()
      window.removeEventListener("pagehide", voice.stop)
      props.onStatus?.(undefined)
    })
  })
  return <>
    <Show when={live()}>{(current) => <>
      <button type="button" class="composer__voice-mute" aria-label={current().muted ? "Unmute microphone" : "Mute microphone"} aria-pressed={current().muted} onClick={() => voice.mute(!current().muted)} data-tooltip={current().muted ? "Unmute microphone" : "Mute microphone"}><Icon name="microphone-off" size={16} /></button>
      <Show when={current().playing}><button type="button" class="composer__voice-interrupt" aria-label="Interrupt playback" onClick={voice.interrupt} data-tooltip="Interrupt playback"><Icon name="stop" size={16} /></button></Show>
    </>}</Show>
    <button type="button" class="composer__voice" data-voice={state().kind} aria-label={busy() ? "End voice chat" : "Start voice chat"} aria-pressed={busy()} aria-disabled={!busy() && !connected()} aria-description={connected() ? undefined : "Connect to this Session to start voice chat."} onClick={toggle} onContextMenu={(event) => { event.preventDefault(); setVoiceSettingsOpen(true) }} data-tooltip={busy() ? "End voice chat" : "Start voice chat"}><Icon name="microphone" size={16} /></button>
  </>
}

export type VoiceStatus = { readonly text: string; readonly error: boolean }

function voiceStatus(state: VoiceSessionState): VoiceStatus | undefined {
  if (state.kind === "idle") return undefined
  if (state.kind === "error") return { text: state.message, error: true }
  if (state.kind === "permission") return { text: "Waiting for microphone permission…", error: false }
  if (state.kind !== "live") return { text: "Connecting voice chat…", error: false }
  if (state.muted) return { text: state.playing ? "Playing reply · muted" : "Microphone muted", error: false }
  return { text: state.playing ? "Playing reply" : state.thinking ? "Preparing reply…" : "Listening", error: false }
}
