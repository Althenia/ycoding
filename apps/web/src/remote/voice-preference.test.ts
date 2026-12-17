import { expect, test } from "bun:test"
import { voiceCatalog } from "@ycoding-ai/remote"
import { defaultVoicePreferences, readVoicePreferences, saveVoicePreferences, sampleLine, stepSpeed, voiceProfileChoices, voiceProfileProblem, voiceRoute, voiceSelection } from "./voice-preference"

const memory = (entries: Record<string, string> = {}) => ({
  values: new Map(Object.entries(entries)),
  getItem(key: string) { return this.values.get(key) ?? null },
  setItem(key: string, value: string) { this.values.set(key, value) },
})

test("a browser with no saved voice settings starts with Gemini Live Kore, Direct, Glass and 1.00×", () => {
  expect(readVoicePreferences(memory())).toEqual(defaultVoicePreferences)
  expect(defaultVoicePreferences).toMatchObject({ version: 2, source: "geminiLive", persona: "direct", cue: "glass", speed: 100, locale: "en" })
  expect(defaultVoicePreferences.voices).toEqual({ geminiLive: "Kore", openaiRealtime: "marin", device: "" })
})

test("an existing provider choice upgrades to the same provider with its default voice", () => {
  const upgraded = readVoicePreferences(memory({ "ycoding.voice.provider": "openaiRealtime" }))
  expect(upgraded.source).toBe("openaiRealtime")
  expect(upgraded.provider).toBe("openaiRealtime")
  expect(upgraded.voices.openaiRealtime).toBe("marin")
  expect(readVoicePreferences(memory({ "ycoding.voice.provider": "elevenLabs" })).source).toBe("geminiLive")
})

test("saved settings round-trip and each provider keeps its last valid voice", () => {
  const storage = memory()
  const saved = { ...defaultVoicePreferences, source: "openaiRealtime" as const, provider: "openaiRealtime" as const, persona: "coach" as const, cue: "off" as const, speed: 125, voices: { geminiLive: "Puck", openaiRealtime: "cedar", device: "" } }
  expect(saveVoicePreferences(storage, saved)).toBe(true)
  expect(readVoicePreferences(storage)).toEqual(saved)
  expect(storage.values.get("ycoding.voice.provider")).toBe("openaiRealtime")
})

test("invalid stored fields fall back one at a time without discarding valid choices", () => {
  const raw = JSON.stringify({ version: 2, source: "openaiRealtime", provider: "openaiRealtime", persona: "shout", cue: "felt", speed: 102, locale: "fr", voices: { geminiLive: "marin", openaiRealtime: "cedar", device: 7 } })
  const read = readVoicePreferences(memory({ "ycoding.voice.v2": raw }))
  expect(read.persona).toBe("direct")
  expect(read.cue).toBe("felt")
  expect(read.speed).toBe(100)
  expect(read.locale).toBe("en")
  expect(read.voices).toEqual({ geminiLive: "Kore", openaiRealtime: "cedar", device: "" })
})

test("speaking speed moves in 0.05× steps and stays within 0.75×–1.30×", () => {
  expect(stepSpeed(100, 1)).toBe(105)
  expect(stepSpeed(75, -1)).toBe(75)
  expect(stepSpeed(130, 1)).toBe(130)
  expect(stepSpeed(128, 0)).toBe(130)
})

test("only routes that can honor a speed or locale offer it", () => {
  expect(voiceRoute("openaiRealtime").speed).toBe(true)
  expect(voiceRoute("geminiLive").speed).toBe(false)
  expect(voiceRoute("device").speed).toBe(true)
  expect(voiceRoute("geminiLive").voices.map((voice) => voice.id)).toContain("Kore")
  expect(voiceRoute("openaiRealtime").voices.map((voice) => voice.id)).not.toContain("Kore")
})

test("each persona has its own fixed sample line in English and Thai", () => {
  const english = (["direct", "guide", "coach"] as const).map((persona) => sampleLine(persona, "en"))
  expect(new Set(english).size).toBe(3)
  expect(sampleLine("guide", "en")).toBe(sampleLine("guide", "en"))
  expect(sampleLine("coach", "th")).toMatch(/[\u0E00-\u0E7F]/)
})

test("voice chat sends the saved voice, persona and locale, and speed only where the route honors it", () => {
  expect(voiceSelection(defaultVoicePreferences)).toEqual({ voice: "Kore", persona: "direct", locale: "en-US" })
  const openai = { ...defaultVoicePreferences, source: "openaiRealtime" as const, provider: "openaiRealtime" as const, persona: "guide" as const, locale: "th" as const, speed: 120, voices: { ...defaultVoicePreferences.voices, openaiRealtime: "cedar" } }
  expect(voiceSelection(openai)).toEqual({ voice: "cedar", persona: "guide", locale: "th-TH", speedPercent: 120 })
  expect(voiceSelection({ ...openai, source: "device" })).toEqual({ voice: "cedar", persona: "guide", locale: "th-TH", speedPercent: 120 })
})

test("the offered cloud voices are the shared catalog for each route", () => {
  expect(voiceRoute("geminiLive").voices).toEqual(voiceCatalog.geminiLive.voices)
  expect(voiceRoute("openaiRealtime").voices).toEqual(voiceCatalog.openAiRealtime.voices)
})

const integrations = [
  { id: "openai", name: "OpenAI", providers: ["openai"], methods: [], profiles: [{ name: "work", active: true, kind: "key" as const, status: "connected" as const }, { name: "chatgpt", active: false, kind: "oauth" as const, status: "connected" as const }, { name: "old", active: false, kind: "key" as const, status: "expired" as const }, { name: "personal", active: false, kind: "key" as const, status: "connected" as const }] },
  { id: "google", name: "Google", providers: ["google"], methods: [], profiles: [{ name: "studio", active: true, kind: "key" as const, status: "connected" as const }] },
]

test("saved settings from before profiles upgrade to the active profile for both providers and keep every other choice", () => {
  const raw = JSON.stringify({ version: 2, source: "openaiRealtime", provider: "openaiRealtime", persona: "coach", cue: "felt", speed: 120, locale: "th", voices: { geminiLive: "Puck", openaiRealtime: "cedar", device: "" } })
  const read = readVoicePreferences(memory({ "ycoding.voice.v2": raw }))
  expect(read.profiles).toEqual({})
  expect(read).toMatchObject({ source: "openaiRealtime", persona: "coach", cue: "felt", speed: 120, locale: "th" })
  expect(read.voices.geminiLive).toBe("Puck")
  expect(voiceSelection(read)).toEqual({ voice: "cedar", persona: "coach", locale: "th-TH", speedPercent: 120 })
})

test("each provider keeps its own profile name and invalid stored names are dropped one at a time", () => {
  const storage = memory()
  const saved = { ...defaultVoicePreferences, profiles: { geminiLive: "studio", openaiRealtime: "personal" } }
  expect(saveVoicePreferences(storage, saved)).toBe(true)
  expect(readVoicePreferences(storage).profiles).toEqual({ geminiLive: "studio", openaiRealtime: "personal" })
  for (const bad of ["", "é".repeat(65), 7, null]) {
    const raw = JSON.stringify({ ...saved, profiles: { geminiLive: bad, openaiRealtime: "personal" } })
    expect(readVoicePreferences(memory({ "ycoding.voice.v2": raw })).profiles).toEqual({ openaiRealtime: "personal" })
  }
})

test("voice chat names only the profile saved for the provider it starts and never a key or ID", () => {
  const preferences = { ...defaultVoicePreferences, profiles: { geminiLive: "studio", openaiRealtime: "personal" } }
  expect(voiceSelection(preferences)).toEqual({ voice: "Kore", persona: "direct", locale: "en-US", profile: "studio" })
  const openai = { ...preferences, source: "openaiRealtime" as const, provider: "openaiRealtime" as const }
  expect(voiceSelection(openai)).toMatchObject({ voice: "marin", speedPercent: 100, profile: "personal" })
  expect(voiceSelection({ ...openai, profiles: { geminiLive: "studio" } })).not.toHaveProperty("profile")
})

test("only connected API-key profiles of the matching integration are offered by name", () => {
  expect(voiceProfileChoices(integrations, "openaiRealtime")).toEqual([{ name: "work", active: true }, { name: "personal", active: false }])
  expect(voiceProfileChoices(integrations, "geminiLive")).toEqual([{ name: "studio", active: true }])
  expect(voiceProfileChoices([], "geminiLive")).toEqual([])
})

test("an explicitly selected profile that the machine does not offer fails closed, and a profile never loaded is left to the machine", () => {
  const ready = { phase: "ready" as const, integrations }
  expect(voiceProfileProblem(ready, "openaiRealtime", "work")).toBeUndefined()
  expect(voiceProfileProblem(ready, "openaiRealtime", undefined)).toBeUndefined()
  expect(voiceProfileProblem(ready, "openaiRealtime", "old")).toContain("old")
  expect(voiceProfileProblem(ready, "openaiRealtime", "chatgpt")).toContain("chatgpt")
  expect(voiceProfileProblem(ready, "geminiLive", "work")).toContain("work")
  expect(voiceProfileProblem({ phase: "unknown", integrations: [] }, "openaiRealtime", "work")).toBeUndefined()
})
