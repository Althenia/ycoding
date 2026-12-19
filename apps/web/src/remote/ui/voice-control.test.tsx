import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"

const ready = { ready: true, enabled: true, configured: true, provider: "google" as const, choice: "geminiLive" as const, profile: "studio" }

test("the composer microphone is one toggle with no provider choice or popover", async () => {
  const control = await import("./voice-control").then((module) => module.VoiceControl)
  const html = renderToString(() => control({ sessionID: "ses_fixture", owner: "machine/1", readiness: ready, start: () => Promise.reject(new Error("unexpected start during render")) }))
  expect(html).toContain('aria-label="Start voice chat"')
  expect(html).toContain('aria-pressed="false"')
  expect(html).not.toContain("popover")
  expect(html).not.toContain("aria-haspopup")
  expect(html).toContain("Cloud voice chat through Gemini Live on the connected machine")
  expect(html).not.toContain("<select")
  expect(html).not.toContain("Choose a provider")
  expect(html).not.toContain("Mute microphone")
  expect(html).not.toContain("Interrupt playback")
})

test("the composer names the cloud route for narrow Web through its description and tooltip", async () => {
  const control = await import("./voice-control").then((module) => module.VoiceControl)
  const html = renderToString(() => control({ sessionID: "ses_fixture", owner: "machine/1", readiness: ready, start: () => Promise.reject(new Error("unexpected start")) }))
  expect(html).toContain('aria-description="Cloud voice chat through Gemini Live')
  expect(html).toContain("Start voice chat · Cloud voice chat through Gemini Live")
})

test("the cloud disclosure names the provider, machine, profile and possible charge before any capture", async () => {
  const { defaultVoicePreferences, voiceChatPlan } = await import("../voice-preference")
  const plan = voiceChatPlan(defaultVoicePreferences, "Studio Mac", ready)
  if (plan.kind !== "cloud") throw new Error("expected a cloud plan")
  expect(plan.disclosure).toContain("Gemini Live")
  expect(plan.disclosure).toContain("Studio Mac")
  expect(plan.disclosure).toContain("studio")
  expect(plan.disclosure).toContain("charge")
})

async function chat(preferences: Parameters<typeof import("../voice-preference").voiceChatPlan>[0], runtime: "accepts" | "refuses" | "denies") {
  const { createVoiceSession } = await import("../voice-session")
  const { voiceChatPlan, voiceSelection } = await import("../voice-preference")
  const { VoiceStartError } = await import("@ycoding-ai/remote")
  const { checkRemoteVoice } = await import("../voice-remote")
  const checks: boolean[] = []
  const opened: string[] = []
  const microphone: string[] = []
  const start = (input: { readonly check?: boolean }) => {
    checks.push(input.check === true)
    if (runtime === "refuses") return Promise.reject(new VoiceStartError("unavailable"))
    if (runtime === "denies") return Promise.resolve({ conversationID: "voice_1", sendAudio: () => undefined, mute: () => undefined, interrupt: () => undefined, stop: () => undefined, [Symbol.asyncIterator]: async function* () { yield { type: "error" as const, error: "denied" as const } } })
    return Promise.resolve({ conversationID: "voice_1", sendAudio: () => undefined, mute: () => undefined, interrupt: () => undefined, stop: () => undefined, [Symbol.asyncIterator]: async function* () { yield { type: "end" as const } } })
  }
  const session = createVoiceSession({
    openAudio: () => { microphone.push("open"); return Promise.resolve({ close: () => undefined, setMuted: () => undefined, play: () => undefined, interrupt: () => undefined }) },
    openStream: (input) => { opened.push(input.provider); return Promise.reject(new Error("synthetic")) },
    onState: () => undefined,
    refuse: (provider, selection) => { const plan = voiceChatPlan(preferences, "Studio Mac", { ready: true, enabled: true, configured: true, provider: provider === "geminiLive" ? "google" : "openai", choice: provider, profile: provider === "geminiLive" ? "studio" : "work" }); return plan.kind === "cloud" ? checkRemoteVoice(start, { sessionID: "ses_1", provider, clientEpoch: "check_epoch", ...selection }) : plan.message },
  })
  const provider = preferences.chat === "device" ? preferences.provider : preferences.chat
  await session.start("ses_1", provider, voiceSelection(preferences, provider))
  return { opened, microphone, checks, state: session.state(), runtime }
}

test("a local-only choice opens no provider route and no microphone on either provider", async () => {
  const { defaultVoicePreferences } = await import("../voice-preference")
  for (const provider of ["geminiLive", "openaiRealtime"] as const) {
    const run = await chat({ ...defaultVoicePreferences, chat: "device", provider }, "accepts")
    expect(run.opened).toEqual([])
    expect(run.microphone).toEqual([])
    expect(run.checks).toEqual([])
    expect(run.state).toMatchObject({ kind: "error", message: expect.stringContaining("local only") })
  }
})

test("the configured route is checked by the runtime before the microphone for either provider, and a refused or silent runtime opens nothing", async () => {
  const { defaultVoicePreferences } = await import("../voice-preference")
  const gemini = defaultVoicePreferences
  const openai = { ...gemini, chat: "openaiRealtime" as const, provider: "openaiRealtime" as const }
  for (const [preferences, provider] of [[gemini, "geminiLive"], [openai, "openaiRealtime"]] as const) {
    const accepted = await chat(preferences, "accepts")
    expect(accepted.checks).toEqual([true])
    expect(accepted.microphone).toEqual(["open"])
    expect(accepted.opened).toEqual([provider])
    const refused = await chat(preferences, "refuses")
    expect(refused.checks).toEqual([true])
    expect(refused.microphone).toEqual([])
    expect(refused.opened).toEqual([])
    expect(refused.state).toMatchObject({ kind: "error", message: expect.stringContaining("unavailable") })
    const denied = await chat(preferences, "denies")
    expect(denied.checks).toEqual([true])
    expect(denied.microphone).toEqual([])
    expect(denied.opened).toEqual([])
    expect(denied.state).toMatchObject({ kind: "error", message: expect.stringContaining("did not allow") })
  }
})

test("the runtime check carries exactly the session, provider, epoch, selection and check flag, and a missing profile is refused by the runtime on both providers before any capture or stream, then recovers", async () => {
  const { createVoiceSession } = await import("../voice-session")
  const { defaultVoicePreferences, voiceSelection } = await import("../voice-preference")
  const { VoiceStartError } = await import("@ycoding-ai/remote")
  const { checkRemoteVoice } = await import("../voice-remote")
  for (const provider of ["geminiLive", "openaiRealtime"] as const) {
    let present = false
    const requests: unknown[] = []
    const microphone: string[] = []
    const streams: string[] = []
    const start = (input: object) => {
      requests.push(input)
      if (!present) return Promise.reject(new VoiceStartError("unavailable"))
      return Promise.resolve({ conversationID: "voice_1", sendAudio: () => undefined, mute: () => undefined, interrupt: () => undefined, stop: () => undefined, [Symbol.asyncIterator]: async function* () { yield { type: "end" as const } } })
    }
    const preferences = { ...defaultVoicePreferences, chat: provider, provider }
    const request = { sessionID: "ses_1", provider, clientEpoch: "check_epoch", voice: provider === "geminiLive" ? "Kore" : "vesper", persona: "direct", locale: "en-US", ...(provider === "openaiRealtime" ? { speedPercent: 100 } : {}), check: true }
    const session = createVoiceSession({
      openAudio: () => { microphone.push("open"); return Promise.resolve({ close: () => undefined, setMuted: () => undefined, play: () => undefined, interrupt: () => undefined }) },
      openStream: (input) => { streams.push(input.provider); return Promise.reject(new Error("synthetic")) },
      onState: () => undefined,
      refuse: (selected, selection) => checkRemoteVoice(start, { sessionID: "ses_1", provider: selected, clientEpoch: "check_epoch", ...selection }),
    })
    await session.start("ses_1", provider, voiceSelection(preferences, provider))
    expect(requests).toEqual([request])
    expect(microphone).toEqual([])
    expect(streams).toEqual([])
    expect(session.state()).toMatchObject({ kind: "error", message: expect.stringContaining("unavailable") })
    session.stop()
    present = true
    await session.start("ses_1", provider, voiceSelection(preferences, provider))
    expect(requests).toEqual([request, request])
    expect(microphone).toEqual(["open"])
    expect(streams).toEqual([provider])
  }
})

test("every start asks the runtime again, so a profile revoked after a good check is refused on the next start", async () => {
  const { createVoiceSession } = await import("../voice-session")
  const { defaultVoicePreferences, voiceSelection } = await import("../voice-preference")
  const { VoiceStartError } = await import("@ycoding-ai/remote")
  const { checkRemoteVoice } = await import("../voice-remote")
  let revoked = false
  let checks = 0
  const preferences = defaultVoicePreferences
  const session = createVoiceSession({
    openAudio: () => Promise.reject(new Error("synthetic")),
    openStream: () => Promise.reject(new Error("synthetic")),
    onState: () => undefined,
    refuse: (provider, selection) => checkRemoteVoice((input) => { checks++; return revoked ? Promise.reject(new VoiceStartError("unavailable")) : Promise.resolve({ conversationID: "v", sendAudio: () => undefined, mute: () => undefined, interrupt: () => undefined, stop: () => undefined, [Symbol.asyncIterator]: async function* () { yield { type: "end" as const } } }) }, { sessionID: "ses_1", provider, clientEpoch: "e", ...selection }),
  })
  await session.start("ses_1", "geminiLive", voiceSelection(preferences))
  expect(session.state()).toMatchObject({ kind: "error", message: expect.stringContaining("microphone") })
  session.stop()
  revoked = true
  await session.start("ses_1", "geminiLive", voiceSelection(preferences))
  expect(checks).toBe(2)
  expect(session.state()).toMatchObject({ kind: "error", message: expect.stringContaining("unavailable") })
})

test("until the machine reports voice readiness the mic is disabled and names the check, never a cloud route", async () => {
  const control = await import("./voice-control").then((module) => module.VoiceControl)
  const html = renderToString(() => control({ sessionID: "ses_fixture", owner: "machine/1", start: () => Promise.reject(new Error("unexpected start")) }))
  expect(html).toContain('aria-disabled="true"')
  expect(html).toContain("Checking this machine's voice setup")
  expect(html).not.toContain("Cloud voice chat through")
})

test("when voice readiness is disabled or missing profile the mic stays visible with aria-disabled and verbatim tooltip", async () => {
  const control = await import("./voice-control").then((module) => module.VoiceControl)
  const issue = "Voice is off. Set voice.enable to true and voice.openai.profile to an API-key profile in ycoding.json."
  const html = renderToString(() => control({
    sessionID: "ses_fixture",
    owner: "machine/1",
    readiness: { ready: false, enabled: false, configured: false, provider: "openai", choice: "openaiRealtime", setupIssue: issue },
    start: () => Promise.reject(new Error("unexpected start")),
  }))
  expect(html).toContain('class="composer__voice"')
  expect(html).toContain('aria-disabled="true"')
  expect(html).toContain(`data-tooltip="${issue}"`)
  expect(html).toContain(`aria-description="${issue}"`)
})

test("when voice readiness is ready the mic follows the server-configured provider", async () => {
  const control = await import("./voice-control").then((module) => module.VoiceControl)
  const html = renderToString(() => control({
    sessionID: "ses_fixture",
    owner: "machine/1",
    readiness: { ready: true, enabled: true, configured: true, provider: "openai", choice: "openaiRealtime", profile: "work-openai" },
    start: () => Promise.reject(new Error("unexpected start")),
  }))
  expect(html).toContain("Cloud voice chat through OpenAI Realtime")
  expect(html).not.toContain('aria-disabled="true"')
})

test("connected voice bridge stays unmounted after SSR render and refuses invocation safely", async () => {
  const { renderToString } = await import("solid-js/web")
  const module = await import("./voice-control")
  renderToString(() => module.VoiceControl({
    sessionID: "ses_ssr",
    owner: "machine/1",
    readiness: ready,
    start: () => Promise.reject(new Error("unexpected start")),
  }))
  expect(module.connectedVoiceAvailable()).toBe(false)
  expect(module.connectedVoiceBusy()).toBe(false)
  const unmounted = module.invokeConnectedVoice()
  expect(unmounted?.error).toBe(true)
  expect(unmounted?.text).toContain("Voice chat needs this Session open")
})

test("R04: same-provider profile change updates disclosure key and pins the disclosed profile on preflight and start", async () => {
  const { createVoiceDisclosureGate, defaultVoicePreferences, voiceChatPlan, voiceSelection } = await import("../voice-preference")
  const { checkRemoteVoice } = await import("../voice-remote")
  const gate = createVoiceDisclosureGate()
  const first = voiceChatPlan(defaultVoicePreferences, "Studio Mac", { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "personal" })
  const second = voiceChatPlan(defaultVoicePreferences, "Studio Mac", { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "work" })
  expect(first.kind).toBe("cloud")
  expect(second.kind).toBe("cloud")
  if (first.kind !== "cloud" || second.kind !== "cloud") return
  expect(first.profile).toBe("personal")
  expect(second.profile).toBe("work")
  expect(first.key).not.toBe(second.key)
  expect(gate.press(first.key)).toBe("disclose")
  expect(gate.press(first.key)).toBe("start")
  expect(gate.press(second.key)).toBe("disclose")
  const profiles: (string | undefined)[] = []
  await checkRemoteVoice(async (input) => {
    profiles.push(input.profile)
    return {
      conversationID: "voice_r04",
      sendAudio: () => undefined,
      mute: () => undefined,
      interrupt: () => undefined,
      stop: () => undefined,
      [Symbol.asyncIterator]: async function* () { yield { type: "end" as const } },
    }
  }, { sessionID: "ses_r04", provider: second.provider, clientEpoch: "e_r04", ...voiceSelection(defaultVoicePreferences, second.provider), profile: second.profile })
  expect(profiles).toEqual(["work"])
})

test("R04: disclosure gate resets on reconnect so the next press re-discloses even for the same provider and profile", async () => {
  const { createVoiceDisclosureGate, defaultVoicePreferences, voiceChatPlan } = await import("../voice-preference")
  const gate = createVoiceDisclosureGate()
  const plan = voiceChatPlan(defaultVoicePreferences, "Studio Mac", { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio-a" })
  expect(plan.kind).toBe("cloud")
  if (plan.kind !== "cloud") return
  expect(gate.press(plan.key)).toBe("disclose")
  expect(gate.press(plan.key)).toBe("start")
  gate.reset()
  expect(gate.press(plan.key)).toBe("disclose")
})
