import type { VoiceOptions, VoiceStream } from "@ycoding-ai/remote"
import { createEffect, createMemo, createSignal, on, onCleanup, onMount, Show } from "solid-js"
import { Icon } from "../../ui/icon"
import { openVoiceAudio } from "../voice-audio"
import { playCue } from "../voice-audition"
import { createVoiceDisclosureGate, setVoiceBusy, setVoicePreviewRoute, setVoiceSettingsOpen, voiceChatPlan, voiceConnection, voiceGate, voicePreferences, voiceReadiness, voiceSelection, type VoiceReadiness } from "../voice-preference"
import { createVoiceSession, type VoiceSessionState } from "../voice-session"
import { checkRemoteVoice, openRemoteVoice, remoteVoiceError } from "../voice-remote"
import "./voice-control.css"

export function VoiceControl(props: { readonly sessionID?: string; readonly owner?: string; readonly suspended?: boolean; readonly readiness?: VoiceReadiness; readonly start: (input: VoiceOptions) => Promise<VoiceStream>; readonly onStatus?: (status: VoiceStatus | undefined) => void }) {
  const [state, setState] = createSignal<VoiceSessionState>({ kind: "idle" })
  const [notice, setNotice] = createSignal<VoiceStatus>()
  const gate = createVoiceDisclosureGate()
  const serverReadiness = () => props.readiness ?? voiceReadiness()
  const plan = () => voiceChatPlan(voicePreferences(), voiceConnection()?.machine, serverReadiness())
  const voice = createVoiceSession({
    onState: setState,
    openAudio: (events, signal) => openVoiceAudio(events.frame, events.lost, events.playback, signal),
    openStream: (input, receive, signal) => openRemoteVoice(props.start, input, receive, signal),
    streamError: remoteVoiceError,
    refuse: async (provider, selection, sessionID, signal) => {
      const gateIssue = voiceGate(serverReadiness())
      if (gateIssue) return gateIssue
      const connection = voiceConnection()
      if (!connection) return "This browser is not connected to a machine. Reconnect, then press the microphone again."
      const verdict = await checkRemoteVoice(props.start, { sessionID, provider, clientEpoch: crypto.randomUUID(), ...selection, signal })
      if (voiceConnection()?.key !== connection.key) return "The connection changed while the voice route was being checked. Press the microphone to try again."
      return verdict
    },
  })
  const busy = () => { const kind = state().kind; return kind === "live" || kind === "connecting" || kind === "permission" }
  const connected = () => props.owner !== undefined && props.sessionID !== undefined && !props.suspended
  const disabledIssue = () => voiceGate(serverReadiness())
  const routeDescription = () => {
    const issue = disabledIssue()
    if (issue) return issue
    const current = plan()
    return current.kind === "cloud" ? `Cloud voice chat through ${current.provider === "geminiLive" ? "Gemini Live" : "OpenAI Realtime"} on ${voiceConnection()?.machine ?? "the connected machine"}` : "Voice chat is local only and will not start"
  }
  const live = () => { const current = state(); return current.kind === "live" ? current : undefined }
  const toggle = () => {
    if (busy()) return voice.stop()
    if (!connected() || !props.sessionID) {
      setNotice({ text: disconnectedReason, error: true })
      return
    }
    const current = plan()
    if (current.kind === "disabled") {
      setNotice({ text: current.message, error: false })
      return
    }
    if (current.kind === "local") {
      setNotice({ text: current.message, error: true })
      setVoiceSettingsOpen(true)
      return
    }
    if (gate.press(current.key) === "disclose") {
      setNotice({ text: current.disclosure, error: false })
      return
    }
    setNotice(undefined)
    void voice.start(props.sessionID, current.provider, voiceSelection(voicePreferences(), current.provider))
  }
  createEffect(() => props.onStatus?.(notice() ?? voiceStatus(state())))
  createEffect(on(() => { const current = plan(); return current.kind === "cloud" ? current.key : current.kind }, () => setNotice(undefined), { defer: true }))
  createEffect(on(() => voiceConnection()?.key, () => voice.stop(), { defer: true }))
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
  const selected = createMemo(() => { const current = plan(); return current.kind === "cloud" ? JSON.stringify([current.provider, voiceSelection(voicePreferences(), current.provider)]) : "local" })
  createEffect(on(selected, () => { const kind = state().kind; if (kind === "permission" || kind === "connecting") voice.stop() }, { defer: true }))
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
    <button type="button" class="composer__voice" data-voice={state().kind} aria-label={busy() ? "End voice chat" : "Start voice chat"} aria-pressed={busy()} aria-disabled={!busy() && (!connected() || disabledIssue() !== undefined)} aria-description={connected() ? routeDescription() : "Connect to this Session to start voice chat."} onClick={toggle} onContextMenu={(event) => { event.preventDefault(); setVoiceSettingsOpen(true) }} data-tooltip={busy() ? "End voice chat" : disabledIssue() ?? `Start voice chat · ${routeDescription()}`}><Icon name={disabledIssue() ? "microphone-off" : "microphone"} size={16} /></button>
  </>
}

const disconnectedReason = "Voice chat needs this Session open on a connected machine. Nothing was started: no microphone was opened, no audio was sent and nothing was charged."

export type VoiceStatus = { readonly text: string; readonly error: boolean }

function voiceStatus(state: VoiceSessionState): VoiceStatus | undefined {
  if (state.kind === "idle") return undefined
  if (state.kind === "error") return { text: state.message, error: true }
  if (state.kind === "permission") return { text: "Waiting for microphone permission…", error: false }
  if (state.kind !== "live") return { text: "Connecting voice chat…", error: false }
  if (state.muted) return { text: state.playing ? "Playing reply · muted" : "Microphone muted", error: false }
  return { text: state.playing ? "Playing reply" : state.thinking ? "Preparing reply…" : "Listening", error: false }
}
