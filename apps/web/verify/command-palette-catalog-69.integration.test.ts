import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"
import { editor, element, idle, named, point, tap, typeText } from "./phone-connected-actions"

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
  try { await browser?.close() } finally {
    server?.kill()
    if (server) await server.exited
  }
}, 30_000)

async function until(page: Page, expression: string, label: string, attempts = 360) {
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    if ((await page.evaluate(expression)) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const phoneEditor = element(`.phone[data-phone-screen="focus"][data-phone-view="ses_fixture"] .phone-compose ${editor}`)
const desktopEditor = element('.composer-resident:not([inert]) .composer__input')
const pageSearch = element('.command-palette-page input[role="combobox"]')
const modalSearch = element('dialog.overlay--command-palette[open] input[role="combobox"]')

async function openWorkspace(page: Page, width: number, height: number, hash = "") {
  if (width < 768) await page.setMobileViewport(width, height)
  else await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat${hash}`)
  const owner = width < 768 ? `.phone[data-phone-view="ses_fixture"] .phone__page[aria-busy=false]` : ".app .workspace__main"
  await until(page, `!!${element(owner)} && providerAuthState().view?.id === 'ses_fixture'`, "selected Session workspace", 800)
  await idle(page)
  expect(await page.evaluate(`[innerWidth,innerHeight,!!document.querySelector('.phone'),!!document.querySelector('.app'),new URLSearchParams(location.search).get('session_id')]`)).toEqual([width, height, width < 768, width >= 768, "ses_fixture"])
}

async function enterDraft(page: Page, field: string, draft: string) {
  await until(page, `${field}?.checkVisibility() && !${field}.closest('[inert]')`, "active composer mounted")
  await page.evaluate(`(() => {
    const input = ${field}
    input.value = ${JSON.stringify(draft)}
    input.dispatchEvent(new InputEvent('input', { bubbles: true }))
    input.focus()
    input.setSelectionRange(2, 7, 'backward')
  })()`)
  expect(await page.evaluate(`document.activeElement === ${field}`)).toBe(true)
}

async function catalogReady(page: Page) {
  await until(page, `location.hash === '#screen/69' && !!document.querySelector('.command-palette-page .command-palette__option')`, "inline command palette on #69")
  await idle(page)
  expect(await page.evaluate(`(() => {
    const field = ${pageSearch}, root = field.closest('.suite-page')
    return [document.querySelectorAll('.command-palette-page').length, field.id, field.checkVisibility(), root.querySelector('.audio-access__group')?.textContent,
      root.querySelector('.preferences__heading h1')?.innerText, root.querySelector('[aria-current=page]')?.textContent.trim(),
      document.querySelector('#checkBar strong')?.textContent.trim(), !!document.querySelector('dialog[open], .phone-search [aria-label="Search screens"]'),
      !!root.querySelector('.command-palette--catalog.command-palette--page'), window.remoteMutationReport()]
  })()`)).toEqual([1, "command-palette-input", true, "Access & navigation", "Command palette", "Command palette", "Command palette", false, true, []])
}

async function checkPageTab(page: Page, phone: boolean) {
  if (phone) await tap(page, pageSearch)
  else await page.evaluate(`${pageSearch}.focus()`)
  expect(await page.evaluate(`document.activeElement === ${pageSearch}`)).toBe(true)
  await page.pressKey("Tab", "Tab", 9)
  await idle(page)
  expect(await page.evaluate(`(() => {
    const next = document.activeElement, box = next.getBoundingClientRect()
    return { moved: next !== ${pageSearch} && next !== document.body, hiddenTab: !!next.closest('.command-palette__categories'),
      visible: next.checkVisibility() && next.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)) }
  })()`)).toEqual({ moved: true, hiddenTab: false, visible: true })
  await page.pressKey("Tab", "Tab", 9, undefined, 8)
  await idle(page)
  expect(await page.evaluate(`document.activeElement === ${pageSearch}`)).toBe(true)
}

async function checkFilteredOverlay(page: Page, phone: boolean) {
  if (phone) await tap(page, pageSearch)
  else await page.evaluate(`${pageSearch}.focus()`)
  await typeText(page, "theme")
  await idle(page)
  const clear = named("Clear search", ".command-palette-page")
  const filtered = `(() => {
    const input = ${pageSearch}, root = input.closest('.command-palette-page'), options = [...root.querySelectorAll('[role=option]')]
    return [input.value, root.querySelector('.command-palette__count')?.textContent, options.length,
      options.some(row => row.querySelector('.command-palette__title').textContent === 'Theme: Dark'), !!${clear}]
  })()`
  expect(await page.evaluate(filtered)).toEqual(["theme", "5", 5, true, true])
  const catalogSelection = `(() => {
    const field = ${pageSearch}, list = document.getElementById(field.getAttribute('aria-controls'))
    return [field.id, list.id, field.value, field.getAttribute('aria-activedescendant'), list.scrollTop, field.closest('.preferences__body').scrollTop, document.querySelector('.phone__scroll')?.scrollTop]
  })()`
  const before = await page.evaluate(catalogSelection)
  await page.pressKey("k", "KeyK", 75, undefined, 2)
  await until(page, `document.querySelector('dialog.overlay--command-palette[open]:not(.overlay--command-palette-catalog)') !== null`, "palette opened over the page")
  await idle(page)
  expect(await page.evaluate(`(() => {
    const input = ${modalSearch}, dialog = input.closest('dialog'), list = document.getElementById(input.getAttribute('aria-controls'))
    const selected = document.getElementById(input.getAttribute('aria-activedescendant'))
    const ids = [...document.querySelectorAll('[id^="command-palette-"]')].map(node => node.id)
    return [location.hash, document.activeElement === input, dialog.matches(':modal'), !!dialog.querySelector('.command-palette--catalog'),
      dialog.contains(list), list?.contains(selected), input.id, list?.id, new Set(ids).size === ids.length]
  })()`)).toEqual(["#screen/69", true, true, false, true, true, "command-palette-dialog-input", "command-palette-dialog-list", true])
  expect(await page.evaluate(`(() => {
    const input = ${modalSearch}, nav = input.closest('dialog').querySelector('nav[aria-label="Action groups"]')
    return [input.value, nav?.checkVisibility(), getComputedStyle(nav).clipPath, nav.querySelectorAll('button').length]
  })()`)).toEqual(["", true, "none", 6])
  for (const [key, code, index] of [["ArrowDown", 40, 1], ["End", 35, -1], ["ArrowUp", 38, -2], ["Home", 36, 0]] as const) {
    await page.pressKey(key, key, code)
    await idle(page)
    expect(await page.evaluate(`(() => {
      const input = ${modalSearch}, list = document.getElementById(input.getAttribute('aria-controls'))
      const option = [...list.querySelectorAll('[role=option]')].at(${index})
      const active = document.getElementById(input.getAttribute('aria-activedescendant'))
      const box = option.getBoundingClientRect(), viewport = list.getBoundingClientRect()
      return [document.activeElement === input, active === option, option.ariaSelected,
        box.top >= viewport.top - 1 && box.bottom <= viewport.bottom + 1, ${catalogSelection}]
    })()`), key).toEqual([true, true, "true", true, before])
  }
  await page.pressEscape()
  await until(page, `document.querySelector('dialog.overlay--command-palette') === null`, "palette over the page closed")
  await until(page, `document.activeElement === ${pageSearch} && ${pageSearch}.id === 'command-palette-input'`, "focus back on the page search")
  expect(await page.evaluate(catalogSelection)).toEqual(before)
  expect(await page.evaluate(filtered)).toEqual(["theme", "5", 5, true, true])
  const target = await point(page, clear)
  if (phone) {
    expect(Math.min(target.width, target.height)).toBeGreaterThanOrEqual(44)
    await tap(page, clear)
  } else {
    await page.mouse("mousePressed", target.x, target.y)
    await page.mouse("mouseReleased", target.x, target.y)
  }
  await idle(page)
  expect(await page.evaluate(`(() => {
    const input = ${pageSearch}, root = input.closest('.command-palette-page'), first = root.querySelector('[role=option]')
    return [input.value, document.activeElement === input, first.id === input.getAttribute('aria-activedescendant'),
      !!root.querySelector('.command-palette__count, .command-palette__clear'), root.querySelectorAll('[role=option]').length > 5, window.remoteMutationReport()]
  })()`)).toEqual(["", true, true, false, true, []])
}

async function returnToDraft(page: Page, field: string, draft: string) {
  await page.evaluate(`location.hash = '#screen/1'`)
  await until(page, `location.hash === '#screen/1' && !document.querySelector('.command-palette-page,dialog[open]') && ${field}?.checkVisibility()`, "#1 conversation back")
  await idle(page)
  expect(await page.evaluate(`(() => {
    const input = ${field}
    return [providerAuthState().view?.id, input.value, input.selectionStart, input.selectionEnd, input.selectionDirection, !!input.closest('[inert]'), window.remoteMutationReport()]
  })()`)).toEqual(["ses_fixture", draft, 2, 7, "backward", false, []])
}

describe("Web #69 command palette catalog view", () => {
  test("#screen/69 on 375x812 renders the command palette as a page with compact icon + name + scope + chevron rows", async () => {
    const page = await browser!.openPage()
    const draft = "Keep draft across #69 catalog"
    try {
      await openWorkspace(page, 375, 812)
      await enterDraft(page, phoneEditor, draft)
      await page.evaluate(`location.hash = '#screen/69'`)
      await catalogReady(page)

      const metrics = await page.evaluate(
        `(() => {
          const root = document.querySelector('.command-palette')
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
            isCatalogRoot: Boolean(root?.classList.contains('command-palette--catalog')),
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
            isCatalogRoot: decodeBoolean(record["isCatalogRoot"]),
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

      expect(metrics.isCatalogRoot).toBe(true)
      expect(metrics.flexWrap).toBe("nowrap")
      expect(metrics.hasIcon).toBe(true)
      expect(metrics.hasTitle).toBe(true)
      expect(metrics.hasScope).toBe(true)
      expect(metrics.hasChevron).toBe(true)
      expect(metrics.hasDescription).toBe(false)
      expect(metrics.maxRowHeight).toBeLessThan(64)
      expect(await page.evaluate(`(() => {
        const page = document.querySelector('.command-palette-page')
        const options = [...page.querySelectorAll('[role=option]')]
        return options.length > 1 && options.every(row => {
          const box = row.getBoundingClientRect()
          return box.width >= 44 && box.height >= 44 && row.querySelector('.command-palette__title')?.textContent.trim() &&
            row.querySelector('.command-palette__group-tag')?.textContent.trim() && row.querySelector('.command-palette__icon svg') &&
            row.querySelector('.command-palette__chevron svg') && !row.querySelector('.command-palette__description')
        }) && [...page.querySelectorAll('.command-palette__heading, .command-palette__categories, .command-palette__catalog-head')]
          .every(node => !node.checkVisibility() || getComputedStyle(node).clipPath === 'inset(50%)')
      })()`)).toBe(true)

      expect(await page.evaluate(`document.querySelector('dialog.overlay--command-palette') === null`, decodeBoolean)).toBe(true)
      await returnToDraft(page, phoneEditor, draft)
    } finally {
      await page.close()
    }
  }, 30_000)

  test("normal Ctrl+K palette stays non-catalog even on #screen/69 hash and preserves Escape focus return and draft", async () => {
    const page = await browser!.openPage()
    const draft = "Keep draft across Cmd+K"
    try {
      await openWorkspace(page, 375, 812, "#screen/69")
      await catalogReady(page)
      expect(await page.evaluate(`document.querySelector('dialog.overlay--command-palette') === null`, decodeBoolean)).toBe(true)
      await checkFilteredOverlay(page, true)
      await page.evaluate(`location.hash = '#screen/1'`)
      await until(page, `location.hash === '#screen/1' && !document.querySelector('.command-palette-page') && !!${phoneEditor}`, "conversation back")
      await enterDraft(page, phoneEditor, draft)
      await page.pressKey("k", "KeyK", 75, undefined, 2)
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
      await idle(page)
      expect(await page.evaluate(`document.activeElement === ${phoneEditor}`)).toBe(true)
      expect(await page.evaluate(`[${phoneEditor}.value, ${phoneEditor}.selectionStart, ${phoneEditor}.selectionEnd, ${phoneEditor}.selectionDirection, window.remoteMutationReport()]`)).toEqual([draft, 2, 7, "backward", []])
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
    test(`catalog page fits the viewport, opens no dialog and keeps the draft at ${width}x${height}`, async () => {
      const page = await browser!.openPage()
      const draft = `Draft preserved at ${width}x${height}`
      try {
        await openWorkspace(page, width, height)
        const field = width < 768 ? phoneEditor : desktopEditor
        await enterDraft(page, field, draft)
        await page.evaluate(`location.hash = '#screen/69'`)
        await catalogReady(page)
        expect(await page.evaluate(`document.querySelector('dialog.overlay--command-palette') === null`, decodeBoolean)).toBe(true)
        expect(
          await page.evaluate(
            `(() => {
              const inside = (el) => { const box = el.getBoundingClientRect(); return box.width > 0 && box.left >= 0 && box.right <= window.innerWidth }
              return inside(document.querySelector('.command-palette-page #command-palette-input'))
                && [...document.querySelectorAll('.command-palette-page .command-palette__option')].every(inside)
                && document.documentElement.scrollWidth <= window.innerWidth
            })()`,
            decodeBoolean,
          ),
        ).toBe(true)
        await checkPageTab(page, width < 768)
        await checkFilteredOverlay(page, width < 768)
        await returnToDraft(page, field, draft)
      } finally {
        await page.close()
      }
    }, 30_000)
  }
})
