import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { launchBrowser, type Page } from "./cdp"

const port = 4471
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
const captures = process.env.YCODING_WEB_CAPTURE_DIR
const url = `http://127.0.0.1:${port}/verify/voice-audio-fixture.html`
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore",
  })
  for (let attempt = 0; attempt < 80; attempt++) {
    if (await fetch(url).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 1440, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Voice fixture did not start")
}, 60_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited }, 30_000)

async function capture(page: Page, name: string) {
  if (!captures) return
  await page.evaluate(`document.fonts.ready.then(() => true)`)
  await waitFor(page, `!document.querySelector('dialog.voice-lab')?.getAnimations().some(animation => animation.animationName === 'voice-lab-fade' && animation.playState === 'running')`)
  mkdirSync(captures, { recursive: true })
  writeFileSync(join(captures, `${name}.png`), Buffer.from(await page.screenshot(), "base64"))
}

async function open(page: Page, width: number, height: number, theme: string, query = "") {
  if (width < 500) await page.setMobileViewport(width, height)
  else await page.setViewport(width, height)
  await page.navigate(url + query)
  await page.evaluate(`localStorage.clear()`)
  await page.navigate(url + query)
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`typeof window.voiceOpen === 'function'`); attempt++) await Bun.sleep(25)
  await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
  await page.evaluate(`window.voiceOpen()`)
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('dialog.voice-lab')?.open === true`); attempt++) await Bun.sleep(25)
}

const click = (page: Page, selector: string) => page.evaluate(`document.querySelector(${JSON.stringify(selector)}).click()`)
const tab = (page: Page, name: string) => page.evaluate(`[...document.querySelectorAll('.voice-lab__tabs button')].find((button) => button.textContent.trim() === ${JSON.stringify(name)}).click()`)
const press = async (page: Page, selector: string, index = 0) => {
  const box = await page.evaluate(`(() => { const element = document.querySelectorAll(${JSON.stringify(selector)})[${index}]; element.scrollIntoView({ block: "center" }); const box = element.getBoundingClientRect(); return [box.x + box.width / 2, box.y + box.height / 2] })()`) as [number, number]
  await page.mouse("mouseMoved", box[0], box[1])
  await page.mouse("mousePressed", box[0], box[1])
  await page.mouse("mouseReleased", box[0], box[1])
}
const rect = (page: Page, selector: string) => page.evaluate(`(() => { const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return { x: box.x, y: box.y, width: box.width, height: box.height } })()`) as Promise<{ x: number; y: number; width: number; height: number }>

test("Voice & audio matches the reference geometry and fits every viewport in both themes", async () => {
  for (const [width, height] of [[1440, 900], [1000, 600], [390, 844]] as const) for (const theme of ["dark", "light"]) {
    const page = await browser!.openPage()
    try {
      await open(page, width, height, theme)
      const panel = await rect(page, "dialog.voice-lab")
      expect(panel.width).toBe(Math.min(676, width - (width <= 610 ? 18 : 28)))
      expect(Math.abs(panel.x + panel.width / 2 - width / 2)).toBeLessThanOrEqual(1)
      expect(panel.y).toBeGreaterThanOrEqual(0)
      expect(panel.y + panel.height).toBeLessThanOrEqual(height)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('dialog.voice-lab')).borderTopLeftRadius`)).toBe(width <= 610 ? "16px" : "22px")
      expect(await page.evaluate(`getComputedStyle(document.querySelector('dialog.voice-lab')).fontFamily`)).toContain("Geist Pixel Square")
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-lab__choice[data-selected="true"] .voice-lab__disc')).backgroundColor`)).toBe(theme === "dark" ? "rgb(115, 227, 189)" : "rgb(6, 106, 82)")
      const hero = await rect(page, ".voice-lab__hero")
      expect(hero.height).toBeGreaterThanOrEqual(width <= 610 ? 105 : 120)
      expect(hero.y).toBeGreaterThanOrEqual((await rect(page, ".voice-lab__head")).y + (await rect(page, ".voice-lab__head")).height - 1)
      if (width === 1440) expect(hero.height).toBe(120)
      expect((await rect(page, ".voice-lab__listen")).width).toBe(width <= 610 ? 44 : 48)
      expect(await page.evaluate(`document.querySelectorAll('.voice-lab__bars b').length`)).toBe(96)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      expect(await page.evaluate(`(() => { const foot = document.querySelector('.voice-lab__foot').getBoundingClientRect(); const dialog = document.querySelector('dialog.voice-lab').getBoundingClientRect(); return foot.bottom <= dialog.bottom + 0.5 })()`)).toBe(true)
      const disclosure = `(() => { const note = [...document.querySelectorAll('dialog p')].find((item) => item.textContent.includes('Gemini Live') && item.textContent.includes('charge')); if (!note) return false; const box = note.getBoundingClientRect(); return document.elementFromPoint(box.x + 4, box.y + box.height / 2) === note })()`
      expect(await page.evaluate(disclosure)).toBe(true)
      await capture(page, `voice-${width}x${height}-${theme}`)
      await tab(page, "Persona")
      expect(await page.evaluate(`document.querySelectorAll('.voice-lab__personas .voice-lab__choice').length`)).toBe(3)
      expect(await page.evaluate(disclosure)).toBe(true)
      await capture(page, `persona-${width}x${height}-${theme}`)
      await tab(page, "Sounds")
      expect(await page.evaluate(`document.querySelectorAll('.voice-lab__cues button').length`)).toBe(3)
      await capture(page, `sounds-${width}x${height}-${theme}`)
    } finally { await page.close() }
  }
}, 60_000)

test("Voice tab at 1440x900 sits at the reference positions with source and language on one line", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, 1440, 900, "dark")
    const near = (actual: number, expected: number) => expect(Math.abs(actual - expected)).toBeLessThanOrEqual(1)
    const panel = await rect(page, "dialog.voice-lab")
    ;[panel.x, 382, panel.y, 138, panel.width, 676, panel.height, 624].forEach((value, index, list) => { if (index % 2 === 0) near(value, list[index + 1]!) })
    const hero = await rect(page, ".voice-lab__hero")
    near(hero.y, 202)
    near(hero.x, 407)
    near(hero.width, 626)
    near(hero.height, 120)
    const selects = await page.evaluate(`[...document.querySelectorAll('.voice-lab__source select')].map((select) => { const box = select.getBoundingClientRect(); return [box.y, box.height, box.x] })`) as number[][]
    expect(selects.length).toBe(2)
    near(selects[0]![0]!, 391)
    near(selects[0]![1]!, 28)
    near(selects[1]![0]!, selects[0]![0]!)
    expect(selects[1]![2]!).toBeGreaterThan(selects[0]![2]!)
    expect(await page.evaluate(`document.querySelector('.voice-lab__source:last-child').getBoundingClientRect().right`)).toBeCloseTo(1033, 0)
    const list = await rect(page, ".voice-lab__voices")
    near(list.y, 431)
    near(list.height, 185)
    const rows = await page.evaluate(`[...document.querySelectorAll('.voice-lab__voices .voice-lab__choice')].slice(0, 3).map((row) => { const box = row.getBoundingClientRect(); return [box.y, box.height] })`) as number[][]
    rows.forEach((row) => near(row[1]!, 57))
    near(rows[1]![0]! - rows[0]![0]!, 64)
    near(rows[2]![0]! - rows[1]![0]!, 64)
    const save = await rect(page, ".voice-lab__save")
    near(save.y + save.height, 746)
    near(save.height, 34)
  } finally { await page.close() }
}, 30_000)

test("Persona and Sounds at 1440x900 sit at the reference geometry with the disclosure and Save always visible", async () => {
  const references = { Persona: { top: 122, height: 655, rowsTop: 406, rowsBottom: 631, rowHeight: 71 }, Sounds: { top: 136, height: 627, rowsTop: 420, rowsBottom: 605, rowHeight: 58 } } as const
  for (const theme of ["dark", "light"]) for (const name of ["Persona", "Sounds"] as const) {
    const expected = references[name]
    const page = await browser!.openPage()
    try {
      await open(page, 1440, 900, theme)
      await tab(page, name)
      const near = (actual: number, target: number, tolerance = 1) => expect(Math.abs(actual - target), `${name} ${theme}: ${actual} vs ${target}`).toBeLessThanOrEqual(tolerance)
      const panel = await rect(page, "dialog.voice-lab")
      near(panel.x, 382)
      near(panel.width, 676)
      near(panel.y, expected.top)
      near(panel.height, expected.height)
      const hero = await rect(page, ".voice-lab__hero")
      near(hero.y, expected.top + 65)
      near(hero.height, 120)
      const rows = await page.evaluate(`[...document.querySelectorAll('.voice-lab__choices .voice-lab__choice')].map((row) => { const box = row.getBoundingClientRect(); return [box.y, box.height] })`) as number[][]
      expect(rows.length).toBe(3)
      near(rows[0]![0]!, expected.rowsTop)
      near(rows[0]![1]!, expected.rowHeight)
      near(rows[2]![0]! + rows[2]![1]!, expected.rowsBottom)
      const save = await rect(page, ".voice-lab__save")
      near(save.y + save.height, expected.top + expected.height - 16)
      const foot = await rect(page, ".voice-lab__foot")
      near(foot.height, 66)
      const disclosure = await rect(page, ".voice-lab__disclosure")
      expect(disclosure.height).toBeLessThanOrEqual(35)
      expect(await page.evaluate(`(() => { const note = document.querySelector('.voice-lab__disclosure'); const box = note.getBoundingClientRect(); const lineup = document.querySelector('.voice-lab__lineup').getBoundingClientRect(); const restore = document.querySelector('.voice-lab__restore').getBoundingClientRect(); return /Gemini Live/.test(note.textContent) && /may charge for audio/.test(note.textContent) && box.left >= restore.right && box.right <= lineup.left + 0.5 && box.top >= document.querySelector('.voice-lab__foot').getBoundingClientRect().top && document.elementFromPoint(box.x + 4, box.y + box.height / 2) === note })()`)).toBe(true)
      expect(await page.evaluate(`(() => { const body = document.querySelector('.voice-lab__body'); body.scrollTop = 0; const top = document.querySelector('.voice-lab__foot').getBoundingClientRect().top; return [...body.querySelectorAll('.voice-lab__intro, .voice-lab__choice, .voice-lab__cues, .voice-lab__note')].every((item) => item.getBoundingClientRect().bottom <= top - 4) && body.scrollHeight <= body.clientHeight + 1 })()`)).toBe(true)
      if (name === "Persona") {
        expect(await page.evaluate(`document.querySelector('.voice-lab__personas + .voice-lab__note').textContent`)).toBe("Persona changes the wording and pace of a reply. Your coding model and permissions stay the same.")
        expect(await page.evaluate(`document.querySelector('.voice-lab__personas + .voice-lab__note').getBoundingClientRect().height`)).toBeLessThanOrEqual(18)
      } else expect(await page.evaluate(`document.querySelector('.voice-lab__cues + .voice-lab__note').textContent`)).toBe("Turning off cues keeps spoken replies on.")
      await capture(page, `${name.toLowerCase()}-reference-1440x900-${theme}`)
    } finally { await page.close() }
  }
}, 60_000)

test("Escape closes the panel without saving and returns focus to the control that opened it", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(url)
    await page.evaluate(`localStorage.clear()`)
    await page.navigate(url)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`typeof window.voiceOpen === 'function'`); attempt++) await Bun.sleep(25)
    await press(page, "#opener")
    await waitFor(page, `document.querySelector('dialog.voice-lab')?.open === true`)
    await tab(page, "Persona")
    await page.evaluate(`[...document.querySelectorAll('.voice-lab__personas .voice-lab__select')][2].click()`)
    await page.pressEscape()
    await waitFor(page, `document.querySelector('dialog.voice-lab') === null`)
    expect(await page.evaluate(`document.activeElement.id`)).toBe("opener")
    expect(await page.evaluate(`window.voiceSaved().persona`)).toBe("direct")
  } finally { await page.close() }
}, 30_000)

test("Escape dismisses only the open voice picker, then the dialog without saving or starting audio", async () => {
  const page = await browser!.openPage()
  try {
    await page.setMobileViewport(390, 844)
    await page.setReducedMotion(true)
    await page.navigate(url)
    const key = "ycoding.voice.v2:picker"
    const saved = JSON.stringify({ version: 2, source: "openaiRealtime", provider: "openaiRealtime", routeToken: "a".repeat(64), locale: "th" })
    await page.evaluate(`localStorage.setItem(${JSON.stringify(key)}, ${JSON.stringify(saved)})`)
    await page.navigate(`${url}?initialRuntime=picker`)
    await waitFor(page, `typeof window.voiceOpen === 'function'`)
    await press(page, "#opener")
    const source = `document.querySelector('#voice-lab-source')`
    await waitFor(page, `${source}?.value === 'openaiRealtime'`)
    expect(await page.evaluate(`[${source}.selectedOptions[0].label, ${source}.selectedOptions[0].disabled, document.querySelector('.voice-lab__save').disabled, document.querySelector('.voice-lab__listen').getAttribute('aria-disabled')]`)).toEqual(["OpenAI Realtime unavailable", true, true, "true"])
    await press(page, "#voice-lab-source")
    await waitFor(page, `${source}.matches(':open')`)
    await page.pressEscape()
    expect(await page.evaluate(`[document.querySelector('dialog.voice-lab')?.open, ${source}?.matches(':open'), document.activeElement.id, ${source}?.value]`)).toEqual([true, false, "voice-lab-source", "openaiRealtime"])
    await page.setMobileViewport(320, 568)
    await page.evaluate(`document.querySelector('#voice-lab-speed').scrollIntoView({ block: 'center' })`)
    expect(await page.evaluate(`(() => {
      const dialog = document.querySelector('dialog.voice-lab')
      const head = dialog.querySelector('.voice-lab__head').getBoundingClientRect()
      const foot = dialog.querySelector('.voice-lab__foot').getBoundingClientRect()
      const speed = dialog.querySelector('#voice-lab-speed')
      const box = speed.getBoundingClientRect()
      return [head.top - dialog.getBoundingClientRect().top, box.width >= 44, head.bottom <= box.top && box.bottom <= foot.top, document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) === speed]
    })()`)).toEqual([1, true, true, true])
    await page.pressEscape()
    await waitFor(page, `document.querySelector('dialog.voice-lab') === null`)
    expect(await page.evaluate(`[document.activeElement.id, localStorage.getItem(${JSON.stringify(key)}), window.voiceStarts(), window.voiceSent()]`)).toEqual(["opener", saved, [], []])
  } finally { await page.close() }
}, 30_000)

test("the cloud destination and cost stay visible beside Save on every tab of a short screen", async () => {
  for (const [width, height] of [[900, 380], [390, 420]] as const) {
    const page = await browser!.openPage()
    try {
      await open(page, width, height, "dark")
      for (const name of ["Voice", "Persona", "Sounds"]) {
        await tab(page, name)
        const visible = await page.evaluate(`(() => { const hit = (element) => { const box = element.getBoundingClientRect(); return box.width > 0 && box.bottom <= innerHeight && document.elementFromPoint(box.x + 4, box.y + box.height / 2) === element }; const note = [...document.querySelectorAll('dialog p')].find((item) => item.textContent.includes('Gemini Live') && item.textContent.includes('charge')); return !!note && hit(note) && hit(document.querySelector('.voice-lab__save')) })()`)
        expect(visible).toBe(true)
      }
      expect(Number(await page.evaluate(`document.querySelector('.voice-lab__foot').getBoundingClientRect().height / innerHeight`))).toBeLessThanOrEqual(0.3)
      expect(await page.evaluate(`(() => { const frame = document.querySelector('.voice-lab__scroll'); frame.scrollTop = frame.scrollHeight; return document.querySelector('.voice-lab__body').getBoundingClientRect().bottom <= document.querySelector('.voice-lab__foot').getBoundingClientRect().top + 1 })()`)).toBe(true)
      await capture(page, `short-${width}x${height}-dark`)
    } finally { await page.close() }
  }
}, 30_000)

test("at 200% and 300% zoom with reduced motion every control is reachable by keyboard, uncovered and beside the disclosure", async () => {
  for (const [width, height] of [[720, 450], [480, 300]] as const) {
    const page = await browser!.openPage()
    try {
      await page.setReducedMotion(true)
      await open(page, width, height, "dark")
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-lab__listen')).transitionDuration`)).toBe("0s")
      const reached = new Set<string>()
      const focused = `document.activeElement.getAttribute('aria-label') || document.activeElement.id || document.activeElement.textContent.trim().slice(0, 24)`
      reached.add(String(await page.evaluate(focused)))
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      reached.add(String(await page.evaluate(focused)))
      const controls = Number(await page.evaluate(`document.querySelectorAll('dialog button, dialog select, dialog input').length`))
      for (let step = 0; step < controls + 2; step++) {
        await page.pressKey("Tab", "Tab", 9)
        const state = await page.evaluate(`(() => { const element = document.activeElement; if (!element || !element.closest('dialog.voice-lab')) return null; const box = element.getBoundingClientRect(); const foot = document.querySelector('.voice-lab__foot').getBoundingClientRect(); const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2); const label = element.getAttribute('aria-label') || element.id || element.textContent.trim().slice(0, 24); return { label, inView: box.top >= 0 && box.bottom <= innerHeight && box.left >= 0 && box.right <= innerWidth, uncovered: top === element || element.contains(top), clearOfFoot: element.closest('.voice-lab__foot') !== null || box.bottom <= foot.top + 0.5 } })()`) as { label: string; inView: boolean; uncovered: boolean; clearOfFoot: boolean } | null
        if (state === null) break
        expect(state).toMatchObject({ inView: true, uncovered: true, clearOfFoot: true })
        reached.add(state!.label)
      }
      expect(["Close without saving", "Play sample", "Voice", "Persona", "Sounds", "voice-lab-source", "voice-lab-locale", "Reset defaults", "Cancel", "Save"].filter((label) => !reached.has(label)), `reached ${[...reached].join(" | ")}`).toEqual([])
      expect([...reached].some((label) => label === "Use Charon" || label === "Use Kore")).toBe(true)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      await capture(page, `zoom-${width}x${height}-reduced-motion-dark`)
    } finally { await page.close() }
  }
}, 60_000)

const sources = (page: Page) => page.evaluate(`[...document.querySelectorAll('.voice-lab__source select')].map((select) => { const box = select.getBoundingClientRect(); return { id: select.id, y: box.y, right: box.right, options: [...select.options].map((option) => option.textContent), value: select.value } })`) as Promise<{ id: string; y: number; right: number; options: string[]; value: string }[]>
const waitFor = async (page: Page, expression: string) => { for (let attempt = 0; attempt < 80 && !await page.evaluate(expression); attempt++) await Bun.sleep(25); expect(await page.evaluate(expression)).toBe(true) }

test("the machine's configured provider and profile are read-only and sent with auditions and Save & try, never a browser choice", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, 1440, 900, "dark")
    await page.evaluate(`window.voiceConnect()`)
    expect((await sources(page)).map((select) => select.id)).toEqual(["voice-lab-source", "voice-lab-locale"])
    expect((await sources(page))[0]!.options).toEqual(["On this device", "Gemini Live"])
    expect(await page.evaluate(`document.querySelector('#voice-lab-profile') === null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.voice-lab__profile-readonly').textContent`)).toBe("studio")
    expect((await rect(page, ".voice-lab__voices")).y).toBeCloseTo(431, 0)
    expect(await page.evaluate(`document.querySelector('dialog.voice-lab').getBoundingClientRect().height`)).toBe(624)

    await press(page, ".voice-lab__listen")
    expect(await page.evaluate(`window.voiceStarts()`)).toEqual([])
    await press(page, ".voice-lab__allow-cloud")
    await waitFor(page, `window.voiceStarts().length === 1`)
    expect(await page.evaluate(`window.voiceStarts()[0]`)).toMatchObject({ provider: "geminiLive", profile: "studio", preview: true })
    expect(await page.evaluate(`document.querySelector('.voice-lab__disclosure').textContent`)).toContain("through your Gemini Live account")
    await click(page, ".voice-lab__save")
    expect(await page.evaluate(`window.voiceSaved()`)).not.toHaveProperty("profiles")
    await waitFor(page, `window.voiceStarts().length === 2`)
    expect(await page.evaluate(`window.voiceStarts()[1]`)).toMatchObject({ provider: "geminiLive", profile: "studio" })
    expect(await page.evaluate(`JSON.stringify(localStorage)`)).not.toMatch(/sk-|secret|credential|studio/i)
  } finally { await page.close() }
}, 60_000)

for (const mode of [
  { name: "unconfigured", text: "voice.google.profile is not set", profile: "Not set" },
  { name: "unreadable", text: "voice setup could not be read", profile: "Not set" },
  { name: "unknown", text: "Checking this machine's voice setup", profile: "Checking…" },
] as const) {
  test(`with voice readiness ${mode.name} no audition or Save & try reaches the provider and the reason stays visible`, async () => {
    const page = await browser!.openPage()
    try {
      await open(page, 1440, 900, "dark")
      await page.evaluate(`window.voiceReadinessSet(${JSON.stringify(mode.name)})`)
      await page.evaluate(`window.voiceConnect()`)
      await waitFor(page, `document.querySelector('.voice-lab__error')?.textContent.includes(${JSON.stringify(mode.text)})`)
      expect(await page.evaluate(`document.querySelector('.voice-lab__profile-readonly').textContent`)).toBe(mode.profile)
      expect(await page.evaluate(`document.querySelector('.voice-lab__profile-readonly').getAttribute('aria-disabled')`)).toBe("true")
      await press(page, ".voice-lab__listen")
      await page.evaluate(`[...document.querySelectorAll('.voice-lab__voices .voice-lab__disc')][1].click()`)
      await Bun.sleep(150)
      await click(page, ".voice-lab__save")
      await Bun.sleep(150)
      expect(await page.evaluate(`window.voiceStarts().length`)).toBe(0)
      await capture(page, `voice-readiness-${mode.name}-1440x900-dark`)
    } finally { await page.close() }
  }, 60_000)
}

test("the configured profile line keeps the panel inside narrow and enlarged viewports", async () => {
  for (const [width, height] of [[390, 844], [720, 450]] as const) {
    const page = await browser!.openPage()
    try {
      await open(page, width, height, "dark")
      await page.evaluate(`window.voiceConnect()`)
      await waitFor(page, `document.querySelector('.voice-lab__profile-readonly')?.textContent === 'studio'`)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      expect(await page.evaluate(`(() => { const line = document.querySelector('.voice-lab__profile-readonly'); line.scrollIntoView({ block: 'center' }); const box = line.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth && document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) === line })()`)).toBe(true)
      await capture(page, `voice-profile-${width}x${height}-dark`)
    } finally { await page.close() }
  }
}, 60_000)

test("a cue preview plays real audio, measures its envelope and advances only with playback", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, 1440, 900, "dark")
    await tab(page, "Sounds")
    for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('.voice-lab__bars').dataset.measured`) !== "true"; attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.voice-lab__bars').dataset.measured`)).toBe("true")
    expect(await page.evaluate(`document.querySelectorAll('.voice-lab__bars b.past').length`)).toBe(0)
    await press(page, ".voice-lab__cues button")
    let state = ""
    for (let attempt = 0; attempt < 80; attempt++) {
      state = String(await page.evaluate(`document.querySelector('.voice-lab__state').textContent`))
      if (state.endsWith("left") || await page.evaluate(`document.querySelector('.voice-lab__error') !== null`)) break
      await Bun.sleep(25)
    }
    expect(await page.evaluate(`document.querySelector('.voice-lab__error')?.textContent ?? ''`)).toBe("")
    expect(state).toMatch(/s left$/)
    for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('.voice-lab__bars').dataset.measured`) !== "true"; attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.voice-lab__bars').dataset.measured`)).toBe("true")
    expect(await page.evaluate(`new Set([...document.querySelectorAll('.voice-lab__bars b')].map((bar) => bar.style.height)).size`)).toBeGreaterThan(8)
    await Bun.sleep(300)
    const played = Number(await page.evaluate(`document.querySelectorAll('.voice-lab__bars b.past').length`))
    expect(played).toBeGreaterThan(0)
    await capture(page, "sounds-glass-listen-playing-1440x900-dark")
    await press(page, ".voice-lab__cues button")
    expect(await page.evaluate(`document.querySelector('.voice-lab__state').textContent`)).toBe("Ready")
    expect(await page.evaluate(`document.querySelectorAll('.voice-lab__bars b.past').length`)).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("Cancel discards the draft, Save & try persists it and the reopened panel shows the saved choice", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, 1440, 900, "dark", "?voiceReadiness=openai")
    await tab(page, "Persona")
    await page.evaluate(`[...document.querySelectorAll('.voice-lab__personas .voice-lab__select')][2].click()`)
    expect(await page.evaluate(`document.querySelector('.voice-lab__name').textContent`)).toBe("vesper · Coach")
    await click(page, ".voice-lab__foot .voice-lab__lineup button")
    expect(await page.evaluate(`document.querySelector('dialog.voice-lab') === null`)).toBe(true)
    expect(await page.evaluate(`window.voiceSaved().persona`)).toBe("direct")
    await capture(page, "draft-cancelled-1440x900-dark")
    await page.evaluate(`window.voiceOpen()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog.voice-lab')?.open === true`); attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.voice-lab__name').textContent`)).toBe("vesper · Direct")
    await page.evaluate(`document.querySelector('#voice-lab-source').value = 'openaiRealtime'; document.querySelector('#voice-lab-source').dispatchEvent(new Event('change', { bubbles: true }))`)
    await click(page, 'button[aria-label="Use cedar"]')
    await click(page, 'button[aria-label="Preview cedar"]')
    expect(await page.evaluate(`document.querySelector('.voice-lab__error')?.textContent ?? ''`)).toContain("OpenAI Realtime previews need a connected machine with voice enabled.")
    await capture(page, "voice-openai-cedar-unavailable-preview-1440x900-dark")
    await page.evaluate(`(() => { const range = document.querySelector('#voice-lab-speed'); range.value = '125'; range.dispatchEvent(new Event('input', { bubbles: true })) })()`)
    expect(await page.evaluate(`document.querySelector('.voice-lab__speed output').textContent`)).toBe("1.25×")
    await click(page, ".voice-lab__save")
    expect(await page.evaluate(`JSON.parse(localStorage.getItem('ycoding.voice.v2'))`)).toMatchObject({ version: 2, source: "openaiRealtime", provider: "openaiRealtime", speed: 125, voices: { openaiRealtime: "cedar" } })
    expect(await page.evaluate(`localStorage.getItem('ycoding.voice.provider')`)).toBe("openaiRealtime")
    expect(await page.evaluate(`document.querySelector('.voice-lab__toast').textContent`)).toContain("OpenAI Realtime · cedar · Direct · 1.25×")
    await capture(page, "saved-toast-1440x900-dark")
    await page.navigate(url + "?voiceReadiness=openai")
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`typeof window.voiceOpen === 'function'`); attempt++) await Bun.sleep(25)
    await page.evaluate(`window.voiceOpen()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog.voice-lab')?.open === true`); attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.voice-lab__name').textContent`)).toBe("cedar · Direct")
    expect(await page.evaluate(`document.querySelector('.voice-lab__speed output').textContent`)).toBe("1.25×")
    await capture(page, "reopened-saved-1440x900-dark")
    await page.pressEscape()
    for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('dialog.voice-lab') !== null`); attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('dialog.voice-lab') === null`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("with a connected machine, choosing a provider voice auditions that voice and Save & try plays the saved combination without capture", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, 1440, 900, "dark", "?voiceReadiness=openai")
    await page.evaluate(`window.voiceConnect()`)
    await page.evaluate(`document.querySelector('#voice-lab-source').value = 'openaiRealtime'; document.querySelector('#voice-lab-source').dispatchEvent(new Event('change', { bubbles: true }))`)
    const cedar = Number(await page.evaluate(`[...document.querySelectorAll('.voice-lab__voices .voice-lab__choice')].findIndex((row) => row.textContent.startsWith('cedar'))`))
    await press(page, ".voice-lab__voices .voice-lab__disc", cedar)
    expect(await page.evaluate(`window.voiceStarts()`)).toEqual([])
    await press(page, ".voice-lab__allow-cloud")
    expect(await page.evaluate(`document.querySelector('.voice-lab__voices .voice-lab__select[aria-pressed=true]').ariaLabel`)).toBe("Use vesper")
    expect(await page.evaluate(`document.querySelector('.voice-lab__name').textContent`)).toBe("cedar · Direct")
    let state = ""
    for (let attempt = 0; attempt < 80 && !/s left$/.test(state); attempt++) { state = String(await page.evaluate(`document.querySelector('.voice-lab__state').textContent`)); await Bun.sleep(25) }
    expect(await page.evaluate(`document.querySelector('.voice-lab__error')?.textContent ?? ''`)).toBe("")
    expect(state).toMatch(/s left$/)
    await Bun.sleep(250)
    expect(Number(await page.evaluate(`document.querySelectorAll('.voice-lab__bars b.past').length`))).toBeGreaterThan(0)
    await capture(page, "voice-openai-cedar-preview-playing-1440x900-dark")
    expect(await page.evaluate(`window.voiceStarts()`)).toEqual([{ sessionID: "ses_fixture", provider: "openaiRealtime", clientEpoch: expect.any(String), voice: "cedar", persona: "direct", locale: "en-US", speedPercent: 100, profile: "work", preview: true }])
    for (let attempt = 0; attempt < 80 && await page.evaluate(`document.querySelector('.voice-lab__state').textContent`) !== "Ready"; attempt++) await Bun.sleep(25)
    await press(page, ".voice-lab__voices .voice-lab__select", cedar)
    await tab(page, "Persona")
    await press(page, ".voice-lab__personas .voice-lab__select", 1)
    await press(page, ".voice-lab__personas .voice-lab__disc", 1)
    await Bun.sleep(100)
    await press(page, ".voice-lab__save")
    for (let attempt = 0; attempt < 40 && Number(await page.evaluate(`window.voiceStarts().length`)) < 3; attempt++) await Bun.sleep(25)
    const starts = await page.evaluate(`window.voiceStarts().map((start) => [start.voice, start.persona, start.preview])`)
    expect(starts).toEqual([["cedar", "direct", true], ["cedar", "guide", true], ["cedar", "guide", true]])
    expect(await page.evaluate(`window.voiceSent()`)).toEqual([])
    expect(await page.evaluate(`document.querySelector('.voice-lab__toast').textContent`)).toBe("Saved in this browser · Samples: OpenAI Realtime · cedar · Guide · 1.00× · Chat: OpenAI Realtime · cedar · cloud · Live Control: Glass sounds")
  } finally { await page.close() }
}, 30_000)

test("On this device lists only local voices and keeps Save & try disabled until one exists", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, 1440, 900, "dark")
    const local = Number(await page.evaluate(`speechSynthesis.getVoices().filter((voice) => voice.localService && voice.lang.toLowerCase().startsWith('en')).length`))
    await page.evaluate(`document.querySelector('#voice-lab-source').value = 'device'; document.querySelector('#voice-lab-source').dispatchEvent(new Event('change', { bubbles: true }))`)
    expect(Number(await page.evaluate(`document.querySelectorAll('.voice-lab__voices .voice-lab__choice').length`))).toBe(local)
    expect(await page.evaluate(`document.querySelector('.voice-lab__save').disabled`)).toBe(local === 0)
    if (local === 0) expect(await page.evaluate(`document.querySelector('.voice-lab__note').textContent`)).toContain("No local voices for this language")
    await capture(page, "voice-device-1440x900-dark")
  } finally { await page.close() }
}, 30_000)

test("screen 30 preserves unsaved persona and cue Off across initial runtime attach and resets when switching to a distinct runtime", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(url + "?surface=page&initialRuntime=none")
    await page.evaluate(`localStorage.clear()`)
    await page.navigate(url + "?surface=page&initialRuntime=none")
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.voice-page') !== null && typeof window.voiceConnectionSet === 'function'`); attempt++) await Bun.sleep(25)

    const pressButton = (groupLabel: string, text: string) =>
      page.evaluate(`(() => { const group = document.querySelector('[role="group"][aria-label=${JSON.stringify(groupLabel)}]'); const btn = [...group.querySelectorAll('button')].find((el) => el.textContent.trim() === ${JSON.stringify(text)}); btn.click(); return btn.getAttribute('aria-pressed') })()`)
    const pressedState = (groupLabel: string, text: string) =>
      page.evaluate(`(() => { const group = document.querySelector('[role="group"][aria-label=${JSON.stringify(groupLabel)}]'); const btn = [...group.querySelectorAll('button')].find((el) => el.textContent.trim() === ${JSON.stringify(text)}); return btn.getAttribute('aria-pressed') })()`)

    expect(await pressButton("Persona", "Coach")).toBe("true")
    expect(await pressButton("Live Control sounds", "Off")).toBe("true")
    expect(await page.evaluate(`document.querySelector('.voice-page__player-title [role="status"]')?.textContent?.trim() ?? ''`)).toBe("Muted")

    await page.evaluate(`window.voiceConnectionSet("fixture:1", "rt-1")`)
    await Bun.sleep(50)
    expect(await pressedState("Persona", "Coach")).toBe("true")
    expect(await pressedState("Live Control sounds", "Off")).toBe("true")
    expect(await page.evaluate(`document.querySelector('.voice-page__player-title [role="status"]')?.textContent?.trim() ?? ''`)).toBe("Muted")

    await page.evaluate(`window.voiceConnectionSet("fixture:2", "rt-2")`)
    await Bun.sleep(50)
    expect(await pressedState("Persona", "Coach")).toBe("false")
    expect(await pressedState("Persona", "Direct")).toBe("true")
    expect(await pressedState("Live Control sounds", "Off")).toBe("false")
    expect(await pressedState("Live Control sounds", "Glass")).toBe("true")
  } finally { await page.close() }
}, 30_000)

test("the browser output choice routes the next local cue, survives reload and does not fall back silently on loss", async () => {
  const page = await browser!.openPage()
  const input = `document.querySelector('select[aria-label="Output device"]')`
  const wait = async (condition: string) => {
    for (let attempt = 0; attempt < 100; attempt++) {
      if (await page.evaluate(condition)) return
      await Bun.sleep(30)
    }
    throw new Error(`Waiting for ${condition}`)
  }
  try {
    await page.injectOnNewDocument(`(() => {
      window.routeProbe = { available:true, routes:[], microphones:0, sent:[] }
      navigator.mediaDevices.enumerateDevices = async () => window.routeProbe.available ? [
        { kind:'audioinput', deviceId:'not-output', label:'Mic' }, { kind:'audiooutput', deviceId:'', label:'' },
        { kind:'audiooutput', deviceId:'private-speaker', label:'Test headphones' }
      ] : []
      navigator.mediaDevices.getUserMedia = async () => { window.routeProbe.microphones++; throw new Error('unexpected') }
      const routes = new WeakMap()
      Object.defineProperty(AudioContext.prototype,'sinkId',{ configurable:true, get() { return routes.get(this) ?? '' } })
      AudioContext.prototype.setSinkId = async function(id) {
        if (!window.routeProbe.available && id) throw new Error('Disconnected')
        routes.set(this,id); window.routeProbe.routes.push(id)
      }
      const start = AudioBufferSourceNode.prototype.start
      AudioBufferSourceNode.prototype.start = function(...args) {
        window.routeProbe.sent.push(routes.get(this.context) || 'default')
        this.disconnect()
        return start.apply(this,args)
      }
    })()`)
    await page.navigate(url + "?surface=page")
    await wait(`!!${input} && [...${input}.options].some(option => option.label === 'Test headphones')`)
    expect(await page.evaluate(`[...${input}.options].some(option => option.label === 'Mic')`)).toBe(false)
    await page.evaluate(`${input}.value = 'private-speaker'; ${input}.dispatchEvent(new Event('change',{bubbles:true}))`)
    await page.navigate(url + "?surface=page")
    await wait(`${input}?.value === 'private-speaker'`)
    await press(page, 'button[aria-label="Preview Glass cue"]')
    await wait(`window.routeProbe.sent.length > 0`)
    expect(await page.evaluate(`window.routeProbe.routes`)).toEqual(["private-speaker"])
    expect(await page.evaluate(`window.routeProbe.sent`)).toEqual(["private-speaker"])
    await page.evaluate(`window.routeProbe.available = false; navigator.mediaDevices.dispatchEvent(new Event('devicechange'))`)
    await wait(`document.querySelector('.voice-page__output').textContent.includes('unavailable')`)
    expect(await page.evaluate(`window.routeProbe.microphones`)).toBe(0)
    expect(await page.evaluate(`JSON.stringify(window.voiceSaved()).includes('private-speaker')`)).toBe(false)
    await page.evaluate(`${input}.value = ''; ${input}.dispatchEvent(new Event('change',{bubbles:true}))`)
    await wait(`!document.querySelector('.voice-page__output').textContent.includes('unavailable')`)
    expect(await page.evaluate(`window.routeProbe.sent`)).toEqual(["private-speaker"])
  } finally { await page.close() }
}, 30_000)

test("screen 30 restores the earlier persona and sound cue after a saved change and a reload", async () => {
  const page = await browser!.openPage()
  const address = url + "?surface=page"
  const button = (group: string, text: string) => `[...document.querySelector('[role="group"][aria-label="${group}"]').querySelectorAll('button')].find(element => element.textContent.trim() === '${text}')`
  const chosen = () => page.evaluate(`[${button("Persona", "Direct")}, ${button("Persona", "Coach")}, ${button("Live Control sounds", "Glass")}, ${button("Live Control sounds", "Felt")}].map(element => element.getAttribute('aria-pressed')).join()`)
  const load = async () => {
    await page.navigate(address)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`document.querySelector('.voice-page [role="group"][aria-label="Persona"]') !== null`); attempt++) await Bun.sleep(25)
  }
  const choose = async (persona: string, cue: string) => {
    await page.evaluate(`${button("Persona", persona)}.click(); ${button("Live Control sounds", cue)}.click()`)
    await page.evaluate(`[...document.querySelectorAll('.voice-page__actions-group button.voice-page__btn--primary')].find(element => element.getClientRects().length).click()`)
  }
  try {
    await page.setViewport(1440, 900)
    await load()
    await page.evaluate(`localStorage.clear()`)
    await load()
    await choose("Coach", "Felt")
    await load()
    expect(await chosen()).toBe("false,true,false,true")
    await choose("Direct", "Glass")
    await load()
    expect(await chosen()).toBe("true,false,true,false")
  } finally { await page.close() }
}, 30_000)

test("screen 30 keeps unsaved persona, cue and source when the same machine reconnects and loads another machine's own", async () => {
  const page = await browser!.openPage()
  const address = url + "?surface=page&initialRuntime=rt-1"
  const button = (group: string, text: string) => `[...document.querySelector('[role="group"][aria-label="${group}"]').querySelectorAll('button')].find(element => element.textContent.trim() === '${text}')`
  const chosen = () => page.evaluate(`[${button("Persona", "Coach")}, ${button("Live Control sounds", "Felt")}].map(element => element.getAttribute('aria-pressed')).join()`)
  const device = `[...document.querySelectorAll('.voice-page button')].find(element => element.textContent.trim().startsWith('On this device'))`
  try {
    await page.setViewport(1440, 900)
    await page.navigate(address)
    await page.evaluate(`localStorage.clear()`)
    await page.navigate(address)
    for (let attempt = 0; attempt < 80 && !await page.evaluate(`typeof window.voiceConnectionDrop === 'function' && document.querySelector('.voice-page') !== null`); attempt++) await Bun.sleep(25)
    await page.evaluate(`${button("Persona", "Coach")}.click(); ${button("Live Control sounds", "Felt")}.click(); ${device}.click()`)
    await page.evaluate(`window.voiceConnectionDrop()`)
    await Bun.sleep(50)
    expect(await chosen()).toBe("true,true")
    await page.evaluate(`window.voiceConnectionSet("fixture:1b", "rt-1")`)
    await Bun.sleep(50)
    expect(await chosen()).toBe("true,true")
    expect(await page.evaluate(`${device}.getAttribute('aria-pressed') ?? ${device}.getAttribute('aria-selected') ?? ${device}.getAttribute('aria-checked')`)).toBe("true")
    await page.evaluate(`[...document.querySelectorAll('.voice-page__actions-group button.voice-page__btn--primary')].find(element => element.getClientRects().length).click()`)
    expect(await page.evaluate(`(({ persona, cue, source }) => [persona, cue, source].join())(window.voiceSaved())`)).toBe("coach,felt,device")

    await page.evaluate(`window.voiceConnectionDrop()`)
    await page.evaluate(`window.voiceConnectionSet("fixture:2", "rt-2")`)
    await Bun.sleep(50)
    expect(await chosen()).toBe("false,false")
    await page.evaluate(`window.voiceConnectionSet("fixture:1c", "rt-1")`)
    await Bun.sleep(50)
    expect(await chosen()).toBe("true,true")
  } finally { await page.close() }
}, 30_000)
