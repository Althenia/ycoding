import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import type { InteractionView } from "../interaction-control"
import { InteractionControl } from "./interaction-control"

const generation = "cf3aa01e-85ca-42fd-af3a-dd706075cb34"
const view = (busy?: InteractionView["busy"]): InteractionView => ({
  status: { state: "active", platform: "macos", generation, label: "Window", control: "attended" }, revealed: false, busy,
})
const render = (current: InteractionView, voiceReadiness?: import("../voice-preference").VoiceReadiness) => renderToString(() => <InteractionControl view={current} voiceReadiness={voiceReadiness} inlinePreview={false} onReveal={() => {}} onStop={() => {}} onRefresh={() => {}} onSteer={async () => true} onPause={() => {}} onStopAction={() => {}} />)
const button = (html: string, label: string) => html.match(new RegExp(`<button[^>]*aria-label="${label}"[^>]*>`))?.[0] ?? ""

test("Pause, Stop action and Stop control stay actionable while a correction is sending", () => {
  const html = render(view("steer"))
  for (const label of ["Pause control", "Stop action", "Stop control"]) expect(button(html, label)).toContain('aria-disabled="false"')
  expect(button(html, "Send correction")).toContain('aria-busy="true"')
})

test("the interrupts are disabled only while another interrupt is in flight, and Stop control never is", () => {
  const html = render(view("pause"))
  expect(button(html, "Pause control")).toContain('aria-disabled="true"')
  expect(button(html, "Stop control")).toContain('aria-disabled="false"')
})

test("when shared voice config is not ready Live Control shows a visibly disabled Voice button with verbatim tooltip", () => {
  const issue = "voice.google.profile is not set. Add a Google API-key profile in Integrations, then set voice.google.profile in ycoding.json."
  const html = render(view(), { ready: false, enabled: true, configured: false, provider: "google", choice: "geminiLive", setupIssue: issue })
  const voice = button(html, "Voice disabled")
  expect(voice).toContain('aria-disabled="true"')
  expect(voice).toContain(`data-tooltip="${issue}"`)
  expect(button(html, "Pause control")).toContain('aria-disabled="false"')
  expect(button(html, "Stop control")).toContain('aria-disabled="false"')
})

test("Live Control voice stays disabled while readiness is unknown or unreadable and appears only once the machine reports it ready", () => {
  const unknown = button(render(view()), "Voice disabled")
  expect(unknown).toContain('aria-disabled="true"')
  expect(unknown).toContain("Checking this machine's voice setup")
  expect(button(render(view(), { ready: false, enabled: false, configured: false, setupIssue: "This machine's voice setup could not be read. Reconnect, then try again; voice and Live Control stay off." }), "Voice disabled")).toContain('aria-disabled="true"')
  expect(button(render(view(), { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio" }), "Voice disabled")).toBe("")
})
