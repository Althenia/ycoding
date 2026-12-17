import { voiceCatalog, type ProviderAuthInfo, type VoiceOptions, type VoiceRoute, type VoiceStream } from "@ycoding-ai/remote"
import { createSignal } from "solid-js"
import { browserStorage, readStored, writeStored, type StorageLike } from "../lib/storage"
import type { VoiceChoice } from "./voice-session"

const key = "ycoding.voice.v2"
const legacyKey = "ycoding.voice.provider"

export type VoiceSource = "device" | VoiceChoice
export type VoicePersona = "direct" | "guide" | "coach"
export type VoiceCue = "glass" | "felt" | "off"
export type VoiceLocale = "en" | "th"

export type VoicePreferences = {
  readonly version: 2
  readonly source: VoiceSource
  readonly provider: VoiceChoice
  readonly locale: VoiceLocale
  readonly persona: VoicePersona
  readonly cue: VoiceCue
  readonly speed: number
  readonly voices: { readonly geminiLive: string; readonly openaiRealtime: string; readonly device: string }
  readonly profiles: { readonly geminiLive?: string; readonly openaiRealtime?: string }
}

const routes: Record<VoiceSource, { readonly label: string } & Pick<VoiceRoute, "speed" | "voices" | "defaultVoice">> = {
  device: { label: "On this device", speed: true, voices: [], defaultVoice: "" },
  geminiLive: { label: "Gemini Live", ...voiceCatalog.geminiLive },
  openaiRealtime: { label: "OpenAI Realtime", ...voiceCatalog.openAiRealtime },
}

export const voiceSources = (["device", "geminiLive", "openaiRealtime"] as const).map((id) => ({ id, label: routes[id].label }))

export function voiceRoute(source: VoiceSource) {
  return routes[source]
}

export const personas = [
  { id: "direct", label: "Direct", detail: "Give the next action in one sentence." },
  { id: "guide", label: "Guide", detail: "Name the control and explain what it does." },
  { id: "coach", label: "Coach", detail: "Suggest a small experiment and a way to check it." },
] as const satisfies readonly { readonly id: VoicePersona; readonly label: string; readonly detail: string }[]

export const cues = [
  { id: "glass", label: "Glass", detail: "Clear, high chimes" },
  { id: "felt", label: "Felt", detail: "Soft, low notes" },
  { id: "off", label: "Off", detail: "No interface sounds" },
] as const satisfies readonly { readonly id: VoiceCue; readonly label: string; readonly detail: string }[]

export const locales = [{ id: "en", label: "English", tag: "en-US" }, { id: "th", label: "ภาษาไทย · Thai", tag: "th-TH" }] as const

const samples: Record<VoiceLocale, Record<VoicePersona, string>> = {
  en: { direct: "Open Build Settings and set Parallel jobs to eight.", guide: "The Parallel jobs stepper in Build Settings sets how many tasks run at once. Raising it lets builds finish sooner.", coach: "Try raising Parallel jobs by one, run a build, and compare how long it takes." },
  th: { direct: "เปิดการตั้งค่าบิลด์ แล้วตั้งจำนวนงานคู่ขนานเป็นแปด", guide: "ตัวปรับจำนวนงานคู่ขนานในการตั้งค่าบิลด์ใช้กำหนดว่าจะทำงานพร้อมกันได้กี่งาน ยิ่งตั้งมาก บิลด์ก็ยิ่งเสร็จเร็วขึ้น", coach: "ลองเพิ่มจำนวนงานคู่ขนานขึ้นหนึ่ง แล้วบิลด์ใหม่ จากนั้นเทียบเวลาที่ใช้" },
}

export function sampleLine(persona: VoicePersona, locale: VoiceLocale) {
  return samples[locale][persona]
}

export function stepSpeed(speed: number, steps: number) {
  return Math.min(130, Math.max(75, Math.round(speed / 5) * 5 + steps * 5))
}

export const defaultVoicePreferences: VoicePreferences = {
  version: 2,
  source: "geminiLive",
  provider: "geminiLive",
  locale: "en",
  persona: "direct",
  cue: "glass",
  speed: 100,
  voices: { geminiLive: "Kore", openaiRealtime: "marin", device: "" },
  profiles: {},
}

const isProvider = (value: unknown): value is VoiceChoice => value === "geminiLive" || value === "openaiRealtime"
const oneOf = <T extends string>(options: readonly { readonly id: T }[], value: unknown, fallback: T): T => options.find((option) => option.id === value)?.id ?? fallback
const offered = (provider: VoiceChoice, value: unknown) => routes[provider].voices.some((voice) => voice.id === value) ? value as string : routes[provider].defaultVoice

const profileName = (value: unknown) => typeof value === "string" && value.length > 0 && new TextEncoder().encode(value).length <= 128 ? value : undefined

function decode(raw: string): VoicePreferences | undefined {
  const value: unknown = JSON.parse(raw)
  if (typeof value !== "object" || value === null || !("version" in value) || value.version !== 2) return undefined
  const record = value as Record<string, unknown>
  const voices = typeof record.voices === "object" && record.voices !== null ? record.voices as Record<string, unknown> : {}
  const speed = typeof record.speed === "number" && Number.isInteger(record.speed) && record.speed >= 75 && record.speed <= 130 && record.speed % 5 === 0 ? record.speed : 100
  const provider = isProvider(record.provider) ? record.provider : "geminiLive"
  const saved = typeof record.profiles === "object" && record.profiles !== null ? record.profiles as Record<string, unknown> : {}
  const geminiLive = profileName(saved.geminiLive)
  const openaiRealtime = profileName(saved.openaiRealtime)
  return {
    version: 2,
    source: oneOf(voiceSources, record.source, provider),
    provider,
    locale: oneOf(locales, record.locale, "en"),
    persona: oneOf(personas, record.persona, "direct"),
    cue: oneOf(cues, record.cue, "glass"),
    speed,
    voices: { geminiLive: offered("geminiLive", voices.geminiLive), openaiRealtime: offered("openaiRealtime", voices.openaiRealtime), device: typeof voices.device === "string" ? voices.device : "" },
    profiles: { ...(geminiLive ? { geminiLive } : {}), ...(openaiRealtime ? { openaiRealtime } : {}) },
  }
}

export function readVoicePreferences(storage: StorageLike | undefined): VoicePreferences {
  const saved = readStored(storage, key, decode)
  if (saved) return saved
  const legacy = readStored(storage, legacyKey, (raw) => isProvider(raw) ? raw : undefined)
  return legacy ? { ...defaultVoicePreferences, source: legacy, provider: legacy } : defaultVoicePreferences
}

export function saveVoicePreferences(storage: StorageLike | undefined, preferences: VoicePreferences) {
  return writeStored(storage, key, JSON.stringify(preferences)) && writeStored(storage, legacyKey, preferences.provider)
}

const [voicePreferences, setVoicePreferences] = createSignal(readVoicePreferences(browserStorage()))

export { voicePreferences }

export const voiceProvider = () => voicePreferences().provider

export function chooseVoicePreferences(preferences: VoicePreferences) {
  const next = preferences.source === "device" ? preferences : { ...preferences, provider: preferences.source }
  setVoicePreferences(next)
  return saveVoicePreferences(browserStorage(), next)
}

export function voiceSelection(preferences: VoicePreferences): Pick<VoiceOptions, "voice" | "persona" | "locale" | "speedPercent" | "profile"> {
  const provider = preferences.source === "device" ? preferences.provider : preferences.source
  const locale = locales.find((item) => item.id === preferences.locale)!.tag
  const profile = preferences.profiles[provider]
  return { voice: preferences.voices[provider], persona: preferences.persona, locale, ...(routes[provider].speed ? { speedPercent: preferences.speed } : {}), ...(profile ? { profile } : {}) }
}

const [voiceSettingsOpen, setVoiceSettingsOpen] = createSignal(false)

export { voiceSettingsOpen, setVoiceSettingsOpen }

export type VoicePreviewRoute = { readonly sessionID: string; readonly start: (input: VoiceOptions) => Promise<VoiceStream> }

const [voicePreviewRoute, setVoicePreviewRoute] = createSignal<VoicePreviewRoute | undefined>()

export { voicePreviewRoute, setVoicePreviewRoute }

const [voiceBusy, setVoiceBusy] = createSignal(false)
export { voiceBusy, setVoiceBusy }

export type VoiceProfileDirectory = { readonly phase: "unknown" | "ready"; readonly integrations: readonly ProviderAuthInfo[] }

const integrationIDs: Record<VoiceChoice, string> = { geminiLive: "google", openaiRealtime: "openai" }

export function voiceProfileChoices(integrations: readonly ProviderAuthInfo[], provider: VoiceChoice) {
  const id = integrationIDs[provider]
  return integrations.filter((item) => item.id === id || item.providers.includes(id))
    .flatMap((item) => item.profiles.filter((profile) => profile.kind === "key" && profile.status === "connected").map((profile) => ({ name: profile.name, active: profile.active })))
}

export function voiceProfileProblem(directory: VoiceProfileDirectory, provider: VoiceChoice, profile: string | undefined) {
  if (profile === undefined || directory.phase !== "ready" || voiceProfileChoices(directory.integrations, provider).some((choice) => choice.name === profile)) return undefined
  return `The API key profile "${profile}" is not available for ${routes[provider].label} on this machine. Choose another profile or the active profile in Voice & audio.`
}

const [voiceProfileDirectory, setVoiceProfileDirectory] = createSignal<VoiceProfileDirectory>({ phase: "unknown", integrations: [] })

export { voiceProfileDirectory, setVoiceProfileDirectory }
