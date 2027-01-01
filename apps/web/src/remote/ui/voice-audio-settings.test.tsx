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

test("Voice Lab names a missing saved service without offering it, previewing it or saving a substitute", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const saved = { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" } as const
  const google = { provider: "google", model: "Live", label: "Studio", token: "a".repeat(64), selected: true } as const
  for (const choices of [[], [google]]) {
    const html = renderToString(() => module.VoiceAudioPanel({
      initial: saved,
      readiness: { ready: choices.length > 0, enabled: true, configured: true, choice: "geminiLive", voiceRoutes: { choices } },
      onClose: () => undefined,
      onSaved: () => { throw new Error("Opening a voice draft must not save it") },
    }))
    const source = html.match(/<select id="voice-lab-source"[^>]*>(.*?)<\/select>/s)?.[1]
    expect(source).toMatch(/<option [^>]*value="openaiRealtime"[^>]*disabled[^>]*>OpenAI Realtime unavailable<\/option>/)
    expect(source).toContain('value="device"')
    expect(source?.includes('value="geminiLive"')).toBe(choices.length > 0)
    expect(html).toMatch(/aria-label="Play sample"[^>]*aria-disabled="true"/)
    expect(html).toMatch(/class="voice-lab__save"[^>]*disabled/)
    expect(html).not.toContain(google.token)
    expect(html).toContain("vesper · Direct")
  }
})

test("Voice Lab keeps the offered service selectable and gates a replaced account without inventing a missing service", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const google = { provider: "google", model: "Live", label: "Studio", token: "a".repeat(64), selected: true } as const
  for (const routeToken of [google.token, "b".repeat(64)]) {
    const html = renderToString(() => module.VoiceAudioPanel({
      initial: { ...preference.defaultVoicePreferences, routeToken },
      readiness: { ready: true, enabled: true, configured: true, choice: "geminiLive", voiceRoutes: { choices: [google] } },
      onClose: () => undefined,
      onSaved: () => undefined,
    }))
    const source = html.match(/<select id="voice-lab-source"[^>]*>(.*?)<\/select>/s)?.[1]
    expect(source?.match(/value="geminiLive"/g)).toHaveLength(1)
    expect(source).not.toContain("unavailable")
    expect(source).not.toContain("disabled")
    expect(html.includes('aria-label="Voice account"')).toBe(true)
    expect(/aria-label="Play sample"[^>]*aria-disabled="true"/.test(html)).toBe(routeToken !== google.token)
    expect(/class="voice-lab__save"[^>]*disabled/.test(html)).toBe(routeToken !== google.token)
    expect(html).not.toContain(routeToken)
  }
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

test("the footer names the machine, provider, profile and possible charge for a cloud voice and never for a device voice", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  preference.setVoiceConnection({ key: "device_1", machine: "Studio Mac" })
  const cloud = renderToString(() => module.VoiceAudioPanel({ initial: preference.defaultVoicePreferences, readiness: { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio" }, onClose: () => undefined, onSaved: () => undefined }))
  preference.setVoiceConnection(undefined)
  expect(cloud).toContain("Studio Mac")
  expect(cloud).toContain("Gemini Live")
  expect(cloud).toContain("studio")
  expect(cloud).toContain("may charge")
  const device = renderToString(() => module.VoiceAudioPanel({ initial: { ...preference.defaultVoicePreferences, source: "device" }, onClose: () => undefined, onSaved: () => undefined }))
  expect(device).not.toContain("may charge")
  expect(device).not.toContain("Studio Mac")
})

test("the preview card keeps its sample line, 96 bars, a status region and a close control that says it does not save", async () => {
  const module = await import("./voice-audio-settings")
  const html = renderToString(() => module.VoiceAudioPanel({ onClose: () => undefined, onSaved: () => undefined }))
  expect(html).toContain('aria-label="Voice preview"')
  expect(html).toContain('role="status"')
  expect(html).toContain("Open Build Settings and set Parallel jobs to eight.")
  expect(html).toContain('title="Close without saving"')
})

test("each voice row separates its Preview disc from its Select button with a radio indicator and the hero carries a playhead and timestamps", async () => {
  const module = await import("./voice-audio-settings")
  const html = renderToString(() => module.VoiceAudioPanel({ onClose: () => undefined, onSaved: () => undefined }))
  expect(html).toContain('aria-label="Preview Kore"')
  expect(html).toContain('aria-label="Use Kore"')
  expect(html).toContain('class="voice-lab__radio"')
  expect(html).toContain('class="voice-lab__playhead"')
  expect(html).toContain('class="voice-lab__times"')
  expect(html).toContain("0:00")
})

test("ycoding-screen resolves 1-based Voice & audio screens 28, 29, 30, 46 and 112 safely and ignores invalid or unrelated values", async () => {
  const module = await import("./voice-audio-settings")
  expect(module.parseScreenEvent(28)).toBe(28)
  expect(module.parseScreenEvent({ screen: 29 })).toBe(29)
  expect(module.parseScreenEvent(112)).toBe(112)
  expect(module.parseScreenEvent(135)).toBe(135)
  expect(module.parseScreenEvent(0)).toBeUndefined()
  expect(module.parseScreenEvent(136)).toBeUndefined()
  expect(module.parseScreenEvent(28.5)).toBeUndefined()
  expect(module.parseScreenEvent("28")).toBeUndefined()
  expect(module.parseScreenEvent(null)).toBeUndefined()
  expect(module.resolveVoiceScreen(28)).toEqual({ tab: "voice", provider: "geminiLive" })
  expect(module.resolveVoiceScreen(29)).toEqual({ tab: "voice", provider: "openaiRealtime" })
  expect(module.resolveVoiceScreen(30)).toEqual({ tab: "persona" })
  expect(module.resolveVoiceScreen(46)).toEqual({ tab: "voice" })
  expect(module.resolveVoiceScreen(31)).toBeUndefined()
})

test("112: VoiceConversationPanel renders listening, speaking, muted, ended and lost-route states with text fallback", async () => {
  const { VoiceConversationPanel } = await import("./voice-conversation")
  const listening = renderToString(() => <VoiceConversationPanel provider="Gemini Live" voice="Kore" state={{ kind: "live", muted: false, playing: false, thinking: false }} onMute={() => {}} onInterrupt={() => {}} onStart={() => {}} onEnd={() => {}} onChooseVoice={() => {}} onUseText={() => {}} />)
  expect(listening).toContain("Listening…")
  expect(listening).toContain("Gemini Live · Kore")
  expect(listening).toContain("Mute")
  expect(listening).toContain("End")
  expect(listening).toContain("Use text")
  expect(listening).toContain('data-motion="moving"')
  const speaking = renderToString(() => <VoiceConversationPanel provider="Gemini Live" voice="Kore" state={{ kind: "live", muted: false, playing: true, thinking: false }} onMute={() => {}} onInterrupt={() => {}} onStart={() => {}} onEnd={() => {}} onChooseVoice={() => {}} onUseText={() => {}} />)
  expect(speaking).toContain("Speaking…")
  expect(speaking).toContain("Interrupt")
  const muted = renderToString(() => <VoiceConversationPanel provider="Gemini Live" voice="Kore" state={{ kind: "live", muted: true, playing: false, thinking: false }} onMute={() => {}} onInterrupt={() => {}} onStart={() => {}} onEnd={() => {}} onChooseVoice={() => {}} onUseText={() => {}} />)
  expect(muted).toContain("Muted")
  expect(muted).toContain("Unmute")
  expect(muted).toContain('data-motion="still"')
  const failed = renderToString(() => <VoiceConversationPanel provider="Gemini Live" voice="Kore" state={{ kind: "error", message: "Voice route disconnected" }} onMute={() => {}} onInterrupt={() => {}} onStart={() => {}} onEnd={() => {}} onChooseVoice={() => {}} onUseText={() => {}} />)
  expect(failed).toContain("Voice route disconnected")
  expect(failed).toContain("Use text")
  expect(failed).toContain("Start")
  const mutedPlaying = renderToString(() => <VoiceConversationPanel provider="Gemini Live" voice="Kore" state={{ kind: "live", muted: true, playing: true, thinking: false }} onMute={() => {}} onInterrupt={() => {}} onStart={() => {}} onEnd={() => {}} onChooseVoice={() => {}} onUseText={() => {}} />)
  expect(mutedPlaying).toContain("Playing reply · Muted")
  expect(mutedPlaying).toContain("Unmute")
  expect(mutedPlaying).toContain("Interrupt")
  expect(mutedPlaying).toContain('data-motion="moving"')
})

test("voice errors distinguish service busy, profile failure and blocked audio output", async () => {
  const audition = await import("../voice-audition")
  expect(audition.classifyAuditionError("Voice is busy. Wait briefly, then start again.")).toBe("busy")
  expect(audition.classifyAuditionError("audio-busy")).toBe("busy")
  expect(audition.classifyAuditionError("voice.google.profile is not set.")).toBe("profile")
  expect(audition.classifyAuditionError("This sound could not play. Check that audio is allowed in this browser.")).toBe("output")
  expect(audition.classifyAuditionError("Unexpected disconnect")).toBe("other")
})

test("opening the panel with initialTab=persona shows Persona choices without modifying saved preferences", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const before = preference.voicePreferences()
  const html = renderToString(() => module.VoiceAudioPanel({ initialTab: "persona", onClose: () => undefined, onSaved: () => undefined }))
  expect(html).toContain('data-tab="persona"')
  expect(html).toContain("Choose how YCoding replies.")
  expect(html).toContain('aria-label="Preview Guide"')
  expect(html).toContain('aria-label="Use Guide"')
  expect(preference.voicePreferences()).toEqual(before)
})

test("56: sessionless audio-only preview route hook can be registered independently of an open session", async () => {
  const preference = await import("../voice-preference")
  const route = { sessionID: "__preview__", start: () => Promise.reject(new Error("no call expected")) }
  expect(preference.voicePreviewRoute()).toBeUndefined()
  expect(preference.voiceSessionlessPreviewRoute()).toBeUndefined()
  expect(preference.SESSIONLESS_PREVIEW_ID).toBe("__preview__")
  preference.setVoiceSessionlessPreviewRoute(route)
  try {
    expect(preference.voiceSessionlessPreviewRoute()).toBe(route)
  } finally {
    preference.setVoiceSessionlessPreviewRoute(undefined)
  }
  expect(preference.voiceSessionlessPreviewRoute()).toBeUndefined()
})

test("56: cloudPreviewDisclosure names provider, account profile, billing, and no session/mic/screen sent", async () => {
  const module = await import("./voice-audio-settings")
  const text = module.cloudPreviewDisclosure("openaiRealtime", "work-openai")
  expect(text).toContain("OpenAI Realtime")
  expect(text).toContain("OpenAI")
  expect(text).toContain("work-openai")
  expect(text).toContain("billed")
  expect(text).toContain("No Session content, screen or microphone is sent")
  const google = module.cloudPreviewDisclosure("geminiLive")
  expect(google).toContain("Gemini Live")
  expect(google).toContain("Google")
})

test("56: cloud preview disclosure key invalidates consent when machine, provider, or profile changes", async () => {
  const preference = await import("../voice-preference")
  const keyA = preference.cloudPreviewDisclosureKey("dev_1", "openaiRealtime", "work")
  const keyOtherDevice = preference.cloudPreviewDisclosureKey("dev_2", "openaiRealtime", "work")
  const keyOtherProvider = preference.cloudPreviewDisclosureKey("dev_1", "geminiLive", "work")
  const keyOtherProfile = preference.cloudPreviewDisclosureKey("dev_1", "openaiRealtime", "personal")
  expect(keyA).toBeDefined()
  expect(keyA).not.toBe(keyOtherDevice)
  expect(keyA).not.toBe(keyOtherProvider)
  expect(keyA).not.toBe(keyOtherProfile)
  expect(preference.cloudPreviewDisclosureKey(undefined, "openaiRealtime", "work")).toBeUndefined()
})

test("cloudPreviewIssue rejects unready or provider-mismatched runtimes and allows matching ready provider", async () => {
  const module = await import("./voice-audio-settings")
  expect(module.cloudPreviewIssue("openaiRealtime", undefined)).toContain("Checking this machine's voice setup")
  expect(module.cloudPreviewIssue("geminiLive", {
    ready: false,
    enabled: false,
    configured: false,
    provider: "google",
    choice: "geminiLive",
    setupIssue: "Voice is off. Set voice.enable to true.",
  })).toBe("Voice is off. Set voice.enable to true.")
  expect(module.cloudPreviewIssue("geminiLive", {
    ready: true,
    enabled: true,
    configured: true,
    provider: "openai",
    choice: "openaiRealtime",
    profile: "work-openai",
  })).toContain("configured for OpenAI Realtime")
  expect(module.cloudPreviewIssue("openaiRealtime", {
    ready: true,
    enabled: true,
    configured: true,
    provider: "openai",
    choice: "openaiRealtime",
    profile: "work-openai",
  })).toBeUndefined()
})

test("an empty directory keeps the machine's setup instructions separate from the unavailable browser preference", async () => {
  const module = await import("./voice-audio-settings")
  const setupIssue = "Voice is off. Set voice.enable to true and voice.openai.profile to an API-key profile in ycoding.json."
  const off = { ready: false, enabled: false, configured: false, choice: "openaiRealtime", provider: "openai", setupIssue } as const
  expect(module.cloudPreviewIssue("geminiLive", { ...off, voiceRoutes: { choices: [] } })).toBe(setupIssue)
  expect(module.cloudPreviewIssue("geminiLive", off)).toContain("voice.google.profile")
})

test("createVoicePreviewEngine honors injected readiness and refuses provider mismatch before calling startVoice", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  let calls = 0
  preference.setVoiceSessionlessPreviewRoute({
    sessionID: "__preview__",
    start: async () => {
      calls += 1
      throw new Error("should not call startVoice")
    },
  })
  preference.setVoiceReadiness(undefined)
  try {
    const engine = module.createVoicePreviewEngine(() => ({
      ready: true,
      enabled: true,
      configured: true,
      provider: "openai",
      choice: "openaiRealtime",
      profile: "work-openai",
    }))
    expect(() => engine.start({
      key: "voice:geminiLive:Puck",
      route: "geminiLive",
      text: "Sample",
      voice: "Puck",
      persona: "direct",
      locale: "en-US",
      speed: 100,
    }, {
      position: () => {},
      ended: () => {},
      interrupted: () => {},
      failed: () => {},
    })).toThrow("configured for OpenAI Realtime")
    expect(calls).toBe(0)
  } finally {
    preference.setVoiceSessionlessPreviewRoute(undefined)
  }
})

test("VoiceAudioPanel never blocks Sounds tab local cue previews when cloud voice is off and targets clicked row id", async () => {
  const { createRoot, createSignal } = await import("solid-js")
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const html = renderToString(() => module.VoiceAudioPanel({
    initialTab: "sounds",
    readiness: { ready: false, enabled: false, configured: false, setupIssue: "Voice is off." },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(html).not.toContain('role="alert"')
  expect(html).not.toContain('aria-disabled="true"')

  const started: import("../voice-audition").AuditionRequest[] = []
  let stops = 0
  const engine: import("../voice-audition").AuditionEngine = {
    start(request, events) {
      started.push(request)
      if (request.route === "cue") events.position(0.25, 0.8)
      else events.position(0.1, 2.5)
      return { stop: () => { stops += 1 } }
    },
  }
  const offReadiness: import("../voice-preference").VoiceReadiness = { ready: false, enabled: false, configured: false, setupIssue: "Voice is off." }
  const googleReadiness: import("../voice-preference").VoiceReadiness = { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio-google" }

  await createRoot(async (dispose) => {
    try {
      const [draft, setDraft] = createSignal<import("../voice-preference").VoicePreferences>({ ...preference.defaultVoicePreferences, cue: "off" })
      const [readiness, setReadiness] = createSignal<import("../voice-preference").VoiceReadiness | undefined>(offReadiness)
      const [moment] = createSignal<import("../voice-audition").CueMoment>("listen")
      const controller = module.createVoicePreviewController({ draft, readiness, moment, isCueMode: () => false, engine })

      controller.previewCueRow("felt")
      controller.previewCueRow("glass", "done")
      controller.listen("other:cue", { key: "other:cue", route: "cue", cue: "felt", moment: "listen" })
      expect(started).toHaveLength(0)

      setDraft({ ...preference.defaultVoicePreferences, cue: "glass" })
      controller.previewCueRow("felt")
      expect(started.at(-1)).toEqual({ key: "cue:felt:listen", route: "cue", cue: "felt", moment: "listen" })
      expect(draft().cue).toBe("glass")
      expect(controller.audition().kind).toBe("playing")
      controller.previewCueRow("felt")
      expect(controller.audition().kind).toBe("idle")
      expect(stops).toBeGreaterThanOrEqual(1)

      controller.previewCueRow("off")
      expect(started).toHaveLength(1)

      setReadiness(googleReadiness)
      preference.setVoiceConnection({ key: "dev_1", machine: "Studio Mac" })
      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })

      controller.previewVoiceRow("Puck")
      expect(started).toHaveLength(1)
      expect(draft().voices.geminiLive).toBe("Kore")
      expect(controller.pendingDisclosure()?.request).toMatchObject({ key: "voice:geminiLive:Puck", route: "geminiLive", voice: "Puck", profile: "studio-google" })

      controller.allowCloudPreview()
      expect(started.at(-1)).toMatchObject({ key: "voice:geminiLive:Puck", route: "geminiLive", voice: "Puck", profile: "studio-google" })
      expect(draft().voices.geminiLive).toBe("Kore")

      controller.previewVoiceRow("Puck")
      expect(controller.audition().kind).toBe("idle")

      controller.previewPersonaRow("coach")
      expect(started.at(-1)).toMatchObject({
        key: "persona:coach:geminiLive:Kore",
        route: "geminiLive",
        voice: "Kore",
        persona: "coach",
        text: preference.sampleLine("coach", "en"),
        profile: "studio-google",
      })
      setDraft((current) => current)
    } finally {
      dispose()
      preference.setVoiceConnection(undefined)
      preference.setVoiceSessionlessPreviewRoute(undefined)
      preference.setVoiceBusy(false)
    }
  })
})

test("createVoicePreviewController enforces provider identity at save, persists clamped selection, and uses one save key", async () => {
  const { createRoot, createSignal } = await import("solid-js")
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const stored = new Map<string, string>()
  const storage = {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => { stored.set(key, value) },
    removeItem: (key: string) => { stored.delete(key) },
  }
  const started: import("../voice-audition").AuditionRequest[] = []
  let stops = 0
  let tick = 100
  const engine: import("../voice-audition").AuditionEngine = {
    start(request, events) {
      started.push(request)
      events.position(0.2, 1.5)
      return { stop: () => { stops += 1 } }
    },
  }
  const googleReadiness: import("../voice-preference").VoiceReadiness = { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "google-key" }
  const openaiReadiness: import("../voice-preference").VoiceReadiness = { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "openai-key" }

  await createRoot(async (dispose) => {
    try {
      const [draft, setDraft] = createSignal<import("../voice-preference").VoicePreferences>({ ...preference.defaultVoicePreferences, source: "geminiLive", chat: "geminiLive", provider: "geminiLive" })
      const [readiness, setReadiness] = createSignal<import("../voice-preference").VoiceReadiness | undefined>(googleReadiness)
      const [moment] = createSignal<import("../voice-audition").CueMoment>("listen")
      preference.setVoiceConnection({ key: "dev_2", machine: "Work Mac" })
      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })

      const controller = module.createVoicePreviewController({
        draft,
        readiness,
        moment,
        isCueMode: () => false,
        engine,
        now: () => ++tick,
      })

      controller.previewVoiceRow("Puck")
      controller.allowCloudPreview()
      expect(started.at(-1)).toMatchObject({ route: "geminiLive", voice: "Puck", profile: "google-key" })

      setReadiness(openaiReadiness)
      const persist = (saved: import("../voice-preference").VoicePreferences) => preference.saveVoicePreferences(storage, saved)
      const mismatched = controller.save(persist, true, "save")
      expect(mismatched.saved.source).toBe("openaiRealtime")
      expect(mismatched.saved.chat).toBe("openaiRealtime")
      expect(mismatched.saved.provider).toBe("openaiRealtime")
      expect(mismatched.allowedCloud).toBe(false)
      expect(mismatched.played).toBe(false)
      expect(JSON.parse(stored.get("ycoding.voice.v2")!)).toMatchObject({ source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" })
      expect(stored.get("ycoding.voice.provider")).toBe("openaiRealtime")
      expect(started).toHaveLength(1)

      setDraft(mismatched.saved)
      controller.previewVoiceRow("vesper")
      expect(controller.pendingDisclosure()?.provider).toBe("openaiRealtime")
      controller.allowCloudPreview()
      expect(started).toHaveLength(2)

      const countBefore = started.length
      const matched = controller.save(persist, true, "save")
      expect(matched.played).toBe(true)
      expect(matched.key).toBeDefined()
      expect(started).toHaveLength(countBefore + 1)
      expect(started.at(-1)?.key).toBe(matched.key)
      expect(controller.playingKey()).toBe(matched.key)
      expect(started.at(-1)).toMatchObject({ route: "openaiRealtime", voice: "vesper", profile: "openai-key" })

      preference.setVoiceBusy(true)
      const busySave = controller.save(persist, true, "save")
      expect(busySave.played).toBe(false)
      expect(stops).toBeGreaterThan(0)
      preference.setVoiceBusy(false)

      preference.setVoiceSessionlessPreviewRoute(undefined)
      const disconnected = controller.save(persist, true, "save")
      expect(disconnected.played).toBe(false)

      setReadiness({ ready: false, enabled: false, configured: false, setupIssue: "Voice is off." })
      setDraft({ ...preference.defaultVoicePreferences, source: "device", chat: "device", voices: { ...preference.defaultVoicePreferences.voices, device: "dev-voice-1" } })
      const localSave = controller.save(persist, true, "save")
      expect(localSave.played).toBe(true)
      expect(started.at(-1)).toMatchObject({ key: localSave.key, route: "device", voice: "dev-voice-1" })
    } finally {
      dispose()
      preference.setVoiceConnection(undefined)
      preference.setVoiceSessionlessPreviewRoute(undefined)
      preference.setVoiceBusy(false)
    }
  })
})

test("createVoicePreviewController scopes Retry strictly to active mode/source/readiness/route and clears stale errors", async () => {
  const { createRoot, createSignal } = await import("solid-js")
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  let failNext = true
  const started: import("../voice-audition").AuditionRequest[] = []
  const engine: import("../voice-audition").AuditionEngine = {
    start(request, events) {
      started.push(request)
      if (failNext) {
        events.failed("Voice is busy. Wait briefly, then start again.")
        return { stop: () => undefined }
      }
      events.position(0.2, 1.0)
      return { stop: () => undefined }
    },
  }
  const openaiReadiness: import("../voice-preference").VoiceReadiness = {
    ready: true,
    enabled: true,
    configured: true,
    provider: "openai",
    choice: "openaiRealtime",
    profile: "work-openai",
  }

  await createRoot(async (dispose) => {
    try {
      const [draft, setDraft] = createSignal<import("../voice-preference").VoicePreferences>({
        ...preference.defaultVoicePreferences,
        cue: "glass",
      })
      const [readiness, setReadiness] = createSignal<import("../voice-preference").VoiceReadiness | undefined>(openaiReadiness)
      const [moment] = createSignal<import("../voice-audition").CueMoment>("listen")
      const [cueMode, setCueMode] = createSignal(true)
      const controller = module.createVoicePreviewController({
        draft,
        readiness,
        moment,
        isCueMode: cueMode,
        onCueMode: setCueMode,
        engine,
      })

      setDraft({ ...preference.defaultVoicePreferences, source: "geminiLive", chat: "geminiLive", provider: "geminiLive", cue: "glass" })
      controller.previewCueRow("glass", "listen")
      expect(controller.audition().kind).toBe("error")
      expect(controller.canRetry()).toBe(true)

      controller.previewVoiceRow("Puck")
      expect(cueMode()).toBe(false)
      expect(controller.audition()).toMatchObject({ kind: "error" })
      expect(controller.canRetry()).toBe(false)

      setDraft({ ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime", cue: "glass" })
      preference.setVoiceConnection({ key: "dev_9", machine: "Studio Mac" })
      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })
      controller.previewVoiceRow("vesper")
      controller.allowCloudPreview()
      expect(controller.audition().kind).toBe("error")
      expect(controller.canRetry()).toBe(true)

      preference.setVoiceBusy(true)
      expect(controller.canRetry()).toBe(false)
      preference.setVoiceBusy(false)

      preference.setVoiceSessionlessPreviewRoute(undefined)
      expect(controller.canRetry()).toBe(false)

      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })
      failNext = false
      controller.previewVoiceRow("vesper")
      expect(controller.audition().kind).toBe("playing")

      controller.resetVisuals()
      setDraft({ ...preference.defaultVoicePreferences, source: "device", chat: "device", voices: { ...preference.defaultVoicePreferences.voices, device: "" } })
      controller.previewVoiceRow("")
      expect(controller.audition().kind).toBe("error")
      expect(controller.canRetry()).toBe(false)

      setReadiness({ ready: false, enabled: false, configured: false, setupIssue: "Voice is off." })
      controller.clearError()
      expect(controller.audition().kind).toBe("idle")
      expect(controller.lastRequest()).toBeUndefined()
      expect(started.at(-1)?.route).toBe("openaiRealtime")
    } finally {
      dispose()
      preference.setVoiceConnection(undefined)
      preference.setVoiceSessionlessPreviewRoute(undefined)
      preference.setVoiceBusy(false)
    }
  })
})

test("VoiceAudioPanel reports honest provider-dependent status, row aria-disabled, empty device state, Save label, and disconnected footer", async () => {
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const issue = "Voice is off. Set voice.enable to true in ycoding.json."

  const offHtml = renderToString(() => module.VoiceAudioPanel({
    initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" },
    readiness: { ready: false, enabled: false, configured: false, setupIssue: issue },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(offHtml).toContain('role="status">Preview unavailable</span>')
  expect(offHtml).not.toContain('role="status">Ready</span>')
  expect(offHtml).toContain('data-preview-ready="false"')
  expect(offHtml).toContain(">Save</button>")
  expect(offHtml).toContain(`class="voice-lab__disc" aria-label="Preview vesper" aria-disabled="true"`)
  expect(offHtml).toContain("Voices play from a connected machine")
  expect(offHtml).not.toContain("Voices play from the connected machine")

  const checkingHtml = renderToString(() => module.VoiceAudioPanel({
    initial: preference.defaultVoicePreferences,
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(checkingHtml).toContain('role="status">Checking…</span>')
  expect(checkingHtml).toContain("Save &amp; try")

  const disconnectedReadyHtml = renderToString(() => module.VoiceAudioPanel({
    initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" },
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work" },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(disconnectedReadyHtml).toContain('role="status">Disconnected</span>')
  expect(disconnectedReadyHtml).not.toContain('role="status">Ready</span>')
  expect(disconnectedReadyHtml).toContain(">Save</button>")

  preference.setVoiceBusy(true)
  try {
    const busyHtml = renderToString(() => module.VoiceAudioPanel({
      initial: { ...preference.defaultVoicePreferences, source: "openaiRealtime", chat: "openaiRealtime", provider: "openaiRealtime" },
      readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work" },
      onClose: () => undefined,
      onSaved: () => undefined,
    }))
    expect(busyHtml).toContain('role="status">Voice chat active</span>')
    expect(busyHtml).toContain(">Save</button>")
  } finally {
    preference.setVoiceBusy(false)
  }

  const deviceEmptyHtml = renderToString(() => module.VoiceAudioPanel({
    initial: { ...preference.defaultVoicePreferences, source: "device", chat: "device", voices: { ...preference.defaultVoicePreferences.voices, device: "" } },
    readiness: { ready: false, enabled: false, configured: false, setupIssue: issue },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(deviceEmptyHtml).toContain("No local voices for this language are available in this browser.")
  expect(deviceEmptyHtml).toContain('role="status">No voice</span>')

  const soundsOffCloudHtml = renderToString(() => module.VoiceAudioPanel({
    initialTab: "sounds",
    readiness: { ready: false, enabled: false, configured: false, setupIssue: issue },
    onClose: () => undefined,
    onSaved: () => undefined,
  }))
  expect(soundsOffCloudHtml).toContain('role="status">Ready</span>')
})

test("formatVoiceDialogErrorNotice never emits a leading dot when prior notice is empty", async () => {
  const module = await import("./voice-audio-settings")
  expect(module.formatVoiceDialogErrorNotice("", "Audio output blocked")).toBe("Audio output blocked")
  expect(module.formatVoiceDialogErrorNotice("Saved in this browser", "Audio output blocked")).toBe("Saved in this browser · Audio output blocked")
})

test("createVoicePreviewController blocks stale profile and machine retries, cancels on connection change, and rejects mismatched profile overrides", async () => {
  const { createRoot, createSignal } = await import("solid-js")
  const module = await import("./voice-audio-settings")
  const preference = await import("../voice-preference")
  const started: import("../voice-audition").AuditionRequest[] = []
  let failNext = true
  const engine: import("../voice-audition").AuditionEngine = {
    start(request, events) {
      started.push(request)
      if (failNext) {
        events.failed("Voice is busy. Wait briefly, then start again.")
        return { stop: () => undefined }
      }
      events.position(0.25, 1.5)
      return { stop: () => undefined }
    },
  }
  const personal: import("../voice-preference").VoiceReadiness = {
    ready: true,
    enabled: true,
    configured: true,
    provider: "google",
    choice: "geminiLive",
    profile: "personal",
  }
  const studio: import("../voice-preference").VoiceReadiness = {
    ...personal,
    profile: "studio",
  }

  await createRoot(async (dispose) => {
    try {
      const [draft] = createSignal(preference.defaultVoicePreferences)
      const [readiness, setReadiness] = createSignal<import("../voice-preference").VoiceReadiness | undefined>(personal)
      const [moment] = createSignal<import("../voice-audition").CueMoment>("listen")
      const controller = module.createVoicePreviewController({
        draft,
        readiness,
        moment,
        isCueMode: () => false,
        engine,
      })

      preference.setVoiceConnection({ key: "dev_1", machine: "Mac A" })
      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })

      controller.previewVoiceRow("Puck")
      expect(controller.pendingDisclosure()?.profile).toBe("personal")
      controller.allowCloudPreview()
      expect(started).toHaveLength(1)
      expect(started[0]).toMatchObject({ route: "geminiLive", voice: "Puck", profile: "personal" })
      expect(controller.canRetry()).toBe(true)

      setReadiness(studio)
      expect(controller.canRetry()).toBe(false)
      controller.retry()
      expect(started).toHaveLength(1)

      controller.listen("voice:geminiLive:Puck", {
        key: "voice:geminiLive:Puck",
        route: "geminiLive",
        text: preference.sampleLine("direct", "en"),
        voice: "Puck",
        persona: "direct",
        locale: "en-US",
        speed: 100,
        profile: "personal",
      })
      expect(started).toHaveLength(1)
      expect(controller.audition().kind).toBe("error")

      failNext = false
      controller.previewVoiceRow("Charon")
      expect(controller.pendingDisclosure()?.profile).toBe("studio")
      controller.allowCloudPreview()
      expect(started).toHaveLength(2)
      expect(started[1]).toMatchObject({ route: "geminiLive", voice: "Charon", profile: "studio" })
      expect(controller.audition().kind).toBe("playing")

      preference.setVoiceConnection({ key: "dev_2", machine: "Mac B" })
      expect(controller.canRetry()).toBe(false)
      controller.retry()
      expect(started).toHaveLength(2)
    } finally {
      dispose()
      preference.setVoiceConnection(undefined)
      preference.setVoiceSessionlessPreviewRoute(undefined)
      preference.setVoiceBusy(false)
    }
  })
})

test("changing an advertised profile after disclosure cannot play or retry the previous account", async () => {
  const { createRoot, createSignal } = await import("solid-js")
  const preference = await import("../voice-preference")
  const settings = await import("./voice-audio-settings")
  const first = { provider: "google", label: "Studio", token: "a".repeat(64), model: "Live", selected: true } as const
  const second = { ...first, label: "Work", token: "b".repeat(64), selected: false }
  const started: import("../voice-audition").AuditionRequest[] = []
  createRoot((dispose) => {
    try {
      preference.setVoiceConnection({ machine: "Studio Mac", key: "device:1" })
      preference.setVoiceSessionlessPreviewRoute({ sessionID: "__preview__", start: async () => { throw new Error("unused") } })
      const [draft, setDraft] = createSignal({ ...preference.defaultVoicePreferences, routeToken: first.token })
      const readiness = () => ({ ready: true, enabled: true, configured: true, voiceRoutes: { choices: [first, second] } })
      const preview = settings.createVoicePreviewController({ draft, readiness, moment: () => "listen", isCueMode: () => false,
        engine: { start(request, events) { started.push(request); events.failed("Voice is busy"); return { stop: () => undefined } } },
      })
      preview.previewVoiceRow("Puck")
      expect(preview.pendingDisclosure()?.profile).toBe("Studio")
      setDraft({ ...draft(), routeToken: second.token })
      preview.allowCloudPreview()
      expect(started).toEqual([])
      preview.previewVoiceRow("Puck")
      expect(preview.pendingDisclosure()?.profile).toBe("Work")
      preview.allowCloudPreview()
      expect(started[0]).toMatchObject({ routeToken: second.token, voice: "Puck" })
      expect(started[0]).not.toHaveProperty("profile")
      setDraft({ ...draft(), routeToken: first.token })
      preview.retry()
      expect(started).toHaveLength(1)
    } finally {
      dispose()
      preference.setVoiceConnection(undefined)
      preference.setVoiceSessionlessPreviewRoute(undefined)
    }
  })
})
