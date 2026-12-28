import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4747
const fixtureOrigin = process.env.YCODING_WEB_FIXTURE_ORIGIN ?? `http://127.0.0.1:${port}`
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

beforeAll(async () => {
  if (!process.env.YCODING_WEB_FIXTURE_ORIGIN) server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 60 && !(await ready()); index++) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 60_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const shortcut = (key: string, modifiers: { ctrl?: boolean; meta?: boolean }) =>
  `document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: ${JSON.stringify(key)}, ctrlKey: ${modifiers.ctrl === true}, metaKey: ${modifiers.meta === true}, bubbles: true, cancelable: true }))`
const paletteOpen = `document.querySelector('dialog.overlay--command-palette[open]') !== null`
const paletteClosed = `document.querySelector('dialog.overlay--command-palette') === null`
const rows = `[...document.querySelectorAll('dialog.overlay--command-palette [role=option]')].map((row) => row.querySelector('.command-palette__title').textContent)`

async function openChat(viewport: "desktop" | "phone", query = "view=chat") {
  const page = await browser!.openPage()
  if (viewport === "phone") {
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
  }
  await page.navigate(`${fixtureOrigin}/verify/remote.html?${query}`)
  await wait(page, query === "view=chat" ? `document.querySelector('.composer-resident:not([inert]) .composer__input') !== null` : `document.querySelector('.route-panel:not([inert]) .new-session-composer .composer__input') !== null`)
  return page
}

async function search(page: Page, query: string) {
  await page.evaluate(`(() => { const field = document.getElementById('command-palette-input'); field.value = ${JSON.stringify(query)}; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
  await Bun.sleep(50)
}

for (const route of ["palette", "inbox", "bell"] as const) test(`#70 ${route} marks the same pending alerts read without clearing them`, async () => {
  const page = await browser!.openPage()
  const url = `${fixtureOrigin}/verify/remote.html?view=chat&acceptedPreview=1&review=1&sessionView=focus&details=folded#screen/70`
  const inbox = `[data-suite-surface="notifications-inbox"]`
  const entries = `[...document.querySelectorAll('${inbox} li.yc-notification')]`
  const pending = `${inbox} li.yc-notification--approval-requested`
  const relay = `${pending}[data-alert-session="ses_archived"][data-alert-source="notice"]`
  const option = `document.getElementById('command-palette-option-notifications.read')`
  const bell = `document.querySelector('.yc-notification-center__trigger')`
  const mark = `[...document.querySelectorAll('${inbox} button')].find(button => button.textContent === 'Mark all read')`
  const open = async () => {
    await page.navigate(url)
    await wait(page, `${entries}.filter(row => row.dataset.requestId).length === 8 && ${entries}.some(row => row.dataset.requestId === 'rvw_question') && ${entries}.some(row => row.dataset.requestId === 'per_fixture')`)
    await page.evaluate(`window.remoteStatus([], ['ses_fixture', 'ses_archived'])`)
    await wait(page, `!!document.querySelector('${relay}') && !!document.querySelector('${inbox} .yc-notification--agent-completed')`)
  }
  try {
    await page.setViewport(route === "bell" ? 390 : 1363, 936)
    await page.setReducedMotion(route === "bell")
    await page.injectOnNewDocument(`if (!sessionStorage.getItem('notification-test')) { localStorage.clear(); sessionStorage.setItem('notification-test', '1') }`)
    await open()
    const ids = `${entries}.filter(row => row.dataset.requestId).map(row => row.dataset.requestId).sort()`
    const requests = await page.evaluate(ids, decodeArray(decodeString))
    expect(requests).toContain("per_fixture")
    expect(requests).toHaveLength(8)
    const count = 10
    expect(await page.evaluate(`${entries}.filter(row => row.dataset.read === 'false').length`)).toBe(count)
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    expect(await page.evaluate(`${option}?.querySelector('.command-palette__description')?.textContent`)).toBe(`${count} unread`)
    if (route === "palette") await page.evaluate(`${option}.click()`)
    if (route !== "palette") await page.pressEscape()
    await wait(page, paletteClosed)
    if (route === "inbox") await page.evaluate(`${mark}.click()`)
    if (route === "bell") {
      await page.evaluate(`document.querySelector('#checkBar [data-action="exit"]').click()`)
      await wait(page, `!!${bell}`)
      expect(await page.evaluate(`${bell}.getAttribute('aria-label')`)).toBe(`Notifications, ${count} unread`)
      await page.evaluate(`${bell}.click()`)
      await page.evaluate(`document.querySelector('.yc-notification-panel__action[aria-label="Read all"]').click()`)
      await page.pressEscape()
      await page.evaluate(`location.hash = '#screen/70'`)
    }
    await wait(page, `!!document.querySelector('${relay}[data-read="true"]') && ${mark}?.disabled === true`)
    expect(await page.evaluate(ids)).toEqual(requests)
    expect(await page.evaluate(`${entries}.length`)).toBe(requests.length + 1)
    expect(await page.evaluate(`${entries}.every(row => row.dataset.read === 'true' && !row.dataset.resolved)`)).toBe(true)
    expect(await page.evaluate(`window.remoteDeviceRequests.some(call => call.operation === 'notice.readAll')`)).toBe(false)
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    expect(await page.evaluate(`${option} === null`)).toBe(true)
    await page.pressEscape()
    await wait(page, paletteClosed)
    await page.evaluate(`document.querySelector('#checkBar [data-action="exit"]').click()`)
    await wait(page, `${bell}?.getAttribute('aria-label') === 'Notifications'`)
    await page.navigate("about:blank")
    await open()
    expect(await page.evaluate(ids)).toEqual(requests)
    expect(await page.evaluate(`[...document.querySelectorAll('${pending}')].every(row => row.dataset.read === 'true' && !row.dataset.resolved)`)).toBe(true)
    await page.evaluate(`window.remoteStatus([], ['ses_fixture'])`)
    await wait(page, `document.querySelector('${relay}[data-read="true"] .yc-notification__status')?.textContent === 'Resolved'`)
    expect(await page.evaluate(`document.querySelector('${inbox} [data-request-id="per_fixture"]').hasAttribute('data-resolved')`)).toBe(false)
    await page.evaluate(`document.querySelector('${relay} .yc-notification__dismiss').click()`)
    await wait(page, `!document.querySelector('${relay}')`)
    expect(await page.evaluate(ids)).toEqual(requests)
  } finally { await page.close() }
}, 60_000)

test("the header button opens a labelled combobox over grouped actions and Escape returns focus to it", async () => {
  const page = await openChat("desktop")
  try {
    const trigger = await page.evaluate(`(() => { const button = document.querySelector('.app-header__palette'); const box = button.getBoundingClientRect(); const footer = button.closest('.composer-toolbar, .status-footer')?.getBoundingClientRect(); const header = document.querySelector('.top-bar')?.getBoundingClientRect(); return { label: button.getAttribute('aria-label'), width: box.width, height: box.height, footerHeight: footer ? Math.round(footer.height) : null, headerHeight: header ? Math.round(header.height) : null } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, label: (decodeNullable(decodeString))(record["label"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), footerHeight: (decodeNullable(decodeNumber))(record["footerHeight"]), headerHeight: (decodeNullable(decodeNumber))(record["headerHeight"]) } })
    expect(trigger.label).toBe("Open command palette")
    expect(trigger.width).toBeGreaterThanOrEqual(36)
    expect(trigger.height).toBe(32)
    expect(trigger.footerHeight).toBe(32)
    expect(trigger.headerHeight).toBe(65)
    await page.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(page, paletteOpen)
    expect(await page.evaluate(`(() => { const input = document.getElementById('command-palette-input'); const list = document.getElementById('command-palette-list'); return { focused: document.activeElement === input, role: input.getAttribute('role'), expanded: input.getAttribute('aria-expanded'), controls: input.getAttribute('aria-controls'), listRole: list.getAttribute('role'), described: document.getElementById(input.getAttribute('aria-activedescendant'))?.getAttribute('role') } })()`)).toEqual({ focused: true, role: "combobox", expanded: "true", controls: "command-palette-list", listRole: "listbox", described: "option" })
    expect(await page.evaluate(`[...document.querySelectorAll('.command-palette__heading')].map((heading) => heading.textContent)`)).toEqual(["Session", "Commands", "Skills", "Navigation", "Settings", "Account"])
    expect(await page.evaluate(`[...document.querySelectorAll('.command-palette__group')].every((group) => group.getAttribute('role') === 'group' && group.getAttribute('aria-labelledby'))`)).toBe(true)
    await page.pressEscape()
    await wait(page, paletteClosed)
    expect(await page.evaluate(`document.activeElement === document.querySelector('.app-header__palette')`)).toBe(true)
  } finally { await page.close() }
}, 60_000)

test("Ctrl+K opens from the composer and Escape returns focus to the composer; Ctrl+P defers to text fields", async () => {
  const page = await openChat("desktop")
  try {
    await page.evaluate(`document.querySelector('.composer-resident:not([inert]) .composer__input').focus()`)
    await page.evaluate(shortcut("p", { ctrl: true }))
    await Bun.sleep(150)
    expect(await page.evaluate(paletteClosed)).toBe(true)
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteClosed)
    expect(await page.evaluate(`document.activeElement === document.querySelector('.composer-resident:not([inert]) .composer__input')`)).toBe(true)
    await page.evaluate(`document.activeElement.blur()`)
    await page.evaluate(shortcut("p", { ctrl: true }))
    await wait(page, paletteOpen)
    await page.pressEscape()
    await wait(page, paletteClosed)
    await page.evaluate(`document.body.focus()`)
    await page.evaluate(shortcut("k", { meta: true }))
    await wait(page, paletteOpen)
  } finally { await page.close() }
}, 60_000)

test("searching a slash name ranks its action first and Enter runs it with the keyboard", async () => {
  const page = await openChat("desktop")
  try {
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    await search(page, "/compact")
    expect((await page.evaluate(rows, decodeArray(decodeString)))[0]).toBe("Compact session")
    expect(await page.evaluate(`document.querySelectorAll('.command-palette__heading').length`)).toBe(0)
    await page.pressKey("Enter", "Enter", 13)
    await wait(page, `window.requestLog.some((item) => item.operation === 'session.compact')`)
    await wait(page, paletteClosed)
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    await search(page, "/autonomous")
    expect(await page.evaluate(rows)).not.toContain("Open Autonomous controls")
    const setMode = async (slash: string, label: string) => {
      await search(page, slash)
      expect((await page.evaluate(rows, decodeArray(decodeString)))[0]).toBe(`Set approval mode to ${label}`)
      await page.pressKey("Enter", "Enter", 13)
      await wait(page, paletteClosed)
    }
    const reOpen = async () => {
      await page.evaluate(shortcut("k", { ctrl: true }))
      await wait(page, paletteOpen)
    }
    const writes = `window.remoteMutationReport().filter((item) => item.operation === 'session.autonomy.set')`
    await setMode("/approve-for-me", "Approve for me")
    await wait(page, `${writes}.length === 1`)
    await reOpen()
    await setMode("/auto", "Auto")
    await wait(page, `${writes}.length === 2`)
    await reOpen()
    await setMode("/always-ask", "Always Ask")
    await wait(page, `${writes}.length === 3`)
    expect(await page.evaluate(writes)).toEqual(["approve_for_me", "auto", "manual"].map((mode) => ({ operation: "session.autonomy.set", input: { permissions: mode, guardrails: mode, answers: mode } })))
    await reOpen()
    await search(page, "zzzzqq")
    expect(await page.evaluate(`document.querySelector('.command-palette__empty').textContent`)).toBe("No matching action.")
    expect(await page.evaluate(`document.querySelector('dialog.overlay--command-palette [role=status]').textContent`)).toBe("No matching action")
  } finally { await page.close() }
}, 60_000)

test("an action that needs text fills the composer draft and focuses it; a click selects navigation and theme", async () => {
  const page = await openChat("desktop")
  try {
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    await search(page, "Set goal")
    await page.pressKey("Enter", "Enter", 13)
    await wait(page, paletteClosed)
    await wait(page, `document.activeElement === document.querySelector('.composer-resident:not([inert]) .composer__input') && document.activeElement.value === '/goal '`)
    await page.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(page, paletteOpen)
    await search(page, "/review")
    await page.evaluate(`document.querySelector('dialog.overlay--command-palette [role=option]').click()`)
    await wait(page, `document.querySelector('.composer-resident:not([inert]) .composer__input').value === '/review /goal '`)
    await page.evaluate(`document.querySelector('.app-header__palette').focus()`)
    await page.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(page, paletteOpen)
    await search(page, "Go to Usage")
    await page.evaluate(`document.querySelector('dialog.overlay--command-palette [role=option]').click()`)
    await wait(page, `new URL(location.href).pathname === '/remote/usage'`)
    await page.evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`)
    expect(await page.evaluate(`document.activeElement === document.querySelector('.app-header__palette')`)).toBe(true)
    await page.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(page, paletteOpen)
    expect(await page.evaluate(`document.querySelector('.command-palette__heading').textContent`)).toBe("Navigation")
    await search(page, "Theme: Dark")
    await page.pressKey("Enter", "Enter", 13)
    await wait(page, `document.documentElement.dataset.theme === 'dark'`)
    await page.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(page, paletteOpen)
    await search(page, "One Dark Pro")
    await page.pressKey("Enter", "Enter", 13)
    await wait(page, `document.documentElement.dataset.scheme === 'onedark-pro'`)
  } finally { await page.close() }
}, 90_000)

test("on a phone the palette is a full-viewport sheet with touch-sized rows and its trigger stays in the narrow header", async () => {
  const page = await openChat("phone")
  try {
    const header = await page.evaluate(`(() => { const box = document.querySelector('.app-header__palette').getBoundingClientRect(); return { width: box.width, height: box.height, overflow: document.documentElement.scrollWidth > innerWidth } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), overflow: (decodeBoolean)(record["overflow"]) } })
    expect(header.width).toBeGreaterThanOrEqual(44)
    expect(header.height).toBeGreaterThanOrEqual(44)
    expect(header.overflow).toBe(false)
    await page.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(page, paletteOpen)
    await Bun.sleep(400)
    const sheet = await page.evaluate(`(() => { const surface = document.querySelector('dialog.overlay--command-palette .overlay__surface'); const box = surface.getBoundingClientRect(); const options = [...document.querySelectorAll('dialog.overlay--command-palette [role=option]')]; return { left: box.left, top: box.top, width: box.width, height: box.height, radius: getComputedStyle(surface).borderTopLeftRadius, rows: options.length, shortest: Math.min(...options.map((option) => option.getBoundingClientRect().height)), input: document.activeElement === document.getElementById('command-palette-input') } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), top: (decodeNumber)(record["top"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), radius: (decodeString)(record["radius"]), rows: (decodeNumber)(record["rows"]), shortest: (decodeNumber)(record["shortest"]), input: (decodeBoolean)(record["input"]) } })
    expect(sheet.left).toBe(0)
    expect(sheet.width).toBe(390)
    expect(sheet.radius).toBe("0px")
    expect(sheet.input).toBe(true)
    expect(Math.abs(sheet.top + sheet.height - 844)).toBeLessThanOrEqual(2)
    expect(sheet.height).toBeLessThanOrEqual(844)
    expect(sheet.rows).toBeGreaterThan(5)
    expect(sheet.shortest).toBeGreaterThanOrEqual(44)
    expect(sheet.shortest).toBeLessThan(sheet.height)
    await search(page, "zzzz-no-matching-palette-action")
    const empty = await page.evaluate(`(() => { const box = document.querySelector('dialog.overlay--command-palette .overlay__surface').getBoundingClientRect(); return { height: box.height, bottom: box.bottom } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), bottom: (decodeNumber)(record["bottom"]) } })
    expect(Math.abs(empty.bottom - 844)).toBeLessThanOrEqual(2)
    expect(empty.height).toBeLessThan(844)
    await search(page, "settings")
    const close = await page.evaluate(`(() => { const box = document.querySelector('dialog.overlay--command-palette .overlay__close').getBoundingClientRect(); return { width: box.width, height: box.height } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]) } })
    expect(close.width).toBeGreaterThanOrEqual(44)
    expect(close.height).toBeGreaterThanOrEqual(44)
    await page.evaluate(`[...document.querySelectorAll('dialog.overlay--command-palette [role=option]')].find((row) => row.querySelector('.command-palette__title').textContent === 'Go to Settings').click()`)
    await wait(page, `new URL(location.href).pathname === '/remote/settings'`)
    await wait(page, paletteClosed)
  } finally { await page.close() }
}, 60_000)

for (const viewport of ["desktop", "phone"] as const) {
  test(`palette model selection opens its own ${viewport} view without sending or losing the draft`, async () => {
    const page = await openChat(viewport)
    try {
      await wait(page, `!document.querySelector('.composer-resident .model-control__trigger').disabled`)
      await page.evaluate(`(() => { const input = document.querySelector('.composer-resident .composer__input'); input.value = 'Keep this draft'; input.dispatchEvent(new InputEvent('input', { bubbles: true })); document.querySelector('.app-header__palette').click() })()`)
      await wait(page, paletteOpen)
      await search(page, "/models")
      expect(await page.evaluate(rows)).toContain("Select provider and model…")
      await page.pressKey("Enter", "Enter", 13)
      await wait(page, `document.querySelector('dialog.overlay--command-palette [aria-label="Search models"]') !== null`)
      await wait(page, `document.querySelectorAll('#command-palette-models [role=option]:not([disabled])').length === 5`)
      await page.evaluate(`[...document.querySelectorAll('#command-palette-models [role=option]')].find(el => el.querySelector('.command-palette__title').textContent === 'GPT-6 Luna').click()`)
      await wait(page, `document.activeElement?.id === 'command-palette-input'`)
      expect(await page.evaluate(`document.querySelector('.composer-resident .model-control__trigger').textContent`)).toContain("GPT-6 Luna")
      await search(page, "/models")
      await page.pressKey("Enter", "Enter", 13)
      await wait(page, `document.querySelector('dialog.overlay--command-palette [aria-label="Search models"]') !== null`)
      expect(await page.evaluate(`document.querySelector('.model-control__surface, .composer__selection-sheet') === null`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.composer-resident .composer__input').value`)).toBe("Keep this draft")
      expect(await page.evaluate(`window.remoteMutationReport().some((item) => ['session.switchModel','session.prompt','session.command'].includes(item.operation))`)).toBe(false)
      await page.pressKey("Escape", "Escape", 27)
      await wait(page, `document.activeElement?.id === 'command-palette-input'`)
      expect(await page.evaluate(paletteOpen)).toBe(true)
      await page.pressKey("Escape", "Escape", 27)
      await wait(page, paletteClosed)
    } finally { await page.close() }
  }, 60_000)
}

test("the landing palette selects the landing model without creating a Session", async () => {
  const page = await openChat("desktop", "view=chat&noSelection=1")
  try {
    await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="Repository"]').click()`)
    await wait(page, `document.querySelector('.mini-picker__surface [role=option]') !== null`)
    await page.evaluate(`document.querySelector('.mini-picker__surface [role=option]').click()`)
    await wait(page, `document.querySelector('.route-panel:not([inert]) .new-session-composer .model-control__trigger:not([disabled])') !== null`)
    await page.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(page, paletteOpen)
    await search(page, "/models")
    expect(await page.evaluate(rows)).toContain("Select provider and model…")
    await page.pressKey("Enter", "Enter", 13)
    await wait(page, `document.querySelector('dialog.overlay--command-palette [aria-label="Search models"]') !== null`)
    expect(await page.evaluate(`document.querySelector('.composer-resident .model-control__trigger[aria-expanded=true]') !== null`)).toBe(false)
    expect(await page.evaluate(`window.requestLog.some((item) => item.operation === 'session.create')`)).toBe(false)
  } finally { await page.close() }
}, 60_000)

test("long command labels and descriptions remain inside the palette list", async () => {
  const page = await openChat("desktop")
  try {
    await page.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(page, paletteOpen)
    await search(page, "/review")
    await page.evaluate(`(() => { const row = document.querySelector('.command-palette__option'); row.querySelector('.command-palette__title').textContent = '/' + 'long-command-name-'.repeat(20); row.querySelector('.command-palette__description').textContent = 'Long unbroken description ' + 'details'.repeat(120) })()`)
    expect(await page.evaluate(`(() => { const list = document.querySelector('.command-palette__list'); return list.scrollWidth <= list.clientWidth })()`)).toBe(true)
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    expect(await page.evaluate(`(() => { const list = document.querySelector('.command-palette__list'); return list.scrollWidth <= list.clientWidth })()`)).toBe(true)
  } finally { await page.close() }
}, 60_000)

test("bare $ scopes to Skills, returning from Choose model or detached opener restores focus, arrows navigate options, and clearing search on landing selects first visible option", async () => {
  const page = await openChat("desktop")
  try {
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    await search(page, "$")
    const skillScoped = await page.evaluate(`(() => {
      const headings = [...document.querySelectorAll('.command-palette__heading')].map(h => h.textContent)
      const count = document.querySelectorAll('dialog.overlay--command-palette [role=option]').length
      return { headings, count }
    })()`, decodeRecord)
    expect(decodeArray(decodeString)(skillScoped["headings"])).toEqual(["Skills"])
    expect(decodeNumber(skillScoped["count"])).toBeGreaterThan(0)

    await search(page, "/models")
    await page.evaluate(shortcut("Enter", {}))
    await wait(page, `document.querySelector('.command-palette--models') !== null`)
    await page.pressEscape()
    await wait(page, `document.querySelector('.command-palette--models') === null && document.getElementById('command-palette-input') !== null`)
    expect(await page.evaluate(`document.activeElement?.id === 'command-palette-input'`, decodeBoolean)).toBe(true)

    await search(page, "/models")
    await page.evaluate(shortcut("Enter", {}))
    await wait(page, `document.querySelector('.command-palette--models') !== null`)
    await page.evaluate(`[...document.querySelectorAll('.command-palette--models button')].find(btn => btn.textContent?.trim() === 'Back to actions')?.click()`)
    await wait(page, `document.querySelector('.command-palette--models') === null && document.getElementById('command-palette-input') !== null`)
    expect(await page.evaluate(`document.activeElement?.id === 'command-palette-input'`, decodeBoolean)).toBe(true)

    const moved = await page.evaluate(`(() => {
      const input = document.getElementById('command-palette-input')
      const options = [...document.querySelectorAll('dialog.overlay--command-palette [role=option]')]
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
      const active = document.getElementById(input.getAttribute('aria-activedescendant'))
      const listRect = document.getElementById('command-palette-list').getBoundingClientRect()
      const activeRect = active?.getBoundingClientRect()
      return {
        second: active?.id === options[1]?.id,
        inView: !!activeRect && activeRect.top >= listRect.top - 1 && activeRect.bottom <= listRect.bottom + 1,
      }
    })()`, decodeRecord)
    expect(moved["second"]).toBe(true)
    expect(moved["inView"]).toBe(true)

    await page.pressEscape()
    await wait(page, paletteClosed)

    await page.evaluate(`(() => {
      const btn = document.createElement('button')
      btn.id = 'ephemeral-palette-opener'
      btn.textContent = 'Open'
      document.body.appendChild(btn)
      btn.focus()
      btn.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true, cancelable: true }))
    })()`)
    await wait(page, paletteOpen)
    await page.evaluate(`document.getElementById('ephemeral-palette-opener')?.remove()`)
    await page.pressEscape()
    await wait(page, paletteClosed)
    expect(await page.evaluate(`document.activeElement === document.querySelector('.app-header__palette')`, decodeBoolean)).toBe(true)
  } finally { await page.close() }

  const landing = await openChat("desktop", "view=chat&noSelection=1")
  try {
    await landing.evaluate(shortcut("k", { ctrl: true }))
    await wait(landing, paletteOpen)
    await search(landing, "settings")
    await search(landing, "")
    const landingNav = await landing.evaluate(`(() => {
      const input = document.getElementById('command-palette-input')
      const options = [...document.querySelectorAll('dialog.overlay--command-palette [role=option]')]
      const first = input.getAttribute('aria-activedescendant') === options[0]?.id
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
      const second = input.getAttribute('aria-activedescendant') === options[1]?.id
      return { first, second }
    })()`, decodeRecord)
    expect(landingNav["first"]).toBe(true)
    expect(landingNav["second"]).toBe(true)
  } finally { await landing.close() }
}, 60_000)

async function wait(page: Page, expression: string) {
  for (let index = 0; index < 50; index++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(100)
  }
  throw new Error(`Timed out: ${expression}; ${await page.evaluate(`JSON.stringify({ url: location.href, dialog: document.querySelector('dialog')?.outerHTML?.slice(0, 600), active: document.activeElement?.outerHTML?.slice(0, 200) })`, decodeString)}`)
}
async function ready() { return fetch(`${fixtureOrigin}/verify/remote.html`).then((response) => response.ok, () => false) }

test("composition owns arrow keys, Enter and the palette shortcut without changing selection", async () => {
  const page = await openChat("desktop")
  try {
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    const state = await page.evaluate(`(() => {
      const input = document.getElementById('command-palette-input')
      const initial = input.getAttribute('aria-activedescendant')
      const handled = ['ArrowDown','Enter','k'].map(key => input.dispatchEvent(new KeyboardEvent('keydown', { key, ctrlKey:key === 'k', isComposing:true, bubbles:true, cancelable:true })))
      return {handled, unchanged:initial === input.getAttribute('aria-activedescendant'), open:!!input.closest('dialog[open]')}
    })()`)
    expect(state).toEqual({ handled: [true, true, true], unchanged: true, open: true })
  } finally { await page.close() }
}, 30_000)

test("a machine switch dismisses the old palette without executing its highlighted command", async () => {
  const page = await openChat("desktop")
  try {
    await page.evaluate(shortcut("k", { ctrl: true }))
    await wait(page, paletteOpen)
    await search(page, "/compact")
    await wait(page, `!!document.querySelector('.command-palette__option[data-active]')`)
    await page.evaluate(`(() => {
      const input = document.querySelector('#command-palette-input')
      window.remoteConnect('dev_laptop')
      input.dispatchEvent(new KeyboardEvent('keydown', {key:'Enter', bubbles:true, cancelable:true}))
    })()`)
    await wait(page, paletteClosed)
    expect(await page.evaluate(`remoteMutationReport().length`, decodeNumber)).toBe(0)
  } finally { await page.close() }
}, 30_000)
