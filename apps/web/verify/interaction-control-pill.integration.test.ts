import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createServer, type ViteDevServer } from "vite"
import { decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { idle, typeText } from "./phone-connected-actions"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")
let server: ViteDevServer | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
let origin: string
let cache: string
const kept = process.env.YCODING_VERIFY_VITE_CACHE
const generation = "cf3aa01e-85ca-42fd-af3a-dd706075cb34"
const picture = "iVBORw0KGgoAAAANSUhEUgAAAEAAAAAwCAIAAAAuKetIAAAAZElEQVR4nO3PsQkAIBDAwB/HwtL9Z3MIi0MIZIDLrH2+brigAS1oQAsa0IIGtKABLWhACxrQgga0oAEtaEALGtCCBrSgAS1oQAsa0IIGtKABLWhACxrQgga0oAEtaEALGtCCxy5WwWBbEg8eJgAAAABJRU5ErkJggg=="
const pill = `[aria-label="Interaction control"]`
const ink = `[aria-label="Interaction preview"] .interaction-preview__ink`
const stop = `button[aria-label="Stop control"]`
const pen = `button[aria-label="Draw on preview"]`
const second = "b6559809-6be6-4483-a5a1-5c6046cdfd7b"
const reveal = `button[aria-label="Show interaction preview"]`
const stopRequests = `requestLog.filter(call => call.operation === 'session.interaction.stop')`
const chromeGrant = (state: "pending" | "active" | "paused", extra: Record<string, unknown> = {}) => ({
  state, platform: "chrome", generation, label: "Selected Chrome tab", control: "attended", machine: "Build Mac",
  task: { intent: 2, step: "highlight", outcome: "verified", summary: "Parallel jobs slider highlighted", anchor: { messageID: "msg_live" }, pendingDecisions: 0 },
  ...(state === "paused" ? { reason: "user_takeover" } : {}), ...extra,
})

beforeAll(async () => {
  cache = kept ?? mkdtempSync(join(tmpdir(), "ycoding-pill-vite-"))
  server = await createServer({ root: new URL("..", import.meta.url).pathname, cacheDir: cache, server: { host: "127.0.0.1", port: 0 } })
  await server.listen()
  const address = server.httpServer?.address()
  if (!address || typeof address === "string") throw new Error("The verification server did not open a port")
  origin = `http://127.0.0.1:${address.port}`
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  await server?.close()
  if (cache && !kept) rmSync(cache, { recursive: true, force: true })
})

async function wait(page: Page, condition: string, ms = 4000) {
  await page.evaluate(`new Promise((resolve, reject) => { const until = performance.now() + ${ms}; const check = () => { if (${condition}) return resolve(true); if (performance.now() >= until) return reject(new Error(${JSON.stringify(`Timed out waiting for ${condition}`)})); setTimeout(check, 20) }; check() })`)
}

async function open(width: number, height = 900, query = "") {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  await page.navigate(`${origin}/verify/remote.html?interaction=1${query}`)
  await wait(page, `window.interactionFixture !== undefined && requestLog.some(call => call.operation === 'session.interaction.status')`, 20_000)
  return page
}

async function grant(page: Page, status: Record<string, unknown>) {
  await page.evaluate(`interactionFixture.change(${JSON.stringify(status)})`)
  await wait(page, `document.querySelector(${JSON.stringify(pill)})?.dataset.open === ${JSON.stringify(String(status.state !== "pending"))}`)
}

async function settled(page: Page) {
  await page.evaluate(`new Promise((resolve, reject) => { const until = performance.now() + 4000; let last = "", since = performance.now(); const check = () => { const box = document.querySelector(${JSON.stringify(pill)}).getBoundingClientRect(); const now = [box.width, box.height, box.left, box.top].join(); if (now !== last) { last = now; since = performance.now() } if (performance.now() - since > 150) return resolve(true); if (performance.now() >= until) return reject(new Error("The pill kept moving")); requestAnimationFrame(check) }; check() })`)
}

const layout = `(() => {
  const root = document.querySelector(${JSON.stringify(pill)})
  const box = root.getBoundingClientRect()
  const status = root.querySelector(".interaction-control__status")
  const style = getComputedStyle(status)
  const line = parseFloat(style.lineHeight)
  const outside = [...root.querySelectorAll(".interaction-pill__body button, .interaction-pill__body input, .interaction-control__status, .interaction-control__task")]
    .filter((element) => { const at = element.getBoundingClientRect(); return at.width > 0 && (at.left < box.left - 0.5 || at.right > box.right + 0.5 || at.top < box.top - 0.5 || at.bottom > box.bottom + 0.5) })
    .map((element) => element.className || element.getAttribute("aria-label"))
  return { width: box.width, height: box.height, text: status.getBoundingClientRect().width, lines: Math.round(status.getBoundingClientRect().height / line), clipped: status.scrollHeight > status.clientHeight + 1 || status.scrollWidth > status.clientWidth + 1, clamp: style.webkitLineClamp, wrap: style.whiteSpace, outside }
})()`

type Layout = { width: number; height: number; text: number; lines: number; clipped: boolean; clamp: string; wrap: string; outside: string[] }

function decodeLayout(value: unknown): Layout {
  const record = decodeRecord(value)
  return {
    width: decodeNumber(record.width), height: decodeNumber(record.height), text: decodeNumber(record.text), lines: decodeNumber(record.lines),
    clipped: decodeBoolean(record.clipped), clamp: decodeString(record.clamp), wrap: decodeString(record.wrap), outside: decodeArray(decodeString)(record.outside),
  }
}

function decodeBox(value: unknown) {
  const record = decodeRecord(value)
  return { x: decodeNumber(record.x), y: decodeNumber(record.y), width: decodeNumber(record.width), height: decodeNumber(record.height) }
}

const boxOf = (selector: string) => `(() => { const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return { x: box.x, y: box.y, width: box.width, height: box.height } })()`

test("the open pill shows the whole status in up to two lines and keeps every control inside its 444 by 110 shell", async () => {
  const page = await open(1440)
  try {
    await grant(page, chromeGrant("active"))
    await settled(page)
    const shown = await page.evaluate(layout, decodeLayout)
    expect(shown).toMatchObject({ width: 444, height: 110, clamp: "2", wrap: "normal", clipped: false, outside: [] })
    expect(shown.lines).toBeLessThanOrEqual(2)
    expect(shown.text).toBeGreaterThanOrEqual(200)
    await grant(page, chromeGrant("paused"))
    await settled(page)
    const paused = await page.evaluate(layout, decodeLayout)
    expect(paused).toMatchObject({ width: 444, height: 110, outside: [] })
    expect(paused.lines).toBeLessThanOrEqual(2)
    expect(paused.text).toBeGreaterThanOrEqual(180)
  } finally { await page.close() }
}, 30_000)

test("a pause keeps the step the pill was on, a resume returns to it with the pill unmoved, and a stop leaves the compact pill with no step", async () => {
  const page = await open(1440)
  try {
    const task = `${pill} .interaction-control__task`
    const step = `document.querySelector(${JSON.stringify(task)})?.textContent ?? ""`
    await grant(page, chromeGrant("active"))
    await settled(page)
    const before = await page.evaluate(step, decodeString)
    const at = await page.evaluate(`JSON.stringify(document.querySelector(${JSON.stringify(pill)}).getBoundingClientRect())`, decodeString)
    expect(before).toContain("Parallel jobs slider highlighted")
    await grant(page, chromeGrant("paused"))
    await settled(page)
    expect(await page.evaluate(step, decodeString)).toBe(before)
    await grant(page, chromeGrant("active"))
    await settled(page)
    expect(await page.evaluate(step, decodeString)).toBe(before)
    expect(await page.evaluate(`JSON.stringify(document.querySelector(${JSON.stringify(pill)}).getBoundingClientRect())`, decodeString)).toBe(at)
    await page.evaluate(`interactionFixture.change(${JSON.stringify({ state: "stopped", platform: "chrome", generation, cleanup: "complete", reason: "stopped" })})`)
    await wait(page, `document.querySelector(${JSON.stringify(pill)}) === null || document.querySelector(${JSON.stringify(pill)}).dataset.open !== "true"`)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(task)}) === null`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("on narrow screens the open pill keeps its gutter and height, a readable status and every control inside it", async () => {
  for (const [width, pillWidth, status] of [[360, 328, 90], [320, 288, 60]] as const) {
    const page = await open(width)
    try {
      await grant(page, chromeGrant("active"))
      await settled(page)
      const shown = await page.evaluate(layout, decodeLayout)
      expect(shown).toMatchObject({ width: pillWidth, height: 110, clamp: "2", outside: [] })
      expect(shown.lines).toBeLessThanOrEqual(2)
      expect(shown.text).toBeGreaterThanOrEqual(status)
      expect(await page.evaluate(`(() => { const box = document.querySelector(${JSON.stringify(stop)}).getBoundingClientRect(); const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2); return box.height >= 24 && hit?.closest(${JSON.stringify(stop)}) !== null })()`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("the compact pill stays 302 by 46 with a one-line status inside it", async () => {
  const page = await open(1440)
  try {
    await grant(page, chromeGrant("pending"))
    await settled(page)
    const shown = await page.evaluate(layout, decodeLayout)
    expect(shown).toMatchObject({ width: 302, height: 46, lines: 1, wrap: "nowrap", outside: [] })
  } finally { await page.close() }
}, 30_000)

test("phone control keeps touch targets clear, discloses the full step and gives a sheet exclusive focus and taps", async () => {
  const page = await open(320, 568)
  try {
    await page.setCoarsePointer(true)
    await page.setReducedMotion(true)
    await wait(page, `document.querySelector('main.phone[data-phone-screen="focus"]') !== null`)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(pill)}) === null`, decodeBoolean)).toBe(true)
    await grant(page, chromeGrant("active", { label: "Selected Chrome tab · ตรวจสอบงานในหน้าต่างนี้" }))
    await settled(page)
    expect(await page.evaluate(`(() => {
      const control = document.querySelector(${JSON.stringify(pill)})
      return [...control.querySelectorAll('button, input')].filter(item => {
        const box = item.getBoundingClientRect()
        return box.width < 44 || box.height < 44 || !item.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
      }).map(item => item.getAttribute('aria-label'))
    })()`, decodeArray(decodeString))).toEqual([])
    const details = 'button[aria-label="Live control details"]'
    const button = `document.querySelector(${JSON.stringify(details)})`
    await realClick(page, details)
    await wait(page, `${button}.getAttribute('aria-expanded') === 'true'`)
    expect(await page.evaluate(`document.getElementById(${button}.getAttribute('aria-controls')).innerText`, decodeString)).toContain("ตรวจสอบงานในหน้าต่างนี้")
    expect(await page.evaluate(`document.getElementById(${button}.getAttribute('aria-controls')).innerText`, decodeString)).toContain("Parallel jobs slider highlighted")
    await realClick(page, details)
    expect(await page.evaluate(`requestLog.some(call => call.operation === 'session.interaction.preview')`, decodeBoolean)).toBe(false)
    const bounds = await page.evaluate(boxOf(stop), decodeBox)
    await page.pressKey("k", "KeyK", 75, undefined, 2)
    await wait(page, `document.querySelector('dialog[open]')?.contains(document.activeElement)`)
    await page.pressKey("Tab", "Tab", 9)
    expect(await page.evaluate(`document.querySelector('dialog[open]').contains(document.activeElement)`, decodeBoolean)).toBe(true)
    await page.touch("touchStart", bounds.x + bounds.width / 2, bounds.y + bounds.height / 2)
    await page.touch("touchEnd")
    if (await page.evaluate(`document.querySelector('dialog[open]') !== null`, decodeBoolean)) await page.pressEscape()
    await wait(page, `!document.querySelector('dialog[open]')`)
    expect(await page.evaluate(`${stopRequests}.length`, decodeNumber)).toBe(0)
    await expectUrgentControlsReachable(page)
    await page.touch("touchStart", bounds.x + bounds.width / 2, bounds.y + bounds.height / 2)
    await page.touch("touchEnd")
    await wait(page, `${stopRequests}.length === 1`)
    expect(await page.evaluate(`${stopRequests}.map(call => call.input)`)).toEqual([{ generation }])
  } finally { await page.close() }
}, 30_000)

async function realClick(page: Page, selector: string) {
  const box = decodeBox(await page.evaluate(boxOf(selector)))
  const x = box.x + box.width / 2
  const y = box.y + box.height / 2
  expect(await page.evaluate(`document.elementFromPoint(${x}, ${y})?.closest(${JSON.stringify(selector)}) != null`, decodeBoolean)).toBe(true)
  await page.mouse("mouseMoved", x, y)
  await page.mouse("mousePressed", x, y)
  await page.mouse("mouseReleased", x, y)
}

async function showPreview(page: Page, status: Record<string, unknown>) {
  await page.evaluate(`interactionFixture.change(${JSON.stringify(status)}); interactionFixture.holdPreview()`)
  await wait(page, `document.querySelector(${JSON.stringify(reveal)}) !== null`)
  await realClick(page, reveal)
  await wait(page, `requestLog.some(call => call.operation === 'session.interaction.preview')`)
}

const framed = (owner: string) => `interactionFixture.releasePreview({ state: 'ready', generation: ${JSON.stringify(owner)}, frame: { mimeType: 'image/png', base64: ${JSON.stringify(picture)}, width: 64, height: 48 } })`
const strokes = `document.querySelectorAll(${JSON.stringify(`${ink} path`)}).length`
const pressed = `document.querySelector(${JSON.stringify(pen)}).getAttribute('aria-pressed')`
const takesPointer = `getComputedStyle(document.querySelector(${JSON.stringify(ink)})).pointerEvents`

async function stroke(page: Page, from: readonly [number, number], to: readonly [number, number]) {
  const box = decodeBox(await page.evaluate(boxOf(ink)))
  const at = (point: readonly [number, number]) => [box.x + box.width * point[0], box.y + box.height * point[1]] as const
  const [x1, y1] = at(from)
  const [x2, y2] = at(to)
  await page.mouse("mouseMoved", x1, y1)
  await page.mouse("mousePressed", x1, y1)
  await page.mouse("mouseMoved", (x1 + x2) / 2, (y1 + y2) / 2, true)
  await page.mouse("mouseMoved", x2, y2, true)
  await page.mouse("mouseReleased", x2, y2)
}

test("Clear puts the pen away with the drawing, and one click on Pen draws again after Clear and after Escape", async () => {
  const page = await open(1440)
  try {
    await grant(page, chromeGrant("active"))
    await showPreview(page, chromeGrant("active"))
    await page.evaluate(framed(generation))
    await wait(page, `document.querySelector(${JSON.stringify(ink)}) !== null`)
    const clear = `button[aria-label="Clear drawing"]`
    await realClick(page, pen)
    await stroke(page, [0.1, 0.2], [0.8, 0.3])
    await stroke(page, [0.1, 0.7], [0.9, 0.8])
    expect(await page.evaluate(strokes, decodeNumber)).toBe(2)
    await realClick(page, clear)
    expect(await page.evaluate(strokes, decodeNumber)).toBe(0)
    expect(await page.evaluate(pressed, decodeString)).toBe("false")
    expect(await page.evaluate(takesPointer, decodeString)).toBe("none")
    await realClick(page, pen)
    expect(await page.evaluate(pressed, decodeString)).toBe("true")
    await stroke(page, [0.2, 0.2], [0.7, 0.6])
    expect(await page.evaluate(strokes, decodeNumber)).toBe(1)
    await page.pressEscape()
    expect(await page.evaluate(pressed, decodeString)).toBe("false")
    expect(await page.evaluate(takesPointer, decodeString)).toBe("none")
    await realClick(page, pen)
    expect(await page.evaluate(pressed, decodeString)).toBe("true")
    await stroke(page, [0.3, 0.3], [0.6, 0.6])
    expect(await page.evaluate(strokes, decodeNumber)).toBe(2)
    await realClick(page, clear)
    await realClick(page, pen)
    await realClick(page, clear)
    expect(await page.evaluate(pressed, decodeString)).toBe("false")
    await realClick(page, pen)
    await stroke(page, [0.4, 0.4], [0.5, 0.5])
    expect(await page.evaluate(strokes, decodeNumber)).toBe(1)
  } finally { await page.close() }
}, 30_000)

test("Escape in the middle of a stroke ends that stroke and the pen, and a late pointer move adds nothing", async () => {
  const page = await open(1440)
  try {
    await grant(page, chromeGrant("active"))
    await showPreview(page, chromeGrant("active"))
    await page.evaluate(framed(generation))
    await wait(page, `document.querySelector(${JSON.stringify(ink)}) !== null`)
    await realClick(page, pen)
    const box = decodeBox(await page.evaluate(boxOf(ink)))
    const at = (x: number, y: number) => [box.x + box.width * x, box.y + box.height * y] as const
    await page.mouse("mouseMoved", ...at(0.1, 0.1))
    await page.mouse("mousePressed", ...at(0.1, 0.1))
    await page.mouse("mouseMoved", ...at(0.4, 0.4), true)
    await page.pressEscape()
    expect(await page.evaluate(pressed)).toBe("false")
    expect(await page.evaluate(takesPointer)).toBe("none")
    const before = await page.evaluate(`document.querySelector(${JSON.stringify(`${ink} path`)}).getAttribute('d')`)
    await page.mouse("mouseMoved", ...at(0.9, 0.9), true)
    await page.mouse("mouseReleased", ...at(0.9, 0.9))
    expect(await page.evaluate(strokes)).toBe(1)
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(`${ink} path`)}).getAttribute('d')`)).toBe(before)
    await realClick(page, pen)
    await stroke(page, [0.5, 0.1], [0.6, 0.9])
    expect(await page.evaluate(strokes)).toBe(2)
  } finally { await page.close() }
}, 30_000)

const urgent = ["Pause control", "Stop action", "Stop control"]

const freeze = (milliseconds: number) => `(() => {
  const root = document.querySelector(${JSON.stringify(pill)})
  const moving = document.getAnimations().filter((animation) => animation instanceof CSSTransition && root.contains(animation.effect?.target ?? null) || animation.effect?.target === root)
  for (const animation of moving) { animation.pause(); animation.currentTime = ${milliseconds} }
  return moving.length
})()`

const reachable = `(() => {
  const root = document.querySelector(${JSON.stringify(pill)})
  const shell = root.getBoundingClientRect()
  return ${JSON.stringify(urgent)}.map((label) => {
    const button = root.querySelector('button[aria-label="' + label + '"]')
    if (!button) return label + " missing"
    const box = button.getBoundingClientRect()
    const inside = box.left >= shell.left - 0.5 && box.right <= shell.right + 0.5 && box.top >= shell.top - 0.5 && box.bottom <= shell.bottom + 0.5
    const hit = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)?.closest("button")?.getAttribute("aria-label")
    return inside && hit === label ? "ok" : label + " hit " + hit + " inside " + inside
  })
})()`

const expanding = (milliseconds: number) => `new Promise((resolve, reject) => { const until = performance.now() + 4000; const check = () => { const root = document.querySelector(${JSON.stringify(pill)}); if (root?.dataset.open === "true" && ${freeze(milliseconds)} > 0) return resolve(true); if (performance.now() >= until) return reject(new Error("the pill never started expanding")); requestAnimationFrame(check) }; check() })`

async function expectUrgentControlsReachable(page: Page) {
  expect(await page.evaluate(reachable, decodeArray(decodeString))).toEqual(urgent.map(() => "ok"))
}

for (const width of [1440, 360, 320]) {
  test(`Pause, Stop action and Stop control are reachable by hit-testing at the first frame and midpoint of the expansion at ${width}px`, async () => {
    const page = await open(width)
    try {
      await grant(page, chromeGrant("pending"))
      await settled(page)
      await page.evaluate(`interactionFixture.change(${JSON.stringify(chromeGrant("active"))})`)
      for (const milliseconds of [0, 215, 429]) {
        await page.evaluate(expanding(milliseconds), decodeBoolean)
        await expectUrgentControlsReachable(page)
      }
    } finally { await page.close() }
  }, 30_000)
}

test("Stop control stays reachable when the expansion reverses and restarts at once", async () => {
  const page = await open(1440)
  try {
    await grant(page, chromeGrant("pending"))
    await settled(page)
    await page.evaluate(`interactionFixture.change(${JSON.stringify(chromeGrant("active"))})`)
    await page.evaluate(expanding(215), decodeBoolean)
    await expectUrgentControlsReachable(page)
    await page.evaluate(`interactionFixture.change(${JSON.stringify(chromeGrant("pending"))})`)
    await wait(page, `document.querySelector(${JSON.stringify(pill)}).dataset.open === "false"`)
    await page.evaluate(`interactionFixture.change(${JSON.stringify(chromeGrant("active"))})`)
    await page.evaluate(expanding(0), decodeBoolean)
    await expectUrgentControlsReachable(page)
  } finally { await page.close() }
}, 30_000)

test("Stop control acts at the first frame of the expansion and never waits for the animation", async () => {
  const page = await open(1440)
  try {
    await grant(page, chromeGrant("pending"))
    await settled(page)
    await page.evaluate(`interactionFixture.change(${JSON.stringify(chromeGrant("active"))})`)
    await page.evaluate(expanding(0), decodeBoolean)
    await realClick(page, stop)
    await wait(page, `${stopRequests}.length === 1`, 1500)
    expect(await page.evaluate(`${stopRequests}[0].input.generation`, decodeString)).toBe(generation)
    await wait(page, `document.querySelector(${JSON.stringify(pill)})?.textContent.includes("stopped")`)
    expect(await page.evaluate(`${stopRequests}.length`, decodeNumber)).toBe(1)
  } finally { await page.close() }
}, 30_000)

test("Stop control removes the drawing at once, with the expansion still running", async () => {
  const page = await open(1440)
  try {
    await page.evaluate(`document.documentElement.style.setProperty("--yc-dur-pill-expand", "60s")`)
    await grant(page, chromeGrant("active"))
    await showPreview(page, chromeGrant("active"))
    await page.evaluate(framed(generation))
    await wait(page, `document.querySelector(${JSON.stringify(ink)}) !== null`)
    await realClick(page, pen)
    await stroke(page, [0.1, 0.2], [0.8, 0.3])
    expect(await page.evaluate(strokes)).toBe(1)
    await realClick(page, stop)
    await wait(page, `document.querySelector(${JSON.stringify(ink)}) === null`, 3000)
    expect(await page.evaluate(`${stopRequests}.length`)).toBe(1)
  } finally { await page.close() }
}, 30_000)

test("a preview frame that arrives late for the grant before a target change never reaches the pen layer of the new grant", async () => {
  const page = await open(1440)
  try {
    await grant(page, chromeGrant("active"))
    await showPreview(page, chromeGrant("active"))
    await page.evaluate(`interactionFixture.change(${JSON.stringify(chromeGrant("active", { generation: second, label: "Other Chrome tab" }))})`)
    await wait(page, `document.querySelector(${JSON.stringify(pill)}).textContent.includes("Other Chrome tab")`)
    await page.evaluate(framed(generation))
    await new Promise((resolve) => setTimeout(resolve, 300))
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(ink)}) === null && document.querySelector('.interaction-preview img') === null`, decodeBoolean)).toBe(true)
    await page.evaluate("interactionFixture.holdPreview()")
    await realClick(page, `button[aria-label="Hide interaction preview"]`)
    await realClick(page, reveal)
    await wait(page, `requestLog.filter(call => call.operation === 'session.interaction.preview').length >= 3`)
    await page.evaluate(framed(second))
    await wait(page, `document.querySelector(${JSON.stringify(ink)}) !== null`)
    expect(await page.evaluate(strokes, decodeNumber)).toBe(0)
    expect(await page.evaluate(pressed, decodeString)).toBe("false")
    expect(await page.evaluate(takesPointer, decodeString)).toBe("none")
  } finally { await page.close() }
}, 30_000)

const anchorKeys = `Object.keys(localStorage).filter(key => key.startsWith("ycoding.live-control.anchor.v1:"))`
const idleField = `document.querySelector('.interaction-idle input[aria-label="Ask YCoding"]')`
const controlWrites = `requestLog.filter(call => call.operation.startsWith('session.interaction.') && call.operation !== 'session.interaction.status')`

for (const [id, width, theme, expectedCenter] of [[31, 1363, "dark", 681.5], [43, 950, "light", 433], [48, 815, "dark", 298]] as const) {
  test(`#${id} centers the idle pill below notices and keeps moves, focus and actions in bounds at ${width}px`, async () => {
    const page = await open(width, 816, `&view=chat&gates=none&theme=${theme}&telemetryConsent=undecided#screen/${id}`)
    const inspect = `(() => {
      const node = document.querySelector('.interaction-idle')
      const box = node.getBoundingClientRect()
      const panel = document.querySelector('#session-companion-panel:not([inert])[data-mode="docked"][data-expanded="false"][data-collapsed="false"]')
      const panelRect = panel?.getBoundingClientRect()
      const edge = panel?.getAttribute('data-edge')
      const clearOfPanel = !panelRect || box.right <= panelRect.left - 8 || box.left >= panelRect.right + 8
      const desiredCenter = panelRect && edge === 'right'
        ? Math.min(innerWidth / 2, Math.floor(panelRect.left) - 8 - box.width / 2)
        : panelRect && edge === 'left'
          ? Math.max(innerWidth / 2, Math.ceil(panelRect.right) + 8 + box.width / 2)
          : innerWidth / 2
      const upper = Math.max(...[...document.querySelectorAll('.app__head, .telemetry-consent')].map(el => el.getBoundingClientRect().bottom))
      const lower = Math.min(...[...document.querySelectorAll('.composer-resident,#checkBar')].filter(el => el.getClientRects().length).map(el => el.getBoundingClientRect().top))
      const missed = [...node.querySelectorAll('input,button')].filter(el => {
        const r = el.getBoundingClientRect()
        return r.left < box.left || r.right > box.right || r.top < box.top || r.bottom > box.bottom || !el.contains(document.elementFromPoint(r.x + r.width / 2,r.y + r.height / 2))
      })
      return [box.width, box.height, box.x + box.width/2, desiredCenter, box.top, clearOfPanel && box.top >= upper, box.bottom <= lower, missed.length, !!node.querySelector('.interaction-pill__skin')]
    })()`
    try {
      await page.evaluate(`localStorage.clear()`)
      await wait(page, `!!${idleField} && !!document.querySelector('.telemetry-consent')`)
      await page.setReducedMotion(id !== 31)
      await idle(page)
      const home = await page.evaluate(boxOf('.interaction-idle'), decodeBox)
      expect(await page.evaluate(inspect)).toEqual([302, 46, expectedCenter, expectedCenter, home.y, true, true, 0, true])
      await page.evaluate(`document.querySelector('.interaction-idle button[aria-label="Close Live Control"]').focus()`)
      await page.pressKey("ArrowDown", "ArrowDown", 40, undefined, 9)
      await idle(page)
      expect(await page.evaluate(inspect)).toEqual([302, 46, expectedCenter, expectedCenter, home.y + 16, true, true, 0, true])
      await page.pressKey("Home", "Home", 36, undefined, 9)
      await idle(page)
      expect(await page.evaluate(boxOf('.interaction-idle'), decodeBox)).toEqual(home)
      const at = { x: home.x + 6, y: home.y + 21 }
      const drag = await dragTo(page, at, 82, 72)
      await page.pressEscape()
      await drag.release()
      await idle(page)
      expect(await page.evaluate(boxOf('.interaction-idle'), decodeBox)).toEqual(home)
      await (await dragTo(page, at, 230, 410)).release()
      await idle(page)
      expect(await page.evaluate(`${anchorKeys}.length`)).toBe(1)
      await page.setViewport(816, 720)
      await page.evaluate(`document.documentElement.style.fontSize = '150%'`)
      await idle(page)
      expect(await page.evaluate(`${inspect}.slice(5)`)).toEqual([true, true, 0, true])
      expect(await page.evaluate(`getComputedStyle(${idleField}).fontSize`)).not.toBe("13px")
      await page.evaluate(`document.querySelector('.interaction-idle button[aria-label="Close Live Control"]').focus()`)
      await page.pressKey("Home", "Home", 36, undefined, 9)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `!${idleField}`)
      expect(await page.evaluate(`${anchorKeys}.length`)).toBe(0)
      expect(await page.evaluate(controlWrites)).toEqual([])
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 40_000)
}

for (const id of [32, 33] as const) {
  for (const [width, height] of [[950, 816], [1363, 936]] as const) {
    test(`#${id} keeps Close Live Control clear of the companion panel handle at ${width}px`, async () => {
      const page = await open(width, height, `&view=chat&gates=none&theme=dark&telemetryConsent=undecided#screen/${id}`)
      try {
        await page.evaluate(`localStorage.clear()`)
        await wait(page, `!!${idleField} && !!document.querySelector('[aria-label="Move Session companion panel"]')`)
        await idle(page)
        const result = await page.evaluate(`(() => {
          const pill = document.querySelector('.interaction-idle')?.getBoundingClientRect()
          const close = document.querySelector('.interaction-idle button[aria-label="Close Live Control"]')
          const cr = close?.getBoundingClientRect()
          const panel = document.querySelector('#session-companion-panel:not([inert])')?.getBoundingClientRect()
          const handle = document.querySelector('[aria-label="Move Session companion panel"]')
          const hr = handle?.getBoundingClientRect()
          const overlap = Boolean(pill && panel && !(pill.right <= panel.left || pill.left >= panel.right || pill.bottom <= panel.top || pill.top >= panel.bottom))
          const closeHit = Boolean(cr && close?.contains(document.elementFromPoint(cr.x + cr.width / 2, cr.y + cr.height / 2)))
          const handleHit = Boolean(hr && handle?.contains(document.elementFromPoint(hr.x + hr.width / 2, hr.y + hr.height / 2)))
          return { overlap, closeHit, handleHit }
        })()`)
        expect(result).toEqual({ overlap: false, closeHit: true, handleHit: true })
        expect(await page.evaluate(controlWrites)).toEqual([])
        expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
      } finally { await page.close() }
    }, 30_000)
  }
}

for (const result of ["ok", "failed", "unknown"] as const) {
  test(`an idle question waits for its own ${result} receipt without resending or replacing the composer draft`, async () => {
    const page = await open(1363, 936, "&view=chat&gates=none&promptOutcome=hold#screen/31")
    const field = 'textarea.composer__input'
    const question = 'When is the review?'
    const requests = `window.remoteMutationReport().filter(row => row.operation === 'session.prompt')`
    const note = `document.querySelector('.interaction-idle [role=status]').textContent`
    try {
      await wait(page, `!!${idleField} && !!document.querySelector('${field}:enabled')`)
      await page.evaluate(`document.querySelector('${field}').focus()`)
      await typeText(page, "Unrelated draft")
      await page.evaluate(`${idleField}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(requests)).toEqual([])
      await typeText(page, question)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `${requests}.length > 0`)
      expect(await page.evaluate(`[${idleField}.value, ${note}, ${idleField}.form.querySelector('button[type=submit]').disabled]`)).toEqual([question, "Sending…", true])
      await page.evaluate(`window.remoteReleasePrompt('${result}')`)
      await wait(page, `${note} !== 'Sending…'`)
      expect(await page.evaluate(`[${idleField}.value, ${note}, document.querySelector('${field}').value]`)).toEqual([
        result === "ok" ? "" : question,
        result === "ok" ? "Sent to this Session." : result === "failed" ? "Not sent. Your text is kept." : "Outcome unknown. Check this Session before retrying.",
        "Unrelated draft",
      ])
      if (result === "unknown") await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`${requests}.map(r => [r.input.text, r.input.delivery])`)).toEqual([[question, "steer"]])
      expect(await page.evaluate(`window.remoteDeviceRequests.filter(row => row.operation === 'session.prompt').map(row => row.sessionID)`)).toEqual(["ses_fixture"])
      expect(await page.evaluate(controlWrites)).toEqual([])
    } finally { await page.close() }
  }, 40_000)
}
test("an unmatched admission cannot settle the idle question; its own late admission clears an unknown outcome once", async () => {
  const page = await open(950, 816, "&view=chat&gates=none&promptOutcome=hold#screen/31")
  const question = "Keep my message"
  const note = `document.querySelector('.interaction-idle [role=status]').textContent`
  const sent = `window.remoteMutationReport().filter(row => row.operation === 'session.prompt')`
  try {
    await wait(page, `!!${idleField}`)
    await page.evaluate(`${idleField}.focus()`)
    await typeText(page, question)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await wait(page, `${sent}.length === 1`)
    const admit = (id: string) => `window.remoteEmit({type: 'session.input.admitted', data: { sessionID:'ses_fixture', inputID: ${id}, input: { type:'user',delivery:'steer',data:{text:${JSON.stringify(question)}}} } })`
    await page.evaluate(admit("'msg_other'"))
    await idle(page)
    expect(await page.evaluate(`[${idleField}.value, ${note}]`)).toEqual([question, "Sending…"])
    await page.evaluate(`window.remoteReleasePrompt('unknown')`)
    await wait(page, `${note}.startsWith('Outcome unknown')`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await page.evaluate(admit(`${sent}[0].input.id`))
    await wait(page, `${note} === 'Sent to this Session.'`)
    expect(await page.evaluate(`[${idleField}.value, ${sent}.length, ${controlWrites}.length]`)).toEqual(["", 1, 0])
  } finally { await page.close() }
}, 40_000)

const pillCentre = `(() => { const box = document.querySelector(${JSON.stringify(pill)}).getBoundingClientRect(); return { x: box.x + box.width / 2, y: box.y, bottom: box.bottom, width: box.width, height: box.height } })()`

function decodeCentre(value: unknown) {
  const record = decodeRecord(value)
  return { x: decodeNumber(record.x), y: decodeNumber(record.y), bottom: decodeNumber(record.bottom), width: decodeNumber(record.width), height: decodeNumber(record.height) }
}

async function grabPoint(page: Page) {
  const box = await page.evaluate(boxOf(pill), decodeBox)
  const at = { x: box.x + 8, y: box.y + box.height / 2 }
  expect(await page.evaluate(`document.elementFromPoint(${at.x}, ${at.y})?.closest("button, input, textarea, select, a") === null`, decodeBoolean)).toBe(true)
  return at
}

async function dragTo(page: Page, from: { x: number; y: number }, dx: number, dy: number) {
  await page.mouse("mouseMoved", from.x, from.y)
  await page.mouse("mousePressed", from.x, from.y)
  for (let step = 1; step <= 6; step++) await page.mouse("mouseMoved", from.x + (dx * step) / 6, from.y + (dy * step) / 6, true)
  return { release: () => page.mouse("mouseReleased", from.x + dx, from.y + dy) }
}

test("a drag under 4px leaves the pill and its storage alone; a longer one moves it, stays clamped inside the viewport and is saved for this display, a smaller window re-clamps it and a reload restores it", async () => {
  const page = await open(1440)
  try {
    await page.evaluate(`localStorage.clear()`)
    await grant(page, chromeGrant("active"))
    await settled(page)
    const home = await page.evaluate(pillCentre, decodeCentre)
    expect(home).toMatchObject({ x: 720, y: 16, width: 444, height: 110 })
    const from = await grabPoint(page)
    await (await dragTo(page, from, 3, 0)).release()
    await settled(page)
    expect(await page.evaluate(pillCentre, decodeCentre)).toEqual(home)
    expect(await page.evaluate(`${anchorKeys}.length`, decodeNumber)).toBe(0)
    await (await dragTo(page, from, 700, 780)).release()
    await settled(page)
    const moved = await page.evaluate(pillCentre, decodeCentre)
    expect(moved.x).toBeCloseTo(1206, 0)
    expect(moved.bottom).toBeCloseTo(891, 0)
    expect(await page.evaluate(`${anchorKeys}.length`, decodeNumber)).toBe(1)
    const saved = decodeRecord(await page.evaluate(`JSON.parse(localStorage.getItem(${anchorKeys}[0]))`))
    expect(decodeNumber(saved.x)).toBeCloseTo(1420 / 1440, 3)
    expect(decodeNumber(saved.y)).toBeCloseTo(796 / 900, 3)
    await page.setViewport(800, 500)
    await settled(page)
    const small = await page.evaluate(pillCentre, decodeCentre)
    expect(small.x).toBeCloseTo(566, 0)
    expect(small.bottom).toBeLessThanOrEqual(491.5)
    await page.setViewport(1440, 900)
    await page.navigate(`${origin}/verify/remote.html?interaction=1`)
    await wait(page, `window.interactionFixture !== undefined && requestLog.some(call => call.operation === 'session.interaction.status')`, 20_000)
    await grant(page, chromeGrant("active"))
    await settled(page)
    const restored = await page.evaluate(pillCentre, decodeCentre)
    expect(restored.x).toBeCloseTo(1206, 0)
    expect(restored.bottom).toBeCloseTo(891, 0)
  } finally {
    await page.evaluate(`localStorage.clear()`)
    await page.close()
  }
}, 60_000)

test("a cancelled pointer puts the pill back where the drag began and saves nothing", async () => {
  const page = await open(1440)
  try {
    await page.evaluate(`localStorage.clear()`)
    await grant(page, chromeGrant("active"))
    await settled(page)
    const home = await page.evaluate(pillCentre, decodeCentre)
    const drag = await dragTo(page, await grabPoint(page), 200, 150)
    expect((await page.evaluate(pillCentre, decodeCentre)).x).toBeCloseTo(home.x + 200, 0)
    await page.evaluate(`document.querySelector(${JSON.stringify(pill)}).dispatchEvent(new PointerEvent("pointercancel", { pointerId: 1, bubbles: true }))`)
    await settled(page)
    expect(await page.evaluate(pillCentre, decodeCentre)).toEqual(home)
    await drag.release()
    await settled(page)
    expect(await page.evaluate(pillCentre, decodeCentre)).toEqual(home)
    expect(await page.evaluate(`${anchorKeys}.length`, decodeNumber)).toBe(0)
  } finally {
    await page.evaluate(`localStorage.clear()`)
    await page.close()
  }
}, 30_000)

test("Escape cancels a drag from anywhere on the page, as the pill hint says, and the released pointer saves nothing", async () => {
  const page = await open(1440)
  try {
    await page.evaluate(`localStorage.clear()`)
    await grant(page, chromeGrant("active"))
    await settled(page)
    const home = await page.evaluate(pillCentre, decodeCentre)
    const drag = await dragTo(page, await grabPoint(page), 200, 150)
    expect((await page.evaluate(pillCentre, decodeCentre)).x).toBeCloseTo(home.x + 200, 0)
    await page.pressEscape()
    await settled(page)
    expect(await page.evaluate(pillCentre, decodeCentre)).toEqual(home)
    await drag.release()
    await settled(page)
    expect(await page.evaluate(pillCentre, decodeCentre)).toEqual(home)
    expect(await page.evaluate(`${anchorKeys}.length`, decodeNumber)).toBe(0)
  } finally {
    await page.evaluate(`localStorage.clear()`)
    await page.close()
  }
}, 30_000)

test("drawing from the active pill restores focus on Done and clears on manual takeover", async () => {
  const page = await open(1440)
  try {
    await grant(page, chromeGrant("active"))
    await settled(page)
    const draw = 'button[aria-label="Draw on this page"]'
    await page.evaluate(`document.querySelector('${draw}').click()`)
    await wait(page, `document.querySelector('.interaction-control__screen-ink')?.dataset.pen === 'true'`)
    await page.mouse("mousePressed", 400, 450)
    await page.mouse("mouseMoved", 500, 550)
    await page.mouse("mouseReleased", 500, 550)
    expect(await page.evaluate(`document.querySelectorAll('.interaction-control__screen-ink path').length`)).toBe(1)
    await page.evaluate(`document.querySelector('.interaction-draw-tools button[aria-label="Done drawing"]').click()`)
    expect(await page.evaluate(`document.activeElement === document.querySelector('${draw}')`)).toBe(true)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.interaction-control__screen-ink')).pointerEvents`)).toBe("none")
    await grant(page, chromeGrant("paused"))
    await wait(page, `!document.querySelector('.interaction-control__screen-ink')`)
    expect(await page.evaluate(`document.querySelectorAll('${draw}').length`)).toBe(0)
    expect(await page.evaluate(`requestLog.filter(call => call.operation === 'session.interaction.resume')`)).toEqual([])
  } finally { await page.close() }
}, 30_000)
