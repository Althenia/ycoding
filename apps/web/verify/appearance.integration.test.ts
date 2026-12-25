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

async function openSettings(width = 1363, height = 936, theme: "dark" | "light" = "dark") {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&noSelection=1#screen/49`)
  await page.evaluate(`localStorage.setItem('ycoding.theme', ${JSON.stringify(theme)}); localStorage.setItem('ycoding.theme-scheme', 'default'); localStorage.setItem('ycoding.animations', 'on'); localStorage.removeItem('ycoding.workspace.display.v3')`)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&noSelection=1#screen/49`)
  await until(page, `document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Appearance'`, "Appearance page ready")
  await page.evaluate(`document.fonts.ready`)
  return page
}

async function selectScheme(page: Page, label: string) {
  await page.evaluate(`document.querySelector('[aria-labelledby="appearance-settings"] .preferences__more').open = true`)
  await until(page, `document.querySelector('section[aria-labelledby="appearance-settings"] [aria-label="Color scheme"]') !== null`, "named theme selector")
  await page.evaluate(`document.querySelector('section[aria-labelledby="appearance-settings"] [aria-label="Color scheme"]').click()`)
  await until(page, `document.querySelector('dialog.custom-select__dialog [role="listbox"], .custom-select__surface [role="listbox"]') !== null`, "scheme listbox open")
  const compact = await page.evaluate(`document.querySelector('dialog.custom-select__dialog') !== null`, decodeBoolean)
  const selector = compact ? "dialog.custom-select__dialog [role=option]" : ".custom-select__surface [role=option]"
  await page.evaluate(`[...document.querySelectorAll(${JSON.stringify(selector)})].find(option => option.textContent?.includes(${JSON.stringify(label)}))?.click()`)
  if (compact) await page.evaluate(`document.querySelector('dialog.custom-select__dialog .custom-select__confirm')?.click()`)
}

describe("Web 49 Appearance (v3 prefs parity)", () => {
  test("renders Dark, Light, System preview cards backed by exact loaded SVGs, grouped controls, and reset", async () => {
    const page = await openSettings(1363, 936, "dark")
    try {
      await until(page, `[...document.querySelectorAll('.preferences__theme img')].length === 3 && [...document.querySelectorAll('.preferences__theme img')].every(img => img.complete && img.naturalWidth > 0)`, "appearance SVGs loaded")
      const snapshot = await page.evaluate(`(() => {
        const cards = [...document.querySelectorAll('.preferences__theme')].map(btn => {
          const img = btn.querySelector('img')
          const rect = btn.getBoundingClientRect()
          return {
            label: btn.textContent?.trim() ?? '',
            checked: btn.getAttribute('aria-checked'),
            src: img?.getAttribute('src') ?? '',
            naturalWidth: img?.naturalWidth ?? 0,
            naturalHeight: img?.naturalHeight ?? 0,
            width: Math.round(rect.width),
            height: Math.round(rect.height),
          }
        })
        const swatches = [...document.querySelectorAll('.preferences__swatch')].map(btn => ({
          label: btn.getAttribute('aria-label') ?? '',
          pressed: btn.getAttribute('aria-pressed'),
          hasCheck: btn.querySelector('svg') !== null,
        }))
        const segs = [...document.querySelectorAll('.preferences__seg')].map(seg =>
          [...seg.querySelectorAll('button')].map(btn => btn.textContent?.trim() ?? ''),
        )
        const switches = [...document.querySelectorAll('button.preferences__switch[role="switch"]')].map(btn => ({
          label: btn.getAttribute('aria-label') ?? '',
          checked: btn.getAttribute('aria-checked'),
          hasTrack: btn.querySelector('.preferences__switch-track') !== null,
        }))
        const sizes = [...document.querySelectorAll('select[aria-label="Text size"] option')].map(option => option.textContent.trim())
        const headings = [...document.querySelectorAll('.preferences__inner h1, .preferences__inner h2')].map(h => h.textContent?.trim() ?? '')
        const resetBtn = document.querySelector('.preferences__heading .preferences__reset')
        return {
          cards,
          swatches,
          segs,
          sizes,
          switches,
          headings,
          hasReset: resetBtn !== null && resetBtn.textContent?.includes('Reset'),
          overflowX: document.documentElement.scrollWidth > innerWidth + 1,
          bodyWidth: Math.round(document.querySelector('.preferences__inner').getBoundingClientRect().width),
          railWidth: Math.round(document.querySelector('.preferences__rail').getBoundingClientRect().width),
          accentInk: getComputedStyle(document.documentElement).getPropertyValue('--yc-accent-ink').trim(),
          namedThemes: document.querySelector('section[aria-labelledby="appearance-settings"] .preferences__more summary')?.textContent,
        }
      })()`, decodeRecord)

      const cards = decodeArray(decodeRecord)(snapshot["cards"])
      expect(cards.map((c) => decodeString(c["label"]))).toEqual(["Dark", "Light", "System"])
      expect(cards.map((c) => decodeString(c["checked"]))).toEqual(["true", "false", "false"])
      for (const card of cards) {
        expect(decodeNumber(card["naturalWidth"])).toBeGreaterThan(0)
        expect(decodeNumber(card["naturalHeight"])).toBeGreaterThan(0)
        expect(decodeString(card["src"])).toMatch(/dark|light|system/i)
      }
      const swatches = decodeArray(decodeRecord)(snapshot["swatches"])
      expect(swatches.map((s) => decodeString(s["label"]))).toEqual(["Mint", "Sky", "Iris", "Rose", "Amber"])
      expect(swatches[0]!["pressed"]).toBe("true")
      expect(swatches[0]!["hasCheck"]).toBe(true)
      expect(swatches[1]!["hasCheck"]).toBe(false)
      expect(decodeArray(decodeArray(decodeString))(snapshot["segs"])).toEqual([
        ["Comfortable", "Compact"],
        ["Left", "Right"],
      ])
      expect(decodeArray(decodeString)(snapshot["sizes"])).toEqual(["Small", "Default", "Large"])
      expect(decodeArray(decodeRecord)(snapshot["switches"])).toEqual([
        { label: "Animations", checked: "true", hasTrack: true },
        { label: "Open at launch", checked: "true", hasTrack: true },
      ])
      expect(decodeArray(decodeString)(snapshot["headings"])).toEqual(["Appearance", "Color scheme", "Interface", "Side panel"])
      expect(snapshot["hasReset"]).toBe(true)
      expect(snapshot["overflowX"]).toBe(false)
      expect(snapshot["namedThemes"]).toBe("More")
      expect(decodeNumber(snapshot["bodyWidth"])).toBeLessThanOrEqual(865)
      expect(decodeNumber(snapshot["railWidth"])).toBeGreaterThanOrEqual(240)
      expect(decodeNumber(snapshot["railWidth"])).toBeLessThanOrEqual(304)
      expect(snapshot["accentInk"]).toBe("#73e3bd")
    } finally {
      await page.close()
    }
  }, 45_000)

  test("preserves named themes and default light accent ink, applies custom accents only when non-default", async () => {
    const page = await openSettings(1363, 936, "light")
    try {
      expect(await page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--yc-accent-ink').trim()`, decodeString)).toBe("#06614a")
      expect(await page.evaluate(`document.documentElement.dataset.accent ?? ''`, decodeString)).toBe("")

      await page.evaluate(`document.querySelector('.preferences__swatch[aria-label="Iris"]').click()`)
      await until(page, `document.documentElement.dataset.accent === 'iris'`, "Iris accent applied")
      expect(await page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--yc-preferred-accent').trim()`, decodeString)).toBe("#bca7ff")

      await selectScheme(page, "One Dark")
      await until(page, `document.documentElement.dataset.scheme === 'onedark'`, "One Dark applied")
      expect(await page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--yc-plane-canvas').trim()`, decodeString)).toBe("#fafcfe")

      await selectScheme(page, "High contrast")
      await until(page, `document.documentElement.dataset.scheme === 'high-contrast'`, "High contrast applied")
      expect(await page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--yc-accent-ink').trim()`, decodeString)).toBe("#024428")

      await selectScheme(page, "Default")
      await until(page, `document.documentElement.dataset.scheme === 'default'`, "Default restored")
      await page.evaluate(`document.querySelector('.preferences__swatch[aria-label="Mint"]').click()`)
      await until(page, `document.documentElement.dataset.accent === undefined`, "default accent cleared")
      expect(await page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--yc-accent-ink').trim()`, decodeString)).toBe("#06614a")
    } finally {
      await page.close()
    }
  }, 45_000)

  test("Reset restores Appearance defaults, preserves custom shortcuts, and reports storage failure honestly", async () => {
    const page = await openSettings(1363, 936, "light")
    try {
      await page.evaluate(`localStorage.setItem('ycoding.workspace.display.v3', JSON.stringify({ side: 'left', startup: false, accent: 'Rose', density: 'Compact', size: 'Large', keys: { commands: 'Mod+Shift+P', new: 'Mod+N', settings: 'Mod+,', focus: 'Alt+2' } }))`)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&noSelection=1#screen/49`)
      await until(page, `document.documentElement.dataset.density === 'Compact' && document.documentElement.dataset.accent === 'rose'`, "custom prefs loaded")
      await selectScheme(page, "One Dark")
      await until(page, `document.documentElement.dataset.scheme === 'onedark'`, "One Dark selected")
      await page.evaluate(`document.querySelector('button.preferences__switch[aria-label="Animations"]').click()`)
      await until(page, `document.documentElement.dataset.animations === 'off'`, "animations off")

      await page.evaluate(`(() => {
        const orig = Storage.prototype.setItem
        window.__origSetItem = orig
        Storage.prototype.setItem = function () { throw new Error('QuotaExceededError') }
      })()`)
      await page.evaluate(`document.querySelector('.preferences__heading .preferences__reset').click()`)
      await until(page, `document.querySelector('.preferences__alert[role="alert"]') !== null`, "storage failure alert shown")
      expect(await page.evaluate(`document.documentElement.dataset.density`, decodeString)).toBe("Compact")
      expect(await page.evaluate(`document.documentElement.dataset.scheme`, decodeString)).toBe("onedark")
      expect(await page.evaluate(`document.documentElement.dataset.animations`, decodeString)).toBe("off")

      await page.evaluate(`Storage.prototype.setItem = window.__origSetItem`)
      await page.evaluate(`document.querySelector('.preferences__heading .preferences__reset').click()`)
      await until(page, `document.documentElement.dataset.themePreference === 'dark' && document.documentElement.dataset.scheme === 'default' && document.documentElement.dataset.animations === 'on' && document.documentElement.dataset.density === 'Comfortable' && document.documentElement.dataset.textSize === 'Default' && document.documentElement.dataset.accent === undefined`, "appearance reset applied")
      const stored = await page.evaluate(`JSON.parse(localStorage.getItem('ycoding.workspace.display.v3'))`, decodeRecord)
      expect(decodeRecord(stored["keys"])["commands"]).toBe("Mod+Shift+P")
      expect(stored["side"]).toBe("right")
      expect(stored["startup"]).toBe(true)
      expect(await page.evaluate(`document.querySelector('.preferences__status[role="status"]')?.textContent?.trim() ?? ''`, decodeString)).toContain("reset")
    } finally {
      await page.close()
    }
  }, 45_000)

  test("honors real reduced motion from both Animations switch and OS prefers-reduced-motion", async () => {
    const page = await openSettings(1363, 936, "dark")
    try {
      await page.evaluate(`document.querySelector('button.preferences__switch[aria-label="Animations"]').click()`)
      await until(page, `document.documentElement.dataset.animations === 'off'`, "animations toggled off")
      const offMotion = await page.evaluate(`(() => {
        const track = document.querySelector('.preferences__switch-track')
        const pic = document.querySelector('.preferences__theme-pic')
        return {
          trackTransition: getComputedStyle(track).transitionDuration,
          picTransition: getComputedStyle(pic).transitionDuration,
        }
      })()`, decodeRecord)
      expect(offMotion["trackTransition"]).toBe("0s")
      expect(offMotion["picTransition"]).toBe("0s")

      await page.evaluate(`document.querySelector('button.preferences__switch[aria-label="Animations"]').click()`)
      await until(page, `document.documentElement.dataset.animations === 'on'`, "animations toggled on")
      await page.setReducedMotion(true)
      await until(page, `document.querySelector('.preferences')?.getAttribute('data-reduced-motion') === 'system'`, "system reduced motion detected")
      const reducedMotion = await page.evaluate(`(() => {
        const track = document.querySelector('.preferences__switch-track')
        const hint = document.getElementById('animations-hint')?.textContent ?? ''
        const stored = localStorage.getItem('ycoding.animations')
        return {
          trackTransition: getComputedStyle(track).transitionDuration,
          hint,
          stored,
        }
      })()`, decodeRecord)
      expect(reducedMotion["trackTransition"]).toBe("0s")
      expect(decodeString(reducedMotion["hint"])).toContain("device setting")
      expect(reducedMotion["stored"]).toBe("on")
    } finally {
      await page.close()
    }
  }, 45_000)

  test("keeps all Appearance controls aligned, unclipped, and touch-sized across 950, 390, 375, and 320 viewports", async () => {
    const page = await openSettings(950, 816, "dark")
    try {
      for (const [width, height, coarse] of [[950, 816, false], [390, 844, true], [375, 812, true], [320, 640, true]] as const) {
        await page.setViewport(width, height)
        await page.setCoarsePointer(coarse)
        await until(page, `innerWidth === ${width}`, `viewport ${width}`)
        const metrics = await page.evaluate(`(() => {
          const inner = document.querySelector('.preferences__inner')
          const bounds = inner.getBoundingClientRect()
          const controls = [...inner.querySelectorAll('.preferences__theme, .preferences__swatch, .preferences__seg button, .preferences__switch, button[aria-label="Color scheme"]')]
          const overflow = document.documentElement.scrollWidth > innerWidth + 1
          const clipped = controls.filter(el => {
            const r = el.getBoundingClientRect()
            return r.width > 0 && (r.left < bounds.left - 1 || r.right > bounds.right + 1)
          }).map(el => el.getAttribute('aria-label') || el.textContent?.trim())
          const minH = Math.min(...controls.filter(el => el.getBoundingClientRect().width > 0).map(el => el.getBoundingClientRect().height))
          return { overflow, clipped, minH }
        })()`, decodeRecord)
        expect(metrics["overflow"], `${width}px overflow`).toBe(false)
        expect(metrics["clipped"], `${width}px clipped`).toEqual([])
        if (coarse) expect(decodeNumber(metrics["minH"]), `${width}px coarse min height`).toBeGreaterThanOrEqual(44)
      }
    } finally {
      await page.close()
    }
  }, 45_000)
})
