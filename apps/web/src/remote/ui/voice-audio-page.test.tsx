import { afterEach, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"

afterEach(async () => {
  const page = await import("./voice-audio-page")
  page.setActiveVoiceScreen(undefined)
  const preference = await import("../voice-preference")
  preference.setVoiceConnection(undefined)
  preference.setVoiceReadiness(undefined)
  preference.setVoiceBusy(false)
})

test("resolveVoicePageScreen maps 28, 29, 30, 46, and 56 to full-page voice destinations and rejects invalid values", async () => {
  const page = await import("./voice-audio-page")
  expect(page.resolveVoicePageScreen(28)).toEqual({ screen: 28, focus: "provider", provider: "geminiLive" })
  expect(page.resolveVoicePageScreen(29)).toEqual({ screen: 29, focus: "provider", provider: "openaiRealtime" })
  expect(page.resolveVoicePageScreen(30)).toEqual({ screen: 30, focus: "persona" })
  expect(page.resolveVoicePageScreen(46)).toEqual({ screen: 46, focus: "recovery" })
  expect(page.resolveVoicePageScreen(56)).toEqual({ screen: 56, focus: "overview" })
  expect(page.resolveVoicePageScreen(0)).toBeUndefined()
  expect(page.resolveVoicePageScreen(27)).toBeUndefined()
  expect(page.resolveVoicePageScreen(31)).toBeUndefined()
  expect(page.resolveVoicePageScreen(47)).toBeUndefined()
  expect(page.resolveVoicePageScreen(55)).toBeUndefined()
  expect(page.resolveVoicePageScreen(112)).toBeUndefined()
  expect(page.resolveVoicePageScreen(28.5)).toBeUndefined()
  expect(page.resolveVoicePageScreen("28")).toBeUndefined()
  expect(page.resolveVoicePageScreen(null)).toBeUndefined()
})

test("VoiceAudioPage renders a dedicated two-column page, never a modal dialog, with real voices, 96-bar waveform, playhead, persona and sounds", async () => {
  const page = await import("./voice-audio-page")
  const html = renderToString(() => page.VoiceAudioPage({}))
  expect(html).not.toContain("<dialog")
  expect(html).toContain('class="voice-page"')
  expect(html).toContain('class="voice-page__grid"')
  expect(html).toContain("For voice chat and Live Control")
  expect(html).toContain("Kore selected")
  expect(html).toContain('aria-label="Preview Kore"')
  expect(html).toContain('aria-label="Use Kore"')
  expect(html).toContain('class="voice-page__radio"')
  expect(html).toContain('class="voice-page__wave"')
  expect(html.match(/<b[ >]/g)?.length).toBe(96)
  expect(html).toContain('class="voice-page__playhead"')
  expect(html).toContain('class="voice-page__times"')
  expect(html).toContain("0:00")
  expect(html).toContain("Persona")
  expect(html).toContain("Direct")
  expect(html).toContain("Guide")
  expect(html).toContain("Coach")
  expect(html).toContain("Sounds")
  expect(html).toContain("Glass")
  expect(html).toContain("Felt")
  expect(html).toContain("Off")
  expect(html).toContain("Listen")
  expect(html).toContain("Pause")
  expect(html).toContain("Done")
  expect(html).toContain("Output device")
  expect(html).toContain("System default")
  expect(html).toContain("Open voice conversation")
  expect(html).toContain("Reset defaults")
  expect(html).toContain("Save &amp; try")
  expect(html).not.toContain("Iris")
  expect(html).not.toContain("Rowan")
  expect(html).not.toContain("Glen")
})

test("VoiceAudioPage honors screen 29 OpenAI Realtime with speed control and screen 28 Gemini Live natural speed", async () => {
  const page = await import("./voice-audio-page")
  const openaiHtml = renderToString(() => page.VoiceAudioPage({ screen: 29 }))
  expect(openaiHtml).toContain('data-voice-screen="29"')
  expect(openaiHtml).toContain('data-screen-focus="provider"')
  expect(openaiHtml).toContain("Speaking speed")
  expect(openaiHtml).toContain('min="75"')
  expect(openaiHtml).toContain('max="130"')
  expect(openaiHtml).toContain('step="5"')
  expect(openaiHtml).toContain("vesper")

  const geminiHtml = renderToString(() => page.VoiceAudioPage({ screen: 28 }))
  expect(geminiHtml).toContain('data-voice-screen="28"')
  expect(geminiHtml).toContain('data-screen-focus="provider"')
  expect(geminiHtml).not.toContain("Speaking speed")
  expect(geminiHtml).toContain("This route speaks at its natural speed.")
  expect(geminiHtml).toContain("Kore")
})

test("VoiceAudioPage discloses when requested provider differs from machine-configured provider without faking a switch", async () => {
  const page = await import("./voice-audio-page")
  const html = renderToString(() => page.VoiceAudioPage({
    screen: 28,
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "studio-openai" },
  }))
  expect(html).toContain("OpenAI Realtime")
  expect(html).toContain("configured for OpenAI Realtime")
  expect(html).toMatch(/voice-page__btn--primary"[^>]*disabled/)
  expect(html).toContain("Gemini Live")
  expect(html).toMatch(/data-provider-option="geminiLive"[^>]*aria-pressed="true"/)
  expect(html).toContain('data-provider-option="openaiRealtime"')
  expect(html).toContain('data-provider-option="device"')
})

test("VoiceAudioPage highlights Persona & sounds on screen 30 without modifying saved preferences", async () => {
  const page = await import("./voice-audio-page")
  const preference = await import("../voice-preference")
  const before = preference.voicePreferences()
  const html = renderToString(() => page.VoiceAudioPage({ screen: 30 }))
  expect(html).toContain('data-voice-screen="30"')
  expect(html).toContain('data-screen-focus="persona"')
  expect(html).toContain('id="voice-page-persona"')
  expect(html).toContain('id="voice-page-sounds"')
  expect(html).toContain('aria-label="Preview Guide persona"')
  expect(html).toContain('aria-label="Preview Listen cue"')
  expect(preference.voicePreferences()).toEqual(before)
})

test("VoiceAudioPage screen 46 shows honest idle recovery status with zero fabricated error and surfaces busy state when active", async () => {
  const page = await import("./voice-audio-page")
  const preference = await import("../voice-preference")
  const idleHtml = renderToString(() => page.VoiceAudioPage({ screen: 46 }))
  expect(idleHtml).toContain('data-voice-screen="46"')
  expect(idleHtml).toContain('data-screen-focus="recovery"')
  expect(idleHtml).toContain("No active voice error")
  expect(idleHtml).toContain("Service busy")
  expect(idleHtml).toContain("Profile error")
  expect(idleHtml).toContain("Audio output blocked")
  expect(idleHtml).not.toContain("in this simulation")

  preference.setVoiceBusy(true)
  const busyHtml = renderToString(() => page.VoiceAudioPage({ screen: 46 }))
  expect(busyHtml).toContain("End voice chat to play samples")
})

test("VoiceAudioPage discloses cloud profile/cost for cloud sources and local-only zero-capture note for device source", async () => {
  const page = await import("./voice-audio-page")
  const preference = await import("../voice-preference")
  preference.setVoiceConnection({ key: "dev_9", machine: "Work Mac" })
  const cloudHtml = renderToString(() => page.VoiceAudioPage({
    screen: 29,
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "team-key" },
  }))
  expect(cloudHtml).toContain("Work Mac")
  expect(cloudHtml).toContain("OpenAI Realtime")
  expect(cloudHtml).toContain("team-key")
  expect(cloudHtml).toContain("may charge")
  expect(cloudHtml).toContain('aria-readonly="true"')

  const localHtml = renderToString(() => page.VoiceAudioPage({
    initial: { ...preference.defaultVoicePreferences, source: "device", chat: "device" },
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "team-key" },
  }))
  expect(localHtml).toContain("Session voice chat is local only")
  expect(localHtml).toContain("open no microphone, provider, Session or tool")
  expect(localHtml).not.toContain("may charge")
  expect(localHtml).not.toContain("Work Mac")
})

test("VoiceAudioPage controller previews clicked voice row, keeps local Sounds playable while cloud is off, cancels stale cue renders, and guards Retry/save by provider readiness", async () => {
  const { createRoot, createSignal } = await import("solid-js")
  const settings = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const started: import("../voice-audition").AuditionRequest[] = []
  let stops = 0
  const engine: import("../voice-audition").AuditionEngine = {
    start(request, events) {
      started.push(request)
      if (started.length === 2 || started.length === 4) events.failed("Voice service busy")
      else events.position(0.3, 1.0)
      return { stop: () => { stops += 1 } }
    },
  }
  const offReadiness: import("../voice-preference").VoiceReadiness = { ready: false, enabled: false, configured: false, setupIssue: "Voice is off." }
  const openaiReadiness: import("../voice-preference").VoiceReadiness = { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work-openai" }

  const previousOffline = Reflect.get(globalThis, "OfflineAudioContext")
  const pendingRenders: { resolve: (buffer: AudioBuffer) => void }[] = []
  class FakeOfflineAudioContext {
    destination = {}
    createOscillator() {
      return {
        type: "sine",
        frequency: { value: 0 },
        connect: () => ({ connect: () => undefined }),
        start: () => undefined,
        stop: () => undefined,
      }
    }
    createGain() {
      return {
        gain: {
          setValueAtTime: () => undefined,
          linearRampToValueAtTime: () => undefined,
          exponentialRampToValueAtTime: () => undefined,
        },
        connect: () => ({ connect: () => undefined }),
      }
    }
    startRendering() {
      return new Promise<AudioBuffer>((resolve) => {
        pendingRenders.push({ resolve })
      })
    }
  }
  Reflect.set(globalThis, "OfflineAudioContext", FakeOfflineAudioContext)

  await createRoot(async (dispose) => {
    try {
      const [draft, setDraft] = createSignal<import("../voice-preference").VoicePreferences>({ ...preference.defaultVoicePreferences, source: "geminiLive", chat: "geminiLive", provider: "geminiLive", cue: "glass" })
      const [readiness, setReadiness] = createSignal<import("../voice-preference").VoiceReadiness | undefined>(offReadiness)
      const [moment, setMoment] = createSignal<import("../voice-audition").CueMoment>("listen")
      const [cueMode, setCueMode] = createSignal(false)
      const controller = settings.createVoicePreviewController({
        draft,
        readiness,
        moment,
        isCueMode: cueMode,
        onCueMode: setCueMode,
        engine,
      })

      controller.previewCueRow("glass", "done")
      expect(cueMode()).toBe(true)
      expect(started.at(-1)).toEqual({ key: "cue:glass:done", route: "cue", cue: "glass", moment: "done" })

      setMoment("pause")
      controller.listen("cue:glass:pause")
      expect(started.at(-1)).toEqual({ key: "cue:glass:pause", route: "cue", cue: "glass", moment: "pause" })
      expect(controller.canRetry()).toBe(true)

      controller.retry()
      expect(started).toHaveLength(3)
      expect(started.at(-1)).toEqual({ key: "cue:glass:pause", route: "cue", cue: "glass", moment: "pause" })

      setCueMode(false)
      expect(controller.canRetry()).toBe(false)
      controller.retry()
      expect(cueMode()).toBe(false)
      expect(started).toHaveLength(3)

      controller.previewVoiceRow("Puck")
      expect(cueMode()).toBe(false)
      expect(controller.audition()).toMatchObject({ kind: "error", message: "Voice is off." })
      expect(controller.canRetry()).toBe(false)
      expect(started).toHaveLength(3)

      setReadiness(openaiReadiness)
      preference.setVoiceConnection({ key: "dev_3", machine: "Work Mac" })
      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })
      controller.previewVoiceRow("Puck")
      expect(controller.audition()).toMatchObject({ kind: "error" })
      if (controller.audition().kind === "error") {
        expect((controller.audition() as { message: string }).message).toContain("OpenAI Realtime")
      }
      expect(controller.canRetry()).toBe(false)
      controller.retry()
      expect(started).toHaveLength(3)

      setDraft({ ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" })
      controller.previewVoiceRow("meridian")
      expect(controller.pendingDisclosure()?.request).toMatchObject({ route: "openaiRealtime", voice: "meridian", profile: "work-openai" })
      controller.allowCloudPreview()
      expect(started).toHaveLength(4)
      expect(started.at(-1)).toMatchObject({ route: "openaiRealtime", voice: "meridian", profile: "work-openai" })
      expect(controller.canRetry()).toBe(true)

      controller.retry()
      expect(started).toHaveLength(5)
      controller.retry()
      expect(started).toHaveLength(5)
      expect(controller.canRetry()).toBe(false)
      expect(started.at(-1)).toMatchObject({ route: "openaiRealtime", voice: "meridian", profile: "work-openai" })

      setReadiness(offReadiness)
      expect(controller.canRetry()).toBe(false)
      controller.retry()
      expect(started).toHaveLength(5)

      preference.setVoiceSessionlessPreviewRoute(undefined)
      expect(stops).toBeGreaterThan(0)

      setCueMode(true)
      controller.loadCueLevels("glass", "listen", () => true)
      controller.loadCueLevels("felt", "pause", () => true)
      const makeBuffer = (value: number) => ({ getChannelData: () => new Float32Array(960).fill(value) }) as unknown as AudioBuffer
      pendingRenders[0]?.resolve(makeBuffer(0.2))
      await Promise.resolve()
      expect(controller.levels()).toBeUndefined()
      pendingRenders[1]?.resolve(makeBuffer(0.8))
      await Promise.resolve()
      expect(controller.levels()?.every((level) => level === 1)).toBe(true)
      controller.cancel()
    } finally {
      dispose()
      preference.setVoiceConnection(undefined)
      preference.setVoiceSessionlessPreviewRoute(undefined)
      preference.setVoiceBusy(false)
      if (previousOffline === undefined) Reflect.deleteProperty(globalThis, "OfflineAudioContext")
      else Reflect.set(globalThis, "OfflineAudioContext", previousOffline)
    }
  })
})

test("VoiceAudioPage reflects honest provider-disabled row/audition aria-disabled, disconnected Save state, and varied idle waveform silhouette", async () => {
  const page = await import("./voice-audio-page")
  const issue = "Voice is off. Set voice.enable to true in ycoding.json."

  const offHtml = renderToString(() => page.VoiceAudioPage({
    screen: 28,
    readiness: { ready: false, enabled: false, configured: false, setupIssue: issue },
  }))
  expect(offHtml).toContain(`aria-label="Preview Kore" aria-disabled="true"`)
  expect(offHtml).toContain(`aria-label="Preview Guide persona" aria-disabled="true"`)
  expect(offHtml).toContain(`aria-label="Play waveform preview" aria-disabled="true"`)
  expect(offHtml).toContain(`data-tooltip="${issue}"`)
  expect(offHtml).toContain('data-preview-ready="false"')
  expect(offHtml).toContain(">Save</button>")

  const disconnectedHtml = renderToString(() => page.VoiceAudioPage({
    screen: 29,
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work-openai" },
  }))
  expect(disconnectedHtml).toContain('role="status">Disconnected</span>')
  expect(disconnectedHtml).not.toContain('role="status">Ready</span>')
  expect(disconnectedHtml).toContain('data-preview-ready="false"')
  expect(disconnectedHtml).toContain(">Save</button>")

  const idleHtml = renderToString(() => page.VoiceAudioPage({ screen: 28 }))
  const heights = [...idleHtml.matchAll(/height:\s*([\d.]+)%/g)].map((match) => match[1])
  expect(heights.length).toBe(96)
  expect(new Set(heights).size).toBeGreaterThan(10)
  expect(idleHtml).toContain('data-measured="false"')
})

test("both provider tabs show only advertised accounts and never their route tokens", async () => {
  const page = await import("./voice-audio-page")
  const google = { provider: "google", model: "Live", label: "Studio", token: "a".repeat(64), selected: true } as const
  const work = { provider: "openai", model: "Realtime", label: "Work", token: "b".repeat(64), selected: false } as const
  const other = { ...work, token: "c".repeat(64), label: "Personal" }
  const html = renderToString(() => page.VoiceAudioPage({ screen: 29, readiness: { ready: true, enabled: true, configured: true, choice: "geminiLive", voiceRoutes: { choices: [google, work, other] } } }))
  expect(html).toContain('data-provider-option="geminiLive"')
  expect(html).toContain('data-provider-option="openaiRealtime"')
  expect(html).toContain("Personal")
  expect(html).toContain("Work")
  expect(html).not.toContain("Studio")
  expect(html).not.toContain(work.token)
  expect(html).not.toContain(other.token)
  expect(html).toContain("Choose an account")
})

test("VoiceAudioPage provides independent Glass and Felt cue previews and disables all cue previews when Off is selected", async () => {
  const page = await import("./voice-audio-page")
  const preference = await import("../voice-preference")
  const settings = await import("./voice-audio-settings")
  const glassHtml = renderToString(() => page.VoiceAudioPage({
    screen: 30,
    initial: { ...preference.defaultVoicePreferences, cue: "glass" },
  }))
  expect(glassHtml).toContain('aria-label="Preview Glass cue"')
  expect(glassHtml).toContain('aria-label="Preview Felt cue"')
  expect(glassHtml).not.toContain('aria-label="Preview Glass cue" disabled')
  expect(glassHtml).not.toContain('aria-label="Preview Felt cue" disabled')

  const offHtml = renderToString(() => page.VoiceAudioPage({
    screen: 30,
    initial: { ...preference.defaultVoicePreferences, cue: "off" },
  }))
  expect(offHtml).toMatch(/aria-label="Preview Glass cue"[^>]*disabled/)
  expect(offHtml).toMatch(/aria-label="Preview Felt cue"[^>]*disabled/)
  expect(offHtml).toMatch(/aria-label="Preview Listen cue"[^>]*disabled/)
  expect(offHtml).toMatch(/aria-label="Preview Pause cue"[^>]*disabled/)
  expect(offHtml).toMatch(/aria-label="Preview Done cue"[^>]*disabled/)

  expect(settings.buildCueRequest({ ...preference.defaultVoicePreferences, cue: "off" }, "cue:glass:listen", { cue: "glass", moment: "listen" })).toBeUndefined()
  expect(settings.buildCueRequest({ ...preference.defaultVoicePreferences, cue: "off" }, "cue:felt:done", { cue: "felt", moment: "done" })).toBeUndefined()
  expect(settings.buildCueRequest({ ...preference.defaultVoicePreferences, cue: "glass" }, "cue:felt:done", { cue: "felt", moment: "done" })).toEqual({
    key: "cue:felt:done",
    route: "cue",
    cue: "felt",
    moment: "done",
  })
})

test("voicePreferences persists all three personas and all three sound cues including Off", async () => {
  const preference = await import("../voice-preference")
  const values = new Map<string, string>()
  const storage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value) },
    removeItem: (key: string) => { values.delete(key) },
  }
  for (const persona of ["direct", "guide", "coach"] as const) {
    for (const cue of ["glass", "felt", "off"] as const) {
      const next = { ...preference.defaultVoicePreferences, persona, cue }
      expect(preference.saveVoicePreferences(storage, next, "rt-30")).toBe(true)
      const restored = preference.readVoicePreferences(storage, "rt-30")
      expect(restored.persona).toBe(persona)
      expect(restored.cue).toBe(cue)
    }
  }
  expect(preference.voiceSummaries({ ...preference.defaultVoicePreferences, cue: "off" }).live).toBe("Sounds off")
})

test("VoiceAudioPage keeps both cloud providers switchable and opens the one screen 29 asks for", async () => {
  const page = await import("./voice-audio-page")
  const readiness = { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio-gemini" } as const
  const html = renderToString(() => page.VoiceAudioPage({ screen: 29, readiness }))
  expect(html).toMatch(/data-provider-option="openaiRealtime"[^>]*aria-pressed="true"/)
  expect(html).toMatch(/data-provider-option="geminiLive"[^>]*aria-pressed="false"/)
  expect(html).toContain("configured for Gemini Live")
  expect(html).toContain("vesper")
})

test("VoiceAudioPage states once, above the controls, why cloud voice cannot be used", async () => {
  const page = await import("./voice-audio-page")
  const preference = await import("../voice-preference")
  preference.setVoiceBusy(false)
  const issue = "Voice is off. Set voice.enable to true in ycoding.json."
  const readings = (html: string) => html.replace(/<[^>]*>/g, "\n")
  for (const readiness of [
    { ready: false, enabled: false, configured: false, setupIssue: issue },
    { ready: false, enabled: false, configured: false, setupIssue: issue, voiceRoutes: { choices: [] } },
  ]) {
    for (const screen of [28, 46] as const) {
      const html = renderToString(() => page.VoiceAudioPage({ screen, readiness, initial: { ...preference.defaultVoicePreferences, source: "geminiLive", chat: "geminiLive" } }))
      expect(readings(html).split(issue).length - 1).toBe(1)
      expect(html).not.toContain("has no Gemini Live account")
      expect(html).not.toContain('class="voice-page__badge">Profile error')
      expect(html.indexOf(issue, html.indexOf('class="voice-page__notice"'))).toBeLessThan(html.indexOf('class="voice-page__grid"'))
      expect(readings(html).split("Preview unavailable").length - 1).toBe(1)
    }
  }
})
