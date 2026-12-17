import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"

test("Voice & audio opens on the Voice tab with the preview card, speed control and footer actions", async () => {
  const module = await import("./voice-audio-settings")
  const html = renderToString(() => module.VoiceAudioPanel({ onClose: () => undefined, onSaved: () => undefined }))
  expect(html).toContain("Voice &amp; audio")
  expect(html).toContain('aria-label="Play sample"')
  expect(html.match(/<b[ >]/g)?.length).toBe(96)
  for (const tab of ["Voice", "Persona", "Sounds"]) expect(html).toContain(`>${tab}</button>`)
  expect(html).not.toContain("Speaking speed")
  expect(html).toContain("This route speaks at its natural speed.")
  expect(html).toContain("Reset defaults")
  expect(html).toContain("Cancel")
  expect(html).toContain("Save &amp; try")
  expect(html).toContain("Kore")
  expect(html).not.toContain("Iris")
  expect(html).not.toContain("Rowan")
  expect(html).not.toContain("Glen")
})

test("a route that honors speed offers 0.75×–1.30× in 0.05× steps, starting at 1.00×", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const html = renderToString(() => module.VoiceAudioPanel({ initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", provider: "openaiRealtime" }, onClose: () => undefined, onSaved: () => undefined }))
  expect(html).toContain("Speaking speed")
  expect(html).toContain('min="75"')
  expect(html).toContain('max="130"')
  expect(html).toContain('step="5"')
  expect(html).toContain("1.00×")
  expect(html).toContain("marin · Direct")
})

test("the Voice settings row summarizes the saved route, voice, persona and speed", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  expect(module.voiceSummary(preference.defaultVoicePreferences)).toBe("Gemini Live · Kore · Direct · 1.00×")
  expect(module.voiceSummary({ ...preference.defaultVoicePreferences, source: "openaiRealtime", persona: "coach", speed: 125 })).toBe("OpenAI Realtime · marin · Coach · 1.25×")
})
