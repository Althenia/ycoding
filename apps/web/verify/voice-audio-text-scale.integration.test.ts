import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createServer, type ViteDevServer } from "vite"
import { launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ViteDevServer
let origin: string
const profiles: string[] = []

beforeAll(async () => {
  server = await createServer({ root: new URL("../", import.meta.url).pathname, server: { host: "127.0.0.1", port: 0 } })
  await server.listen()
  origin = server.resolvedUrls!.local[0]!
  for (const page of ["/verify/voice-audio-fixture.html", "/verify/remote.html?voiceFixture"]) {
    const html = await fetch(new URL(page, origin)).then((response) => response.text())
    for (const match of html.matchAll(/<script[^>]*\ssrc="([^"]+)"/g)) await server.warmupRequest(new URL(match[1]!, new URL(page, origin)).pathname)
  }
  await server.waitForRequestsIdle()
}, 30_000)
afterAll(async () => { await server?.close(); for (const profile of profiles) rmSync(profile, { recursive: true, force: true }) })

async function largeTextBrowser(width: number, height: number) {
  const profile = mkdtempSync(join(tmpdir(), "ycoding-voice-text-"))
  profiles.push(profile)
  mkdirSync(join(profile, "Default"))
  writeFileSync(join(profile, "Default", "Preferences"), JSON.stringify({ webkit: { webprefs: { minimum_font_size: 24, minimum_logical_font_size: 24 } } }))
  return launchBrowser(chrome!, width, height, { profile })
}

async function waitFor(page: Page, expression: string) {
  const end = performance.now() + 8_000
  while (performance.now() < end) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(40)
  }
  throw new Error(`Did not reach ${expression}`)
}

const audit = `(() => {
  const dialog = document.querySelector('dialog.voice-lab')
  const frame = dialog.getBoundingClientRect()
  const hit = (element) => { const box = element.getBoundingClientRect(); const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2); return box.left >= -0.5 && box.right <= innerWidth + 0.5 && box.top >= -0.5 && box.bottom <= innerHeight + 0.5 && (top === element || element.contains(top) || top?.closest('label') !== null && top?.closest('label')?.control === element) }
  const wide = [...dialog.querySelectorAll('*')].filter((element) => { const box = element.getBoundingClientRect(); return box.width > 0 && (box.right > frame.right + 1 || box.left < frame.left - 1) }).map((element) => element.className || element.tagName)
  const overflow = [dialog, ...dialog.querySelectorAll('.voice-lab__scroll, .voice-lab__body, .voice-lab__foot, .voice-lab__hero')].filter((element) => element.scrollWidth > element.clientWidth + 1).map((element) => element.className || element.tagName)
  const unreachable = [...dialog.querySelectorAll('button:not([disabled]), select, input')].filter((element) => { element.scrollIntoView({ block: 'nearest' }); return !hit(element) }).map((element) => element.className || element.id || element.textContent)
  const foot = document.querySelector('.voice-lab__foot')
  const note = document.querySelector('.voice-lab__disclosure')
  foot.scrollTop = 0
  document.querySelector('.voice-lab__scroll').scrollTop = 0
  const save = document.querySelector('.voice-lab__save')
  note.scrollIntoView({ block: 'nearest' })
  const noteBox = note.getBoundingClientRect()
  const footBox = foot.getBoundingClientRect()
  const noteVisible = noteBox.left >= footBox.left - 1 && noteBox.right <= footBox.right + 1 && noteBox.top >= footBox.top - 1 && noteBox.bottom <= footBox.bottom + 1 || foot.scrollHeight > foot.clientHeight
  for (const element of dialog.querySelectorAll('.voice-lab__scroll, .voice-lab__body, .voice-lab__foot, .voice-lab__voices')) element.scrollTop = 0
  return {
    text: [getComputedStyle(document.querySelector('.voice-lab__caption')).fontSize, getComputedStyle(document.querySelector('.voice-lab__disclosure')).fontSize, getComputedStyle(document.querySelector('.voice-lab__save')).fontSize],
    ink: getComputedStyle(dialog).color,
    wide, overflow, unreachable,
    page: document.documentElement.scrollWidth - innerWidth,
    footShare: footBox.height / frame.height,
    disclosureWithinFooter: noteVisible,
    panel: [Math.round(frame.width), Math.round(frame.height)],
  }
})()`

type Audit = { text: string[]; ink: string; wide: string[]; overflow: string[]; unreachable: string[]; page: number; footShare: number; disclosureWithinFooter: boolean; panel: number[] }
const ink = { dark: "rgb(250, 247, 255)", light: "rgb(35, 27, 44)" }

function expectUsable(result: Audit, theme: "dark" | "light") {
  expect(result.ink).toBe(ink[theme])
  expect(result.text).toEqual(["24px", "24px", "24px"])
  expect(result.wide).toEqual([])
  expect(result.overflow).toEqual([])
  expect(result.page).toBeLessThanOrEqual(0)
  expect(result.unreachable).toEqual([])
  expect(result.footShare).toBeLessThanOrEqual(0.46)
  expect(result.disclosureWithinFooter).toBe(true)
}

for (const [label, width, height] of [["100%", 1440, 757], ["200%", 720, 378]] as const) for (const theme of ["dark", "light"] as const) {
  test(`24px text keeps Voice & audio inside the sheet with every control reachable at ${label} in ${theme}`, async () => {
    const browser = await largeTextBrowser(width, height)
    const page = await browser.openPage()
    try {
      const url = new URL("/verify/voice-audio-fixture.html", origin).href
      await page.navigate(url)
      await page.evaluate(`localStorage.clear()`)
      await page.navigate(url)
      await waitFor(page, `typeof window.voiceOpen === 'function'`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await page.evaluate(`window.voiceOpen()`)
      await waitFor(page, `document.querySelector('dialog.voice-lab')?.open === true`)
      for (const name of ["Voice", "Persona", "Sounds"]) {
        await page.evaluate(`[...document.querySelectorAll('.voice-lab__tabs button')].find((button) => button.textContent.trim() === ${JSON.stringify(name)}).click()`)
        expectUsable(await page.evaluate(audit) as Audit, theme)
      }
    } finally { await page.close(); await browser.close() }
  }, 40_000)
}

for (const [label, width, height] of [["100%", 1440, 757], ["200%", 720, 378]] as const) for (const theme of ["dark", "light"] as const) {
  test(`an incoming voice reply streams while Voice & audio is open at ${label} with 24px text in ${theme}`, async () => {
    const browser = await largeTextBrowser(width, height)
    const page = await browser.openPage()
    try {
      await page.setReducedMotion(true)
      await page.injectOnNewDocument(`(() => {
        Object.defineProperty(navigator.mediaDevices, 'getUserMedia', { value: async () => {
          const context = new AudioContext(); const destination = context.createMediaStreamDestination(); const generator = context.createOscillator(); const volume = context.createGain()
          volume.gain.value = 0.008; generator.connect(volume).connect(destination); generator.start(); await context.resume(); return destination.stream
        } })
      })()`)
      await page.navigate(new URL(`/verify/remote.html?scenario=reading-room-${width >= 1000 ? 1440 : 390}&theme=${theme}&voiceFixture`, origin).href)
      const mic = `document.querySelector('.composer__voice')`
      await waitFor(page, `!!${mic} && !!document.querySelector('.composer__input:not(:disabled)')`)
      await page.evaluate(`${mic}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await waitFor(page, `(document.querySelector('.composer__voice-status')?.textContent ?? '').includes('Press the microphone again to start')`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await waitFor(page, `voiceFixture.report().nonzero`)
      await page.evaluate(`${mic}.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))`)
      await waitFor(page, `document.querySelector('dialog.voice-lab')?.open === true`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await page.evaluate(`(() => { const select = document.querySelector('#voice-lab-source'); select.value = [...select.options].find((option) => option.value !== 'device').value; select.dispatchEvent(new Event('change', { bubbles: true })) })()`)
      await waitFor(page, `document.querySelector('.voice-lab__disclosure').textContent.includes('charge')`)
      const geometry = `JSON.stringify(['dialog.voice-lab', '.voice-lab__hero', '.voice-lab__foot', '.voice-lab__save', '.voice-lab__close'].map((selector) => { const box = document.querySelector(selector).getBoundingClientRect(); return [box.x, box.y, box.width, box.height].map(Math.round) }))`
      await page.evaluate(`voiceFixture.play()`)
      await waitFor(page, `(document.querySelector('.composer__voice-status')?.textContent ?? '').includes('Playing reply')`)
      const seen = new Set<string>()
      for (let sample = 0; sample < 12; sample++) {
        await page.evaluate(`voiceFixture.play()`)
        seen.add(await page.evaluate(geometry) as string)
        expectUsable(await page.evaluate(audit) as Audit, theme)
        await Bun.sleep(60)
      }
      expect(seen.size).toBe(1)
      expect(await page.evaluate(`(document.querySelector('.composer__voice-status')?.textContent ?? '').includes('Playing reply')`)).toBe(true)
    } finally { await page.close(); await browser.close() }
  }, 60_000)
}
