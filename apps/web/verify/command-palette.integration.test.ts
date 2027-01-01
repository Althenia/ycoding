import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString, type Page } from "./cdp"
import { editor, element, idle, named, point, ready, screen } from "./phone-connected-actions"

const port = 4747
const fixtureOrigin = process.env.YCODING_WEB_FIXTURE_ORIGIN ?? `http://127.0.0.1:${port}`
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  if (!process.env.YCODING_WEB_FIXTURE_ORIGIN) server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 60 && !(await serverReady()); index++) await Bun.sleep(100)
  if (!(await serverReady())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 60_000)
afterAll(async () => {
  try { await browser?.close() } finally {
    server?.kill()
    if (server) await server.exited
  }
})

const shortcut = (key: string, modifiers: { ctrl?: boolean; meta?: boolean }) =>
  `document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { key: ${JSON.stringify(key)}, ctrlKey: ${modifiers.ctrl === true}, metaKey: ${modifiers.meta === true}, bubbles: true, cancelable: true }))`
const paletteOpen = `document.querySelector('dialog.overlay--command-palette[open]') !== null`
const paletteClosed = `document.querySelector('dialog.overlay--command-palette') === null`
const rows = `[...document.querySelectorAll('dialog.overlay--command-palette [role=option]')].map((row) => row.querySelector('.command-palette__title').textContent)`
const phoneEditor = element(`.phone[data-phone-screen="focus"][data-phone-view="ses_fixture"] .phone-compose ${editor}`)
const desktopEditor = element('.composer-resident:not([inert]) .composer__input')
const runDetails = named("Run details", ".phone__header")
const runSheet = 'dialog.phone-sheet[open][aria-label="Run details"]'
const notifications = named("Notifications", runSheet)
const phoneInbox = 'dialog.phone-sheet[open][aria-label="Notifications"]'
const phoneRows = `[...document.querySelectorAll('${phoneInbox} .pd-inbox')]`
const phoneRelay = `${phoneInbox} .pd-inbox[data-alert-session="ses_archived"][data-alert-source="notice"]`
const phoneFilter = element(`${phoneInbox} select[aria-label="Show"]`)
const phoneMark = named("Mark Archived: release notes read", phoneRelay)
const phoneDismiss = named("Dismiss Archived: release notes", phoneRelay)
const phoneMarkAll = named("Mark all read", phoneInbox)
const readCalls = `window.requestLog.filter(r => r.operation === 'notice.read' || r.operation === 'notice.readAll').map(r => [r.operation, r.input?.ids])`
const pendingIDs = ["frm_fixture", "grq_fixture", "per_fixture", "rvw_child", "rvw_delete", "rvw_hosts", "rvw_permission", "rvw_question"]
const completedRead = [["notice.read", ["ntc_3"]]]

async function touch(page: Page, control: string) {
  await wait(page, `!!${control}`)
  await idle(page)
  const target = await point(page, control)
  expect(target.width).toBeGreaterThanOrEqual(44)
  expect(target.height).toBeGreaterThanOrEqual(44)
  await page.touch("touchStart", target.x, target.y)
  await page.touch("touchEnd")
  await idle(page)
}

async function openPhoneBell(page: Page, label: string) {
  await touch(page, runDetails)
  await wait(page, `${notifications}?.getAttribute('aria-description') === ${JSON.stringify(label)}`)
  expect(await page.evaluate(`${notifications}.innerText.trim()`)).toBe(`Notifications\n${label}`)
  await touch(page, notifications)
  await wait(page, `!!${element(phoneRelay)}`)
}

async function closePhoneSheet(page: Page) {
  await page.pressEscape()
  await wait(page, `!document.querySelector('dialog[open]') && document.activeElement === ${runDetails}`)
}

async function pressWithKeyboard(page: Page, control: string) {
  for (let index = 0; index < 12 && !await page.evaluate(`document.activeElement === ${control}`); index++) {
    await page.pressKey("Tab", "Tab", 9)
  }
  expect(await page.evaluate(`document.activeElement === ${control}`)).toBe(true)
  await page.pressKey(" ", "Space", 32, " ")
  await idle(page)
}

async function filterNotifications(page: Page, view: "all" | "unread") {
  await touch(page, phoneFilter)
  const key = view === "all" ? "Home" : "End"
  await page.pressKey(key, key, view === "all" ? 36 : 35)
  await page.pressKey("Enter", "Enter", 13)
  await wait(page, `${phoneFilter}.value === '${view}'`)
}

async function checkPhoneReads(page: Page, via: "touch" | "keyboard") {
  const count = 10
  await touch(page, named("Exit review", "#checkBar"))
  await openPhoneBell(page, `Notifications, ${count} unread`)
  const activate = via === "touch" ? touch : pressWithKeyboard
  const state = `(() => {
    const rows = ${phoneRows}, relay = ${element(phoneRelay)}
    return { ids: rows.filter(row => row.dataset.requestId).map(row => row.dataset.requestId).sort(),
      total: rows.length, unread: rows.filter(row => row.dataset.read === 'false').length,
      resolved: rows.some(row => row.dataset.resolved), read: relay?.dataset.read, markDisabled: ${phoneMark}?.disabled,
      dismissDisabled: ${phoneDismiss}?.disabled, allDisabled: ${phoneMarkAll}.disabled, calls: ${readCalls} }
  })()`
  const initial = { ids: pendingIDs, total: count, unread: count, resolved: false, read: "false", markDisabled: false, dismissDisabled: false, allDisabled: false, calls: [] }
  expect(await page.evaluate(state)).toEqual(initial)
  expect(await page.evaluate(`[${phoneFilter}.value, ...Array.from(${phoneFilter}.options, option => option.text)]`)).toEqual(["all", "All", `Unread · ${count}`])
  await activate(page, phoneMark)
  const single = await page.evaluate(`document.activeElement === ${element(`${phoneRelay} .phone-row:enabled`)}`)
  const read = { ...initial, unread: count - 1, read: "true", markDisabled: true }
  expect(await page.evaluate(state)).toEqual(read)
  expect(await page.evaluate(`${element(phoneRelay)}.querySelector('small').innerText`)).toMatch(/^Read · /)
  await filterNotifications(page, "unread")
  expect(await page.evaluate(`[${phoneFilter}.selectedOptions[0].text, ${phoneRows}.length, !!${element(phoneRelay)}]`)).toEqual([`Unread · ${count - 1}`, count - 1, false])
  if (via === "touch") {
    await filterNotifications(page, "all")
    expect(await page.evaluate(state)).toEqual(read)
  }
  await activate(page, phoneMarkAll)
  const bulk = await page.evaluate(`document.activeElement === ${phoneFilter}`)
  if (via === "keyboard") {
    expect(await page.evaluate(`[${phoneRows}.length, ${phoneFilter}.selectedOptions[0].text, ${phoneMarkAll}.disabled]`)).toEqual([0, "Unread · 0", true])
    expect(await page.evaluate(`${element(phoneInbox)}.innerText`)).toContain("Nothing unread.")
    await filterNotifications(page, "all")
  }
  expect(await page.evaluate(state)).toEqual({ ...read, unread: 0, total: pendingIDs.length + 1, allDisabled: true, calls: completedRead })
  expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  return { single, bulk }
}

async function openChat(viewport: "desktop" | "phone", query = "view=chat") {
  const page = await browser!.openPage()
  if (viewport === "phone") {
    await page.setMobileViewport(390, 844)
  }
  await ready(page, `${fixtureOrigin}/verify/remote.html?${query}`)
  const field = viewport === "phone" ? phoneEditor : query === "view=chat" ? desktopEditor : element('.route-panel:not([inert]) .new-session-composer .composer__input')
  await wait(page, `${field}?.checkVisibility() && !${field}.closest('[inert]')`)
  if (viewport === "phone") await wait(page, `!!document.querySelector('.phone__page[aria-busy=false]') && !document.querySelector('.app, .composer-resident')`)
  return page
}

async function search(page: Page, query: string) {
  await page.evaluate(`(() => { const field = document.getElementById('command-palette-input'); field.value = ${JSON.stringify(query)}; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
  await idle(page)
}

for (const route of ["palette", "inbox", "bell"] as const) test(`#70 ${route} marks the same pending alerts read without clearing them`, async () => {
  const page = await browser!.openPage()
  const url = `${fixtureOrigin}/verify/remote.html?view=chat&acceptedPreview=1&review=1&sessionView=focus&details=folded#screen/70`
  const inbox = `[data-suite-surface="notifications-inbox"]`
  const entries = `[...document.querySelectorAll('${inbox} li.yc-notification')]`
  const pending = `${inbox} li.yc-notification--approval-requested`
  const relay = `${pending}[data-alert-session="ses_archived"][data-alert-source="notice"]`
  const option = `document.getElementById('command-palette-option-notifications.read')`
  const bell = element('.yc-notification-center__trigger')
  const mark = `[...document.querySelectorAll('${inbox} button')].find(button => button.textContent === 'Mark all read')`
  const open = async () => {
    await ready(page, url)
    await wait(page, `${entries}.filter(row => row.dataset.requestId).length === 8 && ${entries}.some(row => row.dataset.requestId === 'rvw_question') && ${entries}.some(row => row.dataset.requestId === 'per_fixture')`)
    await page.evaluate(`window.remoteStatus([], ['ses_fixture', 'ses_archived'])`)
    await wait(page, `!!document.querySelector('${relay}') && !!document.querySelector('${inbox} .yc-notification--agent-completed')`)
  }
  try {
    if (route === "bell") await page.setMobileViewport(390, 936)
    else await page.setViewport(1363, 936)
    await page.setReducedMotion(route === "bell")
    await page.injectOnNewDocument(`if (!sessionStorage.getItem('notification-test')) { localStorage.clear(); sessionStorage.setItem('notification-test', '1') }`)
    await open()
    const ids = `${entries}.filter(row => row.dataset.requestId).map(row => row.dataset.requestId).sort()`
    expect(await page.evaluate(ids)).toEqual(pendingIDs)
    const count = 10
    expect(await page.evaluate(`${entries}.filter(row => row.dataset.read === 'false').length`)).toBe(count)
    await page.pressKey("k", "KeyK", 75, undefined, 2)
    await wait(page, paletteOpen)
    expect(await page.evaluate(`${option}?.querySelector('.command-palette__description')?.textContent`)).toBe(`${count} unread`)
    if (route === "palette") await page.evaluate(`${option}.click()`)
    if (route !== "palette") await page.pressEscape()
    await wait(page, paletteClosed)
    if (route === "inbox") await page.evaluate(`${mark}.click()`)
    const physical = route === "bell" ? await checkPhoneReads(page, "touch") : undefined
    if (route === "bell") {
      await closePhoneSheet(page)
      await page.evaluate(`location.hash = '#screen/70'`)
    }
    await wait(page, `!!document.querySelector('${relay}[data-read="true"]') && ${mark}?.disabled === true`)
    expect(await page.evaluate(ids)).toEqual(pendingIDs)
    expect(await page.evaluate(`${entries}.length`)).toBe(pendingIDs.length + 1)
    expect(await page.evaluate(`${entries}.every(row => row.dataset.read === 'true' && !row.dataset.resolved)`)).toBe(true)
    expect(await page.evaluate(`window.remoteDeviceRequests.some(call => call.operation === 'notice.readAll')`)).toBe(false)
    expect(await page.evaluate(readCalls)).toEqual(completedRead)
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    await page.pressKey("k", "KeyK", 75, undefined, 2)
    await wait(page, paletteOpen)
    expect(await page.evaluate(`${option} === null`)).toBe(true)
    await page.pressEscape()
    await wait(page, paletteClosed)
    if (route === "bell") {
      await touch(page, named("Exit review", "#checkBar"))
      await openPhoneBell(page, "Notifications")
      expect(await page.evaluate(`${element(phoneRelay)}.dataset.read`)).toBe("true")
      await closePhoneSheet(page)
    } else {
      await page.evaluate(`document.querySelector('#checkBar [data-action="exit"]').click()`)
      await wait(page, `${bell}?.getAttribute('aria-label') === 'Notifications'`)
    }
    await page.navigate("about:blank")
    await open()
    expect(await page.evaluate(ids)).toEqual(pendingIDs)
    expect(await page.evaluate(`[...document.querySelectorAll('${pending}')].every(row => row.dataset.read === 'true' && !row.dataset.resolved)`)).toBe(true)
    await page.evaluate(`window.remoteStatus([], ['ses_fixture'])`)
    await wait(page, `document.querySelector('${relay}[data-read="true"] .yc-notification__status')?.textContent === 'Resolved'`)
    expect(await page.evaluate(`document.querySelector('${inbox} [data-request-id="per_fixture"]').hasAttribute('data-resolved')`)).toBe(false)
    await page.evaluate(`document.querySelector('${relay} .yc-notification__dismiss').click()`)
    await wait(page, `!document.querySelector('${relay}')`)
    expect(await page.evaluate(ids)).toEqual(pendingIDs)
    expect(await page.evaluate(`window.remoteDeviceRequests.some(call => call.operation === 'notice.readAll')`)).toBe(false)
    expect(await page.evaluate(readCalls)).toEqual([["notice.read", ["ntc_2"]]])
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    if (route === "bell") {
      await page.evaluate(`sessionStorage.removeItem('notification-test')`)
      await page.navigate("about:blank")
      await open()
      const keyboard = await checkPhoneReads(page, "keyboard")
      const position = await page.evaluate(`${phoneRows}.indexOf(${element(phoneRelay)})`, decodeNumber)
      expect(position).toBeGreaterThanOrEqual(0)
      await touch(page, phoneDismiss)
      expect(await page.evaluate(`!!${element(phoneRelay)}`)).toBe(false)
      expect(await page.evaluate(`${phoneRows}.filter(row => row.dataset.requestId).map(row => row.dataset.requestId).sort()`)).toEqual(pendingIDs)
      const waiting = element(`${phoneInbox} .pd-inbox[data-alert-session="ses_archived"][data-alert-source="waiting"]`)
      expect(await page.evaluate(`[${waiting}?.dataset.read, !!${waiting}?.dataset.resolved]`)).toEqual(["true", false])
      expect(await page.evaluate(`${phoneRows}[${position}].querySelector('.phone-row:enabled') === document.activeElement`)).toBe(true)
      expect(await page.evaluate(readCalls)).toEqual([...completedRead, ["notice.read", ["ntc_2"]]])
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
      await closePhoneSheet(page)
      expect({ physical, keyboard }).toEqual({ physical: { single: true, bulk: true }, keyboard: { single: true, bulk: true } })
    }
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
    expect(await page.evaluate(`(() => {
      const buttons = [...document.querySelectorAll('.phone__header button')]
      return [buttons.map(b => b.ariaLabel), buttons.every(b => b.offsetWidth >= 44 && b.offsetHeight >= 44),
        document.documentElement.scrollWidth <= innerWidth, matchMedia('(pointer:coarse)').matches]
    })()`)).toEqual([["Back", "Run details", "More"], true, true, true])
    await touch(page, runDetails)
    await touch(page, named("Find screens", runSheet))
    await touch(page, element('dialog[open][aria-label="Find screens"] button[data-destination="setshortcuts"]'))
    await wait(page, `${screen} === 'setshortcuts' && !document.querySelector('dialog[open]')`)
    const trigger = named("Search commands", ".phone__page")
    await touch(page, trigger)
    await wait(page, paletteOpen)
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
    expect(await page.evaluate(`(() => {
      const list = document.querySelector('dialog[open] .command-palette__list')
      return list.scrollHeight > list.clientHeight && getComputedStyle(list).overflowY === 'auto' && list.scrollWidth <= list.clientWidth
    })()`)).toBe(true)
    await search(page, "zzzz-no-matching-palette-action")
    const empty = await page.evaluate(`(() => { const box = document.querySelector('dialog.overlay--command-palette .overlay__surface').getBoundingClientRect(); return { height: box.height, bottom: box.bottom } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), bottom: (decodeNumber)(record["bottom"]) } })
    expect(Math.abs(empty.bottom - 844)).toBeLessThanOrEqual(2)
    expect(empty.height).toBeLessThan(844)
    expect(empty.height).toBeLessThan(sheet.height)
    expect(await page.evaluate(`document.querySelector('dialog[open] .command-palette__empty')?.innerText`)).toBe("No matching action.")
    await search(page, "settings")
    const close = await page.evaluate(`(() => { const box = document.querySelector('dialog.overlay--command-palette .overlay__close').getBoundingClientRect(); return { width: box.width, height: box.height } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]) } })
    expect(close.width).toBeGreaterThanOrEqual(44)
    expect(close.height).toBeGreaterThanOrEqual(44)
    await touch(page, named("Close Command palette", "dialog[open]"))
    await wait(page, `${paletteClosed} && document.activeElement === ${trigger}`)
    await touch(page, named("Back", ".phone__header"))
    await wait(page, `${screen} === 'focus' && document.activeElement === ${runDetails}`)
    await page.pressKey("k", "KeyK", 75, undefined, 2)
    await wait(page, paletteOpen)
    await search(page, "settings")
    const settings = element('dialog[open] [role=option][id="command-palette-option-nav.settings"]')
    expect(await page.evaluate(`${settings}.querySelector('.command-palette__title').textContent`)).toBe("Go to Settings")
    await touch(page, settings)
    await wait(page, paletteClosed)
    await wait(page, `${screen} === 'settings' && !!document.querySelector('.pd-settings [aria-label="Keyboard shortcuts"]')`)
    expect(await page.evaluate(`[location.pathname, location.hash, new URLSearchParams(location.search).get('session_id'), document.querySelector('.phone__header h1')?.innerText, window.remoteMutationReport()]`)).toEqual(["/remote/session", "#phone/settings", "ses_fixture", "Settings", []])
    await touch(page, named("Back", ".phone__header"))
    await wait(page, `${phoneEditor}?.checkVisibility() && location.hash === ''`)
  } finally { await page.close() }
}, 60_000)

for (const viewport of ["desktop", "phone"] as const) {
  test(`palette model selection opens its own ${viewport} view without sending or losing the draft`, async () => {
    const page = await openChat(viewport)
    try {
      const field = viewport === "phone" ? phoneEditor : desktopEditor
      const models = named("Models", runSheet)
      if (viewport === "phone") {
        await touch(page, runDetails)
        await wait(page, `${models}?.disabled === false`)
        await closePhoneSheet(page)
      } else await wait(page, `!document.querySelector('.composer-resident .model-control__trigger').disabled`)
      await page.evaluate(`(() => { const input = ${field}; input.value = 'Keep this draft'; input.dispatchEvent(new InputEvent('input', { bubbles: true })); input.focus() })()`)
      if (viewport === "phone") await page.pressKey("k", "KeyK", 75, undefined, 2)
      else await page.evaluate(`document.querySelector('.app-header__palette').click()`)
      await wait(page, paletteOpen)
      await wait(page, `!!document.querySelector('dialog[open] [id="command-palette-option-settings.model"]')`)
      await search(page, "/models")
      expect(await page.evaluate(rows)).toContain("Select provider and model…")
      await page.pressKey("Enter", "Enter", 13)
      await wait(page, `document.querySelector('dialog.overlay--command-palette [aria-label="Search models"]') !== null`)
      await wait(page, `document.querySelectorAll('#command-palette-models [role=option]:not([disabled])').length === 5`)
      const luna = `[...document.querySelectorAll('#command-palette-models [role=option]')].find(el => el.querySelector('.command-palette__title').textContent === 'GPT-6 Luna')`
      if (viewport === "phone") await touch(page, luna)
      else await page.evaluate(`${luna}.click()`)
      await wait(page, `document.activeElement?.id === 'command-palette-input'`)
      if (viewport === "desktop") expect(await page.evaluate(`document.querySelector('.composer-resident .model-control__trigger').textContent`)).toContain("GPT-6 Luna")
      await search(page, "/models")
      await page.pressKey("Enter", "Enter", 13)
      await wait(page, `document.querySelector('dialog.overlay--command-palette [aria-label="Search models"]') !== null`)
      expect(await page.evaluate(`document.querySelector('.model-control__surface, .composer__selection-sheet') === null`)).toBe(true)
      expect(await page.evaluate(`${field}.value`)).toBe("Keep this draft")
      expect(await page.evaluate(`!!document.querySelector('dialog.phone-sheet[open]')`)).toBe(false)
      expect(await page.evaluate(`window.remoteMutationReport().some((item) => ['session.switchModel','session.prompt','session.command'].includes(item.operation))`)).toBe(false)
      await page.pressKey("Escape", "Escape", 27)
      await wait(page, `document.activeElement?.id === 'command-palette-input'`)
      expect(await page.evaluate(paletteOpen)).toBe(true)
      await page.pressKey("Escape", "Escape", 27)
      await wait(page, paletteClosed)
      if (viewport === "phone") {
        await wait(page, `document.activeElement === ${field}`)
        await touch(page, runDetails)
        expect(await page.evaluate(`${models}.innerText`)).toContain("OpenAI/GPT-6 Luna")
        expect(await page.evaluate(`${models}.getAttribute('aria-description')`)).toContain("applies with your next send")
        await closePhoneSheet(page)
      }
      expect(await page.evaluate(`[${field}.value, providerAuthState().view?.id, window.remoteMutationReport()]`)).toEqual(["Keep this draft", "ses_fixture", []])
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
    await wait(page, `!!document.getElementById('command-palette-option-command.review')`)
    await search(page, "/review")
    await page.evaluate(`document.getElementById('command-palette-input').setSelectionRange(1,5,'backward')`)
    const results = `[...document.querySelectorAll('dialog[open] [role=option]')].map(row => row.id)`
    const expected = await page.evaluate(results, decodeArray(decodeString))
    expect(expected[0]).toBe("command-palette-option-command.review")
    const state = `(() => {
      const dialogs = document.querySelectorAll('dialog.overlay--command-palette[open]')
      const field = dialogs[0]?.querySelector('#command-palette-input')
      return [dialogs.length, field === document.activeElement, field?.value, field?.selectionStart, field?.selectionEnd,
        field?.selectionDirection, field?.getAttribute('aria-activedescendant'), ${results}, window.remoteMutationReport()]
    })()`
    const retained = [1, true, "/review", 1, 5, "backward", expected[0], expected, []]
    expect(await page.evaluate(state)).toEqual(retained)
    const extraTitle = JSON.stringify("/" + "long-command-name-".repeat(20))
    const extraDetail = JSON.stringify("Long unbroken description " + "details".repeat(120))
    await page.evaluate(`(() => {
      const row = document.getElementById('command-palette-option-command.review')
      row.querySelector('.command-palette__title').prepend(${extraTitle})
      row.querySelector('.command-palette__description').append(${extraDetail})
    })()`)
    const fits = `(() => {
      const list = document.querySelector('dialog[open] .command-palette__list')
      const row = list.querySelector('[role=option]')
      const label = row.querySelector('.command-palette__title'), details = row.querySelector('.command-palette__description')
      return [label.textContent === ${extraTitle} + '/review', details.textContent === 'Review the working tree' + ${extraDetail},
        list.clientWidth > 0, list.scrollWidth <= list.clientWidth, document.documentElement.scrollWidth <= innerWidth]
    })()`
    expect(await page.evaluate(fits)).toEqual([true, true, true, true, true])
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await wait(page, `!!${phoneEditor} && !document.querySelector('.app')`)
    await idle(page)
    expect(await page.evaluate(state)).toEqual(retained)
    expect(await page.evaluate(fits)).toEqual([true, true, true, true, true])
    await page.setCoarsePointer(false)
    await page.setViewport(1440, 900)
    await wait(page, `!!${desktopEditor} && !document.querySelector('.phone')`)
    await idle(page)
    expect(await page.evaluate(state)).toEqual(retained)
    expect(await page.evaluate(fits)).toEqual([true, true, true, true, true])
    await page.pressEscape()
    await wait(page, paletteClosed)
    expect(await page.evaluate(`[document.activeElement === document.querySelector('.app-header__palette'), window.remoteMutationReport()]`)).toEqual([true, []])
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
async function serverReady() { return fetch(`${fixtureOrigin}/verify/remote.html`).then((response) => response.ok, () => false) }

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
