import { voiceCatalog, type VoiceOptions, type VoiceRoute, type VoiceStream } from "@ycoding-ai/remote"
import { batch, createSignal } from "solid-js"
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
  readonly routeToken?: string
  readonly source: VoiceSource
  readonly chat: VoiceSource
  readonly provider: VoiceChoice
  readonly locale: VoiceLocale
  readonly persona: VoicePersona
  readonly cue: VoiceCue
  readonly speed: number
  readonly voices: { readonly geminiLive: string; readonly openaiRealtime: string; readonly device: string }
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
  chat: "geminiLive",
  provider: "geminiLive",
  locale: "en",
  persona: "direct",
  cue: "glass",
  speed: 100,
  voices: { geminiLive: voiceCatalog.geminiLive.defaultVoice, openaiRealtime: voiceCatalog.openAiRealtime.defaultVoice, device: "" },
}

const isProvider = (value: unknown): value is VoiceChoice => value === "geminiLive" || value === "openaiRealtime"
const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const oneOf = <T extends string>(options: readonly { readonly id: T }[], value: unknown, fallback: T): T => options.find((option) => option.id === value)?.id ?? fallback
const offered = (provider: VoiceChoice, value: unknown) => routes[provider].voices.find((voice) => voice.id === value)?.id ?? routes[provider].defaultVoice

function decode(raw: string): VoicePreferences | undefined {
  const record: unknown = JSON.parse(raw)
  if (!isRecord(record) || record.version !== 2) return undefined
  const voices = isRecord(record.voices) ? record.voices : {}
  const speed = typeof record.speed === "number" && Number.isInteger(record.speed) && record.speed >= 75 && record.speed <= 130 && record.speed % 5 === 0 ? record.speed : 100
  const savedProvider = isProvider(record.provider) ? record.provider : "geminiLive"
  const source = oneOf(voiceSources, record.source, savedProvider)
  const chat = oneOf(voiceSources, record.chat, source)
  const provider = chat === "device" ? savedProvider : chat
  return {
    version: 2,
    ...(typeof record.routeToken === "string" && /^[0-9a-f]{64}$/.test(record.routeToken) ? { routeToken: record.routeToken } : {}),
    source,
    chat,
    provider,
    locale: oneOf(locales, record.locale, "en"),
    persona: oneOf(personas, record.persona, "direct"),
    cue: oneOf(cues, record.cue, "glass"),
    speed,
    voices: { geminiLive: offered("geminiLive", voices.geminiLive), openaiRealtime: offered("openaiRealtime", voices.openaiRealtime), device: typeof voices.device === "string" ? voices.device : "" },
  }
}

export function readVoicePreferences(storage: StorageLike | undefined, runtime?: string): VoicePreferences {
  if (runtime) {
    const scoped = readStored(storage, `${key}:${runtime}`, decode)
    if (scoped) return scoped
  }
  const saved = readStored(storage, key, decode)
  if (saved && !saved.routeToken) return saved
  const legacy = readStored(storage, legacyKey, (raw) => isProvider(raw) ? raw : undefined)
  return legacy ? { ...defaultVoicePreferences, source: legacy, chat: legacy, provider: legacy } : defaultVoicePreferences
}

export function saveVoicePreferences(storage: StorageLike | undefined, preferences: VoicePreferences, runtime?: string) {
  if (runtime) return writeStored(storage, `${key}:${runtime}`, JSON.stringify(preferences))
  if (preferences.routeToken) return false
  return writeStored(storage, key, JSON.stringify(preferences)) && writeStored(storage, legacyKey, preferences.provider)
}

const [voicePreferences, setVoicePreferences] = createSignal(readVoicePreferences(browserStorage()))

export { voicePreferences }

export function chooseVoicePreferences(preferences: VoicePreferences) {
  const provider = preferences.chat !== "device" ? preferences.chat : preferences.source !== "device" ? preferences.source : preferences.provider
  const next = { ...preferences, provider }
  setVoicePreferences(next)
  return saveVoicePreferences(browserStorage(), next, voiceConnection()?.runtime)
}

export function voiceSelection(preferences: VoicePreferences, provider: VoiceChoice = preferences.provider, routeToken?: string): Pick<VoiceOptions, "voice" | "persona" | "locale" | "speedPercent" | "routeToken"> {
  const locale = locales.find((item) => item.id === preferences.locale)!.tag
  return { ...(routeToken ? { routeToken } : {}), voice: preferences.voices[provider], persona: preferences.persona, locale, ...(routes[provider].speed ? { speedPercent: preferences.speed } : {}) }
}

const [voiceSettingsOpen, setVoiceSettingsOpen] = createSignal(false)

export { voiceSettingsOpen, setVoiceSettingsOpen }

export const SESSIONLESS_PREVIEW_ID = "__preview__"

export function cloudPreviewDisclosureKey(connectionKey: string | undefined, provider: VoiceChoice, profile?: string) {
  if (!connectionKey) return undefined
  return JSON.stringify([connectionKey, provider, profile ?? ""])
}

export type VoicePreviewRoute = { readonly sessionID: string; readonly start: (input: VoiceOptions) => Promise<VoiceStream> }

const [voicePreviewRoute, setVoicePreviewRoute] = createSignal<VoicePreviewRoute | undefined>()

export { voicePreviewRoute, setVoicePreviewRoute }

const [voiceSessionlessPreviewRoute, setVoiceSessionlessPreviewRoute] = createSignal<VoicePreviewRoute | undefined>()

export { voiceSessionlessPreviewRoute, setVoiceSessionlessPreviewRoute }

const [composerVoiceBusy, setVoiceBusy] = createSignal(false)
const [conversationBusy, setConversationBusy] = createSignal(false)
export const voiceBusy = () => composerVoiceBusy() || conversationBusy()
export { composerVoiceBusy, setVoiceBusy, conversationBusy, setConversationBusy }

export type VoiceConnection = { readonly key: string; readonly machine: string; readonly runtime?: string }

const [voiceConnection, updateVoiceConnection] = createSignal<VoiceConnection | undefined>()

export { voiceConnection }

export function setVoiceConnection(connection: VoiceConnection | undefined) {
  const changed = voiceConnection()?.runtime !== connection?.runtime
  batch(() => {
    updateVoiceConnection(connection)
    if (changed) setVoicePreferences(readVoicePreferences(browserStorage(), connection?.runtime))
  })
}

export type VoiceAccount = {
  readonly provider: "openai" | "google"
  readonly model: string
  readonly label: string
  readonly selected: boolean
  readonly token: string
}

export type VoiceReadiness = {
  readonly voiceRoutes?: { readonly revision?: string; readonly choices: readonly VoiceAccount[] }
  readonly ready: boolean
  readonly enabled: boolean
  readonly configured: boolean
  readonly provider?: "openai" | "google"
  readonly choice?: VoiceChoice
  readonly profile?: string
  readonly setupIssue?: string
}

const [voiceReadiness, setVoiceReadiness] = createSignal<VoiceReadiness | undefined>()

export { voiceReadiness, setVoiceReadiness }

export const voiceOffIssue = "Voice is off. Set voice.enable to true and voice.<provider>.profile to an API-key profile in ycoding.json."
export const voiceCheckingIssue = "Checking this machine's voice setup. Voice and Live Control stay off until it answers."
export const voiceUnreadableIssue = "This machine's voice setup could not be read. Reconnect, then try again; voice and Live Control stay off."
export const voiceUnreadable: VoiceReadiness = { ready: false, enabled: false, configured: false, setupIssue: voiceUnreadableIssue }

export function voiceGate(readiness: VoiceReadiness | undefined): string | undefined {
  if (!readiness) return voiceCheckingIssue
  if (readiness.voiceRoutes && readiness.voiceRoutes.choices.length === 0) return readiness.setupIssue ?? "No voice accounts are available on this machine. Check Integrations."
  return readiness.ready ? undefined : readiness.setupIssue ?? voiceOffIssue
}

export function voiceAccounts(readiness: VoiceReadiness | undefined, source: VoiceSource) {
  if (source === "device") return []
  const provider = source === "openaiRealtime" ? "openai" : "google"
  return readiness?.voiceRoutes?.choices.filter(choice => choice.provider === provider && /^[a-f0-9]{64}$/.test(choice.token)) ?? []
}

export function voiceAccount(readiness: VoiceReadiness | undefined, source: VoiceSource, token?: string) {
  const choices = voiceAccounts(readiness, source)
  const matches = choices.filter(choice => token !== undefined ? choice.token === token : choice.selected)
  return matches.length === 1 ? matches[0] : undefined
}

export function availableVoiceSources(readiness: VoiceReadiness | undefined) {
  if (readiness?.voiceRoutes) return voiceSources.filter(source => source.id === "device" || voiceAccounts(readiness, source.id).length > 0)
  return voiceSources.filter(source => !readiness?.choice || source.id === "device" || source.id === readiness.choice)
}

export function voiceSourceOptions(readiness: VoiceReadiness | undefined, source: VoiceSource): readonly { id: VoiceSource; label: string; disabled?: boolean }[] {
  const choices = availableVoiceSources(readiness)
  if (choices.some(choice => choice.id === source)) return choices
  return [...choices, { id: source, label: `${voiceRoute(source).label} unavailable`, disabled: true }]
}

export function voiceSourceChange(source: VoiceSource, readiness: VoiceReadiness | undefined) {
  return { source, chat: source, routeToken: voiceAccount(readiness, source)?.token, ...(source === "device" ? {} : { provider: source }) }
}

export function clampVoicePreferences(preferences: VoicePreferences, readiness?: VoiceReadiness): VoicePreferences {
  if (preferences.routeToken !== undefined) return preferences
  if (readiness?.voiceRoutes) {
    const account = voiceAccount(readiness, preferences.source)
    return account ? { ...preferences, routeToken: account.token } : preferences
  }
  const allowed = readiness?.choice
  if (!allowed) return preferences
  const source = preferences.source === "device" ? "device" : allowed
  const chat = preferences.chat === "device" ? "device" : allowed
  if (source === preferences.source && chat === preferences.chat && preferences.provider === allowed) return preferences
  return { ...preferences, source, chat, provider: allowed }
}

export type VoiceChatPlan =
  | { readonly kind: "cloud"; readonly provider: VoiceChoice; readonly profile?: string; readonly routeToken?: string; readonly key: string; readonly disclosure: string }
  | { readonly kind: "local"; readonly message: string }
  | { readonly kind: "disabled"; readonly message: string }

export function voiceChatPlan(preferences: VoicePreferences, machine: string | undefined, readiness: VoiceReadiness | undefined): VoiceChatPlan {
  const issue = voiceGate(readiness)
  if (issue) return { kind: "disabled", message: issue }
  if (preferences.chat === "device") return { kind: "local", message: "Session voice chat is set to local only, and this browser has no local voice chat, so nothing was started and no microphone was opened. Open Voice & audio and choose Gemini Live or OpenAI Realtime if you want cloud voice chat." }
  const provider = preferences.routeToken || readiness?.voiceRoutes ? preferences.chat : readiness?.choice ?? preferences.chat
  const account = voiceAccount(readiness, provider, preferences.routeToken)
  if ((readiness?.voiceRoutes || preferences.routeToken) && !account) return { kind: "disabled", message: "Choose an available account in Voice & audio before starting voice chat." }
  const voice = preferences.voices[provider]
  const profile = account?.label ?? readiness?.profile
  const where = machine ?? "the connected machine"
  return {
    kind: "cloud",
    provider,
    ...(account ? { routeToken: account.token } : profile ? { profile } : {}),
    key: JSON.stringify([provider, voice, account?.token ?? profile ?? "", where, readiness?.voiceRoutes?.revision]),
    disclosure: `Voice chat sends your microphone audio from ${where} to ${routes[provider].label} (voice ${voice}, ${profile ? `API key profile “${profile}”` : "the configured profile"}). This is cloud speech and may be charged to that account. Press the microphone again to start.`,
  }
}

export function voiceSummaries(preferences: VoicePreferences) {
  const route = voiceRoute(preferences.source)
  const voice = preferences.source === "device" ? "Device voice" : preferences.voices[preferences.source]
  const persona = personas.find((item) => item.id === preferences.persona)!.label
  const cue = cues.find((item) => item.id === preferences.cue)!.label
  return {
    samples: `${route.label} · ${voice} · ${persona} · ${((route.speed ? preferences.speed : 100) / 100).toFixed(2)}×`,
    chat: preferences.chat === "device" ? "Local only · no cloud chat" : `${routes[preferences.chat].label} · ${preferences.voices[preferences.chat]} · cloud`,
    live: preferences.cue === "off" ? "Sounds off" : `${cue} sounds`,
  }
}

export function createVoiceDisclosureGate() {
  let shown: string | undefined
  return {
    press(key: string): "disclose" | "start" {
      if (shown === key) return "start"
      shown = key
      return "disclose"
    },
    reset() {
      shown = undefined
    },
  }
}
