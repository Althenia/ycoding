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
  expect(html).toContain("Cloud voice chat through Gemini Live on the connected machine")
  expect(html).not.toContain("<select")
  expect(html).not.toContain("Choose a provider")
  expect(html).not.toContain("Mute microphone")
  expect(html).not.toContain("Interrupt playback")
})

test("the composer names the cloud route for narrow Web through its description and tooltip", async () => {
  const control = await import("./voice-control").then((module) => module.VoiceControl)
  const html = renderToString(() => control({ sessionID: "ses_fixture", owner: "machine/1", start: () => Promise.reject(new Error("unexpected start")) }))
  expect(html).toContain('aria-description="Cloud voice chat through Gemini Live')
  expect(html).toContain("Start voice chat · Cloud voice chat through Gemini Live")
})
