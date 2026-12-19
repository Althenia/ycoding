import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 120; i += 1) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((res) => res.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1363, 936)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

async function until(page: Page, expression: string, label: string, attempts = 240) {
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

async function openSettings(hash: string, width = 1363, height = 936, coarse = false) {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  if (coarse) await page.setCoarsePointer(true)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings${hash}`)
  await until(page, `document.querySelector('.preferences__heading h1') !== null`, "Settings mounted")
  await page.evaluate(`document.fonts.ready`)
  return page
}

describe("Web 49-63 Settings navigation and presentation", () => {
  test("direct Settings link uses one header and closes to the workspace", async () => {
    const page = await openSettings("#settings/appearance")
    try {
      expect(await page.evaluate(`document.querySelectorAll('.app__head [aria-label="Close settings"]').length`, decodeNumber)).toBe(1)
      expect(await page.evaluate(`document.querySelector('#opsNav') === null`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.app__head').getBoundingClientRect().height`, decodeNumber)).toBe(65)
      await page.evaluate(`document.querySelector('[aria-label="Close settings"]').click(); true`)
      await until(page, `location.pathname !== '/remote/settings' && !!document.querySelector('#opsNav')`, "workspace navigation restored")
    } finally { await page.close() }
  }, 30_000)

  test("supports in-Settings drilldown and return with origin button, focus, and hash restoration", async () => {
    const page = await openSettings("#screen/50")
    try {
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Workspace'`, "Workspace loaded")
      await page.evaluate(`[...document.querySelectorAll('.preferences__inner button')].find(btn => btn.textContent?.trim() === 'Model & reasoning')?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Models & providers' && location.hash === '#settings/models'`, "drilled to Models & providers")
      expect(await page.evaluate(`document.querySelector('.preferences__origin')?.textContent?.trim() ?? ''`, decodeString)).toBe("Back to Workspace")

      await page.evaluate(`document.querySelector('.preferences__origin')?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Workspace' && location.hash === '#settings/workspace'`, "returned to Workspace")
      expect(await page.evaluate(`document.querySelector('.preferences__origin') === null`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`document.activeElement?.textContent?.trim() ?? ''`, decodeString)).toBe("Model & reasoning")

      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Machine & pairing')?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Machine & pairing'`, "Machine & pairing loaded")
      await page.evaluate(`[...document.querySelectorAll('.preferences__inner .preferences__link')].find(btn => btn.textContent?.includes('Pair a device'))?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Account & devices' && location.hash === '#settings/account'`, "drilled to Account & devices")
      expect(await page.evaluate(`document.querySelector('.preferences__origin')?.textContent?.trim() ?? ''`, decodeString)).toBe("Back to Machine & pairing")
      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Appearance')?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Appearance'`, "rail nav clears origin")
      expect(await page.evaluate(`document.querySelector('.preferences__origin') === null`, decodeBoolean)).toBe(true)
    } finally {
      await page.close()
    }
  }, 45_000)

  test("mobile Back reveals the rail without focusing search input and keeps a compact 44px target", async () => {
    const page = await openSettings("#screen/49", 375, 812, true)
    try {
      const back = await page.evaluate(`(() => {
        const el = document.querySelector('.preferences__back')
        const r = el.getBoundingClientRect()
        return { width: Math.round(r.width), height: Math.round(r.height), text: el.textContent?.trim() ?? '' }
      })()`, decodeRecord)
      expect(decodeString(back["text"])).toBe("All settings")
      expect(decodeNumber(back["height"])).toBeGreaterThanOrEqual(44)
      expect(decodeNumber(back["width"])).toBeLessThan(200)

      await page.evaluate(`document.querySelector('.preferences__back').click()`)
      await until(page, `document.querySelector('.preferences')?.classList.contains('preferences--list') === true`, "mobile list shown")
      const focused = await page.evaluate(`({ tag: document.activeElement?.tagName ?? '', current: document.activeElement?.getAttribute('aria-current') ?? '' })`, decodeRecord)
      expect(focused).toEqual({ tag: "BUTTON", current: "page" })

      await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`)
      await until(page, `document.querySelector('.preferences')?.classList.contains('preferences--list') === false`, "Escape closes mobile list")
    } finally {
      await page.close()
    }
  }, 45_000)

  test("search guards empty Enter, supports Escape clear, persists query across switches, and shows empty recovery", async () => {
    const page = await openSettings("#screen/49")
    try {
      await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: '/', bubbles: true, cancelable: true }))`)
      expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label') ?? ''`, decodeString)).toBe("Search settings")

      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Workspace')?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Workspace'`, "Workspace open")
      await page.evaluate(`(() => {
        const input = document.querySelector('.preferences__rail input[type="search"]')
        input.focus()
        input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
      })()`)
      await Bun.sleep(60)
      expect(await page.evaluate(`document.querySelector('.preferences__heading h1')?.textContent?.trim() ?? ''`, decodeString)).toBe("Workspace")

      await page.evaluate(`(() => {
        const input = document.querySelector('.preferences__rail input[type="search"]')
        input.value = 'quota'
        input.dispatchEvent(new Event('input', { bubbles: true }))
        input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
      })()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Models & providers'`, "Enter opens matched page")
      expect(await page.evaluate(`document.querySelector('.preferences__rail input[type="search"]').value`, decodeString)).toBe("quota")

      await page.evaluate(`(() => {
        const input = document.querySelector('.preferences__rail input[type="search"]')
        input.value = 'unmatched-xyz'
        input.dispatchEvent(new Event('input', { bubbles: true }))
      })()`)
      await until(page, `document.querySelector('.preferences__rail nav')?.textContent?.includes('No matching settings.') === true`, "empty state shown")
      await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`)
      await until(page, `document.querySelector('.preferences__rail input[type="search"]').value === ''`, "Escape clears search")
    } finally {
      await page.close()
    }
  }, 45_000)

  test("persists scroll offset and unsaved machine alias draft across Settings page switches", async () => {
    const page = await openSettings("#screen/49")
    try {
      await until(page, `document.querySelector('.preferences__body').scrollHeight > document.querySelector('.preferences__body').clientHeight + 200`, "Appearance scrollable")
      await page.evaluate(`document.querySelector('.preferences__body').scrollTop = 260`)
      expect(await page.evaluate(`Math.round(document.querySelector('.preferences__body').scrollTop)`, decodeNumber)).toBeGreaterThanOrEqual(200)

      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Machine & pairing')?.click()`)
      await until(page, `document.querySelector('.machine-row__edit') !== null`, "Machine & pairing ready")
      await page.evaluate(`document.querySelector('.machine-row__edit').click()`)
      await until(page, `document.querySelector('.machine-row__input') !== null`, "alias input mounted")
      await page.evaluate(`(() => {
        const input = document.querySelector('.machine-row__input')
        input.value = 'Unsaved Studio Draft'
        input.dispatchEvent(new InputEvent('input', { bubbles: true }))
      })()`)

      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Appearance')?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Appearance'`, "back on Appearance")
      await page.evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`)
      expect(await page.evaluate(`Math.round(document.querySelector('.preferences__body').scrollTop)`, decodeNumber)).toBeGreaterThanOrEqual(200)

      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Machine & pairing')?.click()`)
      await until(page, `document.querySelector('.machine-row__input') !== null`, "draft restored on return")
      expect(await page.evaluate(`document.querySelector('.machine-row__input').value`, decodeString)).toBe("Unsaved Studio Draft")
      await page.evaluate(`document.querySelector('.machine-row__cancel').click()`)
      await until(page, `document.querySelector('.machine-row__input') === null`, "cancel clears draft")
    } finally {
      await page.close()
    }
  }, 45_000)

  test("renders single visible h1 on Meetings, spaces Related pages, avoids self-loop links, and fits 49-63", async () => {
    const page = await openSettings("#screen/49")
    try {
      for (let n = 49; n <= 63; n += 1) {
        await page.evaluate(`location.hash = '#screen/${n}'`)
        await Bun.sleep(100)
        const state = await page.evaluate(`(() => {
          const inner = document.querySelector('.preferences__inner')
          const visibleH1s = [...inner.querySelectorAll('h1')].filter(el => el.getClientRects().length > 0).map(el => el.textContent?.trim() ?? '')
          const relatedSection = inner.querySelector('section[aria-labelledby="related-pages-heading"]')
          const relatedLinks = [...(relatedSection?.querySelectorAll('.preferences__link') ?? [])].map(btn => btn.textContent?.trim() ?? '')
          const resetBtn = inner.querySelector('.meeting-settings__head button')
          return {
            visibleH1s,
            relatedTop: relatedSection ? parseFloat(getComputedStyle(relatedSection).marginTop) : null,
            relatedLinks,
            hasMeetingReset: resetBtn !== null && resetBtn.getClientRects().length > 0,
            overflowX: document.documentElement.scrollWidth > innerWidth + 1,
          }
        })()`, decodeRecord)
        expect(decodeArray(decodeString)(state["visibleH1s"]).length, `screen ${n} single visible h1`).toBe(1)
        expect(state["overflowX"], `screen ${n} overflowX`).toBe(false)
        if (n >= 50 && n <= 62) {
          expect(decodeNumber(state["relatedTop"]), `screen ${n} Related pages top margin`).toBeGreaterThanOrEqual(24)
        }
        if (n === 57) {
          expect(state["hasMeetingReset"], "screen 57 Reset button stays visible").toBe(true)
        }
        if (n === 59) {
          expect(decodeArray(decodeString)(state["relatedLinks"])).toContain("Pair a device")
          expect(decodeArray(decodeString)(state["relatedLinks"])).not.toContain("Connection recovery")
        }
        if (n === 63) {
          expect(state["relatedTop"], "screen 63 hides empty Related pages section").toBeNull()
          expect(decodeArray(decodeString)(state["relatedLinks"])).not.toContain("Pair a device")
        }
      }
    } finally {
      await page.close()
    }
  }, 45_000)
})
