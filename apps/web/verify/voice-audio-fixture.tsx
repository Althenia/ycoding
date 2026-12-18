import type { ProviderAuthInfo, VoiceEvent, VoiceOptions, VoiceStream } from "@ycoding-ai/remote"
import { render } from "solid-js/web"
import { setVoiceConnection, setVoicePreviewRoute, setVoiceSettingsOpen, voicePreferences } from "../src/remote/voice-preference"
import { VoiceAudioDialog } from "../src/remote/ui/voice-audio-settings"
import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/styles/remote.css"

const starts: Omit<VoiceOptions, "signal">[] = []
const sent: string[] = []
const key = (name: string, active = false) => ({ name, active, kind: "key" as const, status: "connected" as const })
const integrations: ProviderAuthInfo[] = [
  { id: "openai", name: "OpenAI", providers: ["openai"], methods: [], profiles: [key("work", true), key("personal"), { name: "chatgpt", active: false, kind: "oauth", status: "connected" }] },
  { id: "google", name: "Google", providers: ["google"], methods: [], profiles: [key("studio", true), key("alt")] },
]
let offered: readonly ProviderAuthInfo[] | undefined = integrations
const loads: string[] = []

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

setVoiceConnection({ key: "fixture:1", machine: "Fixture Mac", loadProfiles: (sessionID) => { loads.push(sessionID); return Promise.resolve(offered) } })

Object.assign(window, {
  voiceOpen: () => setVoiceSettingsOpen(true),
  voiceSaved: () => voicePreferences(),
  voiceConnect: () => setVoicePreviewRoute({ sessionID: "ses_fixture", start: machineStart }),
  voiceStarts: () => starts,
  voiceSent: () => sent,
  voiceProfilesSet: (names: Record<string, readonly string[]> | undefined) => { offered = names === undefined ? undefined : integrations.map((item) => ({ ...item, profiles: item.profiles.filter((profile) => names[item.id]?.includes(profile.name)) })) },
  voiceProfileLoads: () => loads,
})
render(() => <main style={{ "min-height": "100dvh" }}><button type="button" id="opener" onClick={() => setVoiceSettingsOpen(true)}>Voice &amp; audio</button><VoiceAudioDialog /></main>, document.getElementById("root")!)
