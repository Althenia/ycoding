import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeNumber, decodeRecord, decodeString, launchBrowser, serving, type Page } from "./cdp"
import { current, drag, editor, element, idle, input, named, nav, point, screen, searchBox, tab, tap } from "./phone-connected-actions"

const port = 4617
const fixture = `http://127.0.0.1:${port}/verify/remote.html`
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore",
  })
  await serving(fixture)
  browser = await launchBrowser(executable, 390, 844)
  const warm = await open("view=chat")
  try {
    await current(warm, "focus")
    await until(warm, `!!${element(editor)}`)
  } finally { await warm.close() }
}, 90_000)

afterAll(async () => {
  try { await browser?.close() } finally {
    server?.kill()
    if (server) await server.exited
  }
}, 30_000)

const header = ".phone__header"
const run = `${header} [aria-label="Run details"]`
const field = element(editor)
const scroll = element(".phone__scroll")
const modal = "dialog[open]"
const sheet = (name: string) => `dialog.phone-sheet[open][aria-label="${name}"]`
const workspace = '.phone-library__workspace button[aria-label="Workspace"]'
const sessionSearch = 'input[aria-label="Find a session"]'
const sessionRows = 'ul[aria-label="Chats"] .phone-chat'
const operations = 'window.remoteMutationReport().map(item => item.operation)'

async function until(page: Page, expression: string, timeout = 15_000) {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(40)
  }
  const position = await page.evaluate(`({ screen: ${screen}, dialog: ${element(modal)}?.ariaLabel, focus: document.activeElement?.ariaLabel ?? document.activeElement?.tagName })`)
  throw new Error(`Mobile state did not settle: ${expression} in ${JSON.stringify(position)}`)
}

async function open(query: string, width = 390, height = 844, safeArea?: [number, number]) {
  const page = await browser.openPage()
  const phone = width < 768 || height < 600
  if (phone) await page.setMobileViewport(width, height)
  if (!phone) await page.setViewport(width, height)
  await page.setCoarsePointer(true)
  if (safeArea) await page.setSafeAreaInsets(...safeArea)
  await page.navigate(`${fixture}?theme=dark&${query}`)
  await until(page, phone ? `!!${element('.phone[data-phone-screen] .phone__page[aria-busy="false"]')}` : `!!${element('.top-bar:not([inert]) .top-bar__switcher')}`, 60_000)
  await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
  await idle(page)
  expect(await page.evaluate(`[document.querySelectorAll('.phone[data-phone-screen]').length, document.querySelectorAll('.top-bar').length]`)).toEqual(phone ? [1, 0] : [0, 1])
  return page
}

async function capture(page: Page, name: string) {
  const dir = process.env.YCODING_WEB_CAPTURE_DIR
  if (dir) await Bun.write(`${dir}/mobile-${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}

async function click(page: Page, name: string, parent = "") {
  const control = named(name, parent)
  await until(page, `Boolean(${control})`)
  await idle(page)
  await tap(page, control)
}

async function opened(page: Page, name: string) {
  const selector = sheet(name)
  await until(page, `Boolean(${element(selector)})`)
  await idle(page)
  expect(await page.evaluate(`(() => {
    const dialog = ${element(selector)}
    const body = dialog.querySelector('.overlay__body')
    const box = dialog.querySelector('.overlay__surface').getBoundingClientRect()
    return {
      only: document.querySelectorAll('dialog[open]').length === 1,
      contained: dialog.matches(':modal') && dialog.contains(document.activeElement),
      anchored: Math.abs(box.bottom - visualViewport.offsetTop - visualViewport.height) <= 1 && box.top >= visualViewport.offsetTop - 1,
      width: box.width === innerWidth && body.scrollWidth <= body.clientWidth + 1,
      overscroll: getComputedStyle(body).overscrollBehaviorY,
    }
  })()`), name).toEqual({ only: true, contained: true, anchored: true, width: true, overscroll: "contain" })
}

async function runDetails(page: Page) {
  await tap(page, element(run))
  await opened(page, "Run details")
}

async function runAction(page: Page, action: string, title: string) {
  await runDetails(page)
  await click(page, action, sheet("Run details"))
  await opened(page, title)
}

async function closed(page: Page, selector: string) {
  await until(page, `!${element(modal)} && document.activeElement === ${element(selector)}`)
  await idle(page)
}

async function dismissDown(page: Page, selector = "dialog[open] .overlay__head") {
  await idle(page)
  const handle = await page.evaluate(`(() => {
    const box = ${element(selector)}.getBoundingClientRect()
    return { x: box.left + box.width / 2, y: box.top + 12 }
  })()`, decodeRecord)
  await drag(page, decodeNumber(handle.x), decodeNumber(handle.y), 0, 90)
}

async function noOverflow(page: Page) {
  expect(await page.evaluate(`document.documentElement.scrollWidth-document.documentElement.clientWidth`)).toBeLessThanOrEqual(1)
}

async function touchTargets(page: Page, selector: string) {
  const targets = await page.evaluate(`Array.from(document.querySelectorAll(${JSON.stringify(selector)}))
    .filter(node => node.checkVisibility({visibilityProperty:true})).map(node => {
      const box = node.getBoundingClientRect()
      return { name: node.ariaLabel ?? node.innerText, width: box.width, height: box.height }
    })`, decodeArray(value => {
    const record = decodeRecord(value)
    return { name: decodeString(record.name), width: decodeNumber(record.width), height: decodeNumber(record.height) }
  }))
  expect(targets.length, selector).toBeGreaterThan(0)
  expect(targets.filter(box => box.width < 44 || box.height < 44), selector).toEqual([])
}

test("phone header, composer and Run details keep every action touch-sized with green focus return", async () => {
  const page = await open("view=chat&paletteAcceptance=1&team=two&acceptedPreview=1")
  try {
    await until(page, `!!${element('.phone-reply__actions [aria-label="Copy message"]')} && !!${field}`)
    expect(await page.evaluate(`Array.from(document.querySelectorAll('.phone__header button'), button => button.ariaLabel)`)).toEqual(["Back", "Run details", "More"])
    await touchTargets(page, ".phone__header button")
    await touchTargets(page, '.phone-compose__row [aria-label="Attach"]')
    await touchTargets(page, '.phone-compose__row [aria-label="Voice"]')
    await input(page, editor, "Keep this draft")
    await touchTargets(page, '.phone-compose__row [aria-label="Send"]')
    await page.pressKey("Tab", "Tab", 9)
    await page.evaluate(`${element(run)}.focus({preventScroll:true})`)
    await idle(page)
    expect(await page.evaluate(`(() => {
      const button = ${element(run)}, style = getComputedStyle(button), probe = document.createElement('span')
      probe.style.color = 'var(--yc-focus)'
      button.append(probe)
      const color = getComputedStyle(probe).color
      probe.remove()
      return button.matches(':focus-visible') && parseFloat(style.outlineWidth) >= 2 && style.outlineColor === color
    })()`)).toBe(true)
    const composer = `document.querySelector('.phone-compose__row').getBoundingClientRect().top`
    const top = await page.evaluate(composer)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await opened(page, "Run details")
    await touchTargets(page, "dialog[open] button")
    for (const action of ["Context", "Notifications", "Team & processes", "Approvals"]) await touchTargets(page, `dialog[open] [aria-label="${action}"]`)
    expect(await page.evaluate(`(() => {
      const panel = document.querySelector('dialog[open] .overlay__surface')
      const header = panel.querySelector('.phone-sheet__head')
      const box = header.getBoundingClientRect()
      const copy = document.querySelector('.phone-reply__actions [aria-label="Copy message"]')
      const body = copy.closest('.phone-reply').querySelector('.phone-reply__body').getBoundingClientRect()
      const row = document.querySelector('.phone-compose__row').getBoundingClientRect()
      const dock = document.querySelector('.phone-compose__notes').getBoundingClientRect()
      const approval = panel.querySelector('[aria-label="Approvals"]')
      return {
        panelHeight: panel.getBoundingClientRect().height >= 360,
        closeInHeader: !!header.querySelector('[aria-label="Close Run details"]'),
        headerTopmost: header.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)),
        copyClearOfText: copy.getBoundingClientRect().top >= body.bottom - 1,
        dockClearOfRow: Math.abs(row.top - dock.bottom - 4) <= 1,
        readableApproval: approval.getBoundingClientRect().width >= panel.clientWidth - 32 && approval.innerText.trim().length > 4,
      }
    })()`)).toEqual({ panelHeight: true, closeInHeader: true, headerTopmost: true, copyClearOfText: true, dockClearOfRow: true, readableApproval: true })
    await capture(page, "run-details")
    await page.pressEscape()
    await closed(page, run)
    expect(await page.evaluate(composer)).toBe(top)
    await runDetails(page)
    await click(page, "Context", modal)
    await current(page, "context")
    expect(await page.evaluate(`${element('.pd-context [aria-label="19% used"]')}.textContent`)).toBe("19%")
    await page.pressEscape()
    await current(page, "focus")
    await closed(page, run)
    expect(await page.evaluate(composer)).toBe(top)
    await click(page, "More", header)
    await opened(page, "Session actions")
    await touchTargets(page, "dialog[open] button")
    await page.pressEscape()
    await closed(page, '.phone__header [aria-label="More"]')
    await runAction(page, "Notifications", "Notifications")
    expect(await page.evaluate(`(() => {
      const panel = document.querySelector('dialog[open] .overlay__surface')
      const box = panel.getBoundingClientRect()
      const close = panel.querySelector('[aria-label="Close Notifications"]').getBoundingClientRect()
      return close.width >= 44 && close.height >= 44 && panel.contains(document.elementFromPoint(box.width / 2, box.top + box.height / 2)) &&
        panel.contains(document.elementFromPoint(box.width / 2, box.bottom - 12)) && panel.innerText.includes('Inbox')
    })()`)).toBe(true)
    await click(page, "Close Notifications")
    await closed(page, run)
    expect(await page.evaluate(`${field}.value`)).toBe("Keep this draft")
    expect(await page.evaluate(operations)).toEqual([])
    await noOverflow(page)
  } finally { await page.close() }
}, 30_000)

const destinations = ["Chat", "Sessions", "Projects", "Workspaces", "Usage", "Settings"]
const shortcuts = '.phone-shortcuts[aria-label="Workspace destinations"]'

async function filters(page: Page) {
  await click(page, "Find a session")
  await until(page, `!!${element(sessionSearch)} && !!${element(workspace)}`)
  for (const selector of [workspace, '.phone__page select[aria-label="Status"]', sessionSearch]) await touchTargets(page, selector)
  expect(await page.evaluate(`parseFloat(getComputedStyle(${element(sessionSearch)}).fontSize)`)).toBeGreaterThanOrEqual(16)
}

test("phone destinations in Find screens keep six single-line touch targets and switch views", async () => {
  const page = await open("view=chat&paletteAcceptance=1", 320)
  try {
    for (const width of [320, 390, 430]) {
      await page.setMobileViewport(width, 844)
      await idle(page)
      await runAction(page, "Find screens", "Find screens")
      expect(await page.evaluate(`document.activeElement === ${element(searchBox)}`)).toBe(true)
      expect(await page.evaluate(`Array.from(document.querySelectorAll('${shortcuts} button'), button => {
        const label = button.querySelector('span'), range = document.createRange()
        range.selectNodeContents(label)
        const style = getComputedStyle(button), box = button.getBoundingClientRect()
        return { label: label.innerText, lines: range.getClientRects().length, touch: style.touchAction, highlight: style.webkitTapHighlightColor,
          reachable: button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)) }
      })`)).toEqual(destinations.map(label => ({ label, lines: 1, touch: "manipulation", highlight: "rgba(0, 0, 0, 0)", reachable: true })))
      await touchTargets(page, `${shortcuts} button`)
      expect(await page.evaluate(`${element(`${shortcuts} [aria-current="page"]`)}.dataset.destination`)).toBe("focus")
      await page.pressEscape()
      await closed(page, run)
      await touchTargets(page, ".phone__header button")
      await noOverflow(page)
    }
    await page.setMobileViewport(320, 844)
    for (const destination of ["projects", "sessions", "spaces", "usage", "settings"]) {
      await runAction(page, "Find screens", "Find screens")
      await tap(page, element(`${shortcuts} [data-destination="${destination}"]`))
      await current(page, destination)
      expect(await page.evaluate(`!!${element(modal)}`)).toBe(false)
      expect(await page.evaluate(`${element(`${nav} [aria-current="page"]`)}.dataset.tab`)).toBe(destination === "sessions" ? "sessions" : "explore")
      await touchTargets(page, ".phone__header button")
      await touchTargets(page, `${nav} button`)
      await noOverflow(page)
      if (destination === "sessions") {
        await filters(page)
        await click(page, "Stream remote output safely", sessionRows)
      }
      if (destination !== "sessions") await click(page, "Back", header)
      await current(page, "focus")
      expect(await page.evaluate(`new URLSearchParams(location.search).get('session_id')`)).toBe("ses_fixture")
    }
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 60_000)

const anchor = (page: Page, root: string) => page.evaluate(`(() => {
  const host = ${root}, top = host.getBoundingClientRect().top
  const row = Array.from(host.querySelectorAll('[data-session-id]')).find(node => node.getBoundingClientRect().bottom > top)
  return { id: row.dataset.sessionId, offset: row.getBoundingClientRect().top - top }
})()`, value => {
  const record = decodeRecord(value)
  return { id: decodeString(record.id), offset: decodeNumber(record.offset) }
})

async function checkAnchor(page: Page, root: string, saved: Awaited<ReturnType<typeof anchor>>) {
  await idle(page)
  const restored = await anchor(page, root)
  expect(restored.id).toBe(saved.id)
  expect(Math.abs(restored.offset - saved.offset)).toBeLessThanOrEqual(1)
}

test("Chats preserves search and scroll through swipe-left, sheet and scrim dismissal", async () => {
  const page = await open("view=chat&inventoryCount=1000&paletteAcceptance=1", 320)
  try {
    await click(page, "Back", header)
    await current(page, "sessions")
    await until(page, `!!${element(sessionRows)}`)
    expect(await page.evaluate(`({ tooltips: document.querySelectorAll('.owned-tooltip').length, keys: Array.from(document.querySelectorAll('.phone kbd')).filter(node => node.checkVisibility()).length,
      scroll: getComputedStyle(${scroll}).overscrollBehaviorY, width: ${scroll}.clientWidth, height: ${scroll}.clientHeight, top: ${scroll}.getBoundingClientRect().top })`))
      .toEqual({ tooltips: 0, keys: 0, scroll: "contain", width: 320, height: 714, top: 58 })
    await filters(page)
    await input(page, sessionSearch, "Inventory Session 4")
    const fourth = '[data-session-id="ses_inventory_4"]'
    await until(page, `!!${element(fourth)} && !${element('[data-session-id="ses_inventory_0"]')}`)
    await tap(page, element(`${fourth} [data-manage]`))
    await opened(page, "Session actions")
    await page.pressEscape()
    await closed(page, `${fourth} [data-manage]`)
    await tab(page, "Home", "home")
    await tab(page, "Chats", "sessions")
    expect(await page.evaluate(`${element(sessionSearch)}.value`)).toBe("Inventory Session 4")
    await click(page, "Clear filters")
    await until(page, `!!${element('[data-session-id="ses_inventory_0"]')} && ${scroll}.scrollHeight - ${scroll}.clientHeight > 300`)
    await page.evaluate(`${scroll}.scrollTop = 300`)
    await idle(page)
    expect(await page.evaluate(`${scroll}.scrollTop`)).toBeGreaterThan(200)
    const saved = await anchor(page, scroll)
    const row = '[data-session-id="ses_inventory_8"]'
    const center = await point(page, element(`${row} .phone-row`))
    await drag(page, 240, center.y, -160, 2, true)
    expect(await page.evaluate(`!!${element('[data-revealed],dialog[open]')}`)).toBe(false)
    await checkAnchor(page, scroll, saved)
    await drag(page, 240, center.y, -160, 2)
    expect(await page.evaluate(`Array.from(document.querySelectorAll('[data-revealed]'), row => [row.dataset.sessionId, row.querySelector('[data-reveal-remove]').innerText])`)).toEqual([["ses_inventory_8", "Remove"]])
    await page.pressEscape()
    await until(page, `!${element('[data-revealed]')}`)
    await checkAnchor(page, scroll, saved)
    await tap(page, element(`${row} [data-manage]`))
    await opened(page, "Session actions")
    expect(await page.evaluate(`document.elementFromPoint(310, 6) === ${element(modal)}`)).toBe(true)
    await page.touch("touchStart", 310, 6)
    await page.touch("touchEnd")
    await closed(page, `${row} [data-manage]`)
    await checkAnchor(page, scroll, saved)
    await tab(page, "Home", "home")
    await tab(page, "Chats", "sessions")
    await checkAnchor(page, scroll, saved)
    expect(await page.evaluate(`${element(sessionSearch)}.value`)).toBe("")
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("wide Sessions drawer keeps its destinations, current route, search and scroll after Escape and scrim dismissal", async () => {
  const page = await open("view=chat&inventoryCount=1000&paletteAcceptance=1", 1024)
  const toggle = '.top-bar:not([inert]) .top-bar__switcher'
  const drawer = 'dialog[open].overlay--sessions-sheet'
  const list = element(`${drawer} .sessions-drawer__list`)
  const search = `${drawer} [aria-label="Search sessions"]`
  const show = async () => {
    await tap(page, element(toggle))
    await until(page, `!!${element(`${drawer} .session-row`)}`)
    await idle(page)
  }
  try {
    await show()
    expect(await page.evaluate(`Array.from(document.querySelectorAll('${drawer} .destinations__label'), node => node.textContent.trim())`)).toEqual(destinations)
    await touchTargets(page, `${drawer} .destinations a`)
    await touchTargets(page, `${drawer} .session-filters__option`)
    expect(await page.evaluate(`getComputedStyle(${list}).overscrollBehaviorY`)).toBe("contain")
    await input(page, search, "Inventory Session 4")
    await until(page, `!!${list}.querySelector('[data-session-id="ses_inventory_4"]') && !${list}.querySelector('[data-session-id="ses_inventory_0"]')`)
    await page.pressEscape()
    await closed(page, toggle)
    await show()
    expect(await page.evaluate(`${element(search)}.value`)).toBe("Inventory Session 4")
    await tap(page, element(search))
    await page.evaluate(`${element(search)}.select()`)
    await page.pressKey("Backspace", "Backspace", 8)
    expect(await page.evaluate(`${element(search)}.value`)).toBe("")
    await until(page, `!!${list}.querySelector('[data-session-id="ses_inventory_0"]') && ${list}.scrollHeight - ${list}.clientHeight > 300`)
    await idle(page)
    const row = await point(page, element(`${drawer} [data-session-id="ses_inventory_0"]`))
    await page.wheel(row.x, row.y, 0, 300)
    await until(page, `${list}.scrollTop > 200`)
    await idle(page)
    expect(await page.evaluate(`${list}.scrollTop`)).toBeGreaterThan(200)
    const saved = await anchor(page, list)
    expect(await page.evaluate(`document.elementFromPoint(12, 300) === ${element(drawer)}`)).toBe(true)
    await page.evaluate(`(() => {
      const dialog = ${element(drawer)}
      window.scrimClickThrough = false
      document.addEventListener('click', event => { window.scrimClickThrough = !event.composedPath().includes(dialog) }, { once:true, capture:true })
    })()`)
    await page.touch("touchStart", 12, 300)
    await page.touch("touchEnd")
    await until(page, `!${element(modal)}`)
    await idle(page)
    expect(await page.evaluate(`({ clickThrough: window.scrimClickThrough, focused: document.activeElement === ${element(toggle)} })`)).toEqual({ clickThrough: false, focused: true })
    await show()
    await checkAnchor(page, list, saved)
    expect(await page.evaluate(`${element(search)}.value`)).toBe("")
    for (const destination of ["projects", "sessions", "workspaces", "usage", "settings"]) {
      await tap(page, element(`${drawer} .destinations [data-destination="${destination}"]`))
      await until(page, `location.pathname === '/remote/${destination}' && !${element(drawer)}`)
      await idle(page)
      await noOverflow(page)
      await show()
      expect(await page.evaluate(`${element(`${drawer} .destinations [aria-current="page"]`)}.dataset.destination`)).toBe(destination)
    }
    await page.pressEscape()
    await closed(page, toggle)
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 60_000)

test("composer and model command sheets retain drafts, focus and reduced-motion dismissal", async () => {
  const page = await open("view=chat&paletteAcceptance=1")
  try {
    const draft = "Keep my mobile draft"
    await until(page, `!!${field}`)
    expect(await page.evaluate(`parseFloat(getComputedStyle(${field}).fontSize)`)).toBeGreaterThanOrEqual(16)
    await input(page, editor, draft)
    await runDetails(page)
    await click(page, "Hide composer", modal)
    await closed(page, ".phone-show-editor")
    expect(await page.evaluate(`${field}.checkVisibility()`)).toBe(false)
    await click(page, "Show composer")
    await until(page, `document.activeElement === ${field}`)
    expect(await page.evaluate(`${field}.value`)).toBe(draft)
    for (const [action, title, search] of [["Agents", "Choose agent", "Search agents"], ["Models", "Choose model", "Search models and providers"]] as const) {
      await runAction(page, action, title)
      const selector = `${sheet(title)} input[aria-label="${search}"]`
      expect(await page.evaluate(`parseFloat(getComputedStyle(${element(selector)}).fontSize)`)).toBeGreaterThanOrEqual(16)
      await touchTargets(page, `${sheet(title)} button`)
      await dismissDown(page, ".phone-sheet__head")
      await closed(page, run)
      expect(await page.evaluate(`${field}.value`)).toBe(draft)
    }
    await page.setReducedMotion(true)
    await tap(page, field)
    await until(page, `document.activeElement === ${field}`)
    await idle(page)
    const selection = `[${field}.value, ${field}.selectionStart, ${field}.selectionEnd, ${field}.selectionDirection]`
    const palette = 'dialog[open][aria-label="Command palette"]'
    const search = element(`${palette} #command-palette-input`)
    for (const [start, end, direction] of [[5, 14, "forward"], [2, 9, "backward"]] as const) {
      const expected = [draft, start, end, direction]
      await page.evaluate(`${field}.setSelectionRange(${start}, ${end}, '${direction}')`)
      await idle(page)
      expect(await page.evaluate(selection)).toEqual(expected)
      await page.pressKey("k", "KeyK", 75, undefined, 4)
      await until(page, `document.activeElement === ${search}`)
      expect(await page.evaluate(selection)).toEqual(expected)
      expect(await page.evaluate(`parseFloat(getComputedStyle(${search}).fontSize)`)).toBeGreaterThanOrEqual(16)
      await touchTargets(page, `${palette} [role=option]`)
      await dismissDown(page)
      await closed(page, editor)
      expect(await page.evaluate(selection)).toEqual(expected)
      expect(await page.evaluate(`!!document.querySelector('dialog.overlay--command-palette')`)).toBe(false)
    }
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 60_000)

test("one visible composer keeps the draft and exact selection across rotation and both phone boundaries", async () => {
  const page = await open("view=chat&paletteAcceptance=1")
  try {
    const draft = "Rotate this draft"
    await input(page, editor, draft)
    await page.evaluate(`${field}.setSelectionRange(5, 14, 'backward')`)
    await idle(page)
    const origin = await page.evaluate("performance.timeOrigin")
    for (const [width, height, phone] of [[844, 390, true], [844, 599, true], [844, 600, false], [768, 844, false], [767, 844, true]] as const) {
      await page.setMobileViewport(width, height)
      await until(page, `!!${element(phone ? editor : '.top-bar__switcher')}`)
      await idle(page)
      expect(await page.evaluate(`(() => {
        const fields = Array.from(document.querySelectorAll('textarea')).filter(node => node.checkVisibility() && !node.closest('[inert]'))
        return { origin: performance.timeOrigin, viewport: [innerWidth, innerHeight], session: new URLSearchParams(location.search).get('session_id'),
          phone: !!document.querySelector('.phone'), wide: !!document.querySelector('.top-bar'),
          fields: fields.map(field => ({ draft: field.value, selection: [field.selectionStart, field.selectionEnd, field.selectionDirection],
            focused: field === document.activeElement, legible: parseFloat(getComputedStyle(field).fontSize) >= 16 })) }
      })()`), `${width}×${height}`).toEqual({ origin, viewport: [width, height], session: "ses_fixture", phone, wide: !phone,
        fields: [{ draft, selection: [5, 14, "backward"], focused: true, legible: true }] })
      await noOverflow(page)
    }
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 60_000)

const scrollPosition = async (page: Page, button: string, distance: number) => {
  await idle(page)
  await page.evaluate(`${scroll}.scrollTop = ${distance}`)
  const target = await point(page, element(button))
  await idle(page)
  const top = await page.evaluate(`${scroll}.scrollTop`, decodeNumber)
  expect(top).toBeGreaterThan(0)
  const offset = `${element(button)}.getBoundingClientRect().top - ${scroll}.getBoundingClientRect().top`
  const before = await page.evaluate(offset, decodeNumber)
  await page.touch("touchStart", target.x, target.y)
  await page.touch("touchEnd")
  return async () => {
    await until(page, `document.activeElement === ${element(button)}`)
    await idle(page)
    expect(Math.abs(await page.evaluate(`${scroll}.scrollTop`, decodeNumber) - top)).toBeLessThanOrEqual(1)
    expect(Math.abs(await page.evaluate(offset, decodeNumber) - before)).toBeLessThanOrEqual(1)
  }
}

test("Projects and Coordination show phone detail with explicit return and preserved list scroll", async () => {
  const page = await open("scenario=coordination-projects-390", 390, 390)
  const project = '[data-project-id="cgrp_release"]'
  const home = `${project} button[aria-label="Release train"]`
  const details = '.phone-project-context [aria-label="Project"]'
  const member = '[data-task-id="ses_docs"] [data-action="inspect-member"]'
  try {
    await until(page, `document.querySelectorAll('.phone__page [data-project-id]').length === 2`)
    const returned = await scrollPosition(page, home, 24)
    await until(page, `!!${element(`${project} .project-home`)}`)
    await click(page, "All projects")
    await current(page, "projects")
    await returned()
    await page.setMobileViewport(390, 844)
    await click(page, "Release train")
    await until(page, `!!${element(`${project} .project-home`)}`)
    await click(page, "Master chat", project)
    await until(page, `${screen} === 'focus' && !!${field} && ${element('.phone')}.dataset.phoneView === 'ses_lead'`)
    expect(await page.evaluate(`[location.pathname, new URLSearchParams(location.search).get('session_id')]`)).toEqual(["/remote/session", "ses_lead"])
    await input(page, editor, "Retain project draft")
    await runDetails(page)
    await until(page, `!!${element(details)}`)
    const height = `${element(details)}.getBoundingClientRect().height`
    const projectBarHeight = await page.evaluate(height, decodeNumber)
    expect(projectBarHeight).toBeGreaterThanOrEqual(44)
    await touchTargets(page, details)
    await tap(page, element(details))
    await current(page, "project")
    expect(await page.evaluate(`${element(project)}.innerText`)).toContain("Master of Release train")
    for (const action of ["Project home", "Activity", "Refresh project"]) await touchTargets(page, `${project} [aria-label="${action}"]`)
    await click(page, "Members", project)
    await current(page, "members")
    expect(await page.evaluate(`Array.from(document.querySelectorAll('.phone-member'), row => row.dataset.taskId)`)).toEqual(["ses_lead", "ses_docs", "ses_tests", "ses_api", "ses_audit"])
    await tap(page, element(member))
    const inspector = '[data-member-details="ses_docs"]'
    await until(page, `!!${element(inspector)}`)
    await idle(page)
    expect(await page.evaluate(`(() => {
      const panel = ${element(inspector)}
      const top = ${scroll}.getBoundingClientRect().top + parseFloat(getComputedStyle(document.querySelector('.phone__page')).paddingTop)
      return { only: !document.querySelector('.phone-member'), first: Math.abs(panel.getBoundingClientRect().top - top) <= 1,
        name: panel.querySelector('h2').innerText, session: !!panel.querySelector('[aria-label="Open session"]') }
    })()`)).toEqual({ only: true, first: true, name: "Docs worker", session: true })
    await click(page, "Back to members")
    await until(page, `!${element(inspector)} && document.activeElement === ${element(member)}`)
    await page.pressEscape()
    await current(page, "project")
    await page.pressEscape()
    await opened(page, "Run details")
    expect(await page.evaluate(`document.activeElement === ${element(details)}`)).toBe(true)
    await page.pressEscape()
    await closed(page, run)
    expect(await page.evaluate(`${field}.value`)).toBe("Retain project draft")
    await runDetails(page)
    await tap(page, element(details))
    await current(page, "project")
    await until(page, `${element(`${project} [aria-label="Refresh project"]`)}?.disabled === false`)
    await page.evaluate("window.coordinationListFailure = true")
    await click(page, "Refresh project", project)
    await until(page, `!!${named("Retry projects")}`)
    expect(await page.evaluate(`${scroll}.innerText`)).toContain("Showing the last confirmed revision.")
    expect(await page.evaluate(`${element(project)}.innerText`)).toContain("Master of Release train")
    await page.pressEscape()
    await opened(page, "Run details")
    expect(await page.evaluate(`${element('.phone-project-context')}.dataset.stale`)).toBe("true")
    expect(await page.evaluate(`${element(details)}.getAttribute('aria-description')`)).toContain("Update failed")
    expect(await page.evaluate(`(() => {
      const probe = document.createElement('span')
      probe.style.color = 'var(--yc-warning-ink)'
      document.body.append(probe)
      const matches = getComputedStyle(${element(details)}.querySelector('strong')).color === getComputedStyle(probe).color
      probe.remove()
      return matches
    })()`)).toBe(true)
    expect(await page.evaluate(height)).toBe(projectBarHeight)
    await tap(page, element(details))
    await current(page, "project")
    await page.evaluate("window.coordinationListFailure = false")
    await click(page, "Retry projects")
    await until(page, `!${named("Retry projects")} && ${element(`${project} [aria-label="Master chat"]`)}?.disabled === false`)
    await page.pressEscape()
    await opened(page, "Run details")
    expect(await page.evaluate(`${element('.phone-project-context')}.dataset.stale`)).toBe("false")
    await page.pressEscape()
    await closed(page, run)
    expect(await page.evaluate(`${field}.value`)).toBe("Retain project draft")
    expect(await page.evaluate(operations)).toEqual([])
    await noOverflow(page)
  } finally { await page.close() }
}, 45_000)

test("Workspaces detail closes back to the retained list and opens its genuine Sessions filter", async () => {
  const page = await open("view=workspaces&workspaces=many", 320, 390)
  const first = '.phone__page [data-workspace-id="workspace_fixture"] button'
  try {
    await until(page, `document.querySelectorAll('.phone__page [data-workspace-id]').length === 5`)
    const returned = await scrollPosition(page, '.phone__page [data-workspace-id="workspace_worktree"] button', 80)
    await current(page, "location")
    expect(await page.evaluate(`${element('.phone__card')}.innerText`)).toContain("/worktrees/repo_abc/office")
    await click(page, "Back", header)
    await current(page, "spaces")
    await returned()
    await page.setMobileViewport(320, 844)
    await idle(page)
    await tap(page, element(first))
    await current(page, "location")
    expect(await page.evaluate(`${element('.phone__card')}.innerText`)).toContain("/workspace/ycoding")
    await click(page, "Open chats")
    await current(page, "sessions")
    await filters(page)
    await until(page, `!!${element(`${sessionRows}[data-session-id="ses_fixture"]`)}`)
    expect(await page.evaluate(`${element(workspace)}.innerText`)).toContain("ycoding")
    expect(await page.evaluate(`remoteInventoryReport().inputs.some(input => input.workspace === 'workspace_fixture')`)).toBe(true)
    expect(await page.evaluate(operations)).toEqual([])
    await noOverflow(page)
  } finally { await page.close() }
}, 45_000)

for (const width of [320, 390]) test(`Usage and Settings keep stacked figures, detail sheets, full machine rows and touch switches at ${width}px`, async () => {
  const page = await open("view=usage&spend=large", width)
  try {
    const provider = '.phone-providers [aria-label^="Quota details for Codex"]'
    await until(page, `!!${element(provider)} && !!${element('.phone-distribution li')}`)
    await noOverflow(page)
    expect(await page.evaluate(`(() => {
      const list = document.querySelector('.phone-providers')
      const rows = [...list.querySelectorAll('button')]
      const legend = [...document.querySelectorAll('.phone-distribution li')]
      return { columns: getComputedStyle(list).gridTemplateColumns.split(' ').length,
        stacked: rows.every((row, i) => !i || row.getBoundingClientRect().top >= rows[i - 1].getBoundingClientRect().bottom),
        fits: [...rows, ...legend].every(row => row.scrollWidth <= row.clientWidth + 1),
        legend: legend.map(row => [row.querySelector('strong').innerText, row.querySelector('span').innerText, row.querySelector('small').innerText]) }
    })()`)).toEqual({ columns: 1, stacked: true, fits: true, legend: [["Codex", "70%", "$18.40"], ["OpenRouter", "20%", "$5.20"], ["Claude", "10%", "$2.70"]] })
    await touchTargets(page, ".phone-providers button")
    await tap(page, element(provider))
    await opened(page, "Quota details")
    await until(page, `!!${named("Weekly", modal)}`)
    expect(await page.evaluate(`${named("Session", modal)}.innerText`)).toContain("38% used")
    expect(await page.evaluate(`${named("Weekly", modal)}.innerText`)).toContain("72% used")
    await click(page, "Weekly", modal)
    expect(await page.evaluate(`${element('dialog[open] .pd-fact')}.innerText`)).toContain("Used: 72% · Limit: No limit data · Left: No balance data")
    await capture(page, `quota-${width}`)
    await dismissDown(page, ".phone-sheet__head")
    await closed(page, provider)
    await click(page, "Find screens", header)
    await current(page, "search")
    await tap(page, element('button[data-destination="settings"]'))
    await current(page, "settings")
    await click(page, "Machine & pairing")
    await current(page, "setmachine")
    await click(page, "Current device")
    await current(page, "machines")
    expect(await page.evaluate(`(() => {
      const list = document.querySelector('.phone__page .pd-rows'), owner = list.getBoundingClientRect()
      const rows = [...list.querySelectorAll('.phone-row')]
      return { noHorizontalScroll: list.scrollWidth === list.clientWidth, rows: rows.map((row, index) => {
        const box = row.getBoundingClientRect(), name = row.querySelector('strong')
        return { name: name.innerText, status: row.querySelector('.phone-row__value').innerText,
          stacked: index === 0 || box.top >= rows[index - 1].getBoundingClientRect().bottom,
          visible: box.left >= owner.left && box.right <= owner.right && name.scrollWidth <= name.clientWidth && box.height >= 44 && box.width >= 44 }
      }) }
    })()`)).toEqual({ noHorizontalScroll: true, rows: [
      { name: "Studio Mac", status: "Current", stacked: true, visible: true },
      { name: "Laptop", status: "Online", stacked: true, visible: true },
    ] })
    for (const [machine, action] of [["Studio Mac", "Disconnect"], ["Laptop", "Connect"]] as const) {
      await click(page, machine)
      await current(page, "remote")
      expect(await page.evaluate(`${named("Target")}.innerText`)).toContain(machine)
      const control = await point(page, named(action))
      expect(Math.min(control.width, control.height)).toBeGreaterThanOrEqual(44)
      await click(page, "Back", header)
      await current(page, "machines")
    }
    await click(page, "Back", header)
    await current(page, "setmachine")
    await click(page, "Back", header)
    await current(page, "settings")
    expect(await page.evaluate(`document.activeElement === ${named("Machine & pairing")}`)).toBe(true)
    await click(page, "Notifications")
    await current(page, "setnotifications")
    await touchTargets(page, '.pd-alerts [role="switch"]')
    expect(await page.evaluate(`(() => {
      const table = document.querySelector('.pd-alerts')
      return { headers: Array.from(table.querySelectorAll('thead th'), node => {
        const range = document.createRange()
        range.selectNodeContents(node)
        return [node.innerText, range.getClientRects().length]
      }), switches: Array.from(table.querySelectorAll('tbody tr'), row =>
        Array.from(row.querySelectorAll('button[role=switch][aria-checked]'), control => control.ariaLabel)) }
    })()`)).toEqual({ headers: [["Event", 1], ["In app", 1], ["System", 1]],
      switches: ["Work finished", "Needs your attention", "Machine offline", "Quota pace"].map(label => [`${label} · In app`, `${label} · System`]) })
    await page.evaluate(`document.querySelector('.pd-alerts').scrollIntoView({block:'center',behavior:'instant'})`)
    await capture(page, `alerts-${width}`)
    await noOverflow(page)
    await click(page, "Back", header)
    await current(page, "settings")
    expect(await page.evaluate(`document.activeElement === ${named("Notifications")}`)).toBe(true)
    await click(page, "Keyboard shortcuts")
    await current(page, "setshortcuts")
    await click(page, "Search commands")
    await until(page, `document.activeElement === ${element('dialog[open][aria-label="Command palette"] #command-palette-input')}`)
    await page.pressEscape()
    await closed(page, '.phone__page [aria-label="Search commands"]')
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 60_000)

test("public phone top bars retain navigation, article contents and changelog filter sheets", async () => {
  const page = await browser.openPage()
  try {
    await page.setCoarsePointer(true)
    for (const [path, width] of [["/", 320], ["/docs", 390], ["/docs/quickstart", 320], ["/changelog", 390], ["/not-a-route", 320]] as const) {
      await page.setViewport(width, 844)
      await page.navigate(`http://127.0.0.1:${port}${path}`)
      await until(page, `!!document.querySelector('.marketing .app-header__menu')`)
      await noOverflow(page)
      await click(page, "Navigation")
      await until(page, `!!document.querySelector('dialog[open][aria-label="Navigation"]')`)
      await idle(page)
      expect(await page.evaluate(`document.querySelector('dialog[open] .overlay__surface').getBoundingClientRect().height`)).toBeLessThan(844)
      await dismissDown(page)
      await until(page, `!document.querySelector('dialog[open]')`)
      await idle(page)
      if (path === "/docs/quickstart") {
        await click(page, "On this page")
        await until(page, `!!document.querySelector('dialog[open][aria-label="On this page"] a[href^="#"]')`)
        const article = element('dialog[open] a[href^="#"]')
        const hash = await page.evaluate(`${article}.hash`, decodeString)
        expect(hash.length).toBeGreaterThan(1)
        await tap(page, article)
        await until(page, `!document.querySelector('dialog[open]') && location.hash === ${JSON.stringify(hash)}`)
      }
      if (path === "/changelog") {
        await click(page, "Filters")
        await until(page, `!!document.querySelector('dialog[open][aria-label="Filters"]')`)
        await click(page, "Fixed", modal)
        expect(await page.evaluate(`${named("Fixed", modal)}.getAttribute('aria-pressed')`)).toBe("true")
        await page.pressEscape()
        await until(page, `!document.querySelector('dialog[open]')`)
      }
    }
  } finally { await page.close() }
}, 90_000)

async function aboveKeyboard(page: Page, short: boolean) {
  await until(page, `!!document.querySelector('.phone[data-keyboard-open]')`)
  await idle(page)
  expect(await page.evaluate(`(() => {
    const viewport = visualViewport, root = document.querySelector('.phone'), app = root.getBoundingClientRect()
    const input = ${field}.getBoundingClientRect()
    const bottom = viewport.offsetTop + viewport.height
    return {
      short: root.dataset.keyboardOpen === 'short',
      inset: Math.abs(parseFloat(getComputedStyle(root).getPropertyValue('--yc-keyboard-inset')) - (innerHeight - bottom)) <= 1,
      appEndsAtVisibleBottom: Math.abs(app.bottom - bottom) <= 1 && Math.abs(app.top - viewport.offsetTop) <= 1,
      inputVisible: input.height >= 44 && input.bottom <= bottom + 1 && input.top >= viewport.offsetTop - 1,
      focused: document.activeElement === ${field},
      tabs: !!document.querySelector('.phone__tabs,.session-list-toggle'),
    }
  })()`)).toEqual({ short, inset: true, appEndsAtVisibleBottom: true, inputVisible: true, focused: true, tabs: false })
}

test("native visual-viewport events keep focused controls above an occluded viewport with real safe-area insets", async () => {
  const page = await open("view=chat&paletteAcceptance=1", 390, 844, [24, 20])
  try {
    await until(page, `!!${field}`)
    expect(await page.evaluate(`parseFloat(getComputedStyle(${element(header)}).paddingTop)`)).toBe(24)
    expect(await page.evaluate(`parseFloat(getComputedStyle(${element('.phone-compose')}).paddingBottom) - 14`)).toBe(20)
    await runAction(page, "Find screens", "Find screens")
    expect(await page.evaluate(`parseFloat(getComputedStyle(${element('dialog[open] .overlay__surface')}).paddingBottom)`)).toBe(20)
    await page.pressEscape()
    await closed(page, run)
    await input(page, editor, "Keep me visible")
    await page.pinch(190, 350, 1.5)
    await until(page, `visualViewport.height < innerHeight - 100 && visualViewport.offsetTop > 0`)
    await aboveKeyboard(page, false)
    expect(await page.evaluate(`parseFloat(getComputedStyle(${element('.phone-compose')}).paddingBottom)`)).toBe(14)
    for (const [control, title] of [[element(run), "Run details"], [named("Models", modal), "Choose model"]] as const) {
      const center = await point(page, control)
      const viewport = await page.evaluate(`({ x: visualViewport.offsetLeft, y: visualViewport.offsetTop })`, decodeRecord)
      await page.touch("touchStart", center.x - decodeNumber(viewport.x), center.y - decodeNumber(viewport.y))
      await page.touch("touchEnd")
      await opened(page, title)
    }
    expect(await page.evaluate(`!!${element('dialog[open] input[aria-label="Search models and providers"]')}`)).toBe(true)
    await page.pressEscape()
    await closed(page, run)
    expect(await page.evaluate(`${field}.value`)).toBe("Keep me visible")
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("landscape keyboard fits the composer in the visible height and returns the run strip on close", async () => {
  const page = await open("view=chat&paletteAcceptance=1&team=two", 844, 390, [20, 0])
  try {
    const strip = '.phone-compose__run'
    await until(page, `!!${element(strip)} && !!${field}`)
    expect(await page.evaluate(`parseFloat(getComputedStyle(${element(header)}).paddingTop)`)).toBe(20)
    const height = `${element(strip)}.getBoundingClientRect().height`
    const before = await page.evaluate(height, decodeNumber)
    expect(before).toBe(46)
    await tap(page, element(strip))
    await opened(page, "Run details")
    await until(page, `!!${element('dialog[open] .phone-worker[data-task-id="ses_child"]')}`)
    await page.pressEscape()
    await closed(page, strip)
    await input(page, editor, "Keep this landscape draft")
    await page.pinch(420, 100, 1.5)
    await aboveKeyboard(page, true)
    expect(await page.evaluate(`!${element(strip)} && ${element(run)}.checkVisibility()`)).toBe(true)
    await noOverflow(page)
    await page.pinch(420, 100, 1 / 1.5)
    await until(page, `!document.querySelector('.phone[data-keyboard-open]')`)
    await page.pressEscape()
    await until(page, `!!${element(strip)}`)
    expect(Math.abs(await page.evaluate(height, decodeNumber) - before)).toBeLessThanOrEqual(1)
    expect(await page.evaluate(`${field}.value`)).toBe("Keep this landscape draft")
    await tap(page, element(strip))
    await opened(page, "Run details")
    expect(await page.evaluate(`Array.from(document.querySelectorAll('dialog[open] .phone-worker'), row => row.dataset.taskId)`)).toEqual(["ses_child", "ses_second"])
    await page.pressEscape()
    await closed(page, strip)
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("phone Team inspection has an explicit return to the retained direct-child list", async () => {
  const page = await open("view=chat&paletteAcceptance=1&team=two&childTranscript=ready&childQuestion=1")
  const worker = 'dialog[open] .phone-worker[data-task-id="ses_child"]'
  const child = `${worker} button`
  const body = element("dialog[open] .overlay__body")
  try {
    await page.setReducedMotion(true)
    await runDetails(page)
    await until(page, `!!${element(child)} && ${named("Check run", modal)}?.innerText.includes("No foreground run")`)
    expect(await page.evaluate(`!!${named("Stop run", modal)}`)).toBe(false)
    await touchTargets(page, "dialog[open] .phone-worker button")
    expect(await page.evaluate(`(() => {
      const labels = Array.from(${element(worker)}.querySelectorAll('dt'))
      return {
        names: labels.map(label => label.innerText),
        stacked: labels[2].getBoundingClientRect().top > labels[0].getBoundingClientRect().top,
        readable: labels.every(label => label.scrollWidth <= label.clientWidth),
      }
    })()`)).toEqual({ names: ["Tokens (inclusive)", "Cost (inclusive)", "Context", "Step cache"], stacked: true, readable: true })
    await page.evaluate(`${element(child)}.focus(); ${element(child)}.scrollIntoView({block:'center', behavior:'instant'})`)
    await idle(page)
    const offset = `${element(child)}.getBoundingClientRect().top - ${body}.getBoundingClientRect().top`
    const before = await page.evaluate(offset, decodeNumber)
    expect(await page.evaluate(`${body}.scrollTop`)).toBeGreaterThan(0)
    await page.pressKey("Enter", "Enter", 13, "\r")
    const back = '.phone__header [aria-label="Back"]'
    await until(page, `${screen} === 'agent' && document.activeElement === ${element(back)} && ${element('.phone-child')}?.innerText.includes('Transcript from ses_child.')`)
    await idle(page)
    expect(await page.evaluate(`(() => {
      const focus = document.activeElement, style = getComputedStyle(focus), box = focus.getBoundingClientRect()
      const ringStart = box.left - parseFloat(style.outlineWidth) - parseFloat(style.outlineOffset)
      const owners = [${scroll}, ...${scroll}.querySelectorAll('*')].filter(node => node.scrollHeight > node.clientHeight && ['auto', 'scroll'].includes(getComputedStyle(node).overflowY))
      return {
        ringVisible: focus.matches(':focus-visible') && style.outlineStyle === 'solid' && ringStart >= 0,
        oneOwner: owners.length === 1 && owners[0] === ${scroll},
        listHidden: !document.querySelector('dialog[open], .phone-worker'),
        task: document.querySelector('.phone__page [data-task-id]').dataset.taskId,
      }
    })()`)).toEqual({ ringVisible: true, oneOwner: true, listHidden: true, task: "ses_child" })
    const headerTop = `${element(header)}.getBoundingClientRect().top`
    const fixed = await page.evaluate(headerTop)
    await page.pressKey("End", "End", 35)
    await until(page, `${scroll}.scrollTop > 0 && ${scroll}.scrollHeight - ${scroll}.clientHeight - ${scroll}.scrollTop <= 1`)
    expect(await page.evaluate(`${element('.phone-child')}.getBoundingClientRect().bottom <= ${scroll}.getBoundingClientRect().bottom + 1`)).toBe(true)
    expect(await page.evaluate(headerTop)).toBe(fixed)
    await capture(page, "child-tail")
    await page.pressKey("Home", "Home", 36)
    await until(page, `${scroll}.scrollTop === 0`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await opened(page, "Run details")
    await until(page, `${named("Check run", modal)}?.innerText.includes("No foreground run")`)
    expect(await page.evaluate(`document.activeElement === ${element(child)} && document.activeElement.matches(':focus-visible')`)).toBe(true)
    expect(Math.abs(await page.evaluate(offset, decodeNumber) - before)).toBeLessThanOrEqual(1)
    expect(await page.evaluate(`Array.from(document.querySelectorAll('dialog[open] .phone-worker'), row => row.dataset.taskId)`)).toEqual(["ses_child", "ses_second"])
    await page.pressEscape()
    await closed(page, run)
    expect(await page.evaluate(operations)).toEqual([])
    await noOverflow(page)
  } finally { await page.close() }
}, 45_000)

test("a selector handle swipe dismisses staged choice without confirming it", async () => {
  const page = await open("scenario=session-list-390")
  try {
    await filters(page)
    const trigger = element(workspace)
    const label = await page.evaluate(`${trigger}.innerText`, decodeString)
    await tap(page, trigger)
    const selector = 'dialog[open].custom-select__dialog[aria-label="Select workspace"]'
    await until(page, `!!${element(selector)}`)
    await idle(page)
    const selected = element(`${selector} [role="option"][aria-selected="true"]`)
    const previous = await page.evaluate(`${selected}.id`, decodeString)
    await tap(page, element(`${selector} [role="option"][aria-selected="false"]`))
    expect(await page.evaluate(`${selected}.id`)).not.toBe(previous)
    expect(await page.evaluate(`${trigger}.innerText`)).toBe(label)
    await idle(page)
    const handle = await page.evaluate(`(() => {
      const surface = ${element(`${selector} .overlay__surface`)}, box = surface.getBoundingClientRect()
      return { x: box.left + box.width / 2, y: box.top + parseFloat(getComputedStyle(surface).paddingTop) + parseFloat(getComputedStyle(surface, '::before').height) / 2 }
    })()`, decodeRecord)
    await drag(page, decodeNumber(handle.x), decodeNumber(handle.y), 0, 90)
    await closed(page, workspace)
    expect(await page.evaluate(`${trigger}.innerText`)).toBe(label)
    await tap(page, trigger)
    await until(page, `!!${selected}`)
    expect(await page.evaluate(`${selected}.id`)).toBe(previous)
    await page.pressEscape()
    await closed(page, workspace)
    expect(await page.evaluate(operations)).toEqual([])
  } finally { await page.close() }
}, 45_000)
