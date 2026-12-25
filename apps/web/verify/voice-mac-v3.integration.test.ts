import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 120; i++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((r) => r.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1363, 936)
}, 240_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

const until = async (page: Page, expression: string, label: string, attempts = 1500) => {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const openScreen = async (screen: number, width: number, height: number, selector: string) => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded#screen/${screen}`)
  await until(page, `document.querySelector(${JSON.stringify(selector)}) !== null`, `screen #${screen} (${selector})`, 800)
  return page
}

const decodeMacMetrics = (value: unknown) => {
  const row = decodeRecord(value)
  return {
    bandHeight: decodeNumber(row.bandHeight),
    eyebrowTransform: decodeString(row.eyebrowTransform),
    titleFontSize: decodeNumber(row.titleFontSize),
    rowCount: decodeNumber(row.rowCount),
    rowHeight: decodeNumber(row.rowHeight),
    rowText: decodeString(row.rowText),
    winOverflowX: decodeNumber(row.winOverflowX),
    hasOpenLiveControl: decodeBoolean(row.hasOpenLiveControl),
    hasRecheck: decodeBoolean(row.hasRecheck),
  }
}

const activate = async (page: Page, selector: string) => {
  const point = await page.evaluate(`(async () => {
    const button = document.querySelector(${JSON.stringify(selector)})
    button.scrollIntoView({ block: 'center', behavior: 'instant' })
    await new Promise(resolve => requestAnimationFrame(resolve))
    const rect = button.getBoundingClientRect()
    const x = rect.x + rect.width / 2
    const y = rect.y + rect.height / 2
    return { x, y, hit: button.contains(document.elementFromPoint(x, y)) && !button.disabled }
  })()`, decodeRecord)
  expect(point.hit).toBe(true)
  await page.mouse("mousePressed", decodeNumber(point.x), decodeNumber(point.y))
  await page.mouse("mouseReleased", decodeNumber(point.x), decodeNumber(point.y))
}

for (const [width, height] of [[1363, 936], [1025, 816], [950, 816], [816, 816], [815, 816], [375, 812]] as const) {
  test(`#28 ${width}px: keyboard and pointer selection update the draft without playing or saving`, async () => {
    const page = await openScreen(28, width, height, ".voice-page__select")
    try {
      await until(page, `document.querySelectorAll('.voice-page__row').length === 30`, "Gemini Live voices")
      const saved = `document.querySelector('.voice-page__selected').textContent.trim()`
      const initial = await page.evaluate(saved, decodeString)
      expect(initial).toContain("selected")
      const metrics = await page.evaluate(`(() => {
        const list = document.querySelector('.voice-page__voices')
        const scroll = document.querySelector('.workspace__scroll')
        const right = document.querySelector('.voice-page__right')
        return {
          bounded: list.scrollHeight > list.clientHeight && getComputedStyle(list).overflowY === 'auto',
          height: list.offsetHeight,
          position: getComputedStyle(right).position,
          top: document.querySelector('.voice-page__player').getBoundingClientRect().top,
          overflow: Math.max(document.documentElement.scrollWidth - innerWidth, scroll.scrollWidth - scroll.clientWidth, list.scrollWidth - list.clientWidth),
          clipped: [...document.querySelectorAll('.voice-page__grid,.voice-page__right,.voice-page__seg button,.voice-page__disc,.voice-page__wave,.voice-page__select,.voice-page__player')].filter(element => element.scrollWidth > element.clientWidth + 1).map(element => element.className),
          font: getComputedStyle(document.querySelector('.voice-page')).fontFamily,
          columns: getComputedStyle(document.querySelector('.voice-page__grid')).gridTemplateColumns.split(' ').length,
        }
      })()`, decodeRecord)
      expect(metrics.bounded).toBe(true)
      expect(metrics.overflow).toBe(0)
      expect(metrics.font).toContain("Geist")
      expect(metrics.font).not.toContain("Inter")
      expect(await page.evaluate(`(() => {
        const panel = document.querySelector('.voice-page')
        panel.style.setProperty('--yc-accent-ink', 'rgb(40, 150, 111)')
        panel.style.setProperty('--pref-soft', 'rgb(100, 112, 140)')
        const colors = [getComputedStyle(panel.querySelector('.voice-page__selected')).color, getComputedStyle(panel.querySelector('.voice-page__intro p')).color]
        panel.style.removeProperty('--yc-accent-ink')
        panel.style.removeProperty('--pref-soft')
        return colors
      })()`)).toEqual(["rgb(40, 150, 111)", "rgb(100, 112, 140)"])
      expect(metrics.columns).toBe(width > 815 ? 2 : 1)
      expect(metrics.clipped).toEqual([])
      expect(metrics.position).toBe(width > 815 ? "sticky" : "static")
      expect(decodeNumber(metrics.height)).toBeLessThanOrEqual(width > 815 ? 460 : 340)
      expect(decodeNumber(metrics.top)).toBeLessThan(width > 815 ? 400 : 1000)
      await activate(page, '.voice-page__select[aria-label="Use Puck"]')
      expect(await page.evaluate(`document.querySelector('.voice-page__select[aria-pressed=true]').ariaLabel`)).toBe("Use Puck")
      expect(await page.evaluate(`document.querySelector('.voice-page__player h3').innerText`)).toContain("Puck")
      expect(await page.evaluate(saved)).toBe(initial)
      await page.evaluate(`document.querySelector('.voice-page__row:last-child .voice-page__select').focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`[document.activeElement.ariaLabel,document.activeElement.ariaPressed, document.querySelector('.voice-page__voices').scrollTop > 0]`)).toEqual([await page.evaluate(`document.querySelector('.voice-page__row:last-child .voice-page__select').ariaLabel`), "true", true])
      expect(await page.evaluate(`document.querySelectorAll('.voice-page__row[data-playing=true], .voice-page__disclosure-card').length`)).toBe(0)
      expect(await page.evaluate(saved)).toBe(initial)
      await page.setReducedMotion(true)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-page__disc')).transitionDuration`)).toBe("0s")
      await page.setForcedColors(true)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-page__row[data-selected=true]')).outlineWidth`)).toBe("2px")
      await page.setForcedColors(false)
      await activate(page, '.voice-page__wavebtn')
      await until(page, `!!document.querySelector('.voice-page__disclosure-card')`, "cloud preview disclosure before playback")
      expect(await page.evaluate(`document.querySelector('.voice-page__disclosure-card').innerText`)).toContain("Gemini Live")
      expect(await page.evaluate(`document.querySelectorAll('.voice-page__row[data-playing=true]').length`)).toBe(0)
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally {
      await page.close()
    }
  }, 240_000)
}

test("#115 Mac setup matches v3 hero band, ruled capability rows, and truthful feature filtering", async () => {
  for (const [width, height] of [[1363, 936], [950, 816], [375, 812]] as const) {
    const page = await openScreen(115, width, height, ".mac-setup")
    try {
      await until(page, `!!document.querySelector(".mac-setup__row")`, "capabilities")
      const data = await page.evaluate(`(() => {
        const band = document.querySelector(".mac-setup__band")
        const eyebrow = band.querySelector("small")
        const title = band.querySelector("strong")
        const rows = [...document.querySelectorAll(".mac-setup__row")]
        const firstRow = rows[0]
        const buttons = [...document.querySelectorAll(".mac-setup__actions button")].map((b) => b.textContent?.trim() ?? "")
        return {
          bandHeight: Math.round(band.getBoundingClientRect().height),
          eyebrowTransform: getComputedStyle(eyebrow).textTransform,
          titleFontSize: parseFloat(getComputedStyle(title).fontSize),
          rowCount: rows.length,
          rowHeight: firstRow ? Math.round(firstRow.getBoundingClientRect().height) : 0,
          rowText: firstRow?.textContent?.replace(/\\s+/g, " ").trim() ?? "",
          winOverflowX: document.documentElement.scrollWidth - window.innerWidth,
          hasOpenLiveControl: buttons.includes("Open Live Control"),
          hasRecheck: buttons.includes("Recheck access"),
        }
      })()`, decodeMacMetrics)

      expect(data.bandHeight).toBeGreaterThanOrEqual(120)
      expect(data.eyebrowTransform).toBe("uppercase")
      expect(data.titleFontSize).toBeGreaterThanOrEqual(24)
      expect(data.rowCount).toBe(1)
      expect(data.rowText).toContain("Microphone")
      expect(data.rowHeight).toBeGreaterThanOrEqual(60)
      expect(data.hasOpenLiveControl).toBe(true)
      expect(data.hasRecheck).toBe(true)
      expect(data.winOverflowX).toBeLessThanOrEqual(0)
      for (const selector of [".mac-setup__actions button:first-child", ".mac-setup__actions button:last-child"]) {
        expect(await page.evaluate(`(() => {
          const button = document.querySelector('${selector}')
          button.focus()
          button.scrollIntoView({ block: 'center', behavior: 'instant' })
          const box = button.getBoundingClientRect()
          return document.activeElement === button && button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
        })()`)).toBe(true)
      }
    } finally {
      await page.close()
    }
  }
}, 240_000)

test("Voice settings respond to app typography, accent, reduced motion and high contrast", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/voice-audio-fixture.html?voiceReadiness=openai`)
    await until(page, `typeof window.voiceOpen === 'function'`, "voice settings")
    await page.evaluate(`document.documentElement.dataset.theme = 'dark'; window.voiceOpen()`)
    await until(page, `!!document.querySelector('dialog.voice-lab[open]')`, "voice dialog")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('dialog.voice-lab')).fontFamily`)).toContain("Geist Pixel Square")
    await page.evaluate(`document.documentElement.style.setProperty('--yc-accent-graphic','rgb(70, 190, 151)')`)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-lab__choice[data-selected=true] .voice-lab__disc')).backgroundColor`)).toBe("rgb(70, 190, 151)")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-lab__speed input')).accentColor`)).toBe("rgb(70, 190, 151)")
    await page.pressEscape()
    await until(page, `!document.querySelector('dialog.voice-lab[open]')`, "close without saving")
    await page.evaluate(`(async () => {
      const { VoiceAudioSettingsSection } = await import('/src/remote/ui/voice-audio-settings-section.tsx')
      document.body.append(VoiceAudioSettingsSection({}))
    })()`)
    await page.setViewport(375, 812)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-sec')).fontFamily`)).toContain("Geist")
    expect(await page.evaluate(`document.querySelector('.voice-sec__seg').offsetWidth === document.querySelector('.voice-sec__row[data-pid=persona]').clientWidth`)).toBe(true)
    await page.setReducedMotion(true)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-sec__disc')).transitionDuration`)).toBe("0s")
    expect(await page.evaluate(`document.querySelector('.voice-sec').getAnimations({subtree: true}).length`)).toBe(0)
    await page.setForcedColors(true)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.voice-sec__seg button[aria-pressed=true]')).outlineWidth`)).toBe("2px")
    expect(await page.evaluate(`window.voiceStarts()`)).toEqual([])
  } finally {
    await page.close()
  }
}, 240_000)


test("Conversation controls retain a visible keyboard focus in forced colors without starting voice", async () => {
  const page = await openScreen(112, 375, 812, ".voice-conversation__button")
  try {
    await page.setForcedColors(true)
    await page.pressKey("Tab", "Tab", 9)
    await page.evaluate(`document.querySelector('.voice-conversation__button').focus()`)
    expect(await page.evaluate(`document.activeElement.matches('.voice-conversation__button:focus-visible')`)).toBe(true)
    expect(await page.evaluate(`getComputedStyle(document.activeElement).outlineStyle`)).toBe("solid")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally {
    await page.close()
  }
}, 240_000)

test("Mac setup refreshes only the selected features without granting or resuming control", async () => {
  const page = await openScreen(115, 950, 816, ".mac-setup")
  try {
    await until(page, `document.querySelector('.mac-setup__row')?.textContent.includes('Microphone')`, "voice capability")
    await activate(page, '.mac-setup__more > summary')
    await activate(page, '.mac-setup__features button[aria-label="Mac control"]')
    await activate(page, '.mac-setup__features button[aria-label="Voice input"]')
    expect(await page.evaluate(`[...document.querySelectorAll('.mac-setup__row strong')].map(node => node.textContent)`)).toEqual(["Accessibility", "Screen Recording"])
    await page.evaluate(`window.dispatchEvent(new Event('focus'))`)
    expect(await page.evaluate(`document.querySelector('.mac-setup__features button[aria-label="Voice input"]').ariaPressed`)).toBe("false")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 240_000)
