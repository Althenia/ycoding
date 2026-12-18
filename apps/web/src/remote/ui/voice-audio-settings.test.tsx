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
  const html = renderToString(() => module.VoiceAudioPanel({ initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" }, onClose: () => undefined, onSaved: () => undefined }))
  expect(html).toContain("Speaking speed")
  expect(html).toContain('min="75"')
  expect(html).toContain('max="130"')
  expect(html).toContain('step="5"')
  expect(html).toContain("1.00×")
  expect(html).toContain("vesper · Direct")
})

test("the Voice settings row summarizes the saved route, voice, persona and speed", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  expect(module.voiceSummary(preference.defaultVoicePreferences)).toBe("Samples: Gemini Live · Kore · Direct · 1.00× · Chat: Gemini Live · Kore · cloud · Live Control: Glass sounds")
  expect(module.voiceSummary({ ...preference.defaultVoicePreferences, source: "device", chat: "device", cue: "off" })).toBe("Samples: On this device · Device voice · Direct · 1.00× · Chat: Local only · no cloud chat · Live Control: Sounds off")
  expect(module.voiceSummary({ ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", persona: "coach", speed: 125 })).toContain("Samples: OpenAI Realtime · vesper · Coach · 1.25×")
})

test("the panel discloses local-only device mode vs cloud voice cost in the footer before any capture", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const html = renderToString(() => module.VoiceAudioPanel({ initial: { ...preference.defaultVoicePreferences, source: "device", chat: "device" }, onClose: () => undefined, onSaved: () => undefined }))
  expect(html).toContain("Session voice chat is local only and will not start")
  expect(html).toContain("open no microphone, provider, Session or tool")
  const cloud = renderToString(() => module.VoiceAudioPanel({ initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" }, onClose: () => undefined, onSaved: () => undefined }))
  expect(cloud).toContain("through your OpenAI Realtime account, which may charge for audio")
})

test("a cloud source shows its saved unavailable API key profile name", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const html = renderToString(() => module.VoiceAudioPanel({ initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime", profiles: { openaiRealtime: "work" } }, onClose: () => undefined, onSaved: () => undefined }))
  expect(html).toContain("API key profile")
  expect(html).toContain('<option value="work" selected>work</option>')
  const local = renderToString(() => module.VoiceAudioPanel({ initial: { ...preference.defaultVoicePreferences, source: "device", chat: "device", profiles: { openaiRealtime: "work" } }, onClose: () => undefined, onSaved: () => undefined }))
  expect(local).not.toContain("API key profile")
})
