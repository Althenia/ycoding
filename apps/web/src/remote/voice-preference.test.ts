import { expect, test } from "bun:test"
import { voiceCatalog } from "@ycoding-ai/remote"
import { availableVoiceSources, clampVoicePreferences, createVoiceDisclosureGate, defaultVoicePreferences, readVoicePreferences, saveVoicePreferences, sampleLine, stepSpeed, voiceCheckingIssue, voiceChatPlan, voiceGate, voiceRoute, voiceSelection, voiceSummaries, voiceUnreadable, voiceUnreadableIssue, type VoiceReadiness } from "./voice-preference"

const memory = (entries: Record<string, string> = {}) => ({
  values: new Map(Object.entries(entries)),
  getItem(key: string) { return this.values.get(key) ?? null },
  setItem(key: string, value: string) { this.values.set(key, value) },
})

test("a browser with no saved voice settings starts with Gemini Live Kore, Direct, Glass and 1.00×", () => {
  expect(readVoicePreferences(memory())).toEqual(defaultVoicePreferences)
  expect(defaultVoicePreferences).toMatchObject({ version: 2, source: "geminiLive", persona: "direct", cue: "glass", speed: 100, locale: "en" })
  expect(defaultVoicePreferences.voices).toEqual({ geminiLive: "Kore", openaiRealtime: "vesper", device: "" })
})

test("an existing provider choice upgrades to the same provider with its default voice", () => {
  const upgraded = readVoicePreferences(memory({ "ycoding.voice.provider": "openaiRealtime" }))
  expect(upgraded.source).toBe("openaiRealtime")
  expect(upgraded.provider).toBe("openaiRealtime")
  expect(upgraded.voices.openaiRealtime).toBe("vesper")
  expect(readVoicePreferences(memory({ "ycoding.voice.provider": "elevenLabs" })).source).toBe("geminiLive")
})

test("saved settings round-trip and each provider keeps its last valid voice", () => {
  const storage = memory()
  const saved = { ...defaultVoicePreferences, source: "openaiRealtime" as const, chat: "openaiRealtime" as const, provider: "openaiRealtime" as const, persona: "coach" as const, cue: "off" as const, speed: 125, voices: { geminiLive: "Puck", openaiRealtime: "cedar", device: "" } }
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

test("a malformed stored voice list does not discard the saved provider or its account", () => {
  const saved = { version: 2, provider: "openaiRealtime", routeToken: "a".repeat(64), locale: "th" }
  for (const voices of [null, "cedar", ["cedar"], 3]) {
    const storage = memory({ "ycoding.voice.v2:runtime": JSON.stringify({ ...saved, voices }) })
    expect(readVoicePreferences(storage, "runtime")).toMatchObject({ ...saved, source: "openaiRealtime", voices: defaultVoicePreferences.voices })
  }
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
  const openai = { ...defaultVoicePreferences, source: "openaiRealtime" as const, chat: "openaiRealtime" as const, provider: "openaiRealtime" as const, persona: "guide" as const, locale: "th" as const, speed: 120, voices: { ...defaultVoicePreferences.voices, openaiRealtime: "cedar" } }
  expect(voiceSelection(openai)).toEqual({ voice: "cedar", persona: "guide", locale: "th-TH", speedPercent: 120 })
  expect(voiceSelection({ ...openai, source: "device" })).toEqual({ voice: "cedar", persona: "guide", locale: "th-TH", speedPercent: 120 })
})

test("the offered cloud voices are the shared catalog for each route", () => {
  expect(voiceRoute("geminiLive").voices).toEqual(voiceCatalog.geminiLive.voices)
  expect(voiceRoute("openaiRealtime").voices).toEqual(voiceCatalog.openAiRealtime.voices)
  expect(voiceRoute("openaiRealtime").voices.map((voice) => voice.id)).toContain("marin")
})

test("saved settings from before server-owned profiles keep every other choice and drop the stored profiles", () => {
  const raw = JSON.stringify({ version: 2, source: "openaiRealtime", provider: "openaiRealtime", persona: "coach", cue: "felt", speed: 120, locale: "th", voices: { geminiLive: "Puck", openaiRealtime: "cedar", device: "" }, profiles: { openaiRealtime: "personal" } })
  const read = readVoicePreferences(memory({ "ycoding.voice.v2": raw }))
  expect(read).not.toHaveProperty("profiles")
  expect(read).toMatchObject({ source: "openaiRealtime", persona: "coach", cue: "felt", speed: 120, locale: "th" })
  expect(read.voices.geminiLive).toBe("Puck")
  expect(voiceSelection(read)).toEqual({ voice: "cedar", persona: "coach", locale: "th-TH", speedPercent: 120 })
})

const readyOpenai: VoiceReadiness = { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work" }
const readyGoogle: VoiceReadiness = { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive" }

test("the saved device choice never starts cloud chat and says so before any capture", () => {
  const saved = readVoicePreferences(memory({ "ycoding.voice.v2": JSON.stringify({ version: 2, source: "device", provider: "openaiRealtime", voices: { device: "Samantha" } }) }))
  expect(saved.source).toBe("device")
  expect(saved.chat).toBe("device")
  const plan = voiceChatPlan(saved, "Studio Mac", readyOpenai)
  expect(plan.kind).toBe("local")
  if (plan.kind === "local") expect(plan.message).toContain("no microphone was opened")
})

test("the configured provider and profile, not the browser, decide the cloud route for Session chat", () => {
  const preferences = { ...defaultVoicePreferences, source: "device" as const, chat: "geminiLive" as const, provider: "geminiLive" as const }
  const plan = voiceChatPlan(preferences, "Studio Mac", readyOpenai)
  expect(plan).toMatchObject({ kind: "cloud", provider: "openaiRealtime" })
  if (plan.kind !== "cloud") throw new Error("expected a cloud plan")
  for (const part of ["OpenAI Realtime", "vesper", "Studio Mac", "work", "charged", "microphone"]) expect(plan.disclosure).toContain(part)
  expect(voiceChatPlan(preferences, undefined, readyGoogle)).toMatchObject({ kind: "cloud", provider: "geminiLive", disclosure: expect.stringContaining("configured profile") })
  expect(voiceChatPlan(preferences, "Studio Mac", readyGoogle)).toMatchObject({ key: expect.not.stringContaining("openaiRealtime") })
})

test("device samples, Session chat and Live Control sounds are summarized separately", () => {
  const lines = voiceSummaries({ ...defaultVoicePreferences, source: "device", chat: "geminiLive", cue: "felt" })
  expect(lines.samples).toContain("On this device")
  expect(lines.chat).toBe("Gemini Live · Kore · cloud")
  expect(lines.live).toBe("Felt sounds")
  expect(voiceSummaries({ ...defaultVoicePreferences, chat: "device" }).chat).toBe("Local only · no cloud chat")
})

test("a route is disclosed on the first press and starts only on the next press of the same route", () => {
  const gate = createVoiceDisclosureGate()
  expect(gate.press("a")).toBe("disclose")
  expect(gate.press("a")).toBe("start")
  expect(gate.press("b")).toBe("disclose")
  expect(gate.press("a")).toBe("disclose")
})

test("voice stays gated until the machine reports it ready: unknown, unreadable, off and unconfigured all disable chat with their reason", () => {
  const off = "Voice is off. Set voice.enable to true and voice.openai.profile to an API-key profile in ycoding.json."
  expect(voiceGate(undefined)).toBe(voiceCheckingIssue)
  expect(voiceGate(voiceUnreadable)).toBe(voiceUnreadableIssue)
  expect(voiceGate(readyOpenai)).toBeUndefined()
  expect(voiceGate({ ready: false, enabled: false, configured: false, setupIssue: off })).toBe(off)
  expect(voiceChatPlan(defaultVoicePreferences, "Studio Mac", undefined)).toEqual({ kind: "disabled", message: voiceCheckingIssue })
  expect(voiceChatPlan(defaultVoicePreferences, "Studio Mac", voiceUnreadable)).toEqual({ kind: "disabled", message: voiceUnreadableIssue })
  expect(voiceChatPlan(defaultVoicePreferences, "Studio Mac", { ready: false, enabled: false, configured: false, provider: "openai", choice: "openaiRealtime", setupIssue: off })).toEqual({ kind: "disabled", message: off })
})

test("clampVoicePreferences restricts cloud selections to the server-configured provider while keeping device mode", () => {
  const openaiDraft = { ...defaultVoicePreferences, source: "openaiRealtime" as const, chat: "openaiRealtime" as const, provider: "openaiRealtime" as const }
  const googleReadiness = { ready: false, enabled: true, configured: false, provider: "google" as const, choice: "geminiLive" as const, setupIssue: "missing" }
  expect(clampVoicePreferences(openaiDraft, undefined)).toBe(openaiDraft)
  expect(clampVoicePreferences(openaiDraft, googleReadiness)).toMatchObject({ source: "geminiLive", chat: "geminiLive", provider: "geminiLive" })
  const deviceDraft = { ...openaiDraft, source: "device" as const }
  expect(clampVoicePreferences(deviceDraft, googleReadiness)).toMatchObject({ source: "device", chat: "geminiLive", provider: "geminiLive" })
  const alreadyAligned = { ...defaultVoicePreferences, source: "device" as const, chat: "device" as const, provider: "geminiLive" as const }
  expect(clampVoicePreferences(alreadyAligned, googleReadiness)).toBe(alreadyAligned)
})

test("an empty voice directory keeps the browser default but offers no cloud service", () => {
  const storage = memory()
  const draft = readVoicePreferences(storage)
  const empty = { ...readyOpenai, ready: false, configured: false, voiceRoutes: { choices: [] } }
  expect(clampVoicePreferences(draft, readyOpenai).source).toBe("openaiRealtime")
  expect(availableVoiceSources(empty).map(choice => choice.id)).toEqual(["device"])
  expect(clampVoicePreferences(draft, empty)).toBe(draft)
  expect(draft.source).toBe("geminiLive")
  expect(voiceChatPlan(draft, undefined, empty).kind).toBe("disabled")
  expect(storage.values.size).toBe(0)
})

test("a voice directory never substitutes another provider for a saved source or a separate chat choice", () => {
  const saved = readVoicePreferences(memory({ "ycoding.voice.provider": "openaiRealtime" }))
  const google = { provider: "google", model: "Live", label: "Studio", token: "a".repeat(64), selected: true } as const
  const directory = { ...readyGoogle, voiceRoutes: { choices: [google] } }
  for (const draft of [saved, { ...saved, source: "device" as const }]) {
    const result = clampVoicePreferences(draft, directory)
    expect(result).toBe(draft)
    expect(voiceChatPlan(result, undefined, directory).kind).toBe("disabled")
  }
  expect(clampVoicePreferences(saved, { ...directory, voiceRoutes: { choices: [] } })).toBe(saved)
  expect(clampVoicePreferences(saved, readyGoogle).source).toBe("geminiLive")
})

test("a voice directory binds only a unique selected account of the chosen source and never replaces a stale token", () => {
  const account = { provider: "google", model: "Live", label: "Studio", token: "a".repeat(64), selected: true } as const
  const other = { ...account, token: "b".repeat(64) }
  const current = { ...readyGoogle, voiceRoutes: { choices: [account] } }
  const draft = clampVoicePreferences(defaultVoicePreferences, current)
  expect(draft).toEqual({ ...defaultVoicePreferences, routeToken: account.token })
  expect(clampVoicePreferences(draft, current)).toBe(draft)
  const replaced = { ...readyGoogle, voiceRoutes: { choices: [other] } }
  expect(clampVoicePreferences(draft, replaced)).toBe(draft)
  expect(voiceChatPlan(draft, undefined, replaced).kind).toBe("disabled")
  expect(voiceChatPlan(draft, undefined, current)).toMatchObject({ kind: "cloud", routeToken: account.token })
  for (const choices of [[{ ...account, selected: false }], [account, other]]) {
    const ambiguous = { ...readyGoogle, voiceRoutes: { choices } }
    expect(clampVoicePreferences(defaultVoicePreferences, ambiguous)).toBe(defaultVoicePreferences)
    expect(voiceChatPlan(defaultVoicePreferences, undefined, ambiguous).kind).toBe("disabled")
  }
})

test("saved voice routes use the exact advertised account for chat and reject a stale reference without legacy fallback", () => {
  const google = { provider: "google", model: "Live", label: "Studio", token: "a".repeat(64), selected: true } as const
  const work = { provider: "openai", model: "Realtime", label: "Work", token: "b".repeat(64), selected: false } as const
  const readiness = { ...readyGoogle, voiceRoutes: { choices: [google, work] } }
  const draft = { ...defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime", routeToken: work.token } as const
  const plan = voiceChatPlan(draft, "Studio Mac", readiness)
  if (plan.kind !== "cloud") throw new Error("expected a cloud plan")
  expect(plan.provider).toBe("openaiRealtime")
  expect(plan.disclosure).toContain("Work")
  expect(plan.disclosure).not.toContain(work.token)
  expect(plan.profile).toBeUndefined()
  expect(voiceSelection(draft, plan.provider, plan.routeToken)).toMatchObject({ voice: "vesper", routeToken: work.token })
  expect(voiceChatPlan(draft, "Studio Mac", { ...readiness, voiceRoutes: { choices: [google] } }).kind).toBe("disabled")
  expect(voiceChatPlan(draft, "Studio Mac", readyGoogle).kind).toBe("disabled")
  expect(voiceChatPlan(defaultVoicePreferences, "Studio Mac", { ...readiness, voiceRoutes: { choices: [] } }).kind).toBe("disabled")
})

test("runtime-specific choices restore after reconnect without leaking account references to another device or legacy settings", () => {
  const storage = memory()
  const first = { ...defaultVoicePreferences, routeToken: "b".repeat(64), persona: "guide" as const }
  const second = { ...defaultVoicePreferences, routeToken: "a".repeat(64), persona: "coach" as const }
  expect(saveVoicePreferences(storage, first, "owner:first")).toBe(true)
  expect(saveVoicePreferences(storage, second, "owner:second")).toBe(true)
  expect(readVoicePreferences(storage, "owner:first")).toEqual(first)
  expect(readVoicePreferences(storage, "owner:second")).toEqual(second)
  expect(readVoicePreferences(storage, "other:first")).toEqual(defaultVoicePreferences)
  expect(readVoicePreferences(storage)).toEqual(defaultVoicePreferences)
  expect(saveVoicePreferences(storage, first)).toBe(false)
})

test("a provider without an explicit account selection cannot silently fall back to a different paid provider", () => {
  const selected = { provider: "google", model: "Live", label: "Studio", token: "a".repeat(64), selected: true } as const
  const other = { provider: "openai", model: "Realtime", label: "Work", token: "b".repeat(64), selected: false } as const
  const readiness = { ...readyGoogle, voiceRoutes: { choices: [selected, other] } }
  const pending = { ...defaultVoicePreferences, source: "openaiRealtime", provider: "openaiRealtime", chat: "openaiRealtime" } as const
  expect(voiceChatPlan(pending, "Studio Mac", readiness).kind).toBe("disabled")
  expect(voiceChatPlan(defaultVoicePreferences, "Studio Mac", readiness)).toMatchObject({ kind: "cloud", routeToken: selected.token })
})
