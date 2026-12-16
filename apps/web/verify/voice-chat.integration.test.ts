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

const command = (page: Page, name: string) => page.evaluate(`Array.from(document.querySelectorAll('.voice-panel button')).find(button => button.textContent === ${JSON.stringify(name)}).click()`)
const select = (page: Page, provider: string) => page.evaluate(`document.querySelector('.voice-panel [data-provider="${provider}"]').click()`)
const activateFocusedButton = (page: Page) => page.pressKey("Enter", "Enter", 13, "\r")

for (const scene of [{ width: 1440, theme: "dark", provider: "geminiLive" }, { width: 390, theme: "light", provider: "openaiRealtime" }]) {
  test(`voice uses synthetic audio, recovers from permission denial, and preserves the draft at ${scene.width}px`, async () => {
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
      await page.navigate(new URL(`/verify/remote.html?scenario=reading-room-${scene.width}&theme=${scene.theme}&voiceFixture`, origin).href)
      await waitFor(page, `!!document.querySelector('.composer__voice') && !!document.querySelector('.composer__input:not(:disabled)')`)
      if (scene.width < 768) await page.evaluate(`document.documentElement.style.fontSize = '112.5%'`)
      expect(await page.evaluate(`syntheticMic.requests`)).toBe(0)
      await page.evaluate(`(() => { const input = document.querySelector('.composer__input'); input.value = 'Unsent draft'; input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
      await page.evaluate(`document.querySelector('.composer__voice').focus()`)
      const draft = () => page.evaluate(`(() => { const input = document.querySelector('.composer__input'); const b = input.getBoundingClientRect(); return [input.value, b.x, b.y, b.width, b.height] })()`)
      const before = await draft()
      await activateFocusedButton(page)
      await waitFor(page, `document.querySelector('.voice-panel').matches(':popover-open')`)
      expect(await page.evaluate(`syntheticMic.requests`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('.voice-panel [data-provider][aria-pressed="true"]') === null`)).toBe(true)
      expect(await draft()).toEqual(before)
      await select(page, scene.provider)
      expect(await page.evaluate(`syntheticMic.requests`)).toBe(0)
      await command(page, "Start voice chat")
      await waitFor(page, `document.querySelector('.voice-panel__status').textContent.includes('permission was denied')`)
      expect(await page.evaluate(`syntheticMic.requests`)).toBe(1)
      expect(await page.evaluate(`voiceFixture.report().starts.length`)).toBe(0)
      await page.evaluate(`syntheticMic.deny = false`)
      await page.evaluate(`Array.from(document.querySelectorAll('.voice-panel button')).find(button => button.textContent === 'Start voice chat').focus()`)
      await activateFocusedButton(page)
      await waitFor(page, `voiceFixture.report().nonzero && document.querySelector('.voice-panel__status').textContent === 'Listening'`)
      expect(await page.evaluate(`syntheticMic.requests`)).toBe(2)
      expect(await page.evaluate(`voiceFixture.report().starts.map(start => [start.sessionID, start.provider])`)).toEqual([["ses_fixture", scene.provider]])
      await command(page, "Mute microphone")
      expect(await page.evaluate(`document.querySelector('.voice-panel__status').textContent`)).toBe("Microphone muted")
      await page.evaluate(`voiceFixture.play()`)
      await waitFor(page, `document.querySelector('.voice-panel__status').textContent.includes('Playing reply')`)
      await command(page, "Interrupt playback")
      const report = await page.evaluate(`voiceFixture.report()`, decodeRecord)
      expect(report.actions).toMatchObject([["mute", true], ["interrupt", "fixture_reply", expect.any(Number)]])
      await command(page, "Unmute microphone")
      expect(await page.evaluate(`document.querySelector('.voice-panel__status').textContent`)).not.toBe("Microphone muted")
      await command(page, "End voice chat")
      await waitFor(page, `document.querySelector('.composer__voice').dataset.voice === 'idle'`)
      expect(await page.evaluate(`syntheticMic.track.readyState`)).toBe("ended")
      expect(await page.evaluate(`voiceFixture.report().actions.filter(([action]) => action === 'stop').length`)).toBe(1)
      await command(page, "Start voice chat")
      await waitFor(page, `voiceFixture.report().starts.length === 2 && document.querySelector('.voice-panel__status').textContent === 'Listening'`)
      expect(await page.evaluate(`(() => { const b=document.querySelector('.voice-panel').getBoundingClientRect(); return b.left>=0 && b.top>=0 && b.right<=innerWidth && b.bottom<=innerHeight && document.documentElement.scrollWidth<=innerWidth })()`)).toBe(true)
      const captureDir = process.env.YCODING_VOICE_CAPTURE_DIR
      if (captureDir) await Bun.write(`${captureDir}/voice-${scene.width}-${scene.theme}.png`, Buffer.from(await page.screenshot(), "base64"))
      const audit = process.env.YCODING_DAEDELUS_RENDER_AUDIT
      if (audit) {
        const evidence = await page.evaluate(await Bun.file(audit).text())
        if (captureDir) await Bun.write(`${captureDir}/voice-${scene.width}-${scene.theme}-audit.json`, JSON.stringify(evidence, null, 2))
      }
      await page.pressEscape()
      await waitFor(page, `!document.querySelector('.voice-panel').matches(':popover-open')`)
      expect(await page.evaluate(`document.activeElement === document.querySelector('.composer__voice')`)).toBe(true)
      expect(await draft()).toEqual(before)
      expect(await page.evaluate(`document.querySelector('.composer__input').value`)).toBe("Unsent draft")
      await page.evaluate(`(() => { const input=document.querySelector('.composer__input'); input.focus(); input.value='Draft stays editable'; input.dispatchEvent(new InputEvent('input', {bubbles:true})); })()`)
      expect(await page.evaluate(`document.activeElement.value`)).toBe("Draft stays editable")
      await page.evaluate(`syntheticMic.track.dispatchEvent(new Event('ended'))`)
      await waitFor(page, `document.querySelector('.composer__voice').dataset.voice === 'error'`)
      expect(await page.evaluate(`syntheticMic.track.readyState`)).toBe("ended")
      expect(await page.evaluate(`voiceFixture.report().actions.filter(([action]) => action === 'stop').length`)).toBe(2)
      await page.evaluate(`syntheticMic.context.close()`)
    } finally { await page.close() }
  }, 30_000)
}
