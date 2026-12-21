import type { VoiceOptions, VoiceStream } from "@ycoding-ai/remote"
import { createEffect, createMemo, createSignal, on, onCleanup, onMount, Show } from "solid-js"
import { Icon } from "../../ui/icon"
import { openVoiceAudio } from "../voice-audio"
import { playCue } from "../voice-audition"
import { conversationBusy, createVoiceDisclosureGate, setVoiceBusy, setVoicePreviewRoute, setVoiceSettingsOpen, voiceChatPlan, voiceConnection, voiceGate, voicePreferences, voiceReadiness, voiceSelection, type VoiceReadiness } from "../voice-preference"
import { createVoiceSession, type VoiceSessionState } from "../voice-session"
import { checkRemoteVoice, openRemoteVoice, remoteVoiceError } from "../voice-remote"
import "./voice-control.css"

export type ConnectedVoiceAction = {
  readonly available: () => boolean
  readonly busy: () => boolean
  readonly toggle: () => VoiceStatus | undefined
}

const [connectedVoice, setConnectedVoice] = createSignal<ConnectedVoiceAction | undefined>()

export function connectedVoiceAvailable() {
  return connectedVoice()?.available() ?? false
}

export function connectedVoiceBusy() {
  return connectedVoice()?.busy() ?? false
}

export function invokeConnectedVoice(): VoiceStatus | undefined {
  const current = connectedVoice()
  if (!current) return { text: disconnectedReason, error: true }
  return current.toggle()
}

export function VoiceControl(props: { readonly sessionID?: string; readonly owner?: string; readonly suspended?: boolean; readonly readiness?: VoiceReadiness; readonly start: (input: VoiceOptions) => Promise<VoiceStream>; readonly onStatus?: (status: VoiceStatus | undefined) => void }) {
  const [state, setState] = createSignal<VoiceSessionState>({ kind: "idle" })
  const [notice, setNotice] = createSignal<VoiceStatus>()
  const gate = createVoiceDisclosureGate()
  const serverReadiness = () => props.readiness ?? voiceReadiness()
  const plan = () => voiceChatPlan(voicePreferences(), voiceConnection()?.machine, serverReadiness())
  const matchesPlan = (provider: string, profile?: string, routeToken?: string) => {
    const current = plan()
    return current.kind === "cloud" && current.provider === provider && current.profile === profile && current.routeToken === routeToken
  }
  const voice = createVoiceSession({
    onState: setState,
    openAudio: (events, signal) => openVoiceAudio(events.frame, events.lost, events.playback, signal),
    openStream: (input, receive, signal) => {
      const connection = voiceConnection()
      if (!connection || !matchesPlan(input.provider, input.profile, input.routeToken))
        return Promise.reject(new Error("The active voice profile or connection changed before voice started. Press the microphone again to confirm the new account."))
      return openRemoteVoice(props.start, input, receive, signal)
    },
    streamError: remoteVoiceError,
    refuse: async (provider, selection, sessionID, signal) => {
      const gateIssue = voiceGate(serverReadiness())
      if (gateIssue) return gateIssue
      const connection = voiceConnection()
      if (!connection) return "This browser is not connected to a machine. Reconnect, then press the microphone again."
      if (!matchesPlan(provider, selection.profile, selection.routeToken)) return "The active voice profile changed before the microphone opened. Press the microphone again to confirm the new account."
      const verdict = await checkRemoteVoice(props.start, { sessionID, provider, clientEpoch: crypto.randomUUID(), ...selection, signal })
      if (voiceConnection()?.key !== connection.key) return "The connection changed while the voice route was being checked. Press the microphone to try again."
      if (!matchesPlan(provider, selection.profile, selection.routeToken)) return "The active voice profile changed while the voice route was being checked. Press the microphone again to confirm the new account."
      return verdict
    },
  })
  const busy = () => { const kind = state().kind; return kind === "live" || kind === "connecting" || kind === "permission" }
  const connected = () => props.owner !== undefined && props.sessionID !== undefined && !props.suspended
  const disabledIssue = () => {
    if (conversationBusy()) return "End the active voice conversation before starting another."
    const current = plan()
    return current.kind === "disabled" ? current.message : undefined
  }
  const routeDescription = () => {
    const issue = disabledIssue()
    if (issue) return issue
    const current = plan()
    return current.kind === "cloud" ? `Cloud voice chat through ${current.provider === "geminiLive" ? "Gemini Live" : "OpenAI Realtime"} on ${voiceConnection()?.machine ?? "the connected machine"}` : "Voice chat is local only and will not start"
  }
  const live = () => { const current = state(); return current.kind === "live" ? current : undefined }
  const toggle = (): VoiceStatus | undefined => {
    if (busy()) {
      voice.stop()
      return undefined
    }
    if (conversationBusy()) return { text: "End the active voice conversation before starting another.", error: true }
    if (!connected() || !props.sessionID) {
      const next: VoiceStatus = { text: disconnectedReason, error: true }
      setNotice(next)
      return next
    }
    const current = plan()
    if (current.kind === "disabled") {
      const next: VoiceStatus = { text: current.message, error: false }
      setNotice(next)
      return next
    }
    if (current.kind === "local") {
      const next: VoiceStatus = { text: current.message, error: true }
      setNotice(next)
      setVoiceSettingsOpen(true)
      return next
    }
    if (gate.press(current.key) === "disclose") {
      const next: VoiceStatus = { text: current.disclosure, error: false }
      setNotice(next)
      return next
    }
    setNotice(undefined)
    const selection = voiceSelection(voicePreferences(), current.provider, current.routeToken)
    void voice.start(props.sessionID, current.provider, current.profile ? { ...selection, profile: current.profile } : selection)
    return undefined
  }
  const bridge: ConnectedVoiceAction = { available: connected, busy, toggle }
  createEffect(() => {
    setConnectedVoice(bridge)
    onCleanup(() => setConnectedVoice((current) => current === bridge ? undefined : current))
  })
  createEffect(() => props.onStatus?.(notice() ?? voiceStatus(state())))
  createEffect(on(() => { const current = plan(); return current.kind === "cloud" ? current.key : current.kind }, () => setNotice(undefined), { defer: true }))
  createEffect(on(() => voiceConnection()?.key, () => { gate.reset(); voice.stop() }, { defer: true }))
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
  const selected = createMemo(() => { const current = plan(); return current.kind === "cloud" ? JSON.stringify([current.key, voiceSelection(voicePreferences(), current.provider, current.routeToken)]) : "local" })
  createEffect(on(selected, () => {
    const kind = state().kind
    if (kind === "permission" || kind === "connecting" || (kind === "live" && plan().kind === "disabled")) {
      voice.stop()
      setNotice({ text: "The active voice route changed. Check Voice & audio and start again.", error: true })
    }
  }, { defer: true }))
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
