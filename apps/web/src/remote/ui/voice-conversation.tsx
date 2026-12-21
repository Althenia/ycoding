import { Show } from "solid-js"
import { Icon } from "../../ui/icon"
import type { VoiceSessionState } from "../voice-session"
import "./voice-conversation.css"

const bars = 24

function statusText(state: VoiceSessionState): string {
  if (state.kind === "error") return state.message
  if (state.kind === "permission") return "Waiting for microphone permission…"
  if (state.kind === "connecting") return "Connecting voice chat…"
  if (state.kind === "idle") return "Voice chat is off"
  if (state.kind !== "live") return "Conversation ended"
  if (state.muted) return state.playing ? "Playing reply · Muted" : "Muted"
  if (state.playing) return "Speaking…"
  if (state.thinking) return "Preparing reply…"
  return "Listening…"
}

export function VoiceConversationPanel(props: {
  readonly provider: string
  readonly voice: string
  readonly disclosure?: string
  readonly state: VoiceSessionState
  readonly onMute: () => void
  readonly onInterrupt: () => void
  readonly onStart: () => void
  readonly onEnd: () => void
  readonly onChooseVoice: () => void
  readonly onUseText: () => void
}) {
  const live = () => props.state.kind === "live" ? props.state : undefined
  const active = () => props.state.kind === "live" || props.state.kind === "connecting" || props.state.kind === "permission"
  const moving = () => {
    const current = live()
    return current !== undefined && (!current.muted || current.playing)
  }
  const error = () => props.state.kind === "error"
  return <section class="voice-conversation" aria-label="Voice conversation" data-state={props.state.kind}>
    <div class="voice-conversation__card">
      <small class="voice-conversation__route">{props.provider}{props.voice ? ` · ${props.voice}` : ""}</small>
      <div class="voice-conversation__meter" data-motion={moving() ? "moving" : "still"} aria-hidden="true">
        {Array.from({ length: bars }, (_, index) => <b style={{ "--i": String(index) }} />)}
      </div>
      <strong class="voice-conversation__status" role={error() ? "alert" : "status"} data-error={error() ? "true" : "false"}>{statusText(props.state)}</strong>
      <div class="voice-conversation__actions">
        <Show when={live()}>{(current) => (
          <button type="button" class="voice-conversation__button" aria-pressed={current().muted} onClick={props.onMute}>
            <Icon name={current().muted ? "microphone-off" : "microphone"} size={14} />
            {current().muted ? "Unmute" : "Mute"}
          </button>
        )}</Show>
        <Show when={live()?.playing} fallback={
          <Show when={!active()}>
            <button type="button" class="voice-conversation__button voice-conversation__primary" onClick={props.onStart}>Start</button>
          </Show>
        }>
          <button type="button" class="voice-conversation__button voice-conversation__primary" onClick={props.onInterrupt}>Interrupt</button>
        </Show>
        <Show when={active()}>
          <button type="button" class="voice-conversation__button voice-conversation__danger" onClick={props.onEnd}>
            <Icon name="stop" size={14} />
            End
          </button>
        </Show>
      </div>
    </div>
    <p class="voice-conversation__note">
      {error() ? "Your text draft is preserved." : props.state.kind === "idle" && props.disclosure ? props.disclosure : "Microphone follows your active Session and permission grant."}
    </p>
    <div class="voice-conversation__footer">
      <button type="button" class="voice-conversation__button" onClick={props.onChooseVoice}>Choose voice</button>
      <button type="button" class="voice-conversation__button" onClick={props.onUseText}>Use text</button>
    </div>
  </section>
}
