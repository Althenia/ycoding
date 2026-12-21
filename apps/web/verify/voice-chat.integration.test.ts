import { afterAll, beforeAll, expect, test } from "bun:test"
import { createServer, type ViteDevServer } from "vite"
import { decodeRecord, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
let server: ViteDevServer
let browser: Awaited<ReturnType<typeof launchBrowser>>
let origin: string

beforeAll(async () => {
  server = await createServer({ root: new URL("../", import.meta.url).pathname, server: { host: "127.0.0.1", port: 0 } })
  await server.listen()
  origin = server.resolvedUrls!.local[0]!
  browser = await launchBrowser(chrome, 1440, 1000)
}, 30_000)

afterAll(async () => { await browser?.close(); await server?.close() })

async function waitFor(page: Page, expression: string) {
  const end = performance.now() + 8_000
  while (performance.now() < end) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(40)
  }
  throw new Error(`Did not reach ${expression}`)
}

const mic = `document.querySelector('.composer__voice')`
const status = `(document.querySelector('.composer__voice-status')?.textContent ?? '')`
const press = (page: Page, label: string) => page.evaluate(`Array.from(document.querySelectorAll('.composer__actions button')).find(button => button.getAttribute('aria-label') === ${JSON.stringify(label)}).click()`)
const activateFocusedButton = (page: Page) => page.pressKey("Enter", "Enter", 13, "\r")
const providerLabels = { geminiLive: "Gemini Live", openaiRealtime: "OpenAI Realtime" } as const

for (const scene of [{ width: 1440, theme: "dark", provider: "geminiLive" }, { width: 390, theme: "light", provider: "openaiRealtime" }] as const) {
  test(`the microphone toggles voice with the provider saved in Settings and recovers from permission denial at ${scene.width}px`, async () => {
    const page = await browser.openPage()
    try {
      if (scene.width < 768) await page.setMobileViewport(scene.width, 844)
      await page.setReducedMotion(true)
      await page.injectOnNewDocument(`(() => {
        const fixture = window.syntheticMic = { requests: 0, deny: true };
        Object.defineProperty(navigator.mediaDevices, 'getUserMedia', { value: async (constraints) => {
          if (constraints.video !== false || !constraints.audio.echoCancellation || constraints.audio.channelCount !== 1) throw Error('unexpected device constraints');
          fixture.requests++;
          if (fixture.deny) throw new DOMException('synthetic denial', 'NotAllowedError');
          fixture.context = new AudioContext();
          const destination = fixture.context.createMediaStreamDestination();
          const generator = fixture.context.createOscillator();
          const volume = fixture.context.createGain();
          volume.gain.value = 0.008;
          generator.connect(volume).connect(destination); generator.start();
          await fixture.context.resume();
          fixture.track = destination.stream.getAudioTracks()[0];
          return destination.stream;
        }});
      })()`)
      const fixture = new URL(`/verify/remote.html?scenario=reading-room-${scene.width}&theme=${scene.theme}&voiceFixture&voiceProvider=${scene.provider === "geminiLive" ? "google" : "openai"}`, origin).href
      await page.navigate(fixture)
      await waitFor(page, `!!${mic} && !!document.querySelector('.composer__input:not(:disabled)')`)
      await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
      await waitFor(page, `!!document.querySelector('.overlay--sessions-sheet[open] .destinations a[data-destination="settings"]')`)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet[open] .destinations a[data-destination="settings"]').click()`)
      const settingsNav = `[...document.querySelectorAll('.preferences button')].find((button) => button.textContent.trim() === 'Voice & audio')`
      const opener = `document.querySelector('.voice-sec__link[aria-label="Open Choose a voice"]')`
      const dialog = `document.querySelector('dialog.voice-lab')?.open === true`
      const source = `document.querySelector('#voice-lab-source')`
      await waitFor(page, `!!${settingsNav}`)
      await page.evaluate(`${settingsNav}.click()`)
      await waitFor(page, `!!${opener}`)
      await page.evaluate(`${opener}.click()`)
      await waitFor(page, dialog)
      await page.evaluate(`(() => { const select = ${source}; select.value = ${JSON.stringify(scene.provider)}; select.dispatchEvent(new Event('change', { bubbles: true })) })()`)
      await waitFor(page, `${source}.value === ${JSON.stringify(scene.provider)} && !document.querySelector('.voice-lab__save').disabled`)
      await page.evaluate(`document.querySelector('.voice-lab__save').click()`)
      await waitFor(page, `document.querySelector('dialog.voice-lab') === null && (() => { const state = providerAuthState(); const expected = 'ycoding.voice.v2:' + JSON.stringify([state.owner?.id, state.activeDeviceID]); const raw = localStorage.getItem(expected); return state.activeDeviceID === 'dev_studio' && typeof state.owner?.id === 'string' && raw !== null && JSON.parse(raw).source === ${JSON.stringify(scene.provider)} })()`)
      expect(await page.evaluate(`(() => { const state = providerAuthState(); return { device: state.activeDeviceID, keys: Object.keys(localStorage).filter(key => key.startsWith('ycoding.voice.v2')) } })()`)).toEqual({
        device: "dev_studio",
        keys: [await page.evaluate(`'ycoding.voice.v2:' + JSON.stringify([providerAuthState().owner.id, 'dev_studio'])`)],
      })
      await waitFor(page, `(document.querySelector('.voice-sec [data-pid="lab"] small')?.textContent ?? '').includes(${JSON.stringify(providerLabels[scene.provider])})`)
      await page.evaluate(`${opener}.click()`)
      await waitFor(page, dialog)
      expect(await page.evaluate(`${source}.value`)).toBe(scene.provider)
      await page.evaluate(`document.querySelector('.voice-lab__close').click()`)
      await waitFor(page, `document.querySelector('dialog.voice-lab') === null`)

      await page.navigate(fixture)
      await waitFor(page, `!!${mic} && !!document.querySelector('.composer__input:not(:disabled)')`)
      if (scene.width < 768) await page.evaluate(`document.documentElement.style.fontSize = '112.5%'`)
      expect(await page.evaluate(`[${mic}.getAttribute('aria-label'), ${mic}.getAttribute('aria-pressed'), ${mic}.hasAttribute('popovertarget'), document.querySelector('[popover]:not(.composer-shortcuts):not(.quick-dock__fact)') === null, syntheticMic.requests]`)).toEqual(["Start voice chat", "false", false, true, 0])
      await page.evaluate(`(() => { const input = document.querySelector('.composer__input'); input.value = 'Unsent draft'; input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
      const draft = () => page.evaluate(`(() => { const input = document.querySelector('.composer__input'); const b = input.getBoundingClientRect(); return [input.value, b.x, b.width] })()`)
      const before = await draft()

      await page.evaluate(`${mic}.focus()`)
      await activateFocusedButton(page)
      await waitFor(page, `${status}.includes(${JSON.stringify(providerLabels[scene.provider])}) && ${status}.includes('Press the microphone again to start')`)
      expect(await page.evaluate(`[syntheticMic.requests, voiceFixture.report().starts.length]`)).toEqual([0, 0])
      await activateFocusedButton(page)
      await waitFor(page, `${mic}.dataset.voice === 'error' && ${status}.includes('permission was denied')`)
      expect(await page.evaluate(`[syntheticMic.requests, voiceFixture.report().starts.length, ${mic}.getAttribute('aria-label')]`)).toEqual([1, 0, "Start voice chat"])
      expect(await page.evaluate(`voiceFixture.report().checks.map(check => [check.sessionID, check.provider, check.profile, 'routeToken' in check])`)).toEqual([["ses_fixture", scene.provider, scene.provider === "openaiRealtime" ? "work" : "studio", false]])

      await page.evaluate(`syntheticMic.deny = false`)
      await page.evaluate(`${mic}.focus()`)
      await activateFocusedButton(page)
      await waitFor(page, `voiceFixture.report().nonzero && ${status} === 'Listening'`)
      expect(await page.evaluate(`[${mic}.getAttribute('aria-label'), ${mic}.getAttribute('aria-pressed'), syntheticMic.requests]`)).toEqual(["End voice chat", "true", 2])
      expect(await page.evaluate(`voiceFixture.report().starts.map(start => [start.sessionID, start.provider])`)).toEqual([["ses_fixture", scene.provider]])
      expect(await page.evaluate(`document.querySelector('.composer__actions [aria-label="Interrupt playback"]') === null`)).toBe(true)

      await press(page, "Mute microphone")
      await waitFor(page, `${status} === 'Microphone muted' && !!document.querySelector('.composer__actions [aria-label="Unmute microphone"][aria-pressed="true"]')`)
      await page.evaluate(`voiceFixture.play()`)
      await waitFor(page, `${status}.includes('Playing reply') && !!document.querySelector('.composer__actions [aria-label="Interrupt playback"]')`)
      await press(page, "Interrupt playback")
      const report = await page.evaluate(`voiceFixture.report()`, decodeRecord)
      expect(report.actions).toMatchObject([["mute", true], ["interrupt", "fixture_reply", expect.any(Number)]])
      await press(page, "Unmute microphone")
      await waitFor(page, `${status} !== 'Microphone muted' && !!document.querySelector('.composer__actions [aria-label="Mute microphone"][aria-pressed="false"]')`)

      await page.evaluate(`${mic}.click()`)
      await waitFor(page, `${mic}.dataset.voice === 'idle'`)
      expect(await page.evaluate(`[syntheticMic.track.readyState, voiceFixture.report().actions.filter(([action]) => action === 'stop').length, ${mic}.getAttribute('aria-label'), document.querySelector('.composer__voice-mute') === null, ${status}]`)).toEqual(["ended", 1, "Start voice chat", true, ""])
      expect(await draft()).toEqual(before)

      await page.evaluate(`${mic}.click()`)
      await waitFor(page, `voiceFixture.report().starts.length === 2 && ${status} === 'Listening'`)
      expect(await page.evaluate(`voiceFixture.report().starts.at(-1).provider`)).toBe(scene.provider)
      expect(await page.evaluate(`(() => { const start = (node) => node.getBoundingClientRect().left + parseFloat(getComputedStyle(node).paddingInlineStart); return Math.round(start(document.querySelector('.composer__voice-status')) - start(document.querySelector('.composer__input'))) })()`)).toBe(0)
      expect(await page.evaluate(`(() => { const actions = document.querySelector('.composer__actions').getBoundingClientRect(); const input = document.querySelector('.composer__input').getBoundingClientRect(); return actions.right <= innerWidth && input.width > 0 && document.documentElement.scrollWidth <= innerWidth })()`)).toBe(true)
      const captureDir = process.env.YCODING_VOICE_CAPTURE_DIR
      if (captureDir) await Bun.write(`${captureDir}/voice-${scene.width}-${scene.theme}.png`, Buffer.from(await page.screenshot(), "base64"))
      expect(await page.evaluate(`document.querySelector('.composer__input').value`)).toBe("Unsent draft")
      await page.evaluate(`syntheticMic.track.dispatchEvent(new Event('ended'))`)
      await waitFor(page, `${mic}.dataset.voice === 'error'`)
      expect(await page.evaluate(`[syntheticMic.track.readyState, voiceFixture.report().actions.filter(([action]) => action === 'stop').length]`)).toEqual(["ended", 2])
      await page.evaluate(`syntheticMic.context.close()`)
    } finally { await page.close() }
  }, 30_000)
}

test("a microphone that cannot start says why, opens nothing and never reaches the machine", async () => {
  const page = await browser.openPage()
  try {
    await page.setReducedMotion(true)
    await page.injectOnNewDocument(`(() => {
      localStorage.setItem('ycoding.remote.composer-collapsed', 'true');
      window.syntheticMic = { requests: 0 };
      Object.defineProperty(navigator.mediaDevices, 'getUserMedia', { value: async () => { window.syntheticMic.requests++; throw new DOMException('synthetic denial', 'NotAllowedError') } });
    })()`)
    await page.navigate(new URL(`/verify/remote.html?scenario=reading-room-1440&theme=dark&voiceFixture`, origin).href)
    await waitFor(page, `!!${mic}`)
    expect(await page.evaluate(`[${mic}.getAttribute('aria-disabled'), ${mic}.getAttribute('aria-description')]`)).toEqual(["true", "Connect to this Session to start voice chat."])
    await page.evaluate(`${mic}.click()`)
    await waitFor(page, `${status}.includes('no microphone was opened') && ${status}.includes('nothing was charged')`)
    expect(await page.evaluate(`[syntheticMic.requests, voiceFixture.report().checks.length, voiceFixture.report().starts.length, ${mic}.dataset.voice]`)).toEqual([0, 0, 0, "idle"])
  } finally { await page.close() }
}, 30_000)

for (const route of [{ provider: "geminiLive", serverProvider: "google", profile: "studio", label: "Gemini Live" }, { provider: "openaiRealtime", serverProvider: "openai", profile: "work", label: "OpenAI Realtime" }] as const) {
  test(`the configured ${route.label} profile the machine no longer has is refused with the typed unavailable message before any microphone or stream, then starts again once restored, ignoring legacy browser profiles`, async () => {
    const page = await browser.openPage()
    try {
      await page.setReducedMotion(true)
      await page.injectOnNewDocument(`(() => {
        localStorage.removeItem('ycoding.remote.composer-collapsed');
        localStorage.setItem('ycoding.voice.v2', JSON.stringify({ version: 2, source: ${JSON.stringify(route.provider)}, chat: ${JSON.stringify(route.provider)}, provider: ${JSON.stringify(route.provider)}, profiles: { ${route.provider}: "stale-browser-profile" } }));
        window.syntheticMic = { requests: 0 };
        Object.defineProperty(navigator.mediaDevices, 'getUserMedia', { value: async () => {
          syntheticMic.requests++;
          const context = new AudioContext();
          const destination = context.createMediaStreamDestination();
          const generator = context.createOscillator();
          generator.connect(destination); generator.start();
          await context.resume();
          syntheticMic.track = destination.stream.getAudioTracks()[0];
          return destination.stream;
        }});
      })()`)
      const fixture = new URL(`/verify/remote.html?scenario=reading-room-1440&theme=dark&voiceFixture&voiceProvider=${route.serverProvider}`, origin).href
      await page.navigate(fixture)
      await waitFor(page, `!!${mic} && ${mic}.getAttribute('aria-disabled') === 'false' && !!document.querySelector('.composer__input:not(:disabled)')`)
      await page.evaluate(`voiceFixture.runtimeLacks(${JSON.stringify(route.profile)}, true)`)
      const request = { sessionID: "ses_fixture", provider: route.provider, check: true, profile: route.profile, hasRouteToken: false }
      const checks = () => page.evaluate(`voiceFixture.report().checks.map(check => ({ sessionID: check.sessionID, provider: check.provider, check: check.check, profile: check.profile, hasRouteToken: 'routeToken' in check, hasEpoch: typeof check.clientEpoch === 'string' && check.clientEpoch.length > 0 }))`)
      const opened = () => page.evaluate(`[syntheticMic.requests, voiceFixture.report().starts.length]`)

      await page.evaluate(`${mic}.click()`)
      await waitFor(page, `${status}.includes('Press the microphone again to start') && ${status}.includes(${JSON.stringify(`API key profile “${route.profile}”`)})`)
      await page.evaluate(`${mic}.click()`)
      await waitFor(page, `${mic}.dataset.voice === 'error' && ${status}.includes('Voice is unavailable on this machine')`)
      expect(await checks()).toEqual([{ ...request, hasEpoch: true }])
      expect(await opened()).toEqual([0, 0])

      await page.evaluate(`${mic}.click()`)
      await waitFor(page, `voiceFixture.report().checks.length === 2 && ${mic}.dataset.voice === 'error'`)
      expect(await checks()).toEqual([{ ...request, hasEpoch: true }, { ...request, hasEpoch: true }])
      expect(await opened()).toEqual([0, 0])

      await page.evaluate(`voiceFixture.runtimeLacks(${JSON.stringify(route.profile)}, false)`)
      await page.evaluate(`${mic}.focus()`)
      await activateFocusedButton(page)
      await waitFor(page, `voiceFixture.report().starts.length === 1 && ${status} === 'Listening'`)
      expect(await checks()).toEqual([{ ...request, hasEpoch: true }, { ...request, hasEpoch: true }, { ...request, hasEpoch: true }])
      expect(await page.evaluate(`[syntheticMic.requests, voiceFixture.report().starts.map(start => [start.sessionID, start.provider])]`)).toEqual([1, [["ses_fixture", route.provider]]])
      await page.evaluate(`${mic}.click()`)
      await waitFor(page, `${mic}.dataset.voice === 'idle'`)
    } finally { await page.close() }
  }, 30_000)
}

const gates = [
  { mode: "hold", text: "Checking this machine's voice setup" },
  { mode: "fail", text: "voice setup could not be read" },
  { mode: "off", text: "Voice is off. Set voice.enable to true" },
  { mode: "unconfigured", text: "voice.google.profile is not set" },
] as const

for (const gate of gates) {
  test(`the microphone stays off with no cloud voice or microphone request while voice readiness is ${gate.mode}`, async () => {
    const page = await browser.openPage()
    try {
      await page.injectOnNewDocument(`window.syntheticMic = { requests: 0 }; Object.defineProperty(navigator.mediaDevices, 'getUserMedia', { value: async () => { syntheticMic.requests++; throw new DOMException('synthetic denial', 'NotAllowedError') } })`)
      await page.navigate(new URL(`/verify/remote.html?scenario=reading-room-1440&theme=dark&voiceFixture&voiceReadiness=${gate.mode}`, origin).href)
      await waitFor(page, `!!${mic} && !!document.querySelector('.composer__input:not(:disabled)')`)
      await waitFor(page, `(${mic}.getAttribute('aria-description') ?? '').includes(${JSON.stringify(gate.text)})`)
      expect(await page.evaluate(`${mic}.getAttribute('aria-disabled')`)).toBe("true")
      await page.evaluate(`${mic}.click()`)
      await waitFor(page, `${status}.includes(${JSON.stringify(gate.text)})`)
      await page.evaluate(`${mic}.click()`)
      await Bun.sleep(150)
      expect(await page.evaluate(`[syntheticMic.requests, voiceFixture.report().starts.length, ${mic}.dataset.voice]`)).toEqual([0, 0, "idle"])
    } finally { await page.close() }
  }, 30_000)
}

test("a new machine scope clears the previous voice readiness before its own answer and a streaming reply never asks again", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(new URL("/verify/remote.html?view=chat&theme=dark&voiceFixture", origin).href)
    await waitFor(page, `!!${mic} && !!document.querySelector('.composer__input:not(:disabled)')`)
    await waitFor(page, `${mic}.getAttribute('aria-disabled') === 'false' && (${mic}.getAttribute('aria-description') ?? '').includes('Gemini Live')`)
    expect(await page.evaluate(`providerAuthState().activeDeviceID`)).toBe("dev_studio")
    const reads = await page.evaluate(`remoteCapabilityReads()`) as number
    expect(reads).toBe(1)
    for (let delta = 0; delta < 20; delta++) await page.evaluate(`transcriptDelta('streamed ')`)
    await Bun.sleep(300)
    expect(await page.evaluate(`remoteCapabilityReads()`)).toBe(reads)
    await page.evaluate(`remoteVoiceReadiness('hold')`)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding:open-session', { detail: { type: 'ycoding:open-session', sessionID: 'ses_fixture', deviceID: 'dev_laptop' } }))`)
    await waitFor(page, `${mic}?.getAttribute('aria-disabled') === 'true' && (${mic}?.getAttribute('aria-description') ?? '').includes("Checking this machine's voice setup")`)
    expect(await page.evaluate(`(() => { const state = providerAuthState(); return { device: state.activeDeviceID, urlDevice: new URL(location.href).searchParams.get('device_id'), reads: remoteCapabilityReads() } })()`)).toEqual({
      device: "dev_laptop",
      urlDevice: "dev_laptop",
      reads: reads + 1,
    })
  } finally { await page.close() }
}, 30_000)
