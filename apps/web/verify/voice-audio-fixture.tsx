import type { VoiceEvent, VoiceOptions, VoiceStream } from "@ycoding-ai/remote"
import { render } from "solid-js/web"
import { setVoiceConnection, setVoicePreviewRoute, setVoiceReadiness, setVoiceSettingsOpen, voicePreferences, voiceUnreadable, type VoiceReadiness } from "../src/remote/voice-preference"
import { VoiceAudioDialogSurface } from "../src/remote/ui/voice-audio-settings"
import { VoiceAudioPage } from "../src/remote/ui/voice-audio-page"
import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/styles/remote.css"
import "../src/styles/workbench.css"

const starts: Omit<VoiceOptions, "signal">[] = []
const sent: string[] = []
const issue = "voice.google.profile is not set. Add a Google API-key profile in Integrations, then set voice.google.profile in ycoding.json."
const readiness: Record<string, VoiceReadiness | undefined> = {
  ready: { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio" },
  openai: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work" },
  unconfigured: { ready: false, enabled: true, configured: false, provider: "google", choice: "geminiLive", setupIssue: issue },
  unreadable: voiceUnreadable,
  unknown: undefined,
}
const params = new URLSearchParams(location.search)
const initial = params.get("voiceReadiness") ?? "ready"
const surface = params.get("surface") ?? "dialog"
const initialRuntime = params.get("initialRuntime")
setVoiceReadiness(readiness[initial])

function tone(frequency: number, seconds: number) {
  const samples = Math.round(24_000 * seconds)
  const pcm = new Uint8Array(samples * 2)
  const view = new DataView(pcm.buffer)
  for (let index = 0; index < samples; index++) view.setInt16(index * 2, Math.round(Math.sin(2 * Math.PI * frequency * index / 24_000) * 9000 * Math.min(1, (samples - index) / 2400)), true)
  return Array.from({ length: Math.ceil(pcm.byteLength / 960) }, (_, index) => pcm.subarray(index * 960, (index + 1) * 960))
}

function machineStart(input: VoiceOptions): Promise<VoiceStream> {
  const { signal, ...recorded } = input
  starts.push(recorded)
  const events: VoiceEvent[] = [{ type: "status", status: "speaking" }, ...tone(input.voice === "cedar" ? 220 : 330, 0.6).map((pcm) => ({ type: "audio" as const, pcm, outputID: "out_preview" })), { type: "end" }]
  return Promise.resolve({
    conversationID: "conv_preview",
    sendAudio: () => { sent.push("audio") },
    mute: () => { sent.push("mute") },
    interrupt: () => { sent.push("interrupt") },
    stop: () => undefined,
    async *[Symbol.asyncIterator]() { for (const event of events) { if (signal?.aborted) return; await new Promise((resolve) => setTimeout(resolve, 5)); yield event } },
  })
}

setVoiceConnection({
  key: "fixture:1",
  machine: "Fixture Mac",
  ...(initialRuntime && initialRuntime !== "none" ? { runtime: initialRuntime } : {}),
})

Object.assign(window, {
  voiceOpen: () => setVoiceSettingsOpen(true),
  voiceSaved: () => voicePreferences(),
  voiceConnect: () => setVoicePreviewRoute({ sessionID: "ses_fixture", start: machineStart }),
  voiceStarts: () => starts,
  voiceSent: () => sent,
  voiceReadinessSet: (name: string) => setVoiceReadiness(readiness[name]),
  voiceConnectionDrop: () => setVoiceConnection(undefined),
  voiceConnectionSet: (key: string, runtime?: string) => setVoiceConnection({ key, machine: "Fixture Mac", ...(runtime ? { runtime } : {}) }),
})
render(() => surface === "page"
  ? <main style={{ "min-height": "100dvh" }}><VoiceAudioPage screen={30} /></main>
  : <main style={{ "min-height": "100dvh" }}><button type="button" id="opener" onClick={() => setVoiceSettingsOpen(true)}>Voice &amp; audio</button><VoiceAudioDialogSurface /></main>, document.getElementById("root")!)
