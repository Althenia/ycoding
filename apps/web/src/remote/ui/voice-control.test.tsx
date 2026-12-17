import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"

const memory = (entries: Record<string, string> = {}) => ({
  values: new Map(Object.entries(entries)),
  getItem(key: string) { return this.values.get(key) ?? null },
  setItem(key: string, value: string) { this.values.set(key, value) },
})

test("the composer microphone is one toggle with no provider choice or popover", async () => {
  const control = await import("./voice-control").then((module) => module.VoiceControl)
  const html = renderToString(() => control({ sessionID: "ses_fixture", owner: "machine/1", start: () => Promise.reject(new Error("unexpected start during render")) }))
  expect(html).toContain('aria-label="Start voice chat"')
  expect(html).toContain('aria-pressed="false"')
  expect(html).not.toContain("popover")
  expect(html).not.toContain("aria-haspopup")
  expect(html).not.toContain("Gemini Live")
  expect(html).not.toContain("OpenAI Realtime")
  expect(html).not.toContain("Choose a provider")
  expect(html).not.toContain("Mute microphone")
  expect(html).not.toContain("Interrupt playback")
})

test("the voice provider is a persisted setting that defaults to Gemini Live and ignores unknown values", async () => {
  const preference = await import("../voice-preference")
  expect(preference.readVoiceProvider(memory())).toBe("geminiLive")
  expect(preference.readVoiceProvider(memory({ "ycoding.voice.provider": "elevenLabs" }))).toBe("geminiLive")
  const storage = memory()
  expect(preference.saveVoiceProvider(storage, "openaiRealtime")).toBe(true)
  expect(preference.readVoiceProvider(storage)).toBe("openaiRealtime")
})
