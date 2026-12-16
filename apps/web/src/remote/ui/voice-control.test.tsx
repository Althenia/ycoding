import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"

test("a selected Session exposes named, separate voice controls without an armed provider", async () => {
  const control = await import("./voice-control").then((module) => module.VoiceControl, () => undefined)
  expect(control).toBeFunction()
  if (!control) throw new Error("Voice controls are not mounted")
  const html = renderToString(() => control({ sessionID: "ses_fixture", owner: "machine/1", start: () => Promise.reject(new Error("unexpected start during render")) }))
  expect(html).toContain('aria-controls="voice-')
  expect(html).toContain('aria-label="Voice chat"')
  expect(html).toContain("Choose a provider")
  expect(html).toContain("Gemini Live")
  expect(html).toContain("OpenAI Realtime")
  expect(html).toContain('data-tooltip="Voice chat"')
  expect(html).toContain(">Start voice chat<")
  expect(html).toContain(">Mute microphone<")
  expect(html).toContain(">Unmute microphone<")
  expect(html).toContain(">End voice chat<")
  expect(html).toContain("Interrupt playback")
  expect(html).not.toContain("Mute mic<")
  expect(html).not.toContain("Stop voice")
  expect(html).not.toContain("Interrupt the running step")
})
