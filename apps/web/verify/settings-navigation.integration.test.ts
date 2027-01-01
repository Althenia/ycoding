import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"
import { element, idle, named, screen } from "./phone-connected-actions"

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
  const warm = await browser.openPage()
  try {
    await warm.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/appearance`)
    await until(warm, `!!document.querySelector('.preferences__themes')`, "settings fixture startup", 800)
  } finally { await warm.close() }
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

async function until(page: Page, expression: string, label: string, attempts = 240) {
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    await page.evaluate(`document.querySelectorAll('.preferences__more:not([open]) summary').forEach(node => node.click())`)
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
          const resetBtn = inner.querySelector('.preferences__reset')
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
          expect(decodeArray(decodeString)(state["relatedLinks"])).toEqual(expect.arrayContaining(["Machine manager", "Provider accounts"]))
          expect(decodeArray(decodeString)(state["relatedLinks"])).not.toContain("Pair a device")
        }
      }
    } finally {
      await page.close()
    }
  }, 45_000)

  test("wraps Accent color swatches on 375px, avoids horizontal overflow on #59, preserves scroll across mobile All settings, clears mobile list on desktop resize, and reveals active rail item", async () => {
    const page = await openSettings("#screen/49", 375, 812, true)
    try {
      const accent = await page.evaluate(`(() => {
        const row = document.querySelector('.preferences__accent-row')
        const label = row.querySelector('.list__label')
        const swatches = row.querySelector('.preferences__swatches')
        return {
          labelBasis: getComputedStyle(label).flexBasis,
          labelBottom: Math.round(label.getBoundingClientRect().bottom),
          swatchesTop: Math.round(swatches.getBoundingClientRect().top),
        }
      })()`, decodeRecord)
      expect(decodeString(accent["labelBasis"])).toBe("100%")
      expect(decodeNumber(accent["swatchesTop"])).toBeGreaterThanOrEqual(decodeNumber(accent["labelBottom"]))

      await until(page, `document.querySelector('.preferences__body').scrollHeight > document.querySelector('.preferences__body').clientHeight + 200`, "mobile Appearance scrollable")
      await page.evaluate(`document.querySelector('.preferences__body').scrollTop = 260`)
      await page.evaluate(`document.querySelector('.preferences__back').click()`)
      await until(page, `document.querySelector('.preferences')?.classList.contains('preferences--list') === true`, "mobile list opened")
      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Machine & pairing')?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Machine & pairing'`, "Machine & pairing opened on mobile")
      await until(page, `document.querySelector('.machine-selected') !== null`, "Machine & pairing mounted")
      const overflow59 = await page.evaluate(`(() => {
        const body = document.querySelector('.preferences__body')
        return { bodySW: body.scrollWidth, bodyCW: body.clientWidth, docOverflow: document.documentElement.scrollWidth > innerWidth + 1 }
      })()`, decodeRecord)
      expect(decodeNumber(overflow59["bodySW"])).toBeLessThanOrEqual(decodeNumber(overflow59["bodyCW"]) + 1)
      expect(overflow59["docOverflow"]).toBe(false)

      await page.evaluate(`document.querySelector('.preferences__back').click()`)
      await until(page, `document.querySelector('.preferences')?.classList.contains('preferences--list') === true`, "mobile list reopened")
      await page.evaluate(`[...document.querySelectorAll('.preferences__rail button')].find(btn => btn.textContent?.trim() === 'Appearance')?.click()`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Appearance'`, "returned to Appearance on mobile")
      await page.evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`)
      expect(await page.evaluate(`Math.round(document.querySelector('.preferences__body').scrollTop)`, decodeNumber)).toBeGreaterThanOrEqual(200)

      await page.evaluate(`document.querySelector('.preferences__back').click()`)
      await until(page, `document.querySelector('.preferences')?.classList.contains('preferences--list') === true`, "mobile list open before Escape")
      await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))`)
      await until(page, `document.querySelector('.preferences')?.classList.contains('preferences--list') === false`, "Escape closed mobile list")
      await page.evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`)
      expect(await page.evaluate(`Math.round(document.querySelector('.preferences__body').scrollTop)`, decodeNumber)).toBeGreaterThanOrEqual(200)

      await page.evaluate(`document.querySelector('.preferences__back').click()`)
      await until(page, `document.querySelector('.preferences')?.classList.contains('preferences--list') === true`, "mobile list open before resize")
      await page.setViewport(1363, 700)
      await Bun.sleep(100)
      await page.evaluate(`document.body.focus(); document.dispatchEvent(new KeyboardEvent('keydown', { key: '/', bubbles: true, cancelable: true }))`)
      await Bun.sleep(50)
      await page.setViewport(375, 812)
      await Bun.sleep(100)
      expect(await page.evaluate(`document.querySelector('.preferences')?.classList.contains('preferences--list')`, decodeBoolean)).toBe(false)

      await page.setViewport(1363, 700)
      await Bun.sleep(100)
      await page.evaluate(`document.querySelector('.preferences__rail nav').scrollTop = 0; location.hash = '#screen/111'`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Updates'`, "Updates opened")
      await page.evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`)
      const railVis = await page.evaluate(`(() => {
        const nav = document.querySelector('.preferences__rail nav')
        const cur = nav.querySelector('button[aria-current="page"]')
        const nr = nav.getBoundingClientRect()
        const cr = cur.getBoundingClientRect()
        return cr.top >= nr.top - 1 && cr.bottom <= nr.bottom + 1
      })()`, decodeBoolean)
      expect(railVis).toBe(true)
    } finally {
      await page.close()
    }
  }, 45_000)

  test("matches v3 order and control polish on Appearance (#49), Workspace (#50), Notifications (#51), Keys (#52), Office (#53), and preserves ModelControl (#54)", async () => {
    const page = await openSettings("#screen/49", 1363, 936)
    try {
      await until(page, `document.querySelector('.preferences__themes') !== null`, "Appearance ready")
      const appearance = await page.evaluate(`(() => {
        const rows = [...document.querySelectorAll('section[aria-labelledby="appearance-settings"] .list__row')].map(r => r.querySelector('.list__label')?.childNodes[0]?.textContent?.trim() ?? '')
        const cardH = Math.round(document.querySelector('.preferences__theme')?.getBoundingClientRect().height ?? 0)
        return { rows, cardH }
      })()`, decodeRecord)
      expect(decodeArray(decodeString)(appearance["rows"])).toEqual(["Accent color", "Named theme"])
      expect(decodeNumber(appearance["cardH"])).toBe(185)

      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 50 })); true`)
      await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Workspace'`, "Workspace ready")
      const workspace = await page.evaluate(`(() => {
        const link = [...document.querySelectorAll('.preferences__inner button')].find(b => b.textContent?.trim() === 'Model & reasoning')
        const sel = document.querySelector('select[aria-label="Collapse long pastes"]')
        return {
          linkClass: link?.className ?? '',
          linkBg: link ? getComputedStyle(link).backgroundColor : '',
          selectBg: sel ? getComputedStyle(sel).backgroundColor : '',
          selectH: sel ? Math.round(sel.getBoundingClientRect().height) : 0,
        }
      })()`, decodeRecord)
      expect(decodeString(workspace["linkClass"])).toContain("preferences__link-action")
      expect(decodeString(workspace["linkBg"])).toBe("rgba(0, 0, 0, 0)")
      expect(decodeNumber(workspace["selectH"])).toBeGreaterThanOrEqual(36)
      expect(decodeString(workspace["selectBg"])).not.toBe("rgb(21, 22, 29)")

      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 51 })); true`)
      await until(page, `document.querySelector('#push-device-status') !== null`, "Notifications ready")
      const notifHint = await page.evaluate(`getComputedStyle(document.querySelector('#push-device-status')).flexBasis`, decodeString)
      expect(notifHint).toBe("100%")

      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 52 })); true`)
      await until(page, `document.querySelector('.preferences__key-button') !== null`, "Keyboard shortcuts ready")
      const keyStyle = await page.evaluate(`(() => {
        const btn = document.querySelector('.preferences__key-button')
        const cs = getComputedStyle(btn)
        return { h: Math.round(btn.getBoundingClientRect().height), pl: cs.paddingLeft, font: cs.fontFamily }
      })()`, decodeRecord)
      expect(decodeNumber(keyStyle["h"])).toBeGreaterThanOrEqual(36)
      expect(decodeString(keyStyle["pl"])).toBe("12px")
      expect(decodeString(keyStyle["font"]).toLowerCase()).toContain("mono")

      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 53 })); true`)
      await until(page, `document.querySelector('.office-settings') !== null`, "Office ready")
      const officeBefore = await page.evaluate(`(() => {
        const rows = [...document.querySelectorAll('.office-settings .list__row')]
        return {
          labels: rows.map(r => r.querySelector('.list__label > span:first-child')?.textContent?.trim() ?? r.querySelector('.list__label')?.childNodes[0]?.textContent?.trim() ?? ''),
          labelsRole: rows[1]?.querySelector('button')?.getAttribute('role') ?? '',
          labelsChecked: rows[1]?.querySelector('button')?.getAttribute('aria-checked') ?? '',
          followRole: rows[2]?.querySelector('button')?.getAttribute('role') ?? '',
          bubblesH: Math.round(rows[3]?.getBoundingClientRect().height ?? 0),
        }
      })()`, decodeRecord)
      expect(decodeArray(decodeString)(officeBefore["labels"])).toEqual([
        "Workspace view",
        "Character labels",
        "Follow selected character",
        "Speech bubbles",
        "Rendering quality",
        "Motion",
      ])
      expect(decodeString(officeBefore["labelsRole"])).toBe("switch")
      expect(decodeString(officeBefore["followRole"])).toBe("switch")
      expect(decodeNumber(officeBefore["bubblesH"])).toBeLessThanOrEqual(84)

      await page.evaluate(`document.querySelectorAll('.office-settings [role="switch"]')[0].click(); true`)
      await until(page, `document.querySelectorAll('.office-settings [role="switch"]')[0].getAttribute('aria-checked') !== ${JSON.stringify(decodeString(officeBefore["labelsChecked"]))}`, "Character labels toggled")
      const storedOffice = await page.evaluate(`JSON.parse(localStorage.getItem('ycoding.office') || '{}').labels`)
      expect(storedOffice).toBe(decodeString(officeBefore["labelsChecked"]) !== "true")

      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 54 })); true`)
      await until(page, `document.querySelector('#models-conversation-heading') !== null`, "Models & providers ready")
      const modelControlCount = await page.evaluate(`document.querySelectorAll('[aria-labelledby="models-conversation-heading"] button').length`, decodeNumber)
      expect(modelControlCount).toBeGreaterThan(0)
    } finally {
      await page.close()
    }
  }, 45_000)

  test("shows usable, keyboard-accessible Office settings (#53) on phone width without overflow while preserving desktop-only startup map preference", async () => {
    const page = await openSettings("#screen/53", 375, 812, true)
    try {
      await until(page, `document.querySelector('.office-settings') !== null`, "Office settings rendered at 375px")
      const initial = await page.evaluate(`(() => {
        const body = document.querySelector('.preferences__body')
        const notice = document.querySelector('.preferences__notice')?.textContent?.trim() ?? ''
        const rows = [...document.querySelectorAll('.office-settings .list__row')].map((row) => {
          const rect = row.getBoundingClientRect()
          return {
            label: row.querySelector('.list__label > span:first-child')?.textContent?.trim() ?? row.querySelector('.list__label')?.childNodes[0]?.textContent?.trim() ?? '',
            overflow: row.scrollWidth > row.clientWidth + 1,
            right: Math.round(rect.right),
          }
        })
        const groups = [...document.querySelectorAll('.office-settings .filters')].map((group) => ({
          label: document.getElementById(group.getAttribute('aria-labelledby') ?? '')?.textContent?.trim() ?? '',
          overflow: group.scrollWidth > group.clientWidth + 1,
          right: Math.round(group.getBoundingClientRect().right),
        }))
        const bodyRect = body.getBoundingClientRect()
        return {
          notice,
          docOverflow: document.documentElement.scrollWidth > innerWidth + 1,
          bodyOverflow: body.scrollWidth > body.clientWidth + 1,
          bodyRight: Math.round(bodyRect.right),
          rows,
          groups,
        }
      })()`, decodeRecord)
      const notice = decodeString(initial["notice"])
      expect(notice).not.toContain("Office view is available on wider screens.")
      expect(notice).toMatch(/Office floor/i)
      expect(notice).toMatch(/wider screens/i)
      expect(initial["docOverflow"]).toBe(false)
      expect(initial["bodyOverflow"]).toBe(false)
      const bodyRight = decodeNumber(initial["bodyRight"])
      const groups = decodeArray(decodeRecord)(initial["groups"])
      for (const group of groups) {
        const label = decodeString(group["label"])
        expect(decodeBoolean(group["overflow"]), `${label} radiogroup overflow`).toBe(false)
        expect(decodeNumber(group["right"]), `${label} radiogroup clipped`).toBeLessThanOrEqual(bodyRight + 1)
      }

      const tabOrder = await page.evaluate(`(() => {
        const controls = [...document.querySelectorAll('.office-settings button')].filter((el) => el.tabIndex >= 0 && getComputedStyle(el).display !== 'none')
        return controls.map((el) => el.getAttribute('aria-label') || el.textContent?.trim() || el.getAttribute('aria-labelledby') || '')
      })()`, decodeArray(decodeString))
      expect(tabOrder.length).toBeGreaterThanOrEqual(6)

      await page.evaluate(`document.querySelector('[aria-labelledby="office-view-label"] [role="radio"][tabindex="0"]').focus(); true`)
      await page.evaluate(`document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true })); true`)
      await until(page, `document.querySelector('[aria-labelledby="office-view-label"] [role="radio"][aria-checked="true"]')?.textContent?.trim() === 'Office'`, "Workspace view switched via ArrowRight")
      const storedPresentation = await page.evaluate(`localStorage.getItem('ycoding.remote.presentation')`, decodeString)
      expect(storedPresentation).toBe("office")

      const labelsFocus = await page.evaluate(`(() => {
        const btn = document.querySelectorAll('.office-settings [role="switch"]')[0]
        btn.focus()
        return { before: btn.getAttribute('aria-checked'), role: btn.getAttribute('role') }
      })()`, decodeRecord)
      await page.evaluate(`document.activeElement.click(); true`)
      await until(page, `document.querySelectorAll('.office-settings [role="switch"]')[0].getAttribute('aria-checked') !== ${JSON.stringify(decodeString(labelsFocus["before"]))}`, "Character labels toggled")
      expect(await page.evaluate(`JSON.parse(localStorage.getItem('ycoding.office') || '{}').labels`)).toBe(decodeString(labelsFocus["before"]) !== "true")

      await page.evaluate(`document.querySelector('#office-bubbles .custom-select__trigger').click()`)
      await until(page, `[...document.querySelectorAll('.custom-select__option')].some((item) => item.textContent.includes('Completed text'))`, "Speech bubbles options listed")
      await page.evaluate(`[...document.querySelectorAll('.custom-select__option')].find((item) => item.textContent.includes('Completed text')).click()`)
      await page.evaluate(`document.querySelector('dialog.custom-select__dialog .custom-select__confirm')?.click()`)
      await until(page, `document.querySelector('#office-bubbles .custom-select__trigger').textContent.includes('Completed text')`, "Speech bubbles chosen")

      await page.evaluate(`document.querySelector('button[aria-label="Reset Office"]').click(); true`)
      await until(page, `document.querySelector('[aria-labelledby="office-settings"] [role="status"]')?.textContent === 'Office settings reset.'`, "Reset status announced")
      expect(await page.evaluate(`localStorage.getItem('ycoding.remote.presentation')`, decodeString)).toBe("conversation")
      expect(await page.evaluate(`JSON.parse(localStorage.getItem('ycoding.office') || '{}').labels`)).toBe(true)
    } finally {
      await page.close()
    }
  }, 45_000)

  test("omits standalone status footer, aligns Settings breadcrumb header, keeps 14 nav items + dynamic account visible, and prevents Appearance help/named-theme displacement at 375x812 and 1363x936", async () => {
    const desktop = await openSettings("#screen/49", 1363, 936)
    try {
      await desktop.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const f = document.querySelector('.fixture'); if (f) { f.style.height = '100dvh'; f.style.minHeight = '0'; f.style.overflow = 'hidden' } })()`)
      await desktop.evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`)
      const desktopState = await desktop.evaluate(`(() => {
        const footer = document.querySelector('.status-footer--standalone')
        const wordmark = document.querySelector('.top-bar__wordmark')
        const slash = document.querySelector('.top-bar__slash')
        const menu = document.querySelector('.top-bar__menu')
        const caret = document.querySelector('.top-bar__caret')
        const title = document.querySelector('.top-bar__title')
        const note = document.querySelector('.top-bar__settings-note')?.textContent?.trim() ?? ''
        const nav = document.querySelector('.preferences__rail nav')
        const navRect = nav.getBoundingClientRect()
        const appDiag = [...nav.querySelectorAll('button')].find(btn => btn.textContent?.trim() === 'App & diagnostics')
        const appDiagRect = appDiag?.getBoundingClientRect()
        const person = document.querySelector('.preferences__person')
        const personText = person?.querySelector('.preferences__person-copy')?.childNodes[0]?.textContent?.trim() ?? ''
        const personHasChevron = person?.querySelector('svg') !== null
        const schemeHeading = document.querySelector('#appearance-settings')
        const themes = document.querySelector('.preferences__themes')
        const helpToggle = document.querySelector('button[aria-controls="appearance-help"]')
        const helpCopy = document.querySelector('#appearance-help')
        const schemeRow = document.querySelector('.preferences__scheme-row')
        const ifaceHeading = document.querySelector('#interface-settings')
        const reset = document.querySelector('.preferences__reset')
        return {
          hasStandaloneFooter: footer !== null && footer.getClientRects().length > 0,
          wordmarkVisible: wordmark !== null && getComputedStyle(wordmark).display !== 'none',
          slashVisible: slash !== null && getComputedStyle(slash).display !== 'none',
          menuHidden: menu === null || getComputedStyle(menu).display === 'none',
          caretHidden: caret === null || getComputedStyle(caret).display === 'none',
          titleFont: title ? getComputedStyle(title).fontFamily : '',
          note,
          appDiagFits: appDiagRect ? appDiagRect.bottom <= navRect.bottom + 1 : false,
          appDiagBottom: Math.round(appDiagRect?.bottom ?? 9999),
          personText,
          personHasChevron,
          helpInitiallyHidden: helpCopy?.hasAttribute('hidden') === true,
          helpExpanded: helpToggle?.getAttribute('aria-expanded') ?? '',
          themesGap: Math.round(themes.getBoundingClientRect().top - schemeHeading.getBoundingClientRect().bottom),
          schemeRowHeight: Math.round(schemeRow?.getBoundingClientRect().height ?? 999),
          interfaceTop: Math.round(ifaceHeading.getBoundingClientRect().top),
          resetHeight: Math.round(reset?.getBoundingClientRect().height ?? 0),
          overflowX: document.documentElement.scrollWidth > innerWidth + 1,
        }
      })()`, decodeRecord)
      expect(desktopState["hasStandaloneFooter"]).toBe(false)
      expect(desktopState["wordmarkVisible"]).toBe(true)
      expect(desktopState["slashVisible"]).toBe(true)
      expect(desktopState["menuHidden"]).toBe(true)
      expect(desktopState["caretHidden"]).toBe(true)
      expect(decodeString(desktopState["titleFont"])).toContain("Geist Pixel Square")
      expect(decodeString(desktopState["note"])).not.toBe("Local preview")
      expect(desktopState["appDiagFits"]).toBe(true)
      expect(decodeNumber(desktopState["appDiagBottom"])).toBeLessThanOrEqual(824)
      expect(decodeString(desktopState["personText"])).not.toBe("Personal")
      expect(decodeString(desktopState["personText"]).length).toBeGreaterThan(0)
      expect(desktopState["personHasChevron"]).toBe(true)
      expect(desktopState["helpInitiallyHidden"]).toBe(true)
      expect(desktopState["helpExpanded"]).toBe("false")
      expect(decodeNumber(desktopState["themesGap"])).toBeLessThanOrEqual(20)
      expect(decodeNumber(desktopState["schemeRowHeight"])).toBeLessThanOrEqual(56)
      expect(decodeNumber(desktopState["interfaceTop"])).toBeLessThanOrEqual(665)
      expect(decodeNumber(desktopState["resetHeight"])).toBeGreaterThanOrEqual(32)
      expect(desktopState["overflowX"]).toBe(false)

      await desktop.evaluate(`document.querySelector('button[aria-controls="appearance-help"]').click(); true`)
      await until(desktop, `document.querySelector('#appearance-help')?.hasAttribute('hidden') === false`, "Appearance help revealed")
      expect(await desktop.evaluate(`document.querySelector('#appearance-help')?.textContent ?? ''`, decodeString)).toContain("One Dark Pro")

      await desktop.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true, cancelable: true })); true`)
      await until(desktop, `document.querySelector('dialog.overlay--command-palette[open]') !== null`, "Command palette opens via Ctrl+K from Settings")
      await desktop.pressEscape()
      await until(desktop, `document.querySelector('dialog.overlay--command-palette[open]') === null`, "Command palette closes on Escape")
    } finally {
      await desktop.close()
    }

    const mobile = await openSettings("#screen/49", 375, 812, false)
    try {
      await mobile.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const f = document.querySelector('.fixture'); if (f) { f.style.height = '100dvh'; f.style.minHeight = '0'; f.style.overflow = 'hidden' } })()`)
      await mobile.evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`)
      const mobileState = await mobile.evaluate(`(() => {
        const footer = document.querySelector('.status-footer--standalone')
        const wordmark = document.querySelector('.top-bar__wordmark')
        const slash = document.querySelector('.top-bar__slash')
        const menu = document.querySelector('.top-bar__menu')
        const caret = document.querySelector('.top-bar__caret')
        const back = document.querySelector('.preferences__back')
        const schemeHeading = document.querySelector('#appearance-settings')
        const themes = document.querySelector('.preferences__themes')
        const schemeRow = document.querySelector('.preferences__scheme-row')
        const ifaceHeading = document.querySelector('#interface-settings')
        const inner = document.querySelector('.preferences__inner').getBoundingClientRect()
        const swatches = [...document.querySelectorAll('.preferences__swatch')].map(el => el.getBoundingClientRect())
        return {
          hasStandaloneFooter: footer !== null && footer.getClientRects().length > 0,
          wordmarkVisible: wordmark !== null && getComputedStyle(wordmark).display !== 'none',
          slashVisible: slash !== null && getComputedStyle(slash).display !== 'none',
          menuHidden: menu === null || getComputedStyle(menu).display === 'none',
          caretHidden: caret === null || getComputedStyle(caret).display === 'none',
          backText: back?.textContent?.trim() ?? '',
          backHeight: Math.round(back?.getBoundingClientRect().height ?? 0),
          themesGap: Math.round(themes.getBoundingClientRect().top - schemeHeading.getBoundingClientRect().bottom),
          schemeRowHeight: Math.round(schemeRow?.getBoundingClientRect().height ?? 999),
          interfaceTop: Math.round(ifaceHeading.getBoundingClientRect().top),
          swatchesFit: swatches.every(r => r.left >= inner.left - 1 && r.right <= inner.right + 1),
          overflowX: document.documentElement.scrollWidth > innerWidth + 1,
        }
      })()`, decodeRecord)
      expect(mobileState["hasStandaloneFooter"]).toBe(false)
      expect(mobileState["wordmarkVisible"]).toBe(true)
      expect(mobileState["slashVisible"]).toBe(true)
      expect(mobileState["menuHidden"]).toBe(true)
      expect(mobileState["caretHidden"]).toBe(true)
      expect(decodeString(mobileState["backText"])).toBe("All settings")
      expect(decodeNumber(mobileState["backHeight"])).toBeGreaterThanOrEqual(32)
      expect(decodeNumber(mobileState["themesGap"])).toBeLessThanOrEqual(20)
      expect(decodeNumber(mobileState["schemeRowHeight"])).toBeLessThanOrEqual(56)
      expect(decodeNumber(mobileState["interfaceTop"])).toBeLessThanOrEqual(600)
      expect(mobileState["swatchesFit"]).toBe(true)
      expect(mobileState["overflowX"]).toBe(false)

      await mobile.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 52 })); true`)
      await until(mobile, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Keyboard shortcuts'`, "Keys ready at 375px")
      expect(await mobile.evaluate(`document.querySelector('.status-footer--standalone') === null && document.documentElement.scrollWidth <= innerWidth + 1`, decodeBoolean)).toBe(true)
    } finally {
      await mobile.close()
    }
  }, 45_000)
})

test("Voice & audio overview keeps one Settings heading, opens Choose a voice, and returns from review deep links without playback", async () => {
  const page = await openSettings("#screen/56")
  try {
    const overview = () => page.evaluate(`(() => {
      const inner = document.querySelector('.preferences__inner')
      return [inner.offsetWidth, inner.querySelectorAll('h1').length, inner.querySelectorAll('[data-pid=audition]').length,
        inner.querySelectorAll('[data-pid=out]').length, [...inner.querySelectorAll('h2')].filter(el => el.textContent === 'Related pages').length]
    })()`, decodeArray(decodeNumber))
    expect(await overview()).toEqual([865, 1, 1, 1, 1])
    await page.evaluate(`(() => {
      const button = document.querySelector('[aria-label="Open Choose a voice"]')
      button.focus()
      button.click()
    })()`)
    await until(page, `!!document.querySelector('dialog.voice-lab[open]')`, "Choose a voice")
    await page.evaluate(`document.querySelector('dialog.voice-lab button[aria-label^="Close"]').click()`)
    await until(page, `!document.querySelector('dialog[open]')`, "return to voice settings")
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`, decodeString)).toBe("Open Choose a voice")
    for (const screen of [29, 30, 46]) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `!!document.querySelector('[data-voice-screen="${screen}"]')`, `voice review ${screen}`)
    }
    await page.evaluate(`location.hash = '#settings/voice'`)
    await until(page, `!!document.querySelector('[data-pid=audition]')`, "back to overview")
    expect(await overview()).toEqual([865, 1, 1, 1, 1])
    expect(await page.evaluate(`window.remoteMutationReport().map(item => item.operation)`, decodeArray(decodeString))).toEqual([])
  } finally { await page.close() }
}, 45_000)

const phoneBody = ".phone__page"
const reader = element(".phone__scroll")

async function onPhone(page: Page, id: string) {
  await until(page, `${screen} === '${id}' && !!document.querySelector('.phone__page[aria-busy=false]')`, `phone ${id}`)
  await idle(page)
  expect(await page.evaluate(`!document.querySelector('.preferences') && ${reader}.scrollWidth <= ${reader}.clientWidth + 1 && document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
}

test("signed-in access destinations identify the machine, account, invitation prerequisite, pairing and recovery without mutation", async () => {
  const page = await browser!.openPage()
  try {
    await page.setMobileViewport(375, 812)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#screen/64`)
    for (const [number, id, label] of [
      [64, "start", "Remote machine"], [65, "signin", "Other account"], [66, "invite", "Review invitation"],
      [67, "pair", "All existing and future Sessions"], [68, "repair", "Choose another host"],
    ] as const) {
      await page.evaluate(`location.hash = 'screen/${number}'`)
      await onPhone(page, id)
      expect(await page.evaluate(`${element(phoneBody)}.innerText.includes(${JSON.stringify(label)})`), id).toBe(true)
      if (number === 66) expect(await page.evaluate(`${named("Review invitation", phoneBody)}.disabled`)).toBe(true)
      if (number === 67) expect(await page.evaluate(`!!document.querySelector('[data-pairing-card]')?.getClientRects().length`)).toBe(true)
    }
    expect(await page.evaluate(`!!${named("Review invitation", phoneBody)}`)).toBe(false)
    expect(await page.evaluate(`window.remoteMutationReport().length`, decodeNumber)).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("wide signed-in access links show machine, account, invitation, pairing and recovery without mutation", async () => {
  const page = await openSettings("#screen/64")
  try {
    for (const [screen, selector] of [[64, ".access-start"], [65, "#account-settings"], [66, "[data-invite-required]"], [67, "[data-pairing-card]"], [68, "[data-connection-recovery]"]] as const) {
      await page.evaluate(`location.hash = 'screen/${screen}'`)
      await until(page, `!!document.querySelector('${selector}')?.getClientRects().length`, `access destination ${screen}`)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`, decodeBoolean)).toBe(true)
    }
    expect(await page.evaluate(`!!document.querySelector('[data-invite-required]')`, decodeBoolean)).toBe(false)
    expect(await page.evaluate(`window.remoteMutationReport().length`, decodeNumber)).toBe(0)
  } finally { await page.close() }
}, 30_000)
