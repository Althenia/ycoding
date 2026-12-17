import { createSignal } from "solid-js"
import { browserStorage, readStored, writeStored, type StorageLike } from "../lib/storage"
import type { VoiceChoice } from "./voice-session"

const key = "ycoding.voice.provider"

export const voiceProviders = [{ id: "geminiLive", label: "Gemini Live" }, { id: "openaiRealtime", label: "OpenAI Realtime" }] as const satisfies readonly { readonly id: VoiceChoice; readonly label: string }[]

const isVoiceChoice = (value: string): value is VoiceChoice => voiceProviders.some((provider) => provider.id === value)

export function readVoiceProvider(storage: StorageLike | undefined): VoiceChoice {
  return readStored(storage, key, (raw) => isVoiceChoice(raw) ? raw : undefined) ?? "geminiLive"
}

export function saveVoiceProvider(storage: StorageLike | undefined, provider: VoiceChoice) {
  return writeStored(storage, key, provider)
}

const [voiceProvider, setVoiceProvider] = createSignal(readVoiceProvider(browserStorage()))

export { voiceProvider }

export function chooseVoiceProvider(provider: VoiceChoice) {
  setVoiceProvider(provider)
  return saveVoiceProvider(browserStorage(), provider)
}
