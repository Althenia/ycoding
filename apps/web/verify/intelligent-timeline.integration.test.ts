import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4742
const url = `http://127.0.0.1:${port}/verify/remote.html`
const corpus = (name: string) => Bun.file(`${import.meta.dir}/../../schema/tests/fixtures/ui-v2/${name}.md`).text()
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "--no-install", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore" })
  for (let i = 0; i < 100; i++) {
    if (await fetch(url).then(response => response.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const el = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`
const until = async (page: Page, expression: string, label = expression) => {
  const deadline = performance.now() + 20_000
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}
const editor = el(".composer-resident:not([inert]) .composer__input")

const open = async (width = 1440, height = 900, view = "focus", theme = "light") => {
  const page = await browser.openPage()
  await page.navigate(url)
  await page.evaluate(`localStorage.clear()`)
  await page.setViewport(width, height)
  await page.setReducedMotion(true)
  await page.navigate(`${url}?scenario=connected-evidence-${width >= 1000 ? 1440 : 390}&sessionView=${view}&theme=${theme}`)
  await until(page, `!!${editor}`, "composer")
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: Date.now()} }], [], false)`)
  return page
}
const block = (id: string) => `[data-block="${id}"]`
const setNumber = (page: Page, selector: string, value: number) => page.evaluate(`(() => {
  const input = ${el(selector)}
  input.focus(); input.value = '${value}'
  input.dispatchEvent(new Event('change', { bubbles: true })); input.blur()
})()`)
const press = (page: Page, selector: string) => page.evaluate(`${el(selector)}.click()`)
const completed = async (page: Page, name: string, id: string) => {
  const message = `{ id:'${id}', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(await corpus(name))} }], time:{ created: 9100, completed: 9200 } }`
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Can you break down a 50 mm lens in 3D and show me how aperture works?', time: {created: 9000} }, ${message}], [], false)`)
}


const save = (page: Page) => page.evaluate(`[...document.querySelectorAll('${block("lens")} .scenario__actions button')].find(b => b.textContent === 'Save scenario').click()`)
const tab = (page: Page, name: string) => page.evaluate(`[...document.querySelectorAll('.atelier-tabs [role=tab]')].find(t => t.textContent.trim().toLowerCase() === '${name}').click()`)
const trail = `[data-answer-trail="lens"]`
const measure = (page: Page) => page.evaluate(`(() => {
  const box = (node) => { const r = node.getBoundingClientRect(); return { left: r.left, right: r.right, width: r.width } }
  const trail = document.querySelector('${trail}')
  const row = trail.closest('.swimlanes__row')
  const card = row.querySelector('.swimlanes__card')
  const inspector = trail.querySelector('[data-snapshot-inspector]')
  return { trail: box(trail), card: box(card), inspector: inspector ? box(inspector) : null, viewport: innerWidth, page: document.documentElement.scrollWidth, saved: trail.querySelectorAll('[data-trail-saved]').length }
})()`, decodeRecord)
const num = (value: unknown) => decodeNumber(value)
const reads = (key: "trail" | "card" | "inspector", metrics: Record<string, unknown>) => decodeRecord(metrics[key])

const journeys = [[1440, 900, "light"], [1440, 900, "dark"], [1100, 760, "light"], [1000, 600, "dark"], [390, 844, "light"]] as const

for (const [width, height, theme] of journeys) test(`timeline trail fills the reply card column at ${width}×${height} in ${theme}, with its preview and restore inside it`, async () => {
  const page = await open(width, height, "focus", theme)
  try {
    await completed(page, "lens", "msg_lens")
    await until(page, `Number(${el(`${block("lens")} canvas`)}?.dataset.triangles) > 0`, "lens scene")
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 13)
    await save(page)
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 0)
    await save(page)
    await until(page, `document.querySelectorAll('${block("lens")} [data-saved]').length === 2`, "two saved")
    await tab(page, "timeline")
    await until(page, `!!${el(trail)}`, "timeline trail")
    const fits = (metrics: Record<string, unknown>) => {
      const trailBox = reads("trail", metrics)
      const cardBox = reads("card", metrics)
      expect(Math.abs(num(trailBox["left"]) - num(cardBox["left"])), "trail starts at the card edge").toBeLessThanOrEqual(1)
      expect(num(trailBox["width"]) + 1, "trail is as wide as the card").toBeGreaterThanOrEqual(num(cardBox["width"]))
      expect(num(trailBox["right"])).toBeLessThanOrEqual(num(metrics["viewport"]) + 1)
      expect(num(metrics["page"]), "no horizontal page overflow").toBeLessThanOrEqual(num(metrics["viewport"]))
    }
    fits(await measure(page))
    await press(page, `${trail} [data-trail-saved]:nth-child(1) [data-action="preview"]`)
    await until(page, `!!${el("[data-snapshot-inspector]")}`, "snapshot preview")
    const previewing = await measure(page)
    fits(previewing)
    expect(num(reads("inspector", previewing)["width"])).toBeLessThanOrEqual(num(reads("trail", previewing)["width"]) + 1)
    await press(page, `${trail} [data-action="back"]`)
    await press(page, `${trail} [data-trail-saved]:nth-child(1) [data-action="restore"]`)
    await until(page, `document.querySelectorAll('${trail} [data-trail-saved]').length === 3`, "restore appended")
    fits(await measure(page))
    await tab(page, "focus")
    await until(page, `!!${el(`${block("lens")} [data-output="light"]`)}`, "focus again")
    await page.setViewport(Math.max(360, Math.round(width * 0.8)), height)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`), "resized Focus does not overflow").toBe(true)
    expect(decodeString(await page.evaluate(`document.querySelector('${block("lens")} [data-output="light"]').textContent`))).not.toBe("")
  } finally { await page.close() }
}, 120_000)

const live = `[data-timeline-live]`
const rect = (page: Page, selector: string) => page.evaluate(`JSON.stringify((r => [r.left, r.top, r.right, r.bottom])(${el(selector)}.getBoundingClientRect()))`, decodeString).then(text => JSON.parse(text) as number[])

for (const [width, height, theme] of [[1440, 900, "dark"], [1100, 760, "light"], [1000, 600, "dark"], [950, 816, "dark"]] as const) test(`timeline live view at ${width}×${height} in ${theme}: the full viewer with its controls and Save sits beside the events, once`, async () => {
  const page = await open(width, height, "timeline", theme)
  try {
    await completed(page, "lens", "msg_live")
    await until(page, `Number(${el(`${live} ${block("lens")} canvas`)}?.dataset.triangles) > 0`, "live scene")
    const checkViewer = async () => {
      expect(await page.evaluate(`document.querySelectorAll('${block("lens")}').length`, decodeNumber), "one viewer in the document").toBe(1)
      expect(await page.evaluate(`document.querySelectorAll('canvas').length`, decodeNumber), "one scene canvas").toBe(1)
      for (const control of [`[data-action="explode"]`, `[data-action="assemble"]`, `[data-action="save"]`, `[aria-label="Reset camera"]`, `[data-action="expand"]`]) {
        expect(await page.evaluate(`!!${el(`${live} ${block("lens")} ${control}`)}`), control).toBe(true)
      }
    }
    await checkViewer()
    if (width < 1440) {
      const dock = '#session-companion-panel:not([inert])[data-mode="docked"][data-edge="right"]'
      const stacked = await rect(page, live)
      const below = await rect(page, ".swimlanes")
      const panel = await rect(page, dock)
      expect(stacked[3]!, "the live view stacks above the events in the narrow reader").toBeLessThanOrEqual(below[1]! + 1)
      expect(Math.max(stacked[2]!, below[2]!), "both clear the companion").toBeLessThanOrEqual(panel[0]! + 1)
      await press(page, `${dock} [aria-label="Close Session companion"]`)
      await until(page, `!${el("#session-companion-panel")}`, "closed companion")
      await checkViewer()
    }
    const events = await rect(page, `.swimlanes`)
    const pane = await rect(page, live)
    expect(pane[0]!, "the live view starts beside the events").toBeGreaterThanOrEqual(events[2]! - 1)
    expect(pane[2]!).toBeLessThanOrEqual(width + 1)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`), "no horizontal overflow").toBe(true)
    expect(await page.evaluate(`!!${el(`.swimlanes ${trail}`)}`), "the scenario trail stays with the events").toBe(true)
    await press(page, `${live} .scene-view__part[data-part="focus-ring"]`)
    await setNumber(page, `${live} ${block("lens")} [data-input="stop"] input[type=number]`, 13)
    await save(page)
    await until(page, `document.querySelectorAll('${trail} [data-trail-saved]').length === 1`, "saved beside the events")
    await tab(page, "focus")
    await until(page, `!!${el(`${block("lens")} [data-output="light"]`)}`, "focus again")
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")}').length`, decodeNumber), "still one viewer").toBe(1)
    expect(await page.evaluate(`${el(`${block("lens")} .scene-view__part[data-part="focus-ring"]`)}.getAttribute("aria-pressed")`, decodeString), "the selection is the same state").toBe("true")
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="stop"] input[type=number]`)}.value`, decodeString)).toBe("13")
  } finally { await page.close() }
}, 120_000)

test("timeline live view at 390×844: the viewer stacks above the events and Save stays reachable", async () => {
  const page = await open(390, 844, "timeline", "light")
  try {
    await completed(page, "lens", "msg_live_narrow")
    await until(page, `Number(${el(`${live} ${block("lens")} canvas`)}?.dataset.triangles) > 0`, "live scene")
    const pane = await rect(page, live)
    const events = await rect(page, ".swimlanes")
    expect(pane[3]!, "the phone viewer stacks above the events").toBeLessThanOrEqual(events[1]! + 1)
    const save = await rect(page, `${live} [data-action="save"]`)
    expect(save[0]!).toBeGreaterThanOrEqual(0)
    expect(save[2]!).toBeLessThanOrEqual(391)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`), "no horizontal overflow").toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('canvas').length`, decodeNumber)).toBe(1)
  } finally { await page.close() }
}, 120_000)
