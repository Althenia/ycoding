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
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

async function capture(page: Page, name: string) {
  if (!captures) return
  mkdirSync(captures, { recursive: true })
  writeFileSync(join(captures, `${name}.png`), Buffer.from(await page.screenshot(), "base64"))
}

async function open(page: Page, width: number, height: number, theme: string) {
  if (width < 500) await page.setMobileViewport(width, height)
  else await page.setViewport(width, height)
  await page.navigate(url)
  await page.evaluate(`localStorage.clear()`)
  await page.navigate(url)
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
    expect(await page.evaluate(`document.querySelector('.voice-lab__source:last-child select').getBoundingClientRect().right`)).toBeCloseTo(1033, 0)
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
    await page.evaluate(`[...document.querySelectorAll('.voice-lab__personas .voice-lab__choice')][2].click()`)
    await page.pressEscape()
    await waitFor(page, `document.querySelector('dialog.voice-lab') === null`)
    expect(await page.evaluate(`document.activeElement.id`)).toBe("opener")
    expect(await page.evaluate(`window.voiceSaved().persona`)).toBe("direct")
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
      for (let step = 0; step < 60; step++) {
        await page.pressKey("Tab", "Tab", 9)
        const state = await page.evaluate(`(() => { const element = document.activeElement; if (!element || !element.closest('dialog.voice-lab')) return null; const box = element.getBoundingClientRect(); const foot = document.querySelector('.voice-lab__foot').getBoundingClientRect(); const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2); const label = element.getAttribute('aria-label') || element.id || element.textContent.trim().slice(0, 24); return { label, inView: box.top >= 0 && box.bottom <= innerHeight && box.left >= 0 && box.right <= innerWidth, uncovered: top === element || element.contains(top), clearOfFoot: element.closest('.voice-lab__foot') !== null || box.bottom <= foot.top + 0.5 } })()`) as { label: string; inView: boolean; uncovered: boolean; clearOfFoot: boolean } | null
        if (state === null) break
        expect(state).toMatchObject({ inView: true, uncovered: true, clearOfFoot: true })
        reached.add(state!.label)
      }
      expect(["Close without saving", "Play sample", "Voice", "Persona", "Sounds", "voice-lab-source", "voice-lab-locale", "Reset defaults", "Cancel", "Save & try"].filter((label) => !reached.has(label)), `reached ${[...reached].join(" | ")}`).toEqual([])
      expect([...reached].some((label) => label.startsWith("Charon") || label.startsWith("Kore"))).toBe(true)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      await capture(page, `zoom-${width}x${height}-reduced-motion-dark`)
    } finally { await page.close() }
  }
}, 60_000)

const sources = (page: Page) => page.evaluate(`[...document.querySelectorAll('.voice-lab__source select')].map((select) => { const box = select.getBoundingClientRect(); return { id: select.id, y: box.y, right: box.right, options: [...select.options].map((option) => option.textContent), value: select.value } })`) as Promise<{ id: string; y: number; right: number; options: string[]; value: string }[]>
const waitFor = async (page: Page, expression: string) => { for (let attempt = 0; attempt < 80 && !await page.evaluate(expression); attempt++) await Bun.sleep(25); expect(await page.evaluate(expression)).toBe(true) }
const choose = (page: Page, id: string, value: string) => page.evaluate(`(() => { const select = document.querySelector('#${id}'); select.value = ${JSON.stringify(value)}; select.dispatchEvent(new Event('change', { bubbles: true })) })()`)

test("each cloud provider offers its connected API-key profile names, keeps its own choice and sends it with auditions and Save & try", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, 1440, 900, "dark")
    expect((await sources(page)).map((select) => select.id)).toEqual(["voice-lab-source", "voice-lab-locale"])
    await page.evaluate(`window.voiceConnect()`)
    await waitFor(page, `!!document.querySelector('#voice-lab-profile')`)
    expect(await page.evaluate(`window.voiceProfileLoads()`)).toEqual(["ses_fixture"])
    let selects = await sources(page)
    expect(selects.map((select) => select.id)).toEqual(["voice-lab-source", "voice-lab-locale", "voice-lab-profile"])
    expect(new Set(selects.map((select) => select.y)).size).toBe(1)
    expect(selects[2]!.right).toBeLessThanOrEqual(1033)
    expect(selects[2]!.options).toEqual(["Active profile", "studio · active", "alt"])
    expect(selects[2]!.value).toBe("")
    expect((await rect(page, ".voice-lab__voices")).y).toBeCloseTo(431, 0)
    expect(await page.evaluate(`document.querySelector('dialog.voice-lab').getBoundingClientRect().height`)).toBe(624)

    await choose(page, "voice-lab-profile", "alt")
    await press(page, ".voice-lab__listen")
    await waitFor(page, `window.voiceStarts().length === 1`)
    expect(await page.evaluate(`window.voiceStarts()[0]`)).toMatchObject({ provider: "geminiLive", profile: "alt", preview: true })
    expect(await page.evaluate(`document.querySelector('.voice-lab__disclosure').textContent`)).toContain("API key profile “alt”")

    await choose(page, "voice-lab-source", "openaiRealtime")
    selects = await sources(page)
    expect(selects[2]!.options).toEqual(["Active profile", "work · active", "personal"])
    expect(selects[2]!.value).toBe("")
    await choose(page, "voice-lab-profile", "personal")
    await choose(page, "voice-lab-source", "geminiLive")
    expect((await sources(page))[2]!.value).toBe("alt")
    await choose(page, "voice-lab-source", "openaiRealtime")
    await capture(page, "voice-profile-openai-1440x900-dark")
    await click(page, ".voice-lab__save")
    expect(await page.evaluate(`window.voiceSaved().profiles`)).toEqual({ geminiLive: "alt", openaiRealtime: "personal" })
    await waitFor(page, `window.voiceStarts().length === 2`)
    expect(await page.evaluate(`window.voiceStarts()[1]`)).toMatchObject({ provider: "openaiRealtime", profile: "personal" })
    expect(await page.evaluate(`JSON.stringify(localStorage)`)).not.toMatch(/sk-|secret|credential/i)

    await page.evaluate(`window.voiceOpen()`)
    await waitFor(page, `!!document.querySelector('#voice-lab-profile')`)
    expect((await sources(page))[2]!.value).toBe("personal")
    await click(page, ".voice-lab__foot .voice-lab__lineup button")
  } finally { await page.close() }
}, 60_000)

test("an explicitly selected profile that disappears blocks Save and every audition until the active profile or another is chosen", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, 1440, 900, "dark")
    await page.evaluate(`window.voiceConnect()`)
    await waitFor(page, `!!document.querySelector('#voice-lab-profile')`)
    await choose(page, "voice-lab-profile", "alt")
    await click(page, ".voice-lab__save")
    await waitFor(page, `window.voiceStarts().length === 1`)
    await page.evaluate(`window.voiceProfilesSet({ google: ["studio"], openai: ["work"] })`)
    await page.evaluate(`window.voiceOpen()`)
    await waitFor(page, `document.querySelector('#voice-lab-profile')?.value === 'alt' && [...document.querySelector('#voice-lab-profile').options].some((option) => option.textContent === 'alt · unavailable')`)
    expect(await page.evaluate(`document.querySelector('.voice-lab__error').textContent`)).toContain('The API key profile "alt" is not available for Gemini Live')
    expect(await page.evaluate(`document.querySelector('.voice-lab__save').disabled`)).toBe(true)
    await capture(page, "voice-profile-unavailable-1440x900-dark")
    await press(page, ".voice-lab__listen")
    await Bun.sleep(150)
    expect(await page.evaluate(`window.voiceStarts().length`)).toBe(1)
    await page.evaluate(`[...document.querySelectorAll('.voice-lab__voices .voice-lab__choice')][0].click()`)
    await Bun.sleep(150)
    expect(await page.evaluate(`window.voiceStarts().length`)).toBe(1)
    expect(await page.evaluate(`window.voiceSaved().profiles.geminiLive`)).toBe("alt")
    await choose(page, "voice-lab-profile", "")
    expect(await page.evaluate(`document.querySelector('.voice-lab__save').disabled`)).toBe(false)
    expect(await page.evaluate(`document.querySelector('.voice-lab__error') === null`)).toBe(true)
    await click(page, ".voice-lab__save")
    expect(await page.evaluate(`window.voiceSaved().profiles`)).toEqual({})
  } finally { await page.close() }
}, 60_000)

test("the profile choice keeps the panel inside narrow and enlarged viewports and stays keyboard reachable", async () => {
  for (const [width, height] of [[390, 844], [720, 450]] as const) {
    const page = await browser!.openPage()
    try {
      await open(page, width, height, "dark")
      await page.evaluate(`window.voiceConnect()`)
      await waitFor(page, `!!document.querySelector('#voice-lab-profile')`)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      expect(await page.evaluate(`(() => { const select = document.querySelector('#voice-lab-profile'); select.scrollIntoView({ block: 'center' }); const box = select.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth && document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) === select })()`)).toBe(true)
      await page.evaluate(`document.querySelector('#voice-lab-locale').focus()`)
      await page.pressKey("Tab", "Tab", 9)
      expect(await page.evaluate(`document.activeElement.id`)).toBe("voice-lab-profile")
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
    await open(page, 1440, 900, "dark")
    await tab(page, "Persona")
    await page.evaluate(`[...document.querySelectorAll('.voice-lab__personas .voice-lab__choice')][2].click()`)
    expect(await page.evaluate(`document.querySelector('.voice-lab__name').textContent`)).toBe("Kore · Coach")
    await click(page, ".voice-lab__foot .voice-lab__lineup button")
    expect(await page.evaluate(`document.querySelector('dialog.voice-lab') === null`)).toBe(true)
    expect(await page.evaluate(`window.voiceSaved().persona`)).toBe("direct")
    await capture(page, "draft-cancelled-1440x900-dark")
    await page.evaluate(`window.voiceOpen()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog.voice-lab')?.open === true`); attempt++) await Bun.sleep(25)
    expect(await page.evaluate(`document.querySelector('.voice-lab__name').textContent`)).toBe("Kore · Direct")
    await page.evaluate(`document.querySelector('#voice-lab-source').value = 'openaiRealtime'; document.querySelector('#voice-lab-source').dispatchEvent(new Event('change', { bubbles: true }))`)
    await page.evaluate(`[...document.querySelectorAll('.voice-lab__voices .voice-lab__choice')].find((row) => row.textContent.startsWith('cedar')).click()`)
    expect(await page.evaluate(`document.querySelector('.voice-lab__error')?.textContent ?? ''`)).toContain("OpenAI Realtime previews play from the machine behind an open Session")
    await capture(page, "voice-openai-cedar-unavailable-preview-1440x900-dark")
    await page.evaluate(`(() => { const range = document.querySelector('#voice-lab-speed'); range.value = '125'; range.dispatchEvent(new Event('input', { bubbles: true })) })()`)
    expect(await page.evaluate(`document.querySelector('.voice-lab__speed output').textContent`)).toBe("1.25×")
    await click(page, ".voice-lab__save")
    expect(await page.evaluate(`JSON.parse(localStorage.getItem('ycoding.voice.v2'))`)).toMatchObject({ version: 2, source: "openaiRealtime", provider: "openaiRealtime", speed: 125, voices: { openaiRealtime: "cedar" } })
    expect(await page.evaluate(`localStorage.getItem('ycoding.voice.provider')`)).toBe("openaiRealtime")
    expect(await page.evaluate(`document.querySelector('.voice-lab__toast').textContent`)).toContain("OpenAI Realtime · cedar · Direct · 1.25×")
    await capture(page, "saved-toast-1440x900-dark")
    await page.navigate(url)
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
    await open(page, 1440, 900, "dark")
    await page.evaluate(`window.voiceConnect()`)
    await page.evaluate(`document.querySelector('#voice-lab-source').value = 'openaiRealtime'; document.querySelector('#voice-lab-source').dispatchEvent(new Event('change', { bubbles: true }))`)
    const cedar = Number(await page.evaluate(`[...document.querySelectorAll('.voice-lab__voices .voice-lab__choice')].findIndex((row) => row.textContent.startsWith('cedar'))`))
    await press(page, ".voice-lab__voices .voice-lab__choice", cedar)
    let state = ""
    for (let attempt = 0; attempt < 80 && !/s left$/.test(state); attempt++) { state = String(await page.evaluate(`document.querySelector('.voice-lab__state').textContent`)); await Bun.sleep(25) }
    expect(await page.evaluate(`document.querySelector('.voice-lab__error')?.textContent ?? ''`)).toBe("")
    expect(state).toMatch(/s left$/)
    await Bun.sleep(250)
    expect(Number(await page.evaluate(`document.querySelectorAll('.voice-lab__bars b.past').length`))).toBeGreaterThan(0)
    await capture(page, "voice-openai-cedar-preview-playing-1440x900-dark")
    expect(await page.evaluate(`window.voiceStarts()`)).toEqual([{ sessionID: "ses_fixture", provider: "openaiRealtime", clientEpoch: expect.any(String), voice: "cedar", persona: "direct", locale: "en-US", speedPercent: 100, preview: true }])
    for (let attempt = 0; attempt < 80 && await page.evaluate(`document.querySelector('.voice-lab__state').textContent`) !== "Ready"; attempt++) await Bun.sleep(25)
    await tab(page, "Persona")
    await press(page, ".voice-lab__personas .voice-lab__choice", 1)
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
