import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"
import { idle, named, tap } from "./phone-connected-actions"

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
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

const until = async (page: Page, expression: string, label: string, attempts = 320) => {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const open = async (width = 1440, height = 900, hash = "") => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded${hash}`)
  const componentMatch = /^#screen\/(13[0-5])$/.exec(hash)
  const ready = componentMatch
    ? `document.querySelector('[data-component-state="${componentMatch[1]}"]') !== null && location.pathname === '/remote/session'`
    : hash === "#screen/49"
      ? `location.pathname === '/remote/settings' && document.querySelector('#checkBar') !== null`
      : hash === "#screen/118"
        ? `location.pathname === '/remote/usage' && document.querySelector('#checkBar') !== null`
        : `document.querySelector('#opsNav .index-launch') !== null && document.querySelector('.conversation-pane') !== null`
  await until(page, ready, `route ready (${hash || "session"})`)
  return page
}

const decodePanelInfo = (value: unknown) => {
  const row = decodeRecord(value)
  return {
    screen: decodeString(row.screen),
    key: decodeString(row.key),
    kicker: decodeString(row.kicker),
    ariaLabel: decodeString(row.ariaLabel),
    title: decodeString(row.title),
    text: decodeString(row.text),
    overflowX: decodeBoolean(row.overflowX),
    composerCount: decodeNumber(row.composerCount),
  }
}

test("component pages bind real preferences and never fabricate delivery, recovery or work", async () => {
  const page = await open(1363, 936, "#screen/130")
  try {
    await until(page, `!!document.querySelector('[data-component-state="130"]')`, "buttons and feedback")
    const panel = `document.querySelector('.component-state__body')`
    const density = `${panel}.querySelector('[data-action="toggle-density-pref"]')`
    expect(await page.evaluate(`${panel}.innerText`)).not.toContain("Start work")
    const initial = await page.evaluate(`${density}.textContent`)
    await page.evaluate(`${density}.click()`)
    expect(await page.evaluate(`${density}.textContent`)).not.toBe(initial)
    await page.evaluate(`${panel}.querySelector('[data-action="undo-density-pref"]').click()`)
    expect(await page.evaluate(`${density}.textContent`)).toBe(initial)
    for (const screen of [131, 132, 134, 135]) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `!!document.querySelector('[data-component-state="${screen}"]')`, `live ${screen}`)
      expect(await page.evaluate(`${panel}.querySelectorAll('[aria-label^="Example"],.component-state__examples,[aria-label="Auto-save drafts"],#component-state-volume').length`)).toBe(0)
    }
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("screens 130-135 render distinct real component states inside Focus without fake demo copy or overflow", async () => {
  const page = await open(1440, 900)
  try {
    const expected: readonly [number, string, string][] = [
      [130, "buttons", "Buttons & feedback"],
      [131, "inputs", "Inputs & selectors"],
      [132, "loading", "Loading & recovery"],
      [133, "overlays", "Overlays & sheets"],
      [134, "composer", "Composer states"],
      [135, "motion", "Motion & typography"],
    ]

    for (const [screen, key, title] of expected) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(
        page,
        `document.querySelector('.component-state')?.dataset.componentState === '${screen}' && location.pathname === '/remote/session'`,
        `component state ${screen}`,
      )
      const info = await page.evaluate(`(() => {
        const panel = document.querySelector('.component-state')
        return {
          screen: panel.dataset.componentState,
          key: panel.dataset.componentKey,
          kicker: panel.querySelector('.component-state__kicker')?.textContent?.trim() ?? '',
          ariaLabel: panel.getAttribute('aria-label') ?? '',
          title: panel.querySelector('.component-state__title')?.textContent?.trim() ?? '',
          text: panel.textContent ?? '',
          overflowX: panel.scrollWidth > panel.clientWidth + 1 || document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
          composerCount: document.querySelectorAll('.composer-resident textarea.composer__input').length,
        }
      })()`, decodePanelInfo)
      expect(info.screen).toBe(String(screen))
      expect(info.key).toBe(key)
      expect(info.kicker).toBe("COMPONENT STATES")
      expect(info.ariaLabel).toBe(`${screen} ${title}`)
      expect(info.title).toBe(title)
      expect(info.overflowX).toBe(false)
      expect(info.composerCount).toBe(1)
      expect(info.text).not.toContain("Release planning")
      expect(info.text).not.toContain("Notes.md")
      expect(info.text).not.toContain("Last synced 14 minutes ago")
      expect(info.text).not.toContain("2.7M input tokens")
    }

    await page.setMobileViewport(390, 844)
    await page.evaluate(`location.hash = '#screen/135'`)
    await until(page, `document.querySelector('.phone[data-phone-screen="motion"] .component-state')?.dataset.componentState === '135'`, "phone viewport 135")
    expect(await page.evaluate(`(() => {
      const panel = document.querySelector('.component-state')
      return panel.scrollWidth <= panel.clientWidth + 1 && document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1
    })()`, decodeBoolean)).toBe(true)
    const collections = [
      [130, "buttons", "Primary action,Secondary action,Destructive action,Success,Waiting,Disabled,Error"],
      [131, "inputs", "Text field,Search,Single selection,Multi-select,Switch,Dropdown,Validation"],
      [132, "recovery", "Initial load,Empty,Pending,Stale,Interrupted,Offline,Restored"],
      [133, "overlays", "Command search,Decision,Confirm,Form,Context,Image"],
      [134, "composers", "Idle,Editing,With file,Queue,Running,Failure,Draft saved"],
      [135, "motion", "Title,Secondary,Active,Complete,Metadata,Reduced motion"],
    ] as const
    for (const [number, id, examples] of collections) {
      await page.evaluate(`location.hash = '#screen/${number}'`)
      const collection = `.phone[data-phone-screen="${id}"] .pd-reference[data-collection="${id}"]`
      await until(page, `!!document.querySelector('${collection}') && document.querySelector('#checkBar')?.textContent.includes('${number} / 135')`, `phone component ${number}`)
      await idle(page)
      expect(await page.evaluate(`(() => {
        const section = document.querySelector('${collection}')
        const reader = section.closest('.phone__scroll')
        return [[...section.querySelectorAll('.pd-specimen > h2')].map(el => el.textContent.trim()).join(','),
          reader.scrollWidth - reader.clientWidth, document.querySelectorAll('.phone').length,
          document.querySelectorAll('.app, .composer-resident, .phone-compose, dialog[open]').length,
          section.textContent.includes('Changes stay on this page.')]
      })()`), `scoped ${id} examples`).toEqual([examples, 0, 1, 0, true])
      if (id === "buttons") {
        await tap(page, named("Delete permanently", collection))
        expect(await page.evaluate(`document.querySelector('${collection}').innerText`)).toContain("No chat was changed.")
      }
      if (id === "inputs") {
        await tap(page, named("Notifications", collection))
        expect(await page.evaluate(`document.querySelector('${collection} [role="switch"]').getAttribute('aria-checked')`)).toBe("false")
      }
      if (id === "recovery") {
        await tap(page, named("Offline · Draft saved", collection))
        expect(await page.evaluate(`!!${named("Draft restored", collection)}`)).toBe(true)
      }
      if (id === "overlays") {
        const opener = named("Browse screens", collection)
        await tap(page, opener)
        await until(page, `!!document.querySelector('dialog[aria-label="Command search example"]:modal')`, "real example dialog")
        await page.pressEscape()
        await until(page, `!document.querySelector('dialog[open]') && document.activeElement === ${opener}`, "return from example sheet")
      }
      if (id === "composers") {
        await tap(page, named("Send guidance", collection))
        expect(await page.evaluate(`document.querySelector('${collection}').innerText`)).toContain("Type a message in the example first.")
      }
      if (id === "motion") {
        await page.setReducedMotion(true)
        await tap(page, named("Show details", collection))
        await until(page, `document.querySelector('${collection}').innerText.includes('Reduced motion active')`, "system motion preference")
      }
    }
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally {
    await page.close()
  }
}, 45_000)

test("131 switches real view tabs, 132 marks exactly one live recovery slot, 133 returns focus on dialog and sheet dismiss, 134 focuses real composer", async () => {
  const page = await open(1440, 900, "#screen/131")
  try {
    await until(page, `document.querySelector('.component-state')?.dataset.componentState === '131'`, "screen 131 mounted")
    await page.evaluate(`[...document.querySelectorAll('.component-state button')].find(b => b.textContent.trim() === 'Board').click()`)
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'board'`, "Board tab switched")

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 132 }))`)
    await until(page, `document.querySelector('.component-state')?.dataset.componentState === '132'`, "screen 132 mounted")
    expect(await page.evaluate(`document.querySelectorAll('.component-state__slot[aria-current="true"]').length`, decodeNumber)).toBe(1)

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 133 }))`)
    await until(page, `document.querySelector('.component-state')?.dataset.componentState === '133'`, "screen 133 mounted")
    await page.evaluate(`(() => {
      const btn = [...document.querySelectorAll('.component-state button')].find(b => b.textContent.trim() === 'Open dialog')
      btn.focus()
      btn.click()
    })()`)
    await until(page, `document.querySelector('dialog[open]') !== null`, "dialog open")
    await page.pressEscape()
    await until(page, `document.querySelector('dialog[open]') === null && document.activeElement?.textContent?.trim() === 'Open dialog'`, "focus returned after Escape")

    await page.evaluate(`(() => {
      const btn = [...document.querySelectorAll('.component-state button')].find(b => b.textContent.trim() === 'Bottom sheet')
      btn.focus()
      btn.click()
    })()`)
    await until(page, `document.querySelector('dialog.overlay--sheet[open]') !== null`, "sheet open")
    await page.evaluate(`[...document.querySelectorAll('dialog[open] button')].find(b => b.textContent.trim() === 'Done').click()`)
    await until(page, `document.querySelector('dialog[open]') === null && document.activeElement?.textContent?.trim() === 'Bottom sheet'`, "focus returned after Done")

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 134 }))`)
    await until(page, `document.querySelector('.component-state')?.dataset.componentState === '134'`, "screen 134 mounted")
    await page.evaluate(`[...document.querySelectorAll('.component-state button')].find(b => b.textContent.trim() === 'Focus composer').click()`)
    await until(page, `document.activeElement?.matches('.composer-resident textarea.composer__input') === true`, "real composer focused")
  } finally {
    await page.close()
  }
}, 45_000)

test("navigation from settings and usage lands on distinct component states and clears panel on leave or exit", async () => {
  const page = await open(1440, 900, "#screen/49")
  try {
    await until(page, `location.pathname === '/remote/settings'`, "on settings")
    expect(await page.evaluate(`document.querySelector('.component-state') === null`, decodeBoolean)).toBe(true)

    await page.evaluate(`location.hash = '#screen/132'`)
    await until(
      page,
      `location.pathname === '/remote/session' && location.hash === '#screen/132' && document.querySelector('.component-state')?.dataset.componentState === '132'`,
      "pending transition from settings to 132",
    )

    await page.evaluate(`location.hash = '#screen/118'`)
    await until(page, `location.pathname === '/remote/usage' && document.querySelector('.component-state') === null`, "left 132 for usage")

    await page.evaluate(`location.hash = '#screen/135'`)
    await until(
      page,
      `location.pathname === '/remote/session' && location.hash === '#screen/135' && document.querySelector('.component-state')?.dataset.componentState === '135'`,
      "pending transition from usage to 135",
    )
    expect(await page.evaluate(
      `[...document.querySelectorAll('.component-state__swatch')].map((el) => el.textContent?.trim() ?? '').join(',')`,
      decodeString,
    )).toBe("mint,cyan,lilac,rose")

    await page.evaluate(`document.querySelector('#checkBar [data-action="exit"]').click()`)
    await until(page, `document.querySelector('#checkBar') === null && document.querySelector('.component-state') === null && location.hash === ''`, "exit clears review bar and component panel")
  } finally {
    await page.close()
  }
}, 45_000)
