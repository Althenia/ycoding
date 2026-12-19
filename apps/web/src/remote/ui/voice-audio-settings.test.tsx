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

test("a cloud source shows its API key profile as read-only info, never an editable select", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const html = renderToString(() => module.VoiceAudioPanel({
    initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime"},
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work-openai" },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(html).toContain("API key profile")
  expect(html).not.toContain('id="voice-lab-profile"')
  expect(html).toContain("work-openai")
  expect(html).toContain("OpenAI Realtime")
  expect(html).not.toContain('value="geminiLive"')
  const local = renderToString(() => module.VoiceAudioPanel({
    initial: { ...preference.defaultVoicePreferences, source: "device", chat: "device"},
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work-openai" },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(local).not.toContain("API key profile")
  expect(local).toContain('value="device"')
  expect(local).toContain('value="openaiRealtime"')
  expect(local).not.toContain('value="geminiLive"')
})

test("when server voice is not ready Voice Lab shows only the configured provider and read-only profile with setup tooltip", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const issue = "voice.google.profile is not set. Add a Google API-key profile in Integrations, then set voice.google.profile in ycoding.json."
  const html = renderToString(() => module.VoiceAudioPanel({
    initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" },
    readiness: { ready: false, enabled: true, configured: false, provider: "google", choice: "geminiLive", setupIssue: issue },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(html).toContain('value="device"')
  expect(html).toContain('value="geminiLive"')
  expect(html).not.toContain('value="openaiRealtime"')
  expect(html).toContain("Not set")
  expect(html).toContain(`data-tooltip="${issue}"`)
  expect(html).toContain('aria-disabled="true"')
})

test("until the machine reports voice readiness a cloud source shows the check and stays disabled, with no stored profile offered", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const html = renderToString(() => module.VoiceAudioPanel({
    initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(html).toContain("Checking…")
  expect(html).toContain("Checking this machine's voice setup")
  expect(html).toContain('aria-disabled="true"')
  expect(html).not.toContain("Not set")
})
