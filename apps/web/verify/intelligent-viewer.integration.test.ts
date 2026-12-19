import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeNumber, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4751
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
const quiet = async (page: Page) => {
  const deadline = performance.now() + 15_000
  let last = -1
  let steady = 0
  while (performance.now() < deadline) {
    const count = await page.evaluate(`window.requestLog.length`, decodeNumber)
    steady = count === last ? steady + 1 : 0
    last = count
    if (steady >= 12) return
    await Bun.sleep(25)
  }
  throw new Error("Timed out waiting for background requests to settle")
}
const editor = el(".composer-resident:not([inert]) .composer__input")

const open = async (width = 1440, height = 900, view = "focus") => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.setReducedMotion(true)
  await page.navigate(`${url}?scenario=connected-evidence-${width >= 1000 ? 1440 : 390}&sessionView=${view}&theme=light`)
  await until(page, `!!${editor}`, "composer")
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: Date.now()} }], [], false)`)
  await quiet(page)
  return page
}
const block = (id: string) => `[data-block="${id}"]`
const press = (page: Page, selector: string) => page.evaluate(`${el(selector)}.click()`)
const completed = async (page: Page, name: string, id: string) => {
  await completedWithoutSettling(page, name, id)
  await quiet(page)
}
const completedWithoutSettling = async (page: Page, name: string, id: string) => {
  const message = `{ id:'${id}', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(await corpus(name))} }], time:{ created: 9100, completed: 9200 } }`
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Can you break down a 50 mm lens in 3D and show me how aperture works?', time: {created: 9000} }, ${message}], [], false)`)
}
const fit = async (page: Page, width: number) => {
  await page.evaluate(`${el(block("lens"))}.style.inlineSize = '${width}px'`)
  await until(page, `Math.abs(${el(block("lens"))}.clientWidth - ${width}) < 1`, `block ${width}px wide`)
}
const columns = (page: Page, selector = ".intelligent-block__body") => page.evaluate(`getComputedStyle(${el(`${block("lens")} ${selector}`)}).gridTemplateColumns.split(' ').length`, decodeNumber)
const track = (page: Page) => page.evaluate(`getComputedStyle(${el(`${block("lens")} .intelligent-block__body`)}).gridTemplateColumns`, decodeString)

test("V5 block geometry: 57px head, 20px radius, one column up to and including 810px, a 263px inspector from 810px up, a wrapping header at 535px and below, and Expand always one column", async () => {
  const page = await open()
  try {
    await completed(page, "lens", "msg_lens_layout")
    await until(page, `!!${el(`${block("lens")} .intelligent-block__body`)}`, "lens body")
    expect(await page.evaluate(`${el(block("lens"))}.dataset.layout`, decodeString)).toBe("wide")
    expect(await page.evaluate(`getComputedStyle(${el(block("lens"))}).borderTopLeftRadius`, decodeString)).toBe("20px")
    expect(await page.evaluate(`${el(`${block("lens")} .intelligent-block__head`)}.getBoundingClientRect().height`, decodeNumber)).toBeGreaterThanOrEqual(57)
    expect(await page.evaluate(`getComputedStyle(${el(`${block("lens")} .intelligent-block__head`)}).minHeight`, decodeString)).toBe("57px")
    for (const width of [500, 535, 600, 735, 740, 780, 809, 810]) {
      await fit(page, width)
      expect(await columns(page), `${width}px`).toBe(1)
    }
    for (const width of [811, 900, 1100]) {
      await fit(page, width)
      const tracks = (await track(page)).split(" ")
      expect(tracks, `${width}px`).toHaveLength(2)
      expect(tracks[1], `${width}px`).toBe("263px")
    }
    await fit(page, 900)
    await press(page, `${block("lens")} [data-action="expand"]`)
    await until(page, `${el(block("lens"))}.dataset.expanded === "true"`, "expanded")
    expect(await columns(page), "expanded").toBe(1)
    await press(page, `${block("lens")} [data-action="expand"]`)
    await until(page, `!${el(block("lens"))}.dataset.expanded`, "collapsed")
    expect((await track(page)).split(" ")).toHaveLength(2)
    for (const width of [535, 400]) {
      await fit(page, width)
      expect(await page.evaluate(`getComputedStyle(${el(`${block("lens")} .intelligent-block__head`)}).flexWrap`, decodeString), `${width}px`).toBe("wrap")
    }
    for (const width of [536, 700, 900]) {
      await fit(page, width)
      expect(await page.evaluate(`getComputedStyle(${el(`${block("lens")} .intelligent-block__head`)}).flexWrap`, decodeString), `${width}px`).toBe("nowrap")
    }
  } finally { await page.close() }
}, 60_000)

test("R10: expanding at the rem and inspector boundaries keeps camera, focus and controls on Escape", async () => {
  const page = await open()
  try {
    await completed(page, "lens", "msg_lens_resizing")
    const root = el(block("lens"))
    const canvas = el(`${block("lens")} canvas[data-yaw]`)
    const expand = el(`${block("lens")} [data-action="expand"]`)
    await until(page, `!!${canvas}`, "the rendered lens")
    const rem = await page.evaluate(`parseFloat(getComputedStyle(document.documentElement).fontSize)`, decodeNumber)
    for (const width of [45.99 * rem, 46 * rem, 46.01 * rem, 809, 810, 811]) {
      await fit(page, width)
      const yaw = await page.evaluate(`${canvas}.dataset.yaw`, decodeString)
      await page.evaluate(`${canvas}.focus({preventScroll:true})`)
      await page.pressKey("ArrowRight", "ArrowRight", 39)
      await until(page, `${canvas}.dataset.yaw !== ${JSON.stringify(yaw)}`, "camera rotation")
      const rotated = await page.evaluate(`${canvas}.dataset.yaw`, decodeString)
      await page.evaluate(`${expand}.focus(); ${expand}.click()`)
      await until(page, `${root}.dataset.expanded === 'true'`, "expanded lens")
      expect(await columns(page)).toBe(1)
      expect(await page.evaluate(`${root}.scrollWidth <= ${root}.clientWidth`), `overflow at ${width}`).toBe(true)
      await page.pressEscape()
      await until(page, `!${root}.dataset.expanded && document.activeElement === ${expand}`, "collapsed lens with retained focus")
      expect(await page.evaluate(`${canvas}.dataset.yaw`, decodeString)).toBe(rotated)
      expect(await columns(page)).toBe(width > 810 ? 2 : 1)
    }
  } finally { await page.close() }
}, 60_000)

test("V5 inspector: a 282px inspector from a 1600px window up, and 263px below it", async () => {
  for (const [window, inspector] of [[1599, "263px"], [1600, "282px"]] as const) {
    const page = await open(window, 900)
    try {
      await completed(page, "lens", `msg_lens_inspector_${window}`)
      await until(page, `!!${el(`${block("lens")} .intelligent-block__body`)}`, "lens body")
      expect(await page.evaluate(`${el(block("lens"))}.clientWidth`, decodeNumber), `${window}px window block`).toBeGreaterThan(811)
      expect((await track(page)).split(" "), `${window}px window`).toHaveLength(2)
      expect((await track(page)).split(" ")[1], `${window}px window`).toBe(inspector)
    } finally { await page.close() }
  }
}, 60_000)

test("V5 compact: the viewer keeps a 16px radius on a phone", async () => {
  const page = await open(390, 844)
  try {
    await completed(page, "lens", "msg_lens_compact")
    await until(page, `!!${el(`${block("lens")} .intelligent-block__body`)}`, "lens body")
    expect(await page.evaluate(`getComputedStyle(${el(block("lens"))}).borderTopLeftRadius`, decodeString)).toBe("16px")
  } finally { await page.close() }
}, 60_000)

test("V6 dial: the lens leads its values with a responsive iris dial (63px default, 54px medium-height wide, 49px at 810px, 39px at 535px) beside the f-number, selected or not, and a block with nothing driven has none", async () => {
  const page = await open()
  try {
    await completed(page, "lens", "msg_lens_dial")
    await until(page, `!!${el(`${block("lens")} [data-dial]`)}`, "dial")
    await page.evaluate(`${el(canvas)}.focus()`)
    await page.pressKey("Escape", "Escape", 27)
    await until(page, `${el(`${block("lens")} .scene-view__part[aria-pressed="true"]`)} === null`, "nothing selected")
    const box = (selector: string) => page.evaluate(`JSON.stringify((r => [r.left, r.top, r.width, r.height])(${el(selector)}.getBoundingClientRect()))`, decodeString).then(text => JSON.parse(text) as number[])
    const dial = await box(`${block("lens")} [data-dial="iris"]`)
    expect(dial[2]).toBe(63)
    expect(dial[3]).toBe(63)
    const primary = await box(`${block("lens")} .intelligent-block__panel [data-primary]`)
    expect(dial[0]! + dial[2]!).toBeLessThanOrEqual(primary[0]! + 1)
    expect(Math.abs(dial[1]! + dial[3]! / 2 - (primary[1]! + primary[3]! / 2))).toBeLessThan(primary[3]!)
    expect(await page.evaluate(`${el(`${block("lens")} [data-dial="iris"]`)}.querySelectorAll('path').length`, decodeNumber)).toBeGreaterThanOrEqual(9)
    const outline = `[...document.querySelectorAll('${block("lens")} [data-dial="iris"] path')].map(path => path.getAttribute('d')).join()`
    const shape = () => page.evaluate(outline, decodeString)
    const before = await shape()
    await setStop(page, 13)
    await until(page, `${outline} !== ${JSON.stringify(before)}`, "dial follows the stop")
    await page.setViewport(1440, 800)
    await until(page, `Math.round(${el(`${block("lens")} [data-dial="iris"]`)}.getBoundingClientRect().width) === 54`, "54px medium-height wide dial")
    const medium = await box(`${block("lens")} [data-dial="iris"]`)
    expect(medium[2]).toBe(54)
    expect(medium[3]).toBe(54)
    await fit(page, 810)
    await until(page, `Math.round(${el(`${block("lens")} [data-dial="iris"]`)}.getBoundingClientRect().width) === 49`, "49px dial at 810px")
    const stacked = await box(`${block("lens")} [data-dial="iris"]`)
    expect(stacked[2]).toBe(49)
    expect(stacked[3]).toBe(49)
    await fit(page, 535)
    await until(page, `Math.round(${el(`${block("lens")} [data-dial="iris"]`)}.getBoundingClientRect().width) === 39`, "39px dial at 535px")
    const compact = await box(`${block("lens")} [data-dial="iris"]`)
    expect(compact[2]).toBe(39)
    expect(compact[3]).toBe(39)
    await completed(page, "queue", "msg_queue_dial")
    expect(await page.evaluate(`document.querySelectorAll('${block("queue")} [data-dial]').length`, decodeNumber)).toBe(0)
  } finally { await page.close() }
}, 60_000)

const setStop = (page: Page, value: number) => page.evaluate(`(() => { const input = document.querySelector(${JSON.stringify(`${block("lens")} [data-input="stop"] input[type=number]`)}); input.focus(); input.value = '${value}'; input.dispatchEvent(new Event('change', { bubbles: true })); input.blur() })()`)
const openMoving = async () => {
  const page = await browser.openPage()
  await page.setViewport(1440, 900)
  await page.setReducedMotion(false)
  await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
  await until(page, `!!${editor}`, "composer")
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: Date.now()} }], [], false)`)
  await quiet(page)
  return page
}
const stopInput = `${block("lens")} [data-input="stop"] input[type=number]`
const canvas = `${block("lens")} canvas`
const settleOf = (page: Page, attribute: string, act: string, within = 3000) => page.evaluate(`new Promise(resolve => {
  const node = document.querySelector(${JSON.stringify(canvas)})
  const set = value => { const input = document.querySelector(${JSON.stringify(stopInput)}); input.focus(); input.value = String(value); input.dispatchEvent(new Event('change', { bubbles: true })); input.blur() }
  const start = performance.now()
  let changed = -1
  matchMedia('(prefers-reduced-motion: reduce)').addEventListener('change', () => { changed = performance.now() })
  new MutationObserver(() => { changed = performance.now() }).observe(document.documentElement, { attributes: true, attributeFilter: ['data-animations'] })
  let seen = false
  let last = 0
  let gaps = 0
  ;${act}
  const tick = now => {
    const on = node.hasAttribute('${attribute}')
    if (on) { if (!seen) window.__glideStarted = true; seen = true; last = now }
    else if (seen) return resolve([now - start, last - start, gaps, changed < 0 ? -1 : changed - start, changed < 0 ? -1 : now - changed])
    if (!on && !seen && now - start > 400) gaps++
    if (now - start > ${within}) return resolve([-1, -1, gaps, -1, -1])
    requestAnimationFrame(tick)
  }
  requestAnimationFrame(tick)
})`, decodeArray(decodeNumber)).then(([ms, last, gaps, changed, after]) => ({ ms: ms!, last: last!, gaps: gaps!, changed: changed!, after: after! }))
const flipStop = "set(Number(document.querySelector(" + JSON.stringify(stopInput) + ").value) === 13 ? 4 : 13)"
const flipAssembly = `[...document.querySelectorAll(${JSON.stringify(`${block("lens")} [data-action]`)})].find(button => ['explode', 'assemble'].includes(button.dataset.action) && button.getAttribute('aria-pressed') === 'false').click()`
const explodeValue = (page: Page) => page.evaluate(`${el(`${block("lens")} .scene-view__explode input[type=number]`)}.value`, decodeString)
const interrupted = async (page: Page, attribute: string, act: string, apply: (page: Page) => Promise<unknown>, undo: (page: Page) => Promise<unknown>) => {
  await page.evaluate(`window.__glideStarted = false`)
  const running = settleOf(page, attribute, act)
  await until(page, `window.__glideStarted === true`, `${attribute} started`)
  await apply(page)
  const glide = await running
  await undo(page)
  return glide
}
const cdpReduced = (page: Page) => page.setReducedMotion(true)
const cdpMotion = (page: Page) => page.setReducedMotion(false)
const animationsOff = (page: Page) => page.evaluate(`document.documentElement.dataset.animations = 'off'`)
const animationsOn = (page: Page) => page.evaluate(`delete document.documentElement.dataset.animations`)
const ready = async (page: Page, id: string) => {
  await completed(page, "lens", id)
  await until(page, `Number(${el(canvas)}?.dataset.triangles) > 0`, "lens scene")
  await until(page, `!${el(canvas)}.hasAttribute('data-model-glide')`, "first scene placed")
}

test("M4 motion: a preview settles the model in 450 ms and a distinct assembly glide takes 740 ms", async () => {
  const page = await openMoving()
  try {
    await ready(page, "msg_lens_motion")
    const model = await settleOf(page, "data-model-glide", flipStop)
    expect(model.ms).toBeGreaterThanOrEqual(450)
    expect(model.ms).toBeLessThan(700)
    expect(model.gaps).toBe(0)
    expect(await page.evaluate(`${el(canvas)}.hasAttribute('data-assembly-glide')`)).toBe(false)
    const exploding = await settleOf(page, "data-assembly-glide", flipAssembly)
    expect(exploding.ms).toBeGreaterThanOrEqual(740)
    expect(exploding.ms).toBeLessThan(1100)
    expect(await page.evaluate(`${el(canvas)}.hasAttribute('data-model-glide')`)).toBe(false)
    expect(exploding.ms - model.ms).toBeGreaterThanOrEqual(100)
    expect(exploding.ms).toBeGreaterThan(model.last + 200)
    const assembling = await settleOf(page, "data-assembly-glide", flipAssembly)
    expect(assembling.ms).toBeGreaterThanOrEqual(740)
    expect(assembling.ms).toBeLessThan(1100)
    const yawOf = () => page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)
    const home = await yawOf()
    await page.evaluate(`${el(canvas)}.focus()`)
    await page.pressKey("ArrowRight", "ArrowRight", 39, "")
    await until(page, `${el(canvas)}.dataset.yaw !== ${JSON.stringify(home)}`, "camera turned")
    const turned = await yawOf()
    const reset = await settleOf(page, "data-camera-glide", `document.querySelector(${JSON.stringify(`${block("lens")} [aria-label="Reset camera"]`)}).click()`)
    expect(reset.ms).toBeGreaterThanOrEqual(450)
    expect(reset.ms).toBeLessThan(700)
    expect(reset.gaps).toBe(0)
    expect(await yawOf()).toBe(home)
    expect(turned).not.toBe(home)
    const fit = await settleOf(page, "data-camera-glide", `node.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }))`)
    expect(fit.ms).toBeGreaterThanOrEqual(450)
    expect(fit.ms).toBeLessThan(700)
  } finally { await page.close() }
}, 60_000)

test("M4 motion: a reversal mid-glide continues from the current pose without a gap, and system reduced motion or the app animations switch finish a running glide at once", async () => {
  const page = await openMoving()
  try {
    await ready(page, "msg_lens_reversal")
    const reversed = await settleOf(page, "data-model-glide", "set(0); setTimeout(() => set(13), 150)")
    expect(reversed.ms).toBeGreaterThanOrEqual(150 + 450)
    expect(reversed.ms).toBeLessThan(900)
    expect(reversed.gaps).toBe(0)

    const system = await interrupted(page, "data-model-glide", flipStop, cdpReduced, cdpMotion)
    expect(system.changed).toBeGreaterThan(0)
    expect(system.changed).toBeLessThan(450)
    expect(system.after).toBeLessThan(250)

    const app = await interrupted(page, "data-model-glide", flipStop, animationsOff, animationsOn)
    expect(app.changed).toBeGreaterThan(0)
    expect(app.changed).toBeLessThan(450)
    expect(app.after).toBeLessThan(250)

    const before = await explodeValue(page)
    const assembly = await interrupted(page, "data-assembly-glide", flipAssembly, cdpReduced, cdpMotion)
    expect(assembly.changed).toBeGreaterThan(0)
    expect(assembly.changed).toBeLessThan(740)
    expect(assembly.after).toBeLessThan(250)
    expect(await explodeValue(page)).toBe(before === "0" ? "100" : "0")
    const toggled = await explodeValue(page)
    const switched = await interrupted(page, "data-assembly-glide", flipAssembly, animationsOff, animationsOn)
    expect(switched.changed).toBeGreaterThan(0)
    expect(switched.changed).toBeLessThan(740)
    expect(switched.after).toBeLessThan(250)
    expect(await explodeValue(page)).toBe(toggled === "0" ? "100" : "0")
  } finally { await page.close() }
}, 60_000)

test("Timeline: a previewed snapshot card scrolls fully clear of the composer at desktop and phone widths", async () => {
  for (const [width, height] of [[1440, 900], [390, 844]] as const) {
    const page = await open(width, height, "focus")
    try {
      await completed(page, "lens", `msg_lens_clear_${width}`)
      await until(page, `Number(${el(canvas)}?.dataset.triangles) > 0`, "lens scene")
      const stop = `${block("lens")} [data-input="stop"] input[type=number]`
      const save = `[...document.querySelectorAll('${block("lens")} .scenario__actions button')].find(b => b.textContent === 'Save scenario').click()`
      await page.evaluate(`(() => { const input = ${el(stop)}; input.focus(); input.value = '13'; input.dispatchEvent(new Event('change', { bubbles: true })); input.blur() })()`)
      await page.evaluate(save)
      await until(page, `document.querySelectorAll('${block("lens")} [data-saved]').length === 1`, "saved")
      await page.evaluate(`[...document.querySelectorAll('.atelier-tabs [role=tab]')].find(t => t.textContent.trim().toLowerCase() === 'timeline').click()`)
      const trail = `[data-answer-trail="lens"]`
      await until(page, `!!${el(trail)}`, "timeline trail")
      await press(page, `${trail} [data-trail-saved]:nth-child(1) [data-action="preview"]`)
      await until(page, `!!${el("[data-snapshot-inspector]")}`, "snapshot preview")
      const gap = await page.evaluate(`(() => {
        const card = ${el("[data-snapshot-inspector]")}
        const composer = ${el(".composer-resident:not([inert])")}
        let scroller = card.parentElement
        while (scroller && !(scroller.scrollHeight > scroller.clientHeight && /(auto|scroll)/.test(getComputedStyle(scroller).overflowY))) scroller = scroller.parentElement
        if (scroller) scroller.scrollTop = scroller.scrollHeight
        return new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => {
          const rect = card.getBoundingClientRect()
          const field = composer.getBoundingClientRect()
          const actions = [...card.querySelectorAll('button')].map(button => button.getBoundingClientRect().bottom)
          card.scrollIntoView({ block: 'start', behavior: 'instant' })
          requestAnimationFrame(() => resolve([field.top - rect.bottom, field.top - Math.max(...actions), card.getBoundingClientRect().top]))
        })))
      })()`, decodeArray(decodeNumber))
      expect(gap[0], `${width}px card bottom clears the composer`).toBeGreaterThanOrEqual(0)
      expect(gap[1], `${width}px action buttons clear the composer`).toBeGreaterThanOrEqual(0)
      expect(gap[2], `${width}px card top can be scrolled into view`).toBeGreaterThanOrEqual(0)
    } finally { await page.close() }
  }
}, 90_000)
