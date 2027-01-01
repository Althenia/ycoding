import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createServer, type ViteDevServer } from "vite"
import { decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")
let server: ViteDevServer | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
let origin: string
let cacheDir: string
const first = "cf3aa01e-85ca-42fd-af3a-dd706075cb34"
const second = "b6559809-6be6-4483-a5a1-5c6046cdfd7b"
const pixels = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII="
const status = `[aria-label="Interaction control"]`
const preview = `[aria-label="Interaction preview"]`
const stop = `button[aria-label="Stop control"]`
const resume = `button[aria-label="Resume interaction"]`
const reveal = `button[aria-label="Show interaction preview"]`
const detach = `button[aria-label="Open picture-in-picture"]`
const interactionCalls = `(window.requestLog ?? []).filter(call => call.operation.startsWith('session.interaction.'))`

beforeAll(async () => {
  cacheDir = mkdtempSync(join(tmpdir(), "ycoding-interaction-vite-"))
  server = await createServer({ root: new URL("..", import.meta.url).pathname, cacheDir, server: { host: "127.0.0.1", port: 0 } })
  await server.listen()
  const address = server.httpServer?.address()
  if (!address || typeof address === "string") throw new Error("The verification server did not open a port")
  origin = `http://127.0.0.1:${address.port}`
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  await server?.close()
  if (cacheDir) rmSync(cacheDir, { recursive: true, force: true })
})

async function wait(page: Page, condition: string) {
  await page.evaluate(`new Promise((resolve, reject) => { const until = performance.now() + 4000; const check = () => { if (${condition}) return resolve(true); if (performance.now() >= until) return reject(new Error(${JSON.stringify(condition)})); requestAnimationFrame(check); }; check(); })`)
}

function text(selector: string, content: string) {
  return `document.querySelector(${JSON.stringify(selector)})?.textContent.includes(${JSON.stringify(content)})`
}

function click(page: Page, selector: string) {
  return page.evaluate(`document.querySelector(${JSON.stringify(selector)}).click()`)
}

const stopReachable = `(() => { const stop = document.querySelector(${JSON.stringify(stop)}); const box = stop.getBoundingClientRect(); return box.height >= 24 && document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2).closest('button') === stop; })()`

async function capture(page: Page, name: string) {
  const directory = process.env.YCODING_WEB_CAPTURE_DIR
  if (!directory) return
  mkdirSync(directory, { recursive: true })
  writeFileSync(join(directory, `${name}.png`), Buffer.from(await page.screenshot(), "base64"))
}

async function settledTop(page: Page) {
  await page.evaluate(`new Promise((resolve, reject) => { const until = performance.now() + 4000; let last = NaN, since = performance.now(); const check = () => { const top = document.querySelector('.workspace__scroll').getBoundingClientRect().top; if (top !== last) { last = top; since = performance.now() } if (performance.now() - since >= 400) return resolve(true); if (performance.now() >= until) return reject(new Error('scroll top never settled')); requestAnimationFrame(check) }; check() })`)
}

async function navigateToInteraction(page: Page, theme?: "light" | "dark") {
  if (theme) await page.setColorScheme(theme)
  await page.navigate(`${origin}/verify/remote.html?interaction=1${theme ? `&theme=${theme}` : ""}`)
  await wait(page, `window.interactionFixture !== undefined && Array.isArray(window.requestLog)`)
}

async function open(width: number, theme?: "light" | "dark") {
  const page = await browser!.openPage()
  await page.setViewport(width, 900)
  await navigateToInteraction(page, theme)
  return page
}

test("Interaction row is hidden when unavailable, keeps only Stop for an announced grant it cannot read", async () => {
  const baseline = await browser!.openPage()
  let baselineTop: unknown = 0
  try {
    await baseline.setViewport(1440, 900)
    await baseline.navigate(`${origin}/verify/remote.html`)
    await wait(baseline, `document.querySelector('.workspace__scroll') !== null`)
    await settledTop(baseline)
    baselineTop = await baseline.evaluate(`document.querySelector('.workspace__scroll').getBoundingClientRect().top`)
  } finally { await baseline.close() }

  const page = await open(1440)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(status)})`)).toBeNull()
    expect(await page.evaluate(`document.body.textContent.includes('Interaction unavailable') || document.body.textContent.includes('Interaction status unavailable')`)).toBe(false)
    await settledTop(page)
    expect(await page.evaluate(`document.querySelector('.workspace__scroll').getBoundingClientRect().top`)).toBe(baselineTop)

    await page.evaluate(`interactionFixture.change({ invalid: true, generation: ${JSON.stringify(first)} })`)
    await wait(page, `requestLog.filter(call => call.operation === 'session.interaction.status').length >= 2 && document.querySelector('button[aria-label="Stop control"]') !== null`)
    expect(await page.evaluate(labels)).toEqual(["Stop control", "Refresh interaction status"])
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(status)}).textContent`)).toContain("Interaction status unavailable")

    const beforeRefresh = await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.status').length`)
    await click(page, `button[aria-label="Open command palette"]`)
    await wait(page, `document.body.textContent.includes('Refresh interaction status')`)
    await page.evaluate(`Array.from(document.querySelectorAll('dialog button, [role="dialog"] button, [role="option"]')).find(el => el.textContent.includes('Refresh interaction status')).click()`)
    await wait(page, `requestLog.filter(call => call.operation === 'session.interaction.status').length > ${String(beforeRefresh)}`)
  } finally { await page.close() }
}, 30_000)

test("Interaction status distinguishes pending and stops pending consent once", async () => {
  const page = await open(1440)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(status)})`)).toBeNull()
    await page.evaluate(`interactionFixture.change({ state: 'pending', platform: 'chrome', generation: ${JSON.stringify(first)} })`)
    await wait(page, text(status, "Chrome control · Awaiting local approval"))
    expect(await page.evaluate(`Array.from(document.querySelector(${JSON.stringify(status)}).querySelectorAll('button'), button => button.getAttribute('aria-label') ?? button.textContent.trim())`)).toEqual(["Stop control"])
    await page.evaluate(`const stop = document.querySelector(${JSON.stringify(stop)}); stop.click(); stop.click()`)
    await wait(page, text(status, "Cleanup pending"))
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.stop').map(call => call.input)`)).toEqual([{ generation: first }])
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.preview')`)).toEqual([])
  } finally { await page.close() }
}, 30_000)

test("Interaction preview is revealed in Activity, discards the prior generation, and Stop settles once", async () => {
  const page = await open(1440)
  try {
    await wait(page, `${interactionCalls}.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Synthetic tab one', generation: ${JSON.stringify(first)} })`)
    await wait(page, text(status, "Synthetic tab one"))
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.preview')`)).toEqual([])
    await page.evaluate(`interactionFixture.holdPreview(); document.querySelector(${JSON.stringify(reveal)}).focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.preview' && call.input.generation === ${JSON.stringify(first)})`)
    expect(await page.evaluate(`document.activeElement.closest(${JSON.stringify(status)}) !== null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('[aria-label="Session companion"] ${preview}') !== null`)).toBe(true)
    await page.evaluate(`interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Synthetic tab two', generation: ${JSON.stringify(second)} }); interactionFixture.releasePreview({ state: 'ready', generation: ${JSON.stringify(first)}, frame: { mimeType: 'image/png', base64: ${JSON.stringify(pixels)}, width: 1, height: 1 } })`)
    await wait(page, text(status, "Synthetic tab two"))
    expect(await page.evaluate(`document.querySelectorAll(${JSON.stringify(`${preview} img`)}).length`)).toBe(0)
    await wait(page, text(preview, "Preview withheld"))
    expect(await page.evaluate(stopReachable)).toBe(true)
    await page.evaluate(`const stop = document.querySelector(${JSON.stringify(stop)}); stop.click(); stop.click()`)
    await wait(page, text(status, "Cleanup pending"))
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.stop').map(call => call.input)`)).toEqual([{ generation: second }])
    expect(await page.evaluate(`document.querySelectorAll(${JSON.stringify(preview)}).length`)).toBe(0)
    await page.evaluate(`interactionFixture.change({ state: 'stopped', platform: 'chrome', generation: ${JSON.stringify(second)}, reason: 'stopped', cleanup: 'complete' })`)
    await wait(page, text(status, "Cleanup complete"))
  } finally { await page.close() }
}, 30_000)

test("Interaction preview on a narrow run has one image and keeps the named Stop in the run", async () => {
  const page = await open(390)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Synthetic tab', generation: ${JSON.stringify(first)} }); interactionFixture.holdPreview()`)
    await wait(page, text(status, "Synthetic tab"))
    await click(page, reveal)
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.preview')`)
    await page.evaluate(`interactionFixture.releasePreview({ state: 'ready', generation: ${JSON.stringify(first)}, frame: { mimeType: 'image/png', base64: ${JSON.stringify(pixels)}, width: 1, height: 1 } })`)
    await wait(page, `document.querySelector(${JSON.stringify(`${preview} img`)})?.naturalWidth === 1`)
    expect(await page.evaluate(`({ frames: document.querySelectorAll(${JSON.stringify(`${preview} img`)}).length, inRun: !!document.querySelector(${JSON.stringify(`${status} ${preview}`)}), stop: !!document.querySelector(${JSON.stringify(`${status} ${stop}`)}), fits: document.documentElement.scrollWidth <= innerWidth })`)).toEqual({ frames: 1, inRun: true, stop: true, fits: true })
    expect(await page.evaluate(stopReachable)).toBe(true)
    await page.evaluate(`interactionFixture.holdPreview(); interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Synthetic tab', generation: ${JSON.stringify(first)} })`)
    await wait(page, `requestLog.filter(call => call.operation === 'session.interaction.preview').length === 2`)
    await page.evaluate(`interactionFixture.releasePreview({ state: 'ready', generation: ${JSON.stringify(first)}, frame: { mimeType: 'image/png', base64: ${JSON.stringify(pixels)}, width: 961, height: 1 } })`)
    await wait(page, text(preview, "Preview withheld"))
    expect(await page.evaluate(`document.querySelectorAll(${JSON.stringify(`${preview} img`)}).length`)).toBe(0)
    await page.evaluate(`interactionFixture.holdPreview(); interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Synthetic tab', generation: ${JSON.stringify(first)} })`)
    await wait(page, `requestLog.filter(call => call.operation === 'session.interaction.preview').length === 3`)
    await page.evaluate(`Array.from(document.querySelectorAll('button')).find(button => button.textContent.includes('Simulate disconnect and reconnect')).click(); interactionFixture.releasePreview({ state: 'ready', generation: ${JSON.stringify(first)}, frame: { mimeType: 'image/png', base64: ${JSON.stringify(pixels)}, width: 1, height: 1 } })`)
    await wait(page, `document.querySelector(${JSON.stringify(reveal)}) !== null && document.querySelector(${JSON.stringify(preview)}) === null`)
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.preview').length`)).toBe(3)
  } finally { await page.close() }
}, 30_000)

test("Interaction Resume sends the paused generation once through the relay and returns to active", async () => {
  const page = await open(1440)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change({ state: 'paused', platform: 'chrome', label: 'Checkout tab', reason: 'dialog', generation: ${JSON.stringify(first)} })`)
    await wait(page, `document.querySelector(${JSON.stringify(resume)}) !== null`)
    await page.evaluate(`const resume = document.querySelector(${JSON.stringify(resume)}); resume.click(); resume.click()`)
    await wait(page, `${text(status, "Chrome control active · Checkout tab")} && document.querySelector(${JSON.stringify(resume)}) === null`)
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.resume').map(call => call.input)`)).toEqual([{ generation: first }])
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.stop').length`)).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("Interaction paused shows plain-word reason with Resume next to Stop", async () => {
  const page = await open(1440)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change({ state: 'paused', platform: 'chrome', label: 'Checkout tab', reason: 'file_chooser', generation: ${JSON.stringify(first)} })`)
    await wait(page, text(status, "Chrome control paused · Checkout tab · File picker needs you"))
    expect(await page.evaluate(`Array.from(document.querySelector(${JSON.stringify(status)}).querySelectorAll('button'), button => button.getAttribute('aria-label'))`)).toEqual(["Resume interaction", "Stop control"])
    expect(await page.evaluate(`(() => { const r = document.querySelector(${JSON.stringify(resume)}); const s = document.querySelector(${JSON.stringify(stop)}); return r && s ? r.getBoundingClientRect().right <= s.getBoundingClientRect().left + 1 : false; })()`)).toBe(true)
    await click(page, stop)
    await wait(page, text(status, "Cleanup pending"))
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.stop').map(call => call.input)`)).toEqual([{ generation: first }])
  } finally { await page.close() }
}, 30_000)

async function pauseLayout(page: Page) {
  return page.evaluate(`(async () => {
    await document.fonts.ready
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    const row = document.querySelector(${JSON.stringify(status)})
    const bounds = row.getBoundingClientRect()
    const inside = (r, b) => r.left >= b.left - 0.5 && r.right <= b.right + 0.5 && r.top >= b.top - 0.5 && r.bottom <= b.bottom + 0.5
    const visible = r => r.width > 0 && r.height > 0 && inside(r, bounds) && inside(r, { left: 0, top: 0, right: innerWidth, bottom: innerHeight })
    const phone = !!row.closest('.phone')
    const measure = selector => {
      const element = row.querySelector(selector)
      const box = element.getBoundingClientRect()
      const range = document.createRange()
      range.selectNodeContents(element)
      const rects = [...range.getClientRects()].filter(r => r.width > 0 && r.height > 0)
      const lines = new Set(rects.map(r => Math.round(r.top))).size
      const fits = element.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && rects.length > 0 &&
        rects.every(r => visible(r) && inside(r, box) && element.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2)))
      return { lines, width: Math.round(box.width), fits, size: parseFloat(getComputedStyle(element).fontSize), text: element.innerText }
    }
    const stop = row.querySelector(${JSON.stringify(stop)})
    const field = row.querySelector(${JSON.stringify(correction)})
    const stopBox = stop.getBoundingClientRect()
    return { width: innerWidth, theme: document.documentElement.dataset.theme, height: Math.round(bounds.height),
      expanded: !!row.querySelector('.interaction-control__details, [aria-expanded=true]'),
      status: measure('.interaction-control__label .interaction-control__status'),
      machine: measure(phone ? '.interaction-control__task' : '.interaction-control__label .interaction-control__machine'),
      stop: visible(stopBox) && !stop.disabled && stop.getAttribute('aria-disabled') !== 'true' && (!phone || stopBox.width >= 44 && stopBox.height >= 44),
      correction: visible(field.getBoundingClientRect()) && !field.disabled && !field.readOnly }
  })()`, decodeRecord)
}

test.each([320, 375, 390, 430, 767, 768, 950, 1440].flatMap((width) => (["light", "dark"] as const).map((theme) => [width, theme] as const)))("a background Mac pause at %ipx names the window without implying takeover (%s)", async (width, theme) => {
  const page = await open(width, theme)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    const owner = width < 768 ? '.phone[data-phone-screen=focus] .phone-compose' : '.composer-resident:not([inert])'
    const composer = `document.querySelector('${owner} .composer__input')`
    await wait(page, `${composer} !== null`)
    expect(await page.evaluate(`document.querySelectorAll('.phone-compose .composer__input,.composer-resident:not([inert]) .composer__input').length`)).toBe(1)
    await page.evaluate(`(() => { const draft = ${composer}; draft.value = 'Keep this draft'; draft.dispatchEvent(new InputEvent('input', { bubbles: true })); draft.setSelectionRange(5, 9); window.__draft = draft })()`)
    await page.evaluate(`interactionFixture.change({ state: 'paused', platform: 'macos', control: 'background', label: 'Build settings', reason: 'foreground_required', generation: ${JSON.stringify(first)} })`)
    await wait(page, text(status, "macOS control paused · Build settings · Work in background · Window needs attention"))
    const attention = await pauseLayout(page)
    const commands = ["Resume interaction", "Stop action", "Stop control", "Send correction"]
    expect(await page.evaluate(labels)).toEqual(width < 768 ? ["Live control details", ...commands] : commands)
    expect(await page.evaluate(text(status, "You have control"))).toBe(false)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(correction)})?.value`)).toBe("")
    expect(await page.evaluate(stopReachable)).toBe(true)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    await capture(page, `background-mac-${width}${theme === "dark" ? "-dark" : ""}`)
    await page.evaluate(`(() => { const field = document.querySelector(${JSON.stringify(correction)}); field.focus(); field.value = 'Keep this correction'; field.dispatchEvent(new InputEvent('input', { bubbles: true })); field.setSelectionRange(5, 9); window.__correction = field })()`)
    await page.evaluate(`interactionFixture.change({ state: 'paused', platform: 'macos', control: 'background', label: 'Build settings', reason: 'user_takeover', generation: ${JSON.stringify(first)} })`)
    await wait(page, text(status, "Work in background · Stepped back"))
    expect(await page.evaluate(text(status, "Window needs attention"))).toBe(false)
    expect(await page.evaluate(`requestLog.filter(call => ['session.interaction.resume', 'session.interaction.stop'].includes(call.operation))`)).toEqual([])
    const takeover = await pauseLayout(page)
    expect(await page.evaluate(text(status, "You have control"))).toBe(true)
    await capture(page, `background-mac-takeover-${width}-${theme}`)
    console.info("Mac pause layout", JSON.stringify({ attention, takeover }))
    expect(await page.evaluate(stopReachable)).toBe(true)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    expect(await page.evaluate(`(() => { const field = document.querySelector(${JSON.stringify(correction)}); return [field === window.__correction, document.activeElement === field, field.value, field.selectionStart, field.selectionEnd] })()`)).toEqual([true, true, "Keep this correction", 5, 9])
    expect(await page.evaluate(`(() => { const draft = ${composer}; return [draft === window.__draft, draft.value, draft.selectionStart, draft.selectionEnd] })()`)).toEqual([true, "Keep this draft", 5, 9])
    expect(await page.evaluate(controlCalls)).toEqual([])
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.prompt')`)).toEqual([])
    const layouts = [attention, takeover]
    if (width === 320 || width === 390) {
      await page.setViewport(width, width === 320 ? 568 : 844)
      layouts.push(await pauseLayout(page))
      await capture(page, `background-mac-short-${width}-${theme}`)
      expect(await page.evaluate(stopReachable)).toBe(true)
    }
    for (const layout of layouts) {
      const label = decodeRecord(layout.status)
      expect(label.text).toBe(`macOS control paused · Build settings · Work in background · ${layout === attention ? "Window needs attention" : "Stepped back"}`)
      expect(decodeNumber(label.lines), JSON.stringify(layout)).toBeLessThanOrEqual(4)
      expect(decodeNumber(label.size)).toBeGreaterThanOrEqual(13)
      expect(decodeNumber(decodeRecord(layout.machine).size)).toBeGreaterThanOrEqual(13)
      expect(layout).toMatchObject({ width, theme, expanded: false, stop: true, correction: true, status: { fits: true }, machine: { fits: true, lines: 1, text: "Controlling Studio Mac" } })
    }
  } finally { await page.close() }
}, 30_000)

for (const [width, height] of [[320, 568], [390, 844]] as const) {
  test(`a paused Mac at ${width}px keeps its reason, machine and Stop visible before expansion with larger text and Voice off`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setMobileViewport(width, height)
      await page.setReducedMotion(true)
      await page.navigate(`${origin}/verify/remote.html?interaction=1&voiceReadiness=off`)
      await wait(page, `window.requestLog?.some(call => call.operation === 'session.interaction.status') && !!document.querySelector('.phone-compose .composer__input')`)
      await page.evaluate(`document.documentElement.dataset.textSize = 'Large'`)
      for (const [reason, text] of [["foreground_required", "Window needs attention"], ["protected", "Protected app needs you"], ["user_takeover", "Stepped back"]]) {
        const state = { state: "paused", platform: "macos", control: "background", label: "Selected macOS window", machine: "Build Mac", generation: first, reason }
        await page.evaluate(`interactionFixture.change(${JSON.stringify(state)})`)
        const expected = `macOS control paused · Selected macOS window · Work in background · ${text}`
        await wait(page, `document.querySelector('.interaction-control__status')?.innerText === ${JSON.stringify(expected)} && !!document.querySelector('[aria-label="Voice disabled"][aria-disabled="true"]')`)
        const layout = await pauseLayout(page)
        await capture(page, `mac-paused-${width}-large-${reason}`)
        expect(decodeNumber(decodeRecord(layout.status).size)).toBeGreaterThan(13)
        expect(layout, JSON.stringify(layout)).toMatchObject({ width, expanded: false, stop: true, correction: true,
          status: { text: expected, fits: true }, machine: { text: "Controlling Build Mac", fits: true } })
        expect(await page.evaluate(stopReachable)).toBe(true)
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      }
      expect(await page.evaluate(`${interactionCalls}.filter(call => !['session.interaction.status', 'session.interaction.capabilities', 'session.interaction.detail'].includes(call.operation))`)).toEqual([])
      await page.evaluate(`document.querySelector(${JSON.stringify(stop)}).focus({preventScroll:true})`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, text(status, "Cleanup pending"))
      expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.stop').map(call => call.input)`)).toEqual([{ generation: first }])
      expect(await page.evaluate(`requestLog.filter(call => ['session.prompt', 'session.interaction.resume', 'session.interaction.preview'].includes(call.operation))`)).toEqual([])
    } finally { await page.close() }
  }, 30_000)
}

async function revealPiPFrame(page: Page, ready = true) {
  await wait(page, `${interactionCalls}.some(call => call.operation === 'session.interaction.status')`)
  await page.evaluate(`interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Private target label', generation: ${JSON.stringify(first)} }); interactionFixture.holdPreview()`)
  await wait(page, text(status, "Private target label"))
  await click(page, reveal)
  await wait(page, `${interactionCalls}.some(call => call.operation === 'session.interaction.preview')`)
  const beforeWidth = await page.evaluate(`document.querySelector(${JSON.stringify(detach)})?.offsetWidth`)
  await page.evaluate(`interactionFixture.releasePreview(${JSON.stringify(ready
    ? { state: "ready", generation: first, frame: { mimeType: "image/png", base64: pixels, width: 1, height: 1 } }
    : { state: "unavailable", generation: first })})`)
  await wait(page, ready ? `document.querySelector(${JSON.stringify(`${preview} img`)})?.naturalWidth === 1` : text(preview, "Preview withheld"))
  return beforeWidth
}

async function pressDetach(page: Page) {
  const button = `document.querySelector(${JSON.stringify(detach)})`
  expect(await page.evaluate(`!!${button} && !${button}.disabled`)).toBe(true)
  await page.evaluate(`${button}.focus()`)
  await page.pressKey("Enter", "Enter", 13, "\r")
}

const pipWindow = "window.documentPictureInPicture.window"
const pipImage = `${pipWindow}?.document.querySelector('img')`

async function openPiP(page: Page) {
  await pressDetach(page)
  await wait(page, `${pipImage}?.naturalWidth === 1`)
}

test("Interaction PiP denies opening when the active grant has no frame", async () => {
  const page = await open(1440)
  try {
    await revealPiPFrame(page, false)
    const before = await page.evaluate(interactionCalls)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(detach)})?.disabled`)).toBe(true)
    await click(page, detach)
    expect(await page.evaluate(`!!${pipWindow}`)).toBe(false)
    expect(await page.evaluate(interactionCalls)).toEqual(before)
  } finally { await page.close() }
}, 30_000)

test("Interaction PiP opens the authorized image without another request and revokes it on browser close", async () => {
  const page = await open(1440)
  try {
    const buttonWidth = await revealPiPFrame(page)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(detach)})?.offsetWidth`)).toBe(buttonWidth)
    const before = await page.evaluate(interactionCalls)
    await openPiP(page)
    const source = await page.evaluate(`${pipImage}.src`, decodeString)
    expect(source).toStartWith("blob:")
    expect(await page.evaluate(`(() => {
      const doc = ${pipWindow}.document;
      return { location: doc.URL, elements: Array.from(doc.body.children, element => element.localName), scripts: doc.scripts.length,
        targetLabel: doc.documentElement.textContent.includes('Private target label'),
        inlineImage: document.querySelector(${JSON.stringify(`${preview} img`)})?.naturalWidth };
    })()`)).toEqual({ location: "about:blank", elements: ["img"], scripts: 0, targetLabel: false, inlineImage: 1 })
    expect(await page.evaluate(interactionCalls)).toEqual(before)
    await page.evaluate(`${pipWindow}.close()`)
    await wait(page, `!${pipWindow} && !document.querySelector(${JSON.stringify(detach)}).disabled`)
    expect(await page.evaluate(`fetch(${JSON.stringify(source)}).then(() => true, () => false)`)).toBe(false)
    await openPiP(page)
    expect(await page.evaluate(interactionCalls)).toEqual(before)
  } finally { await page.close() }
}, 30_000)

test.each([
  ["hide", `document.querySelector('button[aria-label="Hide interaction preview"]').click()`],
  ["pause", `interactionFixture.change({ state: 'paused', platform: 'chrome', reason: 'dialog', label: 'Private target label', generation: ${JSON.stringify(first)} })`],
  ["revocation", `interactionFixture.change({ state: 'stopped', platform: 'chrome', reason: 'permission', cleanup: 'complete', generation: ${JSON.stringify(first)} })`],
  ["generation switch", `interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Next target', generation: ${JSON.stringify(second)} })`],
  ["connection switch", `Array.from(document.querySelectorAll('button')).find(button => button.textContent.includes('Simulate disconnect and reconnect')).click()`],
])("Interaction PiP clears and revokes the image on %s", async (_name, invalidate) => {
  const page = await open(1440)
  try {
    await revealPiPFrame(page)
    await openPiP(page)
    const source = await page.evaluate(`${pipImage}.src`, decodeString)
    await page.evaluate(invalidate)
    await wait(page, `!${pipWindow}`)
    expect(await page.evaluate(`fetch(${JSON.stringify(source)}).then(() => true, () => false)`)).toBe(false)
  } finally { await page.close() }
}, 30_000)

test("Interaction PiP never paints a late native open after the grant changes", async () => {
  const page = await open(1440)
  try {
    await revealPiPFrame(page)
    const before = await page.evaluate(interactionCalls)
    await page.evaluate(`(() => {
      const api = documentPictureInPicture;
      const request = api.requestWindow.bind(api);
      api.requestWindow = (...args) => request(...args).then(pip => new Promise(resolve => {
        window.latePiP = { pip, painted: false, release: () => resolve(pip) };
        new MutationObserver(records => {
          if (records.some(record => Array.from(record.addedNodes).some(node => node.nodeName === 'IMG')))
            latePiP.painted = true;
        }).observe(pip.document.body, { childList: true, subtree: true });
      }));
    })()`)
    await pressDetach(page)
    await wait(page, "!!window.latePiP")
    expect(await page.evaluate(interactionCalls)).toEqual(before)
    await page.evaluate(`interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Next target', generation: ${JSON.stringify(second)} })`)
    await wait(page, text(status, "Next target"))
    await page.evaluate("latePiP.release()")
    await wait(page, "latePiP.pip.closed")
    expect(await page.evaluate("latePiP.painted")).toBe(false)
  } finally { await page.close() }
}, 30_000)

test("Interaction PiP leaves the normal preview in place when the browser denies opening", async () => {
  const page = await open(1440)
  try {
    await revealPiPFrame(page)
    await page.evaluate(`documentPictureInPicture.requestWindow = () => Promise.reject(new DOMException('Not allowed', 'NotAllowedError'))`)
    const before = await page.evaluate(interactionCalls)
    await pressDetach(page)
    await wait(page, `document.querySelector(${JSON.stringify(status)})?.textContent.includes('Picture-in-picture unavailable')`)
    expect(await page.evaluate(`({ opened: !!${pipWindow}, inlineImage: document.querySelector(${JSON.stringify(`${preview} img`)})?.naturalWidth })`)).toEqual({ opened: false, inlineImage: 1 })
    expect(await page.evaluate(interactionCalls)).toEqual(before)
  } finally { await page.close() }
}, 30_000)

test("Interaction PiP has no fallback when the browser API is unsupported", async () => {
  const page = await browser!.openPage()
  try {
    await page.injectOnNewDocument(`Object.defineProperty(window, 'documentPictureInPicture', { value: undefined })`)
    await navigateToInteraction(page)
    await revealPiPFrame(page)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(detach)})`)).toBeNull()
    expect(await page.evaluate(`${interactionCalls}.map(call => call.operation).filter(operation => !['session.interaction.status', 'session.interaction.detail', 'session.interaction.capabilities'].includes(operation))`)).toEqual(["session.interaction.preview"])
  } finally { await page.close() }
}, 30_000)

const attended = (state: "active" | "paused", extra: Record<string, unknown> = {}) => ({
  state, platform: "macos", generation: first, label: "Selected macOS window", control: "attended", machine: "Build Mac",
  task: { intent: 2, step: "highlight", outcome: "verified", summary: "Parallel jobs slider highlighted", anchor: { messageID: "msg_live" }, pendingDecisions: 1 },
  ...(state === "paused" ? { reason: "user_takeover" } : {}), ...extra,
})
const correction = `input[aria-label="Correction"]`
const controlCalls = `requestLog.filter(call => call.operation === 'session.interaction.control').map(call => call.input)`
const labels = `Array.from(document.querySelector(${JSON.stringify(status)}).querySelectorAll('button'), button => button.getAttribute('aria-label') ?? button.textContent.trim())`

test("Live control names the controlled machine, mode, step and verified outcome without a screen feed", async () => {
  const page = await open(1440)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change(${JSON.stringify(attended("active"))})`)
    await wait(page, text(status, "macOS control active · Selected macOS window · Work with me"))
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(status)}).textContent`)).toContain("Controlling Build Mac")
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(status)}).textContent`)).toContain("Step highlight · Verified · Parallel jobs slider highlighted · 1 decision pending on the Mac")
    expect(await page.evaluate(labels)).toEqual(["Show interaction preview", "Open picture-in-picture", "Pause control", "Stop action", "Stop control", "Send correction"])
    expect(await page.evaluate(stopReachable)).toBe(true)
    await page.evaluate(`interactionFixture.change(${JSON.stringify({ state: "active", platform: "chrome", generation: second, label: "Selected Chrome tab" })})`)
    await wait(page, text(status, "Controlling Studio Mac"))
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.preview')`)).toEqual([])
  } finally { await page.close() }
}, 30_000)

test("Live control stays inside the viewport, free of animation and reachable by keyboard at 200% and 300% zoom", async () => {
  for (const [width, height] of [[720, 450], [480, 300]] as const) {
    const page = await browser!.openPage()
    try {
      await page.setReducedMotion(true)
      await page.setViewport(width, height)
      await navigateToInteraction(page)
      await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
      await page.evaluate(`interactionFixture.change(${JSON.stringify(attended("active"))})`)
      await wait(page, text(status, "macOS control active"))
      const box = await page.evaluate(`(() => { const box = document.querySelector(${JSON.stringify(status)}).getBoundingClientRect(); return [box.left, box.right, document.documentElement.scrollWidth, innerWidth, document.querySelector(${JSON.stringify(status)}).getAnimations({ subtree: true }).length] })()`) as number[]
      expect(box[0]).toBeGreaterThanOrEqual(0)
      expect(box[1]).toBeLessThanOrEqual(box[3]!)
      expect(box[2]).toBeLessThanOrEqual(box[3]!)
      expect(box[4]).toBe(0)
      const names = await page.evaluate(`Array.from(document.querySelector(${JSON.stringify(status)}).querySelectorAll('button:not(:disabled)'), button => button.getAttribute('aria-label'))`) as string[]
      expect(names).toContain("Stop control")
      const reached = new Set<string>()
      await page.evaluate(`document.querySelector(${JSON.stringify(status)}).querySelector('button').focus()`)
      for (let step = 0; step < names.length + 4; step++) {
        const state = await page.evaluate(`(() => { const element = document.activeElement; element.scrollIntoView({ block: 'nearest', inline: 'nearest' }); const rect = element.getBoundingClientRect(); const top = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2); if (!document.querySelector(${JSON.stringify(status)}).contains(element)) return null; return { label: element.getAttribute('aria-label') ?? element.tagName, inView: rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight, uncovered: top === element || element.contains(top) } })()`) as { label: string; inView: boolean; uncovered: boolean } | null
        if (state === null) break
        expect(state).toMatchObject({ inView: true, uncovered: true })
        reached.add(state.label)
        await page.pressKey("Tab", "Tab", 9)
      }
      expect(names.filter((name) => !reached.has(name))).toEqual([])
      await capture(page, `live-control-zoom-${width}x${height}`)
    } finally { await page.close() }
  }
}, 60_000)

test("Live control sends a typed correction once and keeps Stop control reachable while it is sent", async () => {
  const page = await open(390)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change(${JSON.stringify(attended("active"))}); interactionFixture.holdControl()`)
    await wait(page, `document.querySelector(${JSON.stringify(correction)}) !== null`)
    await page.evaluate(`(() => { const field = document.querySelector(${JSON.stringify(correction)}); field.focus(); field.value = 'Actually, just show me where it is'; field.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText' })) })()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await page.pressKey("Enter", "Enter", 13, "\r")
    await wait(page, `${controlCalls}.length === 1`)
    expect(await page.evaluate(controlCalls)).toEqual([{ generation: first, action: "steer", text: "Actually, just show me where it is", source: "typed", requestID: expect.stringMatching(/^[0-9a-f-]{36}$/) }])
    expect(await page.evaluate(stopReachable)).toBe(true)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    await page.evaluate(`interactionFixture.releaseControl()`)
    await wait(page, `document.querySelector(${JSON.stringify(correction)}).value === ''`)
    expect(await page.evaluate(controlCalls)).toHaveLength(1)
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.prompt').length`)).toBe(0)
  } finally { await page.close() }
}, 30_000)

async function realClick(page: Page, selector: string) {
  const point = await page.evaluate(`(() => { const el = document.querySelector(${JSON.stringify(selector)}); el.scrollIntoView({ block: "nearest" }); const box = el.getBoundingClientRect(); return { x: box.x + box.width / 2, y: box.y + box.height / 2, hit: document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)?.closest('button') === el } })()`)
  const { x, y, hit } = point as { x: number; y: number; hit: boolean }
  expect(hit).toBe(true)
  await page.mouse("mouseMoved", x, y)
  await page.mouse("mousePressed", x, y)
  await page.mouse("mouseReleased", x, y)
}

async function holdCorrection(page: Page) {
  await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
  await page.evaluate(`interactionFixture.change(${JSON.stringify(attended("active"))}); interactionFixture.holdControl()`)
  await wait(page, `document.querySelector(${JSON.stringify(correction)}) !== null`)
  await page.evaluate(`(() => { const field = document.querySelector(${JSON.stringify(correction)}); field.focus(); field.value = 'Set parallel jobs to 8'; field.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText' })) })()`)
  await page.pressKey("Enter", "Enter", 13, "\r")
  await wait(page, `${controlCalls}.length === 1`)
  expect(await page.evaluate(`document.querySelector('button[aria-label="Send correction"]').getAttribute('aria-busy')`)).toBe("true")
}

const frame = "iVBORw0KGgoAAAANSUhEUgAAAEAAAAAwCAIAAAAuKetIAAAAZElEQVR4nO3PsQkAIBDAwB/HwtL9Z3MIi0MIZIDLrH2+brigAS1oQAsa0IIGtKABLWhACxrQgga0oAEtaEALGtCCBrSgAS1oQAsa0IIGtKABLWhACxrQgga0oAEtaEALGtCCxy5WwWBbEg8eJgAAAABJRU5ErkJggg=="

async function drag(page: Page, selector: string, from: readonly [number, number], to: readonly [number, number]) {
  const box = await page.evaluate(`(() => { const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return { x: box.x, y: box.y, width: box.width, height: box.height } })()`) as { x: number; y: number; width: number; height: number }
  const at = (point: readonly [number, number]) => [box.x + box.width * point[0], box.y + box.height * point[1]] as const
  const [x1, y1] = at(from)
  const [x2, y2] = at(to)
  await page.mouse("mouseMoved", x1, y1)
  await page.mouse("mousePressed", x1, y1)
  await page.mouse("mouseMoved", (x1 + x2) / 2, (y1 + y2) / 2, true)
  await page.mouse("mouseMoved", x2, y2, true)
  await page.mouse("mouseReleased", x2, y2)
}

test("Interaction pen draws, undoes, clears and puts itself away on the authorized Chrome preview, then drops the ink when the grant pauses", async () => {
  const page = await open(1440)
  const ink = `[aria-label="Interaction preview"] .interaction-preview__ink`
  const paths = `document.querySelectorAll(${JSON.stringify(`${ink} path`)}).length`
  try {
    await wait(page, `${interactionCalls}.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change({ state: 'active', platform: 'chrome', label: 'Synthetic tab', generation: ${JSON.stringify(first)} }); interactionFixture.holdPreview()`)
    await wait(page, text(status, "Synthetic tab"))
    await click(page, reveal)
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.preview')`)
    await page.evaluate(`interactionFixture.releasePreview({ state: 'ready', generation: ${JSON.stringify(first)}, frame: { mimeType: 'image/png', base64: ${JSON.stringify(frame)}, width: 64, height: 48 } })`)
    await wait(page, `document.querySelector(${JSON.stringify(ink)}) !== null`)
    expect(await page.evaluate(`getComputedStyle(document.querySelector(${JSON.stringify(ink)})).pointerEvents`)).toBe("none")
    await drag(page, ink, [0.2, 0.2], [0.8, 0.7])
    expect(await page.evaluate(paths)).toBe(0)
    await realClick(page, `button[aria-label="Draw on preview"]`)
    expect(await page.evaluate(`document.querySelector('button[aria-label="Draw on preview"]').getAttribute('aria-pressed')`)).toBe("true")
    await drag(page, ink, [0.2, 0.2], [0.8, 0.7])
    await drag(page, ink, [0.1, 0.9], [0.9, 0.9])
    expect(await page.evaluate(paths)).toBe(2)
    await realClick(page, `button[aria-label="Undo last stroke"]`)
    expect(await page.evaluate(paths)).toBe(1)
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('button[aria-label="Draw on preview"]').getAttribute('aria-pressed')`)).toBe("false")
    expect(await page.evaluate(`getComputedStyle(document.querySelector(${JSON.stringify(ink)})).pointerEvents`)).toBe("none")
    expect(await page.evaluate(paths)).toBe(1)
    await realClick(page, `button[aria-label="Clear drawing"]`)
    expect(await page.evaluate(paths)).toBe(0)
    await realClick(page, `button[aria-label="Draw on preview"]`)
    await drag(page, ink, [0.3, 0.3], [0.6, 0.6])
    expect(await page.evaluate(paths)).toBe(1)
    expect(await page.evaluate(`requestLog.filter(call => !['session.interaction.status', 'session.interaction.preview', 'session.interaction.detail', 'session.interaction.capabilities'].includes(call.operation) && call.operation.startsWith('session.interaction.')).length`)).toBe(0)
    await page.evaluate(`interactionFixture.change({ state: 'paused', platform: 'chrome', label: 'Synthetic tab', generation: ${JSON.stringify(first)}, reason: 'user_takeover' })`)
    await wait(page, `document.querySelector(${JSON.stringify(ink)}) === null`)
  } finally { await page.close() }
}, 30_000)

test("Interaction pen is absent for a macOS grant, whose native pill owns drawing", async () => {
  const page = await open(1440)
  try {
    await wait(page, `${interactionCalls}.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change(${JSON.stringify(attended("active"))}); interactionFixture.holdPreview()`)
    await wait(page, `document.querySelector(${JSON.stringify(reveal)}) !== null`)
    await click(page, reveal)
    await wait(page, `document.querySelector(${JSON.stringify(preview)}) !== null`)
    expect(await page.evaluate(`document.querySelector('button[aria-label="Draw on preview"]')`)).toBeNull()
    expect(await page.evaluate(`document.querySelector('.interaction-preview__ink')`)).toBeNull()
  } finally { await page.close() }
}, 30_000)

test("Live control Pause, Stop action and Stop control reach the runtime by real clicks while a correction is held, each once", async () => {
  const page = await open(1440)
  try {
    await holdCorrection(page)
    await realClick(page, `button[aria-label="Pause control"]`)
    await wait(page, `${controlCalls}.length === 2`)
    await realClick(page, `button[aria-label="Pause control"]`)
    await realClick(page, `button[aria-label="Stop action"]`)
    await wait(page, `${controlCalls}.length === 3`)
    await realClick(page, `button[aria-label="Stop action"]`)
    await realClick(page, stop)
    await wait(page, `requestLog.filter(call => call.operation === 'session.interaction.stop').length === 1`)
    expect((await page.evaluate(controlCalls) as Array<{ action: string }>).map((call) => call.action)).toEqual(["steer", "pause", "stop_action"])
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.stop').length`)).toBe(1)
    await page.evaluate(`interactionFixture.releaseControl()`)
    await wait(page, `document.querySelector(${JSON.stringify(correction)}) === null`)
    expect(await page.evaluate(controlCalls)).toHaveLength(3)
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.prompt').length`)).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("Live control keeps Send and the preview toggle blocked while a correction is held, so only the priority controls act", async () => {
  const page = await open(1440)
  try {
    await holdCorrection(page)
    await realClick(page, `button[aria-label="Send correction"]`)
    await realClick(page, reveal)
    await page.pressKey("Enter", "Enter", 13, "\r")
    expect(await page.evaluate(controlCalls)).toHaveLength(1)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(reveal)}).getAttribute('aria-expanded')`)).toBe("false")
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.preview').length`)).toBe(0)
    await page.evaluate(`interactionFixture.releaseControl()`)
  } finally { await page.close() }
}, 30_000)

test("Live control Pause and Stop action keep the grant and are distinct from Stop control", async () => {
  const page = await open(1440)
  try {
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status')`)
    await page.evaluate(`interactionFixture.change(${JSON.stringify(attended("active"))})`)
    await wait(page, `document.querySelector('button[aria-label="Pause control"]') !== null`)
    await click(page, `button[aria-label="Pause control"]`)
    await wait(page, text(status, "macOS control paused · Selected macOS window · Work with me · Stepped back"))
    expect(await page.evaluate(labels)).toEqual(["Mac setup", "Resume interaction", "Stop action", "Stop control", "Send correction"])
    await click(page, `button[aria-label="Stop action"]`)
    await wait(page, `${controlCalls}.length === 2`)
    expect(await page.evaluate(controlCalls)).toEqual([{ generation: first, action: "pause" }, { generation: first, action: "stop_action" }])
    await wait(page, text(status, "Not verified whether the last step took effect"))
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.stop').length`)).toBe(0)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(stop)}) !== null`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("One unsent draft keeps its text, caret and selection across Board, Timeline and Focus, and nothing is stored for another device", async () => {
  const page = await open(1440)
  try {
    const composer = `document.querySelector('.composer-resident:not([inert]) .composer__input')`
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status') && ${composer} !== null`)
    await page.evaluate(`(() => { const field = ${composer}; field.focus(); field.value = 'Keep this unsent draft'; field.dispatchEvent(new InputEvent('input', { bubbles: true })); field.setSelectionRange(5, 9); window.__draft = field })()`)
    for (const view of ["board", "timeline", "focus", "timeline", "board"]) {
      await click(page, `#atelier-tab-${view}`)
      await wait(page, `document.querySelector('#atelier-tab-${view}')?.getAttribute('aria-selected') === 'true'`)
      await new Promise((resolve) => setTimeout(resolve, 600))
      expect(await page.evaluate(`(() => { const field = ${composer}; return [field === window.__draft, field.value, field.selectionStart, field.selectionEnd, document.querySelectorAll('.composer__input').length] })()`)).toEqual([true, "Keep this unsent draft", 5, 9, 1])
    }
    expect(await page.evaluate(`Object.keys(localStorage).concat(Object.keys(sessionStorage)).filter(key => (localStorage.getItem(key) ?? sessionStorage.getItem(key) ?? '').includes('Keep this unsent draft'))`)).toEqual([])
  } finally { await page.close() }
}, 30_000)

test("Board, Focus and Timeline share one live task and its facts without another read, grant or lost draft", async () => {
  const page = await open(1440)
  try {
    const composer = `document.querySelector('.composer-resident:not([inert]) .composer__input')`
    await wait(page, `requestLog.some(call => call.operation === 'session.interaction.status') && ${composer} !== null`)
    await page.evaluate(`(() => { const field = ${composer}; field.focus(); field.value = 'Keep this draft'; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
    const { task: _task, ...unanchored } = attended("active")
    await page.evaluate(`interactionFixture.change(${JSON.stringify({ ...unanchored, task: { intent: 2, step: "highlight", outcome: "offered", pendingDecisions: 1 } })})`)
    await wait(page, text(status, "Step highlight · Offered · 1 decision pending on the Mac"))
    await page.evaluate(`interactionFixture.fact(${JSON.stringify({ kind: "correction", generation: first, intent: 2, time: Date.now(), control: "attended", source: "typed", summary: "Show me where it is" })}, 'msg_live_fact_1')`)
    const before = await page.evaluate(interactionCalls)
    await click(page, "#atelier-tab-board")
    await wait(page, `${text('.board-sheet[data-kind="live"]', "macOS control active · Selected macOS window · Work with me")} && ${text('.board-sheet[data-kind="live"]', "Controlling Build Mac")}`)
    expect(await page.evaluate(`document.querySelectorAll('.board-sheet[data-kind="live"]').length`)).toBe(1)
    await capture(page, "board-live-1440x900")
    await click(page, "#atelier-tab-focus")
    await wait(page, `${text(".transcript-notice--live", "Live control · Typed correction")} && ${text(".transcript-notice--live", "Show me where it is")}`)
    await capture(page, "focus-live-1440x900")
    await click(page, "#atelier-tab-timeline")
    await wait(page, text('.swimlanes__card[data-kind="control"]', "Live control · Typed correction"))
    await capture(page, "timeline-live-1440x900")
    expect(await page.evaluate(stopReachable)).toBe(true)
    expect(await page.evaluate(interactionCalls)).toEqual(before)
    expect(await page.evaluate(`${composer}.value`)).toBe("Keep this draft")
  } finally { await page.close() }
}, 30_000)
