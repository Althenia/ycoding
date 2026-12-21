import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"

test("VoiceAudioSettingsSection renders the v3 settings/voice structure with real provider state and 37-bar meter", async () => {
  const section = await import("./voice-audio-settings-section")
  const preference = await import("../voice-preference")
  const html = renderToString(() => section.VoiceAudioSettingsSection({
    initial: preference.defaultVoicePreferences,
    readiness: { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio-google" },
    onChooseVoice: () => undefined,
    onOpenConversation: () => undefined,
  }))

  expect(html).toContain("Voice &amp; audio")
  expect(html).toContain("Reset")
  expect(html).toContain("Current voice")
  expect(html).toContain("Kore · Direct")
  expect(html).toContain("Choose a voice")
  expect(html).toContain("Gemini Live · Kore")
  expect(html).toContain("Persona")
  expect(html).toContain("Direct")
  expect(html).toContain("Guide")
  expect(html).toContain("Coach")
  expect(html).toContain("Sounds")
  expect(html).toContain("Glass")
  expect(html).toContain("Felt")
  expect(html).toContain("Off")
  expect(html).toContain("Output")
  expect(html).toContain("Output device")
  expect(html).toContain("System default")
  expect(html).toContain("Related pages")
  expect(html).toContain("Voice conversation")
  expect(html).not.toContain("Recorded design sample")
  expect(html).not.toContain("Zephyr")
  expect(html.match(/<b[ >]/g)?.length).toBe(37)
  expect(html).toContain('data-motion="still"')
})

test("VoiceAudioSettingsSection stays honest when cloud voice is checking, off, mismatched, disconnected, or busy", async () => {
  const section = await import("./voice-audio-settings-section")
  const preference = await import("../voice-preference")

  const checking = renderToString(() => section.VoiceAudioSettingsSection({
    initial: preference.defaultVoicePreferences,
    onChooseVoice: () => undefined,
  }))
  expect(checking).toContain("Checking this machine's voice setup")
  expect(checking).toContain('aria-disabled="true"')
  expect(checking).toContain('data-preview-ready="false"')

  const offIssue = "Voice is off. Set voice.enable to true in ycoding.json."
  const off = renderToString(() => section.VoiceAudioSettingsSection({
    initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" },
    readiness: { ready: false, enabled: false, configured: false, setupIssue: offIssue },
    onChooseVoice: () => undefined,
  }))
  expect(off).toContain(offIssue)
  expect(off).toContain('data-tooltip="Voice is off. Set voice.enable to true in ycoding.json."')
  expect(off).toContain('aria-disabled="true"')

  const mismatch = renderToString(() => section.VoiceAudioSettingsSection({
    initial: { ...preference.defaultVoicePreferences, source: "geminiLive", chat: "geminiLive", provider: "geminiLive" },
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work-openai" },
    onChooseVoice: () => undefined,
  }))
  expect(mismatch).toContain("OpenAI Realtime · vesper")
  expect(mismatch).toContain("work-openai")

  preference.setVoiceConnection({ key: "dev_10", machine: "Studio Mac" })
  preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })
  preference.setVoiceBusy(true)
  try {
    const busy = renderToString(() => section.VoiceAudioSettingsSection({
      initial: preference.defaultVoicePreferences,
      readiness: { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio-google" },
      onChooseVoice: () => undefined,
    }))
    expect(busy).toContain("Voice chat active")
    expect(busy).toContain('data-preview-ready="false"')
  } finally {
    preference.setVoiceBusy(false)
    preference.setVoiceSessionlessPreviewRoute(undefined)
    preference.setVoiceConnection(undefined)
  }

  const deviceEmpty = renderToString(() => section.VoiceAudioSettingsSection({
    initial: { ...preference.defaultVoicePreferences, source: "device", chat: "device", voices: { ...preference.defaultVoicePreferences.voices, device: "" } },
    readiness: { ready: false, enabled: false, configured: false, setupIssue: offIssue },
    onChooseVoice: () => undefined,
  }))
  expect(deviceEmpty).toContain("On this device")
  expect(deviceEmpty).toContain("No local voice for this language")
  expect(deviceEmpty).toContain('data-preview-ready="false"')
  expect(deviceEmpty).not.toContain("may charge")

  const deviceReady = renderToString(() => section.VoiceAudioSettingsSection({
    initial: { ...preference.defaultVoicePreferences, source: "device", chat: "device", voices: { ...preference.defaultVoicePreferences.voices, device: "local-1" } },
    readiness: { ready: false, enabled: false, configured: false, setupIssue: offIssue },
    onChooseVoice: () => undefined,
  }))
  expect(deviceReady).toContain("Local browser sample")
  expect(deviceReady).toContain('data-preview-ready="true"')
  expect(deviceReady).not.toContain("may charge")
})

test("VoiceAudioSettingsSection controller previews cloud audio with disclosure, updates persona/sounds honestly, and resets cleanly", async () => {
  const { createRoot } = await import("solid-js")
  const section = await import("./voice-audio-settings-section")
  const preference = await import("../voice-preference")
  const started: import("../voice-audition").AuditionRequest[] = []
  let stops = 0
  const engine: import("../voice-audition").AuditionEngine = {
    start(request, events) {
      started.push(request)
      events.position(0.3, 1.2)
      return { stop: () => { stops += 1 } }
    },
  }
  const googleReadiness: import("../voice-preference").VoiceReadiness = {
    ready: true,
    enabled: true,
    configured: true,
    provider: "google",
    choice: "geminiLive",
    profile: "studio-google",
  }
  const stored = new Map<string, string>()
  const storage = {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => { stored.set(key, value) },
    removeItem: (key: string) => { stored.delete(key) },
  }

  await createRoot(async (dispose) => {
    try {
      preference.setVoiceConnection({ key: "dev_20", machine: "Studio Mac" })
      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })
      const model = section.createVoiceSettingsSectionModel({
        initial: preference.defaultVoicePreferences,
        readiness: () => googleReadiness,
        engine,
        persist: (next) => preference.saveVoicePreferences(storage, next),
      })

      model.togglePreview()
      expect(started).toHaveLength(0)
      expect(model.pendingDisclosure()?.provider).toBe("geminiLive")
      expect(model.pendingDisclosure()?.profile).toBe("studio-google")

      model.allowCloudPreview()
      expect(started).toHaveLength(1)
      expect(started[0]).toMatchObject({ route: "geminiLive", voice: "Kore", persona: "direct", profile: "studio-google" })
      expect(model.meterMotion()).toBe("moving")

      model.setPersona("coach")
      expect(started.at(-1)).toMatchObject({ route: "geminiLive", voice: "Kore", persona: "coach", profile: "studio-google" })
      expect(JSON.parse(stored.get("ycoding.voice.v2")!)).toMatchObject({ persona: "coach" })

      model.setCue("felt")
      expect(started.at(-1)).toMatchObject({ route: "cue", cue: "felt", moment: "listen" })
      expect(JSON.parse(stored.get("ycoding.voice.v2")!)).toMatchObject({ cue: "felt" })

      model.setCue("off")
      expect(JSON.parse(stored.get("ycoding.voice.v2")!)).toMatchObject({ cue: "off" })
      expect(stops).toBeGreaterThan(0)

      model.reset()
      expect(model.draft().persona).toBe("direct")
      expect(model.draft().cue).toBe("glass")
      expect(model.draft().source).toBe("geminiLive")
      expect(model.meterMotion()).toBe("still")
    } finally {
      dispose()
      preference.setVoiceSessionlessPreviewRoute(undefined)
      preference.setVoiceConnection(undefined)
      preference.setVoiceBusy(false)
    }
  })
})

test("VoiceAudioSettingsSection populates cue waveform levels on setCue and reports Preview stopped on error", async () => {
  const { createRoot } = await import("solid-js")
  const section = await import("./voice-audio-settings-section")
  const preference = await import("../voice-preference")
  const previousOffline = Reflect.get(globalThis, "OfflineAudioContext")
  class FakeOfflineAudioContext {
    destination = {}
    createOscillator() {
      return { type: "sine", frequency: { value: 0 }, connect: () => ({ connect: () => undefined }), start: () => undefined, stop: () => undefined }
    }
    createGain() {
      return { gain: { setValueAtTime: () => undefined, linearRampToValueAtTime: () => undefined, exponentialRampToValueAtTime: () => undefined }, connect: () => ({ connect: () => undefined }) }
    }
    startRendering() {
      return Promise.resolve({ getChannelData: () => new Float32Array(960).fill(0.5) } as unknown as AudioBuffer)
    }
  }
  Reflect.set(globalThis, "OfflineAudioContext", FakeOfflineAudioContext)
  let failNext = false
  const engine: import("../voice-audition").AuditionEngine = {
    start(_request, events) {
      if (failNext) events.failed("Voice is busy. Wait briefly, then start again.")
      else events.position(0.2, 1.0)
      return { stop: () => undefined }
    },
  }
  const googleReadiness: import("../voice-preference").VoiceReadiness = {
    ready: true,
    enabled: true,
    configured: true,
    provider: "google",
    choice: "geminiLive",
    profile: "studio-google",
  }
  await createRoot(async (dispose) => {
    try {
      preference.setVoiceConnection({ key: "dev_21", machine: "Studio Mac" })
      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })
      const model = section.createVoiceSettingsSectionModel({
        initial: preference.defaultVoicePreferences,
        readiness: () => googleReadiness,
        engine,
        persist: () => true,
      })

      model.setCue("felt")
      await Promise.resolve()
      await Promise.resolve()
      expect(model.barLevels()?.every((level) => level === 1)).toBe(true)

      failNext = true
      model.setPersona("guide")
      expect(model.pendingDisclosure()?.provider).toBe("geminiLive")
      model.allowCloudPreview()
      expect(model.errorMessage()).toContain("Voice is busy")
      expect(model.subtitle()).toBe("Preview stopped")
    } finally {
      dispose()
      preference.setVoiceSessionlessPreviewRoute(undefined)
      preference.setVoiceConnection(undefined)
      preference.setVoiceBusy(false)
      if (previousOffline === undefined) Reflect.deleteProperty(globalThis, "OfflineAudioContext")
      else Reflect.set(globalThis, "OfflineAudioContext", previousOffline)
    }
  })
})
