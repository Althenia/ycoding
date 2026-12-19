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
