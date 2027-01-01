import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import type { InteractionView } from "../interaction-control"
import { IdleControlPill, InteractionControl } from "./interaction-control"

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

test("floating Chrome pill shows a drag handle, shows mic when empty and Send when steering text is sending", () => {
  const chrome: InteractionView = {
    status: { state: "active", platform: "chrome", generation, label: "Selected Chrome tab", control: "attended" },
    revealed: false,
  }
  const idleHtml = render(chrome, { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio" })
  expect(idleHtml).toContain('class="interaction-pill__grip"')
  expect(idleHtml).toContain('aria-label="Try a spoken command"')
  expect(idleHtml).not.toContain('aria-label="Send correction"')
  const sendingHtml = render({ ...chrome, busy: "steer" }, { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio" })
  expect(sendingHtml).toContain('aria-label="Send correction"')
  expect(button(sendingHtml, "Send correction")).toContain('aria-busy="true"')
})

test("Mac access off renders the exact missing capability, Open Settings hook and Recheck access without replaying", async () => {
  const logic = await import("../interaction-control")
  const stopped: InteractionView = {
    status: { state: "stopped", platform: "macos", generation, reason: "permission", cleanup: "complete" },
    revealed: false,
  }
  const recovery = logic.macAccessRecovery(stopped.status, ["screenRecording"])
  expect(recovery).toMatchObject({ blocked: true, missing: ["screenRecording"] })
  expect(recovery?.label).toContain("Screen Recording")
  const html = renderToString(() => <InteractionControl view={stopped} missingCapabilities={["screenRecording"]} inlinePreview={false} onReveal={() => {}} onStop={() => {}} onRefresh={() => {}} onOpenSettings={() => {}} />)
  expect(html).toContain('data-blocked="true"')
  expect(html).toContain("Screen Recording")
  expect(html).toContain("Open Settings")
  expect(html).toContain("Recheck access")
  expect(html).toContain("not replayed")
})

test("resolveInteractionScreen opens drawing tools only for 1-based screens 33 and 43", async () => {
  const { resolveInteractionScreen } = await import("./interaction-control")
  expect(resolveInteractionScreen(33)).toBe("pen")
  expect(resolveInteractionScreen(43)).toBe("pen")
  expect(resolveInteractionScreen(31)).toBeUndefined()
  expect(resolveInteractionScreen(48)).toBeUndefined()
})

test("floating Chrome pill mic stays disabled with a clear reason when no voice session is connected and settings URLs are allowlisted", async () => {
  const { isAllowedSettingsUrl } = await import("./interaction-control")
  expect(isAllowedSettingsUrl("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")).toBe(true)
  expect(isAllowedSettingsUrl("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")).toBe(true)
  expect(isAllowedSettingsUrl("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")).toBe(true)
  expect(isAllowedSettingsUrl("x-apple.systempreferences:com.apple.preference.security")).toBe(true)
  expect(isAllowedSettingsUrl("https://evil.example/settings")).toBe(false)
  expect(isAllowedSettingsUrl("javascript:alert(1)")).toBe(false)
  const chrome: InteractionView = {
    status: { state: "active", platform: "chrome", generation, label: "Selected Chrome tab", control: "attended" },
    revealed: false,
  }
  const disconnected = render(chrome, { ready: true, enabled: true, configured: true, provider: "google", choice: "geminiLive", profile: "studio" })
  const mic = button(disconnected, "Try a spoken command")
  expect(mic).toContain('aria-disabled="true"')
  expect(mic).toContain("Connect to this Session to start voice chat.")
})

test("116: Manual takeover keeps the paused pill visible with You have control, last step, Resume and Stop", () => {
  const takeover: InteractionView = {
    status: {
      state: "paused",
      platform: "macos",
      generation,
      label: "VS Code",
      reason: "user_takeover",
      control: "attended",
      task: { intent: 3, step: "Opened Build Settings", outcome: "verified", pendingDecisions: 0 },
    },
    revealed: false,
  }
  const html = renderToString(() => <InteractionControl view={takeover} inlinePreview={false} onReveal={() => {}} onStop={() => {}} onResume={() => {}} onRefresh={() => {}} />)
  expect(html).toContain('data-takeover="true"')
  expect(html).toContain("You have control")
  expect(html).toContain("Opened Build Settings")
  expect(html).toContain("Resume")
  expect(html).toContain("Stop")
})

test("115: MacSetupPanel shows only selected feature capabilities with allowlisted Open Settings and Recheck", async () => {
  const { MacSetupPanel } = await import("./interaction-control-mac")
  const html = renderToString(() => <MacSetupPanel capabilities={{ accessibility: "granted", screenRecording: "missing", microphone: "missing" }} features={{ macControl: true, voice: false, chrome: false }} onRefresh={() => {}} onOpenSettings={() => {}} />)
  expect(html).toContain("Set up Live Control")
  expect(html).toContain("Accessibility")
  expect(html).toContain("Screen Recording")
  expect(html).not.toContain("Microphone")
  expect(html).toContain("Available")
  expect(html).toContain("Off")
  expect(html).toContain("Open Settings")
  expect(html).toContain('aria-label="Open Settings for Screen Recording"')
  expect(html).toContain("Recheck access")

  const noneHtml = renderToString(() => <MacSetupPanel capabilities={{}} features={{}} onRefresh={() => {}} />)
  expect(noneHtml).toContain("No extra device permissions are needed")
})

test("116: Manual takeover Resume and Stop reflect busy locks and screen recovery deduplicates missing capabilities", async () => {
  const logic = await import("../interaction-control")
  const stopped: InteractionView = {
    status: { state: "stopped", platform: "macos", generation, reason: "permission", cleanup: "complete" },
    revealed: false,
  }
  expect(logic.macAccessRecovery(stopped.status, ["screenRecording", "screenRecording", "  "])?.missing).toEqual(["screenRecording"])

  const takeoverBusy: InteractionView = {
    status: {
      state: "paused",
      platform: "macos",
      generation,
      label: "VS Code",
      reason: "user_takeover",
      control: "attended",
      task: { intent: 3, step: "Opened Build Settings", outcome: "verified", pendingDecisions: 0 },
    },
    revealed: false,
    busy: "resume",
  }
  const html = renderToString(() => <InteractionControl view={takeoverBusy} inlinePreview={false} onReveal={() => {}} onStop={() => {}} onResume={() => {}} onRefresh={() => {}} />)
  const takeoverBlock = html.match(/<div class="interaction-control__takeover"[\s\S]*?<\/div>/)?.[0] ?? ""
  expect(takeoverBlock).toContain('aria-disabled="true"')
  expect(takeoverBlock).toContain('aria-busy="true"')
  expect(takeoverBlock).toContain("Resuming…")
})

test("Mac takeover has one explicit recovery pair and revocation leaves only Stop usable", () => {
  const paused: InteractionView = {
    status: { state: "paused", platform: "macos", label: "Editor", generation, reason: "user_takeover", control: "attended" },
    revealed: false,
  }
  const show = (missing: string[]) => renderToString(() => <InteractionControl view={paused} inlinePreview={false} missingCapabilities={missing} onResume={() => {}} onReveal={() => {}} onStop={() => {}} onRefresh={() => {}} onSteer={async () => true} />)
  const available = show(["microphone", "extensionAttended"])
  expect(available.match(/class="interaction-control__button interaction-control__resume"/g)).toHaveLength(1)
  expect(available.match(/class="interaction-control__button interaction-control__stop"/g)).toHaveLength(1)
  expect(available).not.toContain("Last step")
  expect(button(available, "Resume interaction")).toContain('aria-disabled="false"')
  const revoked = show(["accessibility"])
  expect(button(revoked, "Resume interaction")).toContain('aria-disabled="true"')
  expect(button(revoked, "Stop control")).toContain('aria-disabled="false"')
  expect(revoked).not.toContain('aria-label="Send correction"')
  expect(revoked).toContain("Recheck access")
})

test("without a control grant the idle pill asks YCoding in this Session and offers no control action", () => {
  const html = renderToString(() => <IdleControlPill onSend={async () => true} receipt={() => "sent"} onClose={() => {}} />)
  expect(html).toContain('placeholder="Ask YCoding…"')
  expect(button(html, "Send to this Session")).toContain("disabled")
  expect(html).toContain('aria-label="Draw on this page"')
  expect(html).toContain('aria-label="Talk to YCoding"')
  expect(html).toContain('aria-label="Close Live Control"')
  expect(html).not.toContain("Stop control")
})

test("the idle pill names missing Mac access and offers Settings", () => {
  const html = renderToString(() => <IdleControlPill onSend={async () => true} receipt={() => "sent"} onClose={() => {}} missingCapabilities={["screenRecording"]} onOpenSettings={() => {}} />)
  expect(html).toContain("Mac access is off: Screen Recording")
  expect(html).toContain("Open Settings")
})
