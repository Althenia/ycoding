import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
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
  let ready = false
  for (let attempt = 0; attempt < 120; attempt += 1) {
    if (
      await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then(
        (response) => response.ok,
        () => false,
      )
    ) {
      ready = true
      break
    }
    await Bun.sleep(100)
  }
  if (!ready) {
    throw new Error(`Vite verification server did not become ready on http://127.0.0.1:${port}/verify/remote.html`)
  }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

async function until(page: Page, expression: string, label: string, attempts = 240) {
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    if ((await page.evaluate(expression)) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

describe("Web #69 command palette catalog view", () => {
  test("#screen/69 on 375x812 renders standalone All pages header and compact icon + name + scope + chevron rows", async () => {
    const page = await browser!.openPage()
    const draft = "Keep draft across #69 catalog"
    try {
      await page.setViewport(375, 812)
      await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
      await until(
        page,
        `document.querySelector('.composer-resident:not([inert]) .composer__input') !== null`,
        "composer mounted",
      )
      await page.evaluate(
        `(() => {
          const input = document.querySelector('.composer-resident:not([inert]) .composer__input')
          input.value = ${JSON.stringify(draft)}
          input.dispatchEvent(new Event('input', { bubbles: true }))
          input.focus()
        })()`,
      )
      await page.evaluate(
        `(() => {
          location.hash = '#screen/69'
          window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 69 }))
        })()`,
      )
      await until(
        page,
        `document.querySelector('dialog.overlay--command-palette[open]') !== null`,
        "catalog palette opened",
      )

      const metrics = await page.evaluate(
        `(() => {
          const dialog = document.querySelector('dialog.overlay--command-palette')
          const root = document.querySelector('.command-palette')
          const back = document.querySelector('.command-palette__catalog-back')
          const first = document.querySelector('.command-palette__option')
          const firstStyle = first ? getComputedStyle(first) : null
          const icon = first?.querySelector('.command-palette__icon')
          const title = first?.querySelector('.command-palette__title')
          const scope = first?.querySelector('.command-palette__group-tag')
          const chevron = first?.querySelector('.command-palette__chevron')
          const desc = first?.querySelector('.command-palette__description')
          const maxRowHeight = Math.max(
            0,
            ...[...document.querySelectorAll('.command-palette__option')].map((el) => Math.round(el.getBoundingClientRect().height)),
          )
          return {
            isCatalogDialog: Boolean(dialog?.classList.contains('overlay--command-palette-catalog')),
            isCatalogRoot: Boolean(root?.classList.contains('command-palette--catalog')),
            backText: back?.textContent?.trim() ?? '',
            backLabel: back?.getAttribute('aria-label') ?? '',
            flexWrap: firstStyle?.flexWrap ?? '',
            hasIcon: Boolean(icon),
            hasTitle: Boolean(title),
            hasScope: Boolean(scope),
            hasChevron: Boolean(chevron),
            hasDescription: Boolean(desc),
            maxRowHeight,
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            isCatalogDialog: decodeBoolean(record["isCatalogDialog"]),
            isCatalogRoot: decodeBoolean(record["isCatalogRoot"]),
            backText: decodeString(record["backText"]),
            backLabel: decodeString(record["backLabel"]),
            flexWrap: decodeString(record["flexWrap"]),
            hasIcon: decodeBoolean(record["hasIcon"]),
            hasTitle: decodeBoolean(record["hasTitle"]),
            hasScope: decodeBoolean(record["hasScope"]),
            hasChevron: decodeBoolean(record["hasChevron"]),
            hasDescription: decodeBoolean(record["hasDescription"]),
            maxRowHeight: decodeNumber(record["maxRowHeight"]),
          }
        },
      )

      expect(metrics.isCatalogDialog).toBe(true)
      expect(metrics.isCatalogRoot).toBe(true)
      expect(metrics.backText).toBe("All pages")
      expect(metrics.backLabel).toBe("Back to all pages")
      expect(metrics.flexWrap).toBe("nowrap")
      expect(metrics.hasIcon).toBe(true)
      expect(metrics.hasTitle).toBe(true)
      expect(metrics.hasScope).toBe(true)
      expect(metrics.hasChevron).toBe(true)
      expect(metrics.hasDescription).toBe(false)
      expect(metrics.maxRowHeight).toBeLessThan(64)

      await page.evaluate(`document.querySelector('.command-palette__catalog-back')?.click()`)
      await until(page, `document.querySelector('dialog.overlay--command-palette') === null`, "catalog closed")
      await until(
        page,
        `document.querySelector('dialog[open][aria-label="Review all screens"]') !== null`,
        "screen index reopened",
      )
      expect(
        await page.evaluate(
          `document.querySelector('.composer-resident:not([inert]) .composer__input')?.value ?? ''`,
          decodeString,
        ),
      ).toBe(draft)
    } finally {
      await page.close()
    }
  }, 30_000)

  test("normal Ctrl+K palette stays non-catalog even on #screen/69 hash and preserves Escape focus return and draft", async () => {
    const page = await browser!.openPage()
    const draft = "Keep draft across Cmd+K"
    try {
      await page.setViewport(375, 812)
      await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat#screen/69`)
      await until(
        page,
        `document.querySelector('dialog.overlay--command-palette[open].overlay--command-palette-catalog') !== null`,
        "initial #screen/69 catalog opened",
      )
      await page.pressEscape()
      await until(page, `document.querySelector('dialog.overlay--command-palette') === null`, "initial catalog closed")
      expect(await page.evaluate(`location.hash`, decodeString)).toBe("#screen/69")
      await until(
        page,
        `document.querySelector('.composer-resident:not([inert]) .composer__input') !== null`,
        "composer mounted",
      )
      await page.evaluate(
        `(() => {
          const input = document.querySelector('.composer-resident:not([inert]) .composer__input')
          input.value = ${JSON.stringify(draft)}
          input.dispatchEvent(new Event('input', { bubbles: true }))
          input.focus()
          input.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true, cancelable: true }))
        })()`,
      )
      await until(
        page,
        `document.querySelector('dialog.overlay--command-palette[open]') !== null`,
        "normal palette opened",
      )
      expect(
        await page.evaluate(
          `document.querySelector('.command-palette')?.classList.contains('command-palette--catalog') ?? false`,
          decodeBoolean,
        ),
      ).toBe(false)
      await page.pressEscape()
      await until(page, `document.querySelector('dialog.overlay--command-palette') === null`, "normal palette closed")
      expect(
        await page.evaluate(
          `document.activeElement === document.querySelector('.composer-resident:not([inert]) .composer__input')`,
          decodeBoolean,
        ),
      ).toBe(true)
      expect(
        await page.evaluate(
          `document.querySelector('.composer-resident:not([inert]) .composer__input')?.value ?? ''`,
          decodeString,
        ),
      ).toBe(draft)
    } finally {
      await page.close()
    }
  }, 30_000)

  test("switches in-place between modal and catalog, updates clear/count, and restores focus on close", async () => {
    const page = await browser!.openPage()
    const draft = "Keep draft across mode switch and clear"
    try {
      await page.setViewport(1363, 936)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
      await until(
        page,
        `document.querySelector('.composer-resident:not([inert]) .composer__input') !== null`,
        "composer mounted",
      )
      await page.evaluate(
        `(() => {
          const input = document.querySelector('.composer-resident:not([inert]) .composer__input')
          input.value = ${JSON.stringify(draft)}
          input.dispatchEvent(new Event('input', { bubbles: true }))
          input.focus()
          input.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true, cancelable: true }))
        })()`,
      )
      await until(page, `document.querySelector('dialog.overlay--command-palette[open]') !== null`, "modal opened")
      expect(
        await page.evaluate(
          `document.querySelector('dialog.overlay--command-palette')?.classList.contains('overlay--command-palette-catalog') ?? false`,
          decodeBoolean,
        ),
      ).toBe(false)

      await page.evaluate(
        `window.dispatchEvent(new CustomEvent('ycoding:command-palette', { detail: { catalog: true } }))`,
      )
      await until(
        page,
        `document.querySelector('dialog.overlay--command-palette[open].overlay--command-palette-catalog') !== null`,
        "switched to catalog",
      )

      await page.evaluate(
        `(() => {
          const field = document.getElementById('command-palette-input')
          field.value = 'theme'
          field.dispatchEvent(new InputEvent('input', { bubbles: true }))
        })()`,
      )
      await until(
        page,
        `document.querySelector('.command-palette')?.getAttribute('data-filtered') === 'true'`,
        "filtered attribute set",
      )
      const filteredState = await page.evaluate(
        `(() => {
          const countEl = document.querySelector('.command-palette__count')
          const clearBtn = document.querySelector('.command-palette__clear')
          const options = document.querySelectorAll('dialog.overlay--command-palette [role="option"]').length
          return {
            countText: countEl?.textContent?.trim() ?? '',
            optionCount: options,
            hasClear: clearBtn !== null,
            clearLabel: clearBtn?.getAttribute('aria-label') ?? '',
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            countText: decodeString(record["countText"]),
            optionCount: decodeNumber(record["optionCount"]),
            hasClear: decodeBoolean(record["hasClear"]),
            clearLabel: decodeString(record["clearLabel"]),
          }
        },
      )
      expect(filteredState.optionCount).toBeGreaterThan(0)
      expect(filteredState.countText).toBe(String(filteredState.optionCount))
      expect(filteredState.hasClear).toBe(true)
      expect(filteredState.clearLabel).toBe("Clear search")

      await page.evaluate(`document.querySelector('.command-palette__clear')?.click()`)
      await until(
        page,
        `document.querySelector('.command-palette')?.getAttribute('data-filtered') === null`,
        "filtered cleared",
      )
      const clearedState = await page.evaluate(
        `(() => {
          const field = document.getElementById('command-palette-input')
          return {
            value: field?.value ?? 'missing',
            focused: document.activeElement === field,
            hasCount: document.querySelector('.command-palette__count') !== null,
            hasClear: document.querySelector('.command-palette__clear') !== null,
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            value: decodeString(record["value"]),
            focused: decodeBoolean(record["focused"]),
            hasCount: decodeBoolean(record["hasCount"]),
            hasClear: decodeBoolean(record["hasClear"]),
          }
        },
      )
      expect(clearedState).toEqual({ value: "", focused: true, hasCount: false, hasClear: false })

      await page.evaluate(
        `window.dispatchEvent(new CustomEvent('ycoding:command-palette', { detail: { catalog: false } }))`,
      )
      await until(
        page,
        `document.querySelector('dialog.overlay--command-palette[open]:not(.overlay--command-palette-catalog)') !== null`,
        "switched back to modal",
      )

      await page.pressEscape()
      await until(page, `document.querySelector('dialog.overlay--command-palette') === null`, "palette closed")
      expect(
        await page.evaluate(
          `document.activeElement === document.querySelector('.composer-resident:not([inert]) .composer__input')`,
          decodeBoolean,
        ),
      ).toBe(true)
      expect(
        await page.evaluate(
          `document.querySelector('.composer-resident:not([inert]) .composer__input')?.value ?? ''`,
          decodeString,
        ),
      ).toBe(draft)
    } finally {
      await page.close()
    }
  }, 30_000)

  for (const [width, height] of [
    [375, 812],
    [950, 816],
    [1363, 936],
  ] as const) {
    test(`full-page catalog shows visible index access and dismissal controls at ${width}x${height}`, async () => {
      const page = await browser!.openPage()
      const draft = `Draft preserved at ${width}x${height}`
      try {
        await page.setViewport(width, height)
        if (width < 768) await page.setCoarsePointer(true)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
        await until(
          page,
          `document.querySelector('.composer-resident:not([inert]) .composer__input') !== null`,
          "composer mounted",
        )
        await page.evaluate(
          `(() => {
            const input = document.querySelector('.composer-resident:not([inert]) .composer__input')
            input.value = ${JSON.stringify(draft)}
            input.dispatchEvent(new Event('input', { bubbles: true }))
            input.focus()
            location.hash = '#screen/69'
            window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 69 }))
          })()`,
        )
        await until(
          page,
          `document.querySelector('dialog.overlay--command-palette[open].overlay--command-palette-catalog') !== null`,
          "catalog opened",
        )
        await until(
          page,
          `(() => {
            const surface = document.querySelector('dialog.overlay--command-palette[open].overlay--command-palette-catalog .overlay__surface')
            if (!surface) return false
            const animations = typeof surface.getAnimations === 'function' ? surface.getAnimations() : []
            return animations.every((animation) => animation.playState !== 'running')
          })()`,
          "catalog opening animation finished",
        )

        const layout = await page.evaluate(
          `(() => {
            const dialog = document.querySelector('dialog.overlay--command-palette')
            const head = dialog?.querySelector('.overlay__head')
            const surface = dialog?.querySelector('.overlay__surface')
            const surfaceRect = surface?.getBoundingClientRect()
            const surfaceStyle = surface ? getComputedStyle(surface) : null
            const back = dialog?.querySelector('.command-palette__catalog-back')
            const backRect = back?.getBoundingClientRect()
            const close = dialog?.querySelector('.command-palette__catalog-close')
            const closeRect = close?.getBoundingClientRect()
            const headDisplay = head ? getComputedStyle(head).display : 'missing'
            return {
              headDisplay,
              surfaceWidth: Math.round(surfaceRect?.width ?? 0),
              surfaceHeight: Math.round(surfaceRect?.height ?? 0),
              borderTopWidth: surfaceStyle?.borderTopWidth ?? '',
              borderRadius: surfaceStyle?.borderRadius ?? '',
              backVisible: Boolean(backRect && backRect.width > 0 && backRect.height > 0 && backRect.left >= 0 && backRect.right <= window.innerWidth),
              closeVisible: Boolean(closeRect && closeRect.width > 0 && closeRect.height > 0 && closeRect.left >= 0 && closeRect.right <= window.innerWidth),
              overlaps: Boolean(backRect && closeRect && backRect.right > closeRect.left),
              backText: back?.textContent?.trim() ?? '',
              closeLabel: close?.getAttribute('aria-label') ?? '',
            }
          })()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return {
              headDisplay: decodeString(record["headDisplay"]),
              surfaceWidth: decodeNumber(record["surfaceWidth"]),
              surfaceHeight: decodeNumber(record["surfaceHeight"]),
              borderTopWidth: decodeString(record["borderTopWidth"]),
              borderRadius: decodeString(record["borderRadius"]),
              backVisible: decodeBoolean(record["backVisible"]),
              closeVisible: decodeBoolean(record["closeVisible"]),
              overlaps: decodeBoolean(record["overlaps"]),
              backText: decodeString(record["backText"]),
              closeLabel: decodeString(record["closeLabel"]),
            }
          },
        )
        expect(layout.headDisplay).toBe("none")
        expect(layout.surfaceWidth).toBeGreaterThanOrEqual(width - 1)
        expect(layout.surfaceHeight).toBeGreaterThanOrEqual(height - 1)
        expect(layout.borderTopWidth).toBe("0px")
        expect(layout.borderRadius).toBe("0px")
        expect(layout.backVisible).toBe(true)
        expect(layout.closeVisible).toBe(true)
        expect(layout.overlaps).toBe(false)
        expect(layout.backText).toBe("All pages")
        expect(layout.closeLabel).toBe("Close command palette")

        await page.evaluate(`document.querySelector('.command-palette__catalog-close')?.click()`)
        await until(page, `document.querySelector('dialog.overlay--command-palette') === null`, "catalog dismissed")
        expect(
          await page.evaluate(
            `document.querySelector('dialog[open][aria-label="Review all screens"]') === null`,
            decodeBoolean,
          ),
        ).toBe(true)
        await until(
          page,
          `(() => {
            const screensButton = document.querySelector('button[aria-label="Review all screens"]')
            const expected = screensButton && screensButton.isConnected && !screensButton.closest('[inert]')
              ? screensButton
              : document.querySelector('.app-header__palette:not([inert])') ?? document.querySelector('.app-header__palette')
            return expected !== null && document.activeElement === expected
          })()`,
          "focus returned to real #screen/69 opener",
        )
        expect(
          await page.evaluate(
            `(() => {
              const screensButton = document.querySelector('button[aria-label="Review all screens"]')
              const expected = screensButton && screensButton.isConnected && !screensButton.closest('[inert]')
                ? screensButton
                : document.querySelector('.app-header__palette:not([inert])') ?? document.querySelector('.app-header__palette')
              return expected !== null && document.activeElement === expected
            })()`,
            decodeBoolean,
          ),
        ).toBe(true)
        expect(
          await page.evaluate(
            `document.querySelector('.composer-resident:not([inert]) .composer__input')?.value ?? ''`,
            decodeString,
          ),
        ).toBe(draft)
      } finally {
        await page.close()
      }
    }, 30_000)
  }
})
