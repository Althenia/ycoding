import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { caseLimit, launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, serving, until, type Page } from "./cdp"
import { current, element, idle, named, point, ready, screen } from "./phone-connected-actions"

const port = 4399
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
const origin = `http://127.0.0.1:${port}/verify`
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore",
  })
  await serving(`${origin}/notifications-fixture.html`)
  browser = await launchBrowser(executable, 390, 844)
  const warm = await open(390, "light", "empty")
  await warm.close()
}, 90_000)
afterAll(async () => {
  try { await browser?.close() } finally {
    server?.kill()
    if (server) await server.exited
  }
}, 30_000)

async function capture(page: Page, name: string) {
  const dir = process.env.YCODING_WEB_CAPTURE_DIR
  if (dir) await Bun.write(`${dir}/notifications-${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}

async function open(width: number, theme: "light" | "dark", initial = "seeded", extra = "") {
  const page = await browser.openPage()
  await page.setViewport(width, 844)
  await page.injectOnNewDocument(`localStorage.clear()`)
  await page.navigate(`${origin}/notifications-fixture.html?theme=${theme}&initial=${initial}${extra}`)
  await until(page, `!!document.querySelector('.yc-notification-center__trigger')`)
  return page
}

const run = '.phone__header [aria-label="Run details"]'
const phoneBell = 'dialog[open][aria-label="Run details"] [aria-label="Notifications"]'
const sheet = 'dialog.phone-sheet[open][aria-label="Notifications"]'
const inbox = '[data-suite-surface="notifications-inbox"]'
const bell = "#yc-notification-panel"
const trigger = ".yc-notification-center__trigger"
const show = `${sheet} select[aria-label="Show"]`
const relay = (parent: string, session = "ses_archived") => `${parent} [data-alert-session="${session}"][data-alert-source="notice"]`
const rowsIn = (parent: string) => `${parent} [data-read]`
const panelName = (parent: string) => parent === inbox ? "#70 Inbox" : parent === sheet ? "Run details notifications" : "Desktop bell"
const reads = `window.requestLog.filter(entry => ['notice.read', 'notice.readAll'].includes(entry.operation)).map(entry => [entry.operation, entry.input?.ids])`
const dispatched = `window.remoteDeviceRequests.filter(item => ['notice.read','notice.readAll'].includes(item.operation)).map(item => [item.deviceID, item.operation])`
const pending = ["frm_fixture", "grq_fixture", "per_fixture", "rvw_child", "rvw_delete", "rvw_hosts", "rvw_permission", "rvw_question"]
const requestIDs = (parent: string) => `Array.from(document.querySelectorAll('${parent} [data-request-id]'), row => row.dataset.requestId).sort()`

async function touch(page: Page, control: string) {
  const target = await point(page, control)
  expect(Math.min(target.width, target.height), control).toBeGreaterThanOrEqual(44)
  await page.evaluate(`(() => {
    const button = ${control}
    window.tapHits = []
    window.observeTap = event => window.tapHits.push(button.contains(event.target))
    document.addEventListener('click', window.observeTap, true)
  })()`)
  await page.touch("touchStart", target.x, target.y)
  await page.touch("touchEnd")
  await idle(page)
  expect(await page.evaluate(`document.removeEventListener('click', window.observeTap, true); window.tapHits`), control).toEqual([true])
}

async function openPhoneBell(page: Page, unread: number) {
  await touch(page, element(run))
  const label = unread ? `Notifications, ${unread} unread` : "Notifications"
  expect(await page.evaluate(`[${element(phoneBell)}.getAttribute('aria-description'), ${element(phoneBell)}.innerText]`)).toEqual([label, `Notifications\n${label}`])
  await touch(page, element(phoneBell))
  await until(page, `!!${element(show)}`)
  expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length === 1 && ${element(sheet)}.contains(document.activeElement)`)).toBe(true)
}

async function openCenter(page: Page) {
  const target = await point(page, element(trigger))
  await page.mouse("mousePressed", target.x, target.y)
  await page.mouse("mouseReleased", target.x, target.y)
  await idle(page)
  expect(await page.evaluate(`${element(trigger)}.getAttribute('aria-expanded') === 'true' && ${element(bell)}?.inert === false`)).toBe(true)
}

async function openAlerts(page: Page, parent: string, latency = 0, single = false) {
  if (parent === bell) await page.setViewport(1440, 900)
  if (parent !== bell) await page.setMobileViewport(390, 844)
  await page.injectOnNewDocument(`localStorage.clear()`)
  const hash = parent === inbox ? "#screen/70" : ""
  await ready(page, `${origin}/remote.html?view=chat&acceptedPreview=1&${single ? "gates=none" : "review=1"}&sessionView=focus&details=folded&latency=${latency}${hash}`)
  await until(page, `window.providerAuthState().view?.id === 'ses_fixture' && window.providerAuthState().noticeSync.status === 'ready'`)
  if (parent !== bell) await current(page, parent === inbox ? "setnotifications" : "focus")
  if (!single) {
    await until(page, `window.providerAuthState().view.review?.items?.length === 5 && window.providerAuthState().view.requests.length === 3`)
    await page.evaluate(`window.remoteStatus([], [])`)
    await idle(page)
    await page.evaluate(`window.remoteStatus([], ['ses_archived', 'ses_fixture'])`)
  }
  if (single) await page.evaluate(`window.remoteStatus(['ses_running'], ['ses_archived']); window.remoteStatus(['ses_running'], [])`)
  if (parent === sheet) await openPhoneBell(page, single ? 1 : 10)
  if (parent === bell) await openCenter(page)
  await until(page, `!!${element(relay(parent))}`)
  await idle(page)
  expect(await page.evaluate(requestIDs(parent))).toEqual(single ? [] : pending)
  expect(await page.evaluate(`document.querySelectorAll('${parent} [data-read="false"]').length`)).toBe(single ? 1 : 10)
  expect(await page.evaluate(`${element(relay(parent))}.hasAttribute('data-resolved')`)).toBe(single)
  expect(await page.evaluate(reads)).toEqual([])
}

const details = `window.providerAuthState().view`
const requests = `(${details}.requests.map(item => item.id).concat(${details}.review.items.map(item => item.itemID))).sort()`

async function noDecision(page: Page) {
  expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  expect(await page.evaluate(`window.requestLog.filter(item => /[.](reply|resolve|cancel|decide)$/.test(item.operation)).map(item => item.operation)`)).toEqual([])
}

for (const parent of [inbox, sheet, bell]) {
  const surface = panelName(parent)
  const row = relay(parent)
  const dismiss = element(`${row} ${parent === sheet ? ".pd-inbox__dismiss" : ".yc-notification__dismiss"}`)
  const action = parent === sheet ? ".pd-dismiss" : ".yc-notification__dismiss"
  const settings = named("Notification settings", inbox)
  const moved = parent === sheet ? element(show) : parent === inbox ? settings : element(`${bell} .yc-notification-panel__close`)
  const empty = parent === sheet ? element(show) : parent === inbox ? settings : element(trigger)
  for (const [focus, behavior] of [
    ["neighbor", "keeps keyboard focus in the list"],
    ["moved", "preserves deliberately moved focus"],
    ["empty", "restores focus with no neighbors left"],
    ["waiting", "keeps focus on a still waiting Session"],
  ] as const) {
    test(`${surface} ${behavior} after a delayed relay dismissal`, async () => {
      const page = await browser.openPage()
      try {
        await openAlerts(page, parent, 250, focus === "empty")
        if (focus === "neighbor") {
          await page.evaluate(`window.remoteStatus([], ['ses_fixture'])`)
          await idle(page)
          expect(await page.evaluate(`${element(row)}.dataset.resolved`)).toBe("true")
        }
        await page.pressKey("Tab", "Tab", 9)
        await page.evaluate(`(() => {
          const list = Array.from(document.querySelectorAll('${rowsIn(parent)}'))
          const index = list.indexOf(${element(row)})
          window.nextAlert = (list[index + 1] ?? list[index - 1])?.querySelector('${action}')
          ${dismiss}.focus()
        })()`)
        const target = await point(page, dismiss)
        expect(Math.min(target.width, target.height)).toBeGreaterThanOrEqual(parent === bell ? 24 : 44)
        expect(await page.evaluate(`document.activeElement === ${dismiss} && ${dismiss}.matches(':focus-visible')`)).toBe(true)
        expect(await page.evaluate(`window.nextAlert?.disabled === false`)).toBe(focus !== "empty")
        await page.pressKey("Enter", "Enter", 13, "\r")
        if (focus === "moved") await page.evaluate(`${moved}.focus()`)
        expect(await page.evaluate(`[!!${element(row)}, ${dispatched}, ${reads}, document.activeElement === ${focus === "moved" ? moved : dismiss}]`))
          .toEqual([true, [["dev_studio", "notice.read"]], [], true])
        await until(page, `!${element(row)}`)
        await idle(page)
        expect(await page.evaluate(dispatched)).toEqual([["dev_studio", "notice.read"]])
        expect(await page.evaluate(reads)).toEqual([["notice.read", [focus === "empty" ? "ntc_1" : "ntc_2"]]])
        expect(await page.evaluate(requestIDs(parent))).toEqual(focus === "empty" ? [] : pending)
        const stillWaiting = focus === "waiting" || focus === "moved"
        expect(await page.evaluate(`Array.from(document.querySelectorAll('${rowsIn(parent)}:not([data-request-id])'), row =>
          [row.dataset.alertSource, row.dataset.alertSession, row.dataset.read]).sort()`))
          .toEqual(focus === "empty" ? [] : [["notice", "ses_running", "false"], ...(stillWaiting ? [["waiting", "ses_archived", "true"]] : [])])
        if (focus === "empty") expect(await page.evaluate(`${element(parent)}.innerText`)).toContain("all caught up")
        await noDecision(page)
        const replacement = element(`${parent} [data-alert-source="waiting"][data-alert-session="ses_archived"] ${parent === sheet ? "button.phone-row" : action}`)
        const expected = { moved, empty, waiting: replacement, neighbor: "window.nextAlert" }[focus]
        expect(await page.evaluate(`({ focused: document.activeElement === ${expected}, visible: document.activeElement.matches(':focus-visible') })`))
          .toEqual({ focused: true, visible: true })
      } finally { await page.close() }
    }, caseLimit)
  }

  test(`${surface} keyboard Read all moves focus before its control disappears or becomes disabled`, async () => {
    const page = await browser.openPage()
    try {
      await openAlerts(page, parent)
      const button = named(parent === bell ? "Read all" : "Mark all read", parent)
      await page.pressKey("Tab", "Tab", 9)
      await page.evaluate(`${button}.focus()`)
      expect(await page.evaluate(`document.activeElement === ${button} && ${button}.matches(':focus-visible')`)).toBe(true)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await idle(page)
      expect(await page.evaluate(`document.activeElement === ${empty} && document.activeElement.matches(':focus-visible')`)).toBe(true)
      expect(await page.evaluate(parent === bell ? `!${button}` : `${button}.disabled`)).toBe(true)
      expect(await page.evaluate(`${element(row)}.dataset.read`)).toBe("true")
      expect(await page.evaluate(`[document.querySelectorAll('${rowsIn(parent)}').length, document.querySelectorAll('${parent} [data-read="false"]').length]`)).toEqual([9, 0])
      expect(await page.evaluate(requestIDs(parent))).toEqual(pending)
      expect(await page.evaluate(requests)).toEqual(pending)
      expect(await page.evaluate(reads)).toEqual([["notice.read", ["ntc_1"]]])
      await noDecision(page)
    } finally { await page.close() }
  }, caseLimit)

  if (parent !== inbox) test(`${surface} leaves the opener focused when a late relay receipt follows Escape`, async () => {
    const page = await browser.openPage()
    try {
      await openAlerts(page, parent, 500)
      const opener = element(parent === bell ? trigger : run)
      await page.pressKey("Tab", "Tab", 9)
      await page.evaluate(`${dismiss}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await page.pressEscape()
      await until(page, `document.activeElement === ${opener} && !${element(`${parent}:not([inert])`)}`)
      expect(await page.evaluate(reads)).toEqual([])
      expect(await page.evaluate(dispatched)).toEqual([["dev_studio", "notice.read"]])
      await until(page, `${reads}.length === 1`)
      await idle(page)
      expect(await page.evaluate(`document.activeElement === ${opener} && !${element(parent)}`)).toBe(true)
      expect(await page.evaluate(reads)).toEqual([["notice.read", ["ntc_2"]]])
      expect(await page.evaluate(`window.providerAuthState().notifications.map(item => item.id).sort()`)).toEqual(["ntc_1", "ntc_3"])
      expect(await page.evaluate(requests)).toEqual(pending)
      await noDecision(page)
    } finally { await page.close() }
  }, caseLimit)
}

const approval = "A session needs attention. Open it to review."
const selected = `[window.providerAuthState().activeDeviceID, window.providerAuthState().activeSessionID, ${details}?.id]`
const original = ["dev_studio", "ses_fixture", "ses_fixture"]

for (const parent of [inbox, sheet]) {
  const surface = panelName(parent)
  const phone = parent === sheet
  const row = relay(parent)
  const dismiss = element(`${row} ${phone ? ".pd-inbox__dismiss" : ".yc-notification__dismiss"}`)
  const readAll = named("Mark all read", parent)

  test(`${surface} Read all retains approvals without deciding them; Dismiss only removes the resolved relay notice`, async () => {
    const page = await browser.openPage()
    try {
      await openAlerts(page, parent)
      const url = await page.evaluate("location.href")
      expect(await page.evaluate(requests)).toEqual(pending)
      expect(await page.evaluate(`document.querySelectorAll('${parent} [data-alert-source="notice"]').length`)).toBe(2)
      expect(await page.evaluate(`${dismiss}.getAttribute('aria-label')`)).toBe(phone ? "Dismiss Archived: release notes" : "Dismiss Needs your attention")
      await capture(page, phone ? "sheet-unread" : "inbox-unread")
      await touch(page, readAll)
      await until(page, `!${element(relay(parent, "ses_running"))}`)
      expect(await page.evaluate(`${readAll}.disabled`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('${parent} [data-read="true"]').length`)).toBe(9)
      expect(await page.evaluate(`document.querySelectorAll('${parent} [data-read="false"]').length`)).toBe(0)
      expect(await page.evaluate(requestIDs(parent))).toEqual(pending)
      expect(await page.evaluate(`${element(row)}.hasAttribute('data-resolved')`)).toBe(false)
      expect(await page.evaluate(reads)).toEqual([["notice.read", ["ntc_1"]]])
      await page.evaluate(`window.remoteStatus([], ['ses_fixture'])`)
      await idle(page)
      expect(await page.evaluate(`${element(row)}.dataset.resolved`)).toBe("true")
      expect(await page.evaluate(`${element(row)}.innerText`)).toContain("Resolved")
      await touch(page, dismiss)
      expect(await page.evaluate(`!!${element(row)}`)).toBe(false)
      expect(await page.evaluate(`document.querySelectorAll('${rowsIn(parent)}').length`)).toBe(8)
      expect(await page.evaluate(requestIDs(parent))).toEqual(pending)
      expect(await page.evaluate(requests)).toEqual(pending)
      expect(await page.evaluate(reads)).toEqual([["notice.read", ["ntc_1"]], ["notice.read", ["ntc_2"]]])
      expect(await page.evaluate("location.href")).toBe(url)
      expect(await page.evaluate(selected)).toEqual(original)
      await noDecision(page)
    } finally { await page.close() }
  }, caseLimit)

  test(`${surface} Enter opens the named Session and keeps its read relay approval on the same machine`, async () => {
    const page = await browser.openPage()
    try {
      await page.setMobileViewport(390, 844)
      await page.injectOnNewDocument(`localStorage.clear()`)
      await ready(page, `${origin}/remote.html?view=chat&acceptedPreview=1&gates=none&childTranscript=ready${phone ? "" : "#screen/70"}`)
      await until(page, `window.providerAuthState().view?.id === 'ses_fixture' && window.providerAuthState().noticeSync.status === 'ready'`)
      await page.evaluate(`window.remoteStatus([], ['ses_running'])`)
      if (phone) await openPhoneBell(page, 1)
      await idle(page)
      const target = relay(parent, "ses_running")
      const open = element(`${target} ${phone ? "button.phone-row" : ".yc-notification__open"}`)
      expect(await page.evaluate(`${open}.innerText`)).toContain("Verify provider auth fallback")
      expect(await page.evaluate(`${element(target)}.dataset.read`)).toBe("false")
      await page.pressKey("Tab", "Tab", 9)
      await page.evaluate(`${open}.focus()`)
      expect(await page.evaluate(`document.activeElement === ${open} && ${open}.matches(':focus-visible')`)).toBe(true)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `${screen} === 'focus' && !document.querySelector('dialog[open]') && ${details}?.id === 'ses_running'`)
      await idle(page)
      expect(await page.evaluate(`new URL(location.href).searchParams.get('session_id')`)).toBe("ses_running")
      expect(await page.evaluate(selected)).toEqual(["dev_studio", "ses_running", "ses_running"])
      expect(await page.evaluate(`${element(run)}.innerText`)).toContain("Verify provider auth fallback")
      expect(await page.evaluate(`${element('.phone-transcript')}.innerText`)).toContain("Transcript from ses_running.")
      await openPhoneBell(page, 0)
      const read = relay(sheet, "ses_running")
      expect(await page.evaluate(`${element(read)}.dataset.read`)).toBe("true")
      expect(await page.evaluate(`${element(`${read} .pd-dismiss`)}.disabled && !${element(`${read} .pd-inbox__dismiss`)}.disabled`)).toBe(true)
      expect(await page.evaluate(reads)).toEqual([])
      await noDecision(page)
    } finally { await page.close() }
  }, caseLimit)
}

test("Run details uses distinct 44px Read and Dismiss targets without activating the Session or its pending decisions", async () => {
  const page = await browser.openPage()
  try {
    await openAlerts(page, sheet)
    const url = await page.evaluate("location.href")
    const row = relay(sheet)
    const read = element(`${row} .pd-dismiss`)
    const dismiss = element(`${row} .pd-inbox__dismiss`)
    const open = element(`${row} button.phone-row`)
    expect(await page.evaluate(`[${open}.ariaLabel, ${read}.ariaLabel, ${dismiss}.ariaLabel, ${read}.ariaDescription, ${dismiss}.ariaDescription]`)).toEqual([
      `Needs your attention · Archived: release notes · ${approval}`, "Mark Archived: release notes read", "Dismiss Archived: release notes",
      `Needs your attention · ${approval}`, `Needs your attention · ${approval}`,
    ])
    const hit = await point(page, open)
    const check = await point(page, read)
    const close = await point(page, dismiss)
    expect(hit.x + hit.width / 2).toBeLessThanOrEqual(check.x - check.width / 2)
    expect(check.x + check.width / 2).toBeLessThanOrEqual(close.x - close.width / 2)
    expect(close.x + close.width / 2).toBeLessThanOrEqual(390)
    await touch(page, read)
    expect(await page.evaluate(`[${element(row)}.dataset.read, ${read}.disabled, ${dismiss}.disabled, ${element(show)}.options[1].textContent]`)).toEqual(["true", true, false, "Unread · 9"])
    expect(await page.evaluate(reads)).toEqual([])
    expect(await page.evaluate(requests)).toEqual(pending)
    await touch(page, element(`${sheet} [aria-label="Close Notifications"]`))
    expect(await page.evaluate(`!${element(sheet)} && document.activeElement === ${element(run)}`)).toBe(true)
    await openPhoneBell(page, 9)
    expect(await page.evaluate(`${element(row)}.dataset.read`)).toBe("true")
    await touch(page, dismiss)
    expect(await page.evaluate(`!!${element(row)}`)).toBe(false)
    expect(await page.evaluate(`${element(show)}.options[1].textContent`)).toBe("Unread · 9")
    expect(await page.evaluate(`document.querySelectorAll('${sheet} [data-alert-source="waiting"][data-alert-session="ses_archived"][data-read="true"]').length`)).toBe(1)
    expect(await page.evaluate(requestIDs(sheet))).toEqual(pending)
    expect(await page.evaluate(requests)).toEqual(pending)
    expect(await page.evaluate(reads)).toEqual([["notice.read", ["ntc_2"]]])
    expect(await page.evaluate("location.href")).toBe(url)
    expect(await page.evaluate(selected)).toEqual(original)
    await noDecision(page)
  } finally { await page.close() }
}, caseLimit)

describe("notification center and live toasts", () => {
  for (const [width, theme, coarse, scale] of [[1440, "dark", false, 1], [390, "dark", true, 1], [320, "light", true, 2]] as const) {
    test(`review outcome keeps Retry and dismiss visible at ${width}px`, async () => {
      const page = await open(width, theme, "empty")
      try {
        await page.setViewport(width, 844, 2)
        await page.setCoarsePointer(coarse)
        await page.setReducedMotion(true)
        await page.evaluate(`for (const name of ['--yc-size-xs', '--yc-size-sm']) {
          const root = document.documentElement
          root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * ${scale} + 'px')
        }`)
        for (const retry of [true, false]) {
          await page.evaluate(`window.remoteReviewFailure(${retry})`)
          await page.evaluate(`document.fonts.ready.then(() => Promise.all(document.querySelector('.mutation-toast').getAnimations().map(a => a.finished))).then(() => true)`)
          expect(await page.evaluate(`Array.from(document.querySelectorAll('.mutation-toast .yc-toast__body > *'), el => el.textContent)`)).toEqual([
            "Review decision · Failed", "Restart recovery cannot be decided in the current task state",
          ])
          if (retry && process.env.YCODING_TOAST_CAPTURE_DIR) {
            await Bun.write(`${process.env.YCODING_TOAST_CAPTURE_DIR}/review-${width}-${theme}@2x.png`, Buffer.from(await page.screenshot(), "base64"))
          }
          expect(await page.evaluate(`(() => {
            const toast = document.querySelector('.mutation-toast'), box = toast.getBoundingClientRect()
            const controls = [...toast.querySelectorAll('button')]
            const close = controls.at(-1).getBoundingClientRect()
            const body = toast.querySelector('.yc-toast__body').getBoundingClientRect()
            const action = toast.querySelector('.yc-toast__open')?.getBoundingClientRect()
            const centered = r => Math.abs(r.y + r.height / 2 - close.y - close.height / 2) < 1
            return {
              frame: box.left >= 0 && box.right <= innerWidth && box.bottom <= innerHeight && box.top >= document.querySelector('header').getBoundingClientRect().bottom && devicePixelRatio === 2 && (innerWidth < 1440 || box.width === 390),
              action: !action || (${scale} === 1 ? centered(action) && action.left >= body.right && action.right <= close.left : action.top >= body.bottom && action.left === body.left),
              names: controls.map(b => b.getAttribute('aria-label')),
              trailing: centered(body) && close.left >= body.right && close.right <= box.right - 4,
              text: [...toast.querySelectorAll('strong, .yc-toast__body span, .yc-toast__open')].every(el => {
                const range = document.createRange()
                range.selectNodeContents(el)
                const r = el.getBoundingClientRect()
                return [...range.getClientRects()].every(line => line.left >= r.left - 1 && line.right <= r.right + 1 && line.top >= box.top && line.bottom <= box.bottom)
              }),
              fits: [...toast.querySelectorAll('strong, .yc-toast__body span, button, svg')].every(el => {
                const r = el.getBoundingClientRect()
                return r.left >= box.left && r.right <= box.right && r.top >= box.top && r.bottom <= box.bottom && el.scrollWidth <= el.clientWidth
              }),
              reachable: controls.every(b => {
                const r = b.getBoundingClientRect()
                return Math.min(r.width, r.height) >= ${coarse ? 44 : 24} && b.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
              }),
            }
          })()`)).toEqual({ names: [...(retry ? ["Retry Review decision"] : []), "Dismiss Review decision outcome"], frame: true, action: true, text: true, trailing: true, fits: true, reachable: true })
          await page.evaluate(`document.querySelector('.yc-notification-center__trigger').focus()`)
          await page.pressKey("Tab", "Tab", 9)
          expect(await page.evaluate(`document.activeElement.matches('.mutation-toast .yc-toast__${retry ? "open" : "close"}:focus-visible')`)).toBe(true)
          if (retry) {
            await page.pressKey("Tab", "Tab", 9)
            expect(await page.evaluate(`document.activeElement.matches('.mutation-toast .yc-toast__close:focus-visible')`)).toBe(true)
            await page.pressKey("Tab", "Tab", 9, undefined, 8)
            expect(await page.evaluate(`document.activeElement.matches('.mutation-toast .yc-toast__open:focus-visible')`)).toBe(true)
          }
          await page.pressKey("Enter", "Enter", 13, "\r")
          for (let attempt = 0; attempt < 30 && await page.evaluate(`!!document.querySelector('.mutation-toast')`); attempt++) await Bun.sleep(30)
          expect(await page.evaluate(`document.querySelector('.mutation-toast') === null`)).toBe(true)
          expect(await page.evaluate(`window.remoteOutcomeActions()`)).toEqual({ retries: ["review_fixture"], dismissals: retry ? ["review_fixture"] : ["review_fixture", "review_fixture"] })
        }
        await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha')`)
        expect(await page.evaluate(`(() => {
          const toast = document.querySelector('.yc-toast--approval-requested')
          const open = toast.querySelector('.yc-toast__open').getBoundingClientRect()
          const close = toast.querySelector('.yc-toast__close').getBoundingClientRect()
          return open.right <= close.left && close.right <= toast.getBoundingClientRect().right && open.top < close.bottom && close.top < open.bottom
        })()`)).toBe(true)
      } finally { await page.close() }
    }, 15_000)
  }

  test("review outcome stays paused until both hover and focus leave", async () => {
    const page = await open(390, "dark", "empty")
    try {
      await page.evaluate(`window.remoteReviewFailure(true)`)
      const [x, y] = await page.evaluate(`(() => {
        const r = document.querySelector('.mutation-toast').getBoundingClientRect()
        return [r.x + r.width / 2, r.y + r.height / 2]
      })()`, decodeArray(decodeNumber))
      const state = () => page.evaluate(`(() => {
        const toast = document.querySelector('.mutation-toast')
        return [toast.matches(':hover'), toast.matches(':focus-within'), toast.classList.contains('yc-toast--paused')]
      })()`)
      if (x === undefined || y === undefined) throw new Error("Missing review outcome coordinates")
      await page.mouse("mouseMoved", x, y)
      await page.pressKey("Tab", "Tab", 9)
      await page.pressKey("Tab", "Tab", 9)
      expect(await state()).toEqual([true, true, true])
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      expect(await state()).toEqual([true, false, true])
      await page.pressKey("Tab", "Tab", 9)
      await page.mouse("mouseMoved", 1, 1)
      expect(await state()).toEqual([false, true, true])
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      expect(await state()).toEqual([false, false, false])
    } finally { await page.close() }
  })

  test("review outcome retries once during exit and Close only dismisses", async () => {
    const page = await open(390, "dark", "empty")
    try {
      for (const action of ["open", "close"]) {
        await page.evaluate(`window.remoteReviewFailure(true); document.querySelector('.yc-notification-center__trigger').focus()`)
        await page.pressKey("Tab", "Tab", 9)
        if (action === "close") await page.pressKey("Tab", "Tab", 9)
        expect(await page.evaluate(`document.activeElement.matches('.mutation-toast .yc-toast__${action}:focus-visible')`)).toBe(true)
        await page.pressKey("Enter", "Enter", 13, "\r")
        if (action === "open") {
          await page.pressKey("Enter", "Enter", 13, "\r")
          expect(await page.evaluate(`!!document.querySelector('.mutation-toast.yc-toast--leaving')`)).toBe(true)
        }
        for (let attempt = 0; attempt < 30 && await page.evaluate(`!!document.querySelector('.mutation-toast')`); attempt++) await Bun.sleep(30)
        expect(await page.evaluate(`document.querySelector('.mutation-toast') === null`)).toBe(true)
        expect(await page.evaluate(`window.remoteOutcomeActions()`)).toEqual({ retries: ["review_fixture"], dismissals: action === "open" ? ["review_fixture"] : ["review_fixture", "review_fixture"] })
      }
    } finally { await page.close() }
  })

  test("an unresolved Session title updates its visible row and toast without restarting either", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await open(width, theme, "empty")
      try {
        expect(await page.evaluate(`document.visibilityState`)).toBe("visible")
        await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha', false)`)
        for (let attempt = 0; attempt < 30 && !await page.evaluate(`document.querySelector('.yc-toast__body span') !== null`); attempt += 1) await Bun.sleep(30)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`({ row: document.querySelector('.yc-notification__open span')?.textContent, toast: document.querySelector('.yc-toast__body span')?.textContent })`)).toEqual({ row: "An action needs attention.", toast: "An action needs attention." })
        await page.evaluate(`window.noticeRow = document.querySelector('.yc-notification'); window.noticeToast = document.querySelector('.yc-toast'); window.remoteResolveTitle('ses_alpha', 'Alpha Session')`)
        expect(await page.evaluate(`({ row: document.querySelector('.yc-notification__open span')?.textContent, toast: document.querySelector('.yc-toast__body span')?.textContent, sameRow: document.querySelector('.yc-notification') === window.noticeRow, sameToast: document.querySelector('.yc-toast') === window.noticeToast })`)).toEqual({ row: "Alpha Session", toast: "Alpha Session", sameRow: true, sameToast: true })
        await page.pressEscape()
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`document.querySelector('.yc-notification__open span')?.textContent ?? ''`)).toBe("Alpha Session")
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').click()`)
        expect(await page.evaluate(`document.querySelector('.yc-toast__body span')?.textContent ?? ''`)).toBe("Alpha Session")
      } finally { await page.close() }
    }
  }, 15_000)

  const connected = (phone: boolean) => phone
    ? `${element(".phone__header")}?.ariaDescription === 'Connected'`
    : `${element(".remote-connection-label")}?.textContent.trim() === 'Connected'`
  const snapshots = `window.remoteOperationReport().operations['session.snapshot'] ?? 0`
  const readySession = `window.remoteOperationReport().operations['session.status'] > 0 && window.providerAuthState().live?.status === 'live' && window.providerAuthState().noticeSync.status === 'ready'`
  const recovery = "Reconnected. Session history reloaded read-only."
  const announcement = '[role="status"][aria-label="Connection update"]'

  async function reconnect(page: Page, phone: boolean) {
    const before = await page.evaluate(snapshots, decodeNumber)
    const status = phone ? `${element(".phone__header")}.ariaDescription` : `${element(".remote-connection")}.ariaLabel`
    expect(await page.evaluate(`${connected(phone)} && !document.querySelector('.status-strip')`)).toBe(true)
    await page.evaluate(`window.connectionUpdate = ${element(announcement)}; window.connectionControl = ${element(phone ? ".phone__header" : ".remote-connection")}; void 0`)
    expect(await page.evaluate(`document.querySelectorAll('${announcement}').length === 1 && window.connectionUpdate.textContent.trim() === '' && window.connectionUpdate.ariaLive === 'polite'`)).toBe(true)
    expect(await page.evaluate(`(() => {
      const drop = [...document.querySelectorAll('.fixture__controls button')].find(button => button.textContent.trim() === 'Simulate disconnect and reconnect')
      drop.click()
      return ${status}
    })()`)).toBe("Connecting — Opening the relay connection. · Last browser relay drop (1006): synthetic disconnect")
    await until(page, `${connected(phone)} && !document.querySelector('.status-strip') && (${snapshots}) > ${before} && ${readySession}`)
    await idle(page)
    expect(await page.evaluate(snapshots, decodeNumber)).toBeGreaterThan(before)
    expect(await page.evaluate(selected)).toEqual(original)
    expect(await page.evaluate(`window.providerAuthState().notifications.some(item => item.category === 'machine-offline')`)).toBe(false)
    expect(await page.evaluate(`(() => {
      const updates = document.querySelectorAll('${announcement}')
      return { count: updates.length, retained: updates[0] === window.connectionUpdate,
        copy: updates[0]?.textContent.trim(), connected: window.connectionControl.isConnected,
        inline: Array.from(document.querySelectorAll('.notice-strip'), node => node.innerText).filter(copy => copy.includes('Reconnected.')) }
    })()`)).toEqual({ count: 1, retained: true, copy: recovery, connected: true, inline: [] })
    expect(await page.evaluate(`window.connectionControl.getAttribute('${phone ? "title" : "data-tooltip"}')`)).toBe(recovery)
  }

  const noticeClock = `(() => {
    const now = Date.now.bind(Date); let offset = 0
    const interval = window.setInterval.bind(window); const minutes = []
    Date.now = () => now() + offset
    window.setInterval = (callback, delay, ...args) => {
      if (delay === 60000 && typeof callback === 'function') minutes.push(() => callback(...args))
      return interval(callback, delay, ...args)
    }
    window.advanceNoticeMinutes = count => { offset += count * 60000; minutes.forEach(tick => tick()) }
    localStorage.clear()
  })()`

  for (const width of [320, 390]) for (const theme of ["light", "dark"]) {
    test(`#70 keeps the time clear of both keyboard focus rings at ${width}px in ${theme}`, async () => {
      const page = await browser.openPage()
      try {
        await page.setMobileViewport(width, 844)
        await page.injectOnNewDocument(noticeClock)
        await ready(page, `${origin}/remote.html?view=chat&sessionView=focus&theme=${theme}#screen/70`)
        await until(page, readySession)
        await page.evaluate(`window.remoteStatus(['ses_running'], []); window.remoteStatus([], []); window.advanceNoticeMinutes(4)`)
        await idle(page)
        const row = relay(inbox, "ses_running")
        expect(await page.evaluate(`[innerWidth, document.documentElement.dataset.theme, ${element(`${row} time`)}?.innerText]`)).toEqual([width, theme, "4m"])
        await page.evaluate(`${element(`${row} .yc-notification__dismiss`)}.focus()`)
        const clearances: number[] = []
        for (const action of ["open", "dismiss"]) {
          const button = element(`${row} .yc-notification__${action}`)
          await page.pressKey("Tab", "Tab", 9, undefined, action === "open" ? 8 : 0)
          await idle(page)
          const target = await point(page, button)
          expect(Math.min(target.width, target.height)).toBeGreaterThanOrEqual(44)
          expect(await page.evaluate(`document.activeElement === ${button} && ${button}.matches(':focus-visible')`)).toBe(true)
          const shot = await page.screenshot()
          const dir = process.env.YCODING_WEB_CAPTURE_DIR
          if (dir) await Bun.write(`${dir}/notifications-ring-${width}-${theme}-${action}.png`, Buffer.from(shot, "base64"))
          const pixels = await page.evaluate(`(async () => {
            const image = new Image()
            image.src = 'data:image/png;base64,${shot}'
            await image.decode()
            const canvas = document.createElement('canvas'), ctx = canvas.getContext('2d')
            const button = ${button}, time = ${element(`${row} time`)}, style = getComputedStyle(button)
            const box = button.getBoundingClientRect(), age = time.getBoundingClientRect(), scale = image.width / innerWidth
            const open = ${action === "open"}
            const x = Math.floor((open ? box.right - 4 : age.left) * scale), y = Math.floor(age.top * scale)
            canvas.width = Math.ceil((open ? age.right : box.left + 4) * scale) - x
            canvas.height = Math.ceil(age.height * scale)
            ctx.drawImage(image, -x, -y)
            const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data
            const columns = Array.from({ length: canvas.width }, (_, col) => Array.from({ length: canvas.height }, (_, line) => {
              const start = (line * canvas.width + (open ? col : canvas.width - col - 1)) * 4
              return data.slice(start, start + 3).join(',')
            }))
            const color = value => value.match(/\\d+/g).slice(0, 3).join(',')
            const edge = columns.findLastIndex(column => column.includes(color(style.outlineColor)))
            const ink = columns.findIndex(column => column.includes(color(getComputedStyle(time).color)))
            const background = columns.at(-1)[0]
            const gap = columns.slice(edge + 1).findIndex(column => column.some(pixel => pixel !== background))
            return { ring: style.outlineStyle === 'solid' && parseFloat(style.outlineWidth) >= 2 && edge >= 0,
              time: ink >= 0 && time.checkVisibility({ visibilityProperty: true }), clearance: gap / scale }
          })()`, decodeRecord)
          expect(pixels).toMatchObject({ ring: true, time: true })
          clearances.push(decodeNumber(pixels.clearance))
        }
        expect(await page.evaluate(reads)).toEqual([])
        expect(Math.min(...clearances), `Open and dismiss clearance in CSS px: ${clearances.join(", ")}`).toBeGreaterThanOrEqual(2)
      } finally { await page.close() }
    }, caseLimit)
  }

  for (const parent of [inbox, sheet, bell]) for (const theme of ["light", "dark"]) {
    const phone = parent !== bell
    const ages = parent !== sheet
    const row = parent === sheet ? ".pd-inbox" : ".yc-notification"
    const count = parent === sheet ? `${element(show)}.options[1].textContent`
      : parent === inbox ? `${element(`${inbox} .request__actions .visually-hidden`)}.textContent`
      : `${element('.yc-notification-center__badge')}.textContent`
    const label = (n: number) => parent === sheet ? `Unread · ${n}` : parent === inbox ? `${n} unread` : String(n)
    test(`live status, clock, read, and reconnect updates preserve an open center and its settled rows: ${panelName(parent)} ${theme}`, async () => {
      const page = await browser.openPage()
      try {
        if (phone) await page.setMobileViewport(390, 844)
        if (!phone) await page.setViewport(1440, 900)
        await page.injectOnNewDocument(noticeClock)
        await ready(page, `${origin}/remote.html?view=chat&sessionView=focus&theme=${theme}${parent === inbox ? "#screen/70" : ""}`)
        await until(page, readySession)
        expect(await page.evaluate(`document.documentElement.dataset.theme`)).toBe(theme)
        await page.evaluate(`(() => {
          const added = window.addedNoticeRows = new Set(document.querySelectorAll('${parent} ${row}'))
          const removed = window.removedNoticeRows = new Set()
          const track = (nodes, collection) => nodes.forEach(node => {
            if (!(node instanceof Element)) return
            if (node.matches('${row}')) collection.add(node)
            node.querySelectorAll('${row}').forEach(item => collection.add(item))
          })
          new MutationObserver(records => records.forEach(change => {
            track(change.addedNodes, added)
            track(change.removedNodes, removed)
          })).observe(document.querySelector('${phone ? ".phone" : ".yc-notification-center"}'), { childList: true, subtree: true })
          window.remoteStatus(['ses_fixture','ses_a','ses_b','ses_c'], [])
          window.remoteStatus(['ses_a','ses_b','ses_c'], [])
          window.advanceNoticeMinutes(2)
          window.remoteStatus(['ses_b','ses_c'], [])
          window.advanceNoticeMinutes(2)
          window.remoteStatus(['ses_c'], [])
          window.advanceNoticeMinutes(1)
          window.remoteStatus([], [])
          window.advanceNoticeMinutes(3)
        })()`)
        if (parent === sheet) await openPhoneBell(page, 7)
        if (parent === bell) {
          expect(await page.evaluate(count)).toBe("7")
          await openCenter(page)
          expect(await page.evaluate(`${element('.yc-notification-panel__new')}.textContent`)).toBe("7 new")
        }
        await idle(page)
        const rows = `[...document.querySelectorAll('${parent} ${row}')]`
        const scroller = parent === sheet ? `${sheet} .overlay__body` : parent === inbox ? ".phone__scroll" : `${bell} .yc-notification-panel__scroll`
        await page.evaluate(`window.noticeRows = ${rows}; window.noticePanel = ${element(parent)}; window.noticeFocus = window.noticeRows[0].querySelector('button'); window.noticeFocus.focus({preventScroll:true})`)
        await idle(page)
        const state = async (size: number) => {
          const outcome = await page.evaluate(`(() => {
            const items = ${rows}, panel = ${element(parent)}
            return {
              retained: window.noticeRows.every(item => items.includes(item)), panelSame: panel === window.noticePanel,
              focused: document.activeElement === window.noticeFocus,
              activeRows: items.filter(node => node.getAnimations().some(animation => animation.playState === 'running')).length,
              unread: panel.querySelectorAll('${ages ? '.yc-notification__unread:not([aria-hidden=true])' : '.pd-inbox[data-read=false]'}').length,
              badge: ${count}, rows: items.length, added: window.addedNoticeRows.size, removed: window.removedNoticeRows.size,
            }
          })()`)
          expect(outcome).toEqual({ retained: true, panelSame: true, focused: true, activeRows: 0, unread: size, badge: label(size),
            rows: size, added: size, removed: 0 })
          return page.evaluate(`(() => {
            const r = window.noticePanel.getBoundingClientRect(), region = ${element(scroller)}
            const focus = window.noticeFocus.getBoundingClientRect(), port = region.getBoundingClientRect()
            return { panel: [r.left, r.top, r.width, r.height], scrollTop: region.scrollTop,
              anchor: [focus.left - port.left, focus.top - port.top, focus.width, focus.height],
              notices: Array.from(document.querySelectorAll('.phone__page > .notice-strip'), node => [node.innerText, node.offsetHeight]) }
          })()`)
        }
        const age = `${rows}.map(item => item.querySelector('${ages ? 'time' : '.phone-row__text small'}').textContent)`
        const before = await state(7)
        const times = await page.evaluate(age, decodeArray(decodeString))
        if (ages) expect(times).toEqual(["3m", "4m", "6m", "8m", "8m", "8m", "8m"])
        if (!ages) expect(times.every(time => time.startsWith("Unread · ")) && new Set(times).size === 4).toBe(true)
        await page.evaluate(`window.remoteStatus([], [])`)
        expect(await state(7)).toEqual(before)
        await page.evaluate(`window.advanceNoticeMinutes(1)`)
        expect(await state(7)).toEqual(before)
        expect(await page.evaluate(age)).toEqual(ages ? ["4m", "5m", "7m", "9m", "9m", "9m", "9m"] : times)
        await page.evaluate(`window.remoteStatus(['ses_new'], []); window.remoteStatus([], [])`)
        await idle(page)
        const added = await state(8)
        await reconnect(page, phone)
        expect(await state(8)).toEqual(added)
        await capture(page, `reconnect-${parent === sheet ? "sheet" : parent === inbox ? "inbox" : "bell"}-${theme}`)
        expect(await page.evaluate(reads)).toEqual([])
        await noDecision(page)
      } finally { await page.close() }
    }, caseLimit)
  }

  test("#70 keeps actionable read failures and Retry visible after a clean connection update", async () => {
    const page = await browser.openPage()
    try {
      await page.setMobileViewport(390, 844)
      await page.injectOnNewDocument(`localStorage.clear()`)
      await ready(page, `${origin}/remote.html?view=chat&sessionView=focus&paletteAcceptance=1#screen/70`)
      await until(page, readySession)
      await reconnect(page, true)
      const strip = '.phone__page > .notice-strip[role="status"]'
      const retry = named("Try again", strip)
      const ids = ["frm_fixture", "grq_fixture", "per_fixture"]
      expect(await page.evaluate(requestIDs(inbox))).toEqual(ids)
      await page.evaluate(`window.remoteAcceptance.read('session.list', 'failed'); window.remoteInvalidateSessions()`)
      await until(page, `window.providerAuthState().carouselStatus === 'error'`)
      await idle(page)
      expect(await page.evaluate(`${element(`${strip} .notice-strip__body`)}.innerText`)).toBe("Running Sessions: Synthetic acceptance read failed")
      expect(await page.evaluate(`[window.connectionUpdate.textContent, window.connectionControl.title, ${connected(true)}]`)).toEqual(["", "", true])
      const before = await page.evaluate(`window.requestLog.filter(item => item.operation === 'session.list').length`, decodeNumber)
      await page.evaluate(`window.remoteAcceptance.read('session.list', 'ready')`)
      await touch(page, retry)
      await until(page, `window.providerAuthState().carouselStatus === 'ready' && !${element(strip)}`)
      expect(await page.evaluate(`window.requestLog.filter(item => item.operation === 'session.list').length`, decodeNumber)).toBeGreaterThan(before)
      expect(await page.evaluate(selected)).toEqual(original)
      expect(await page.evaluate(requestIDs(inbox))).toEqual(ids)
      expect(await page.evaluate(reads)).toEqual([])
      await noDecision(page)
    } finally { await page.close() }
  }, caseLimit)

  for (const phone of [true, false]) test(`attributes a browser relay reconnect in the connection status without a machine-disconnected notice: ${phone ? "phone" : "desktop"}`, async () => {
    const page = await browser.openPage()
    try {
      if (phone) await page.setMobileViewport(390, 844)
      if (!phone) await page.setViewport(1440, 900)
      await page.injectOnNewDocument(`localStorage.clear()`)
      await ready(page, `${origin}/remote.html?view=chat&sessionView=focus`)
      await until(page, readySession)
      await reconnect(page, phone)
      expect(await page.evaluate(`(() => {
        const node = window.connectionControl, box = node.getBoundingClientRect()
        return !node.closest('[hidden],[inert],[aria-hidden=true]') && box.width > 0 && box.height > 0 &&
          node.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)) &&
          !window.connectionUpdate.closest('[hidden],[inert],[aria-hidden=true],[aria-live=off]') && window.connectionUpdate.checkVisibility({ visibilityProperty: true })
      })()`)).toBe(true)
      if (phone) await openPhoneBell(page, 3)
      if (!phone) await openCenter(page)
      const root = phone ? sheet : bell
      expect(await page.evaluate(requestIDs(root))).toEqual(["frm_fixture", "grq_fixture", "per_fixture"])
      expect(await page.evaluate(`${element(root)}.innerText`)).not.toContain("Machine offline")
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification--machine-offline').length`)).toBe(0)
      expect(await page.evaluate(reads)).toEqual([])
      await noDecision(page)
    } finally { await page.close() }
  }, caseLimit)

  test("renders a bounded panel in light and dark desktop and phone layouts with keyboard and item actions", async () => {
    for (const width of [390, 1440]) for (const theme of ["light", "dark"] as const) {
      const page = await open(width, theme)
      try {
        expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(0)
        expect(await page.evaluate(`document.querySelector('.yc-notification-center__trigger').getAttribute('aria-label')`)).toContain("2 unread")
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        const result = await page.evaluate(`(() => {
          const panel = document.querySelector('.yc-notification-panel'); const rect = panel.getBoundingClientRect();
          const item = panel.querySelector('.yc-notification');
          return { count: panel.querySelectorAll('.yc-notification').length, today: panel.textContent.includes('Today'), newLabel: panel.querySelector('.yc-notification-panel__new')?.textContent ?? '', unread: panel.querySelectorAll('.yc-notification__unread:not([aria-hidden="true"])').length, overflow: document.documentElement.scrollWidth > innerWidth, left: rect.left, right: rect.right, radius: getComputedStyle(panel).borderTopLeftRadius, motion: getComputedStyle(panel).animationName, theme: document.documentElement.dataset.theme, bodyWidth: item.querySelector('.yc-notification__open').getBoundingClientRect().width, tonesMatch: [...panel.querySelectorAll('.yc-notification')].every(row => getComputedStyle(row.querySelector('strong')).color === getComputedStyle(row.querySelector('.yc-notification__icon')).color) };
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, count: (decodeNumber)(record["count"]), today: (decodeBoolean)(record["today"]), newLabel: (decodeString)(record["newLabel"]), unread: (decodeNumber)(record["unread"]), overflow: (decodeBoolean)(record["overflow"]), left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), radius: (decodeString)(record["radius"]), motion: (decodeString)(record["motion"]), theme: (decodeString)(record["theme"]), bodyWidth: (decodeNumber)(record["bodyWidth"]), tonesMatch: (decodeBoolean)(record["tonesMatch"]) } })
        expect(result).toMatchObject({ count: 2, today: true, newLabel: "2 new", unread: 2, overflow: false, radius: "8px", theme, tonesMatch: true })
        expect(result.left).toBeGreaterThanOrEqual(0)
        expect(result.right).toBeLessThanOrEqual(width)
        expect(result.motion).not.toBe("none")
        expect(result.bodyWidth).toBeGreaterThan(140)
        await page.evaluate(`Promise.all([...document.querySelectorAll('.yc-notification-panel, .yc-notification')].flatMap(node => node.getAnimations()).map(animation => animation.finished))`)
        await capture(page, `${width}-${theme}`)
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').focus(); document.querySelector('.yc-notification__dismiss').click()`)
        expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(1)
        await page.evaluate(`document.querySelector('.yc-notification__open').click()`)
        expect(await page.evaluate(`window.remoteOpened()`)).toEqual(["ses_alpha"])
        expect(await page.evaluate(`document.querySelector('.yc-notification-center__trigger').getAttribute('aria-expanded') === 'false' && document.querySelector('.yc-notification-panel')?.inert === true`)).toBe(true)
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        await page.evaluate(`document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))`)
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel__empty strong')?.textContent ?? ''`)).toBe("You're all caught up")
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement === document.querySelector('.yc-notification-center__trigger') && document.querySelector('.yc-notification-panel')?.inert === true`)).toBe(true)
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
      } finally { await page.close() }
    }
  }, 30_000)

  test("opening the center keeps every notice until the Read all icon or a deliberate dismiss removes it", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await open(width, theme)
      try {
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        const opened = await page.evaluate(`(() => {
          const action = document.querySelector('.yc-notification-panel__action');
          return { rows: document.querySelectorAll('.yc-notification').length, badge: document.querySelector('.yc-notification-center__badge')?.textContent ?? '',
            actions: document.querySelectorAll('.yc-notification-panel__action').length, label: action?.getAttribute('aria-label') ?? '', icon: action?.querySelector('svg') !== null };
        })()`)
        expect(opened).toEqual({ rows: 2, badge: "2", actions: 1, label: "Read all", icon: true })
        await page.evaluate(`document.querySelector('.yc-notification-panel__action').click()`)
        expect(await page.evaluate(`({ rows: document.querySelectorAll('.yc-notification').length, badge: document.querySelector('.yc-notification-center__badge') !== null, empty: document.querySelector('.yc-notification-panel__empty strong')?.textContent ?? '' })`))
          .toEqual({ rows: 1, badge: false, empty: "" })
        expect(await page.evaluate(`document.querySelector('.yc-notification').dataset.read`)).toBe("true")
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').click()`)
        expect(await page.evaluate(`document.querySelector('.yc-notification-panel__empty strong')?.textContent ?? ''`)).toBe("You're all caught up")
      } finally { await page.close() }
    }
  }, 15_000)

  test("finished work, machine status, and relay-synced attention stay in the center without a popup; a guardrail block raised here pops one", async () => {
    const page = await open(390, "light", "empty")
    try {
      await page.evaluate(`window.remoteNotify('agent-completed', 'ses_alpha'); window.remoteNotify('machine-offline', 'ses_alpha'); window.remoteNotify('approval-requested', 'ses_beta', true, true)`)
      await Bun.sleep(300)
      expect(await page.evaluate(`({ toasts: document.querySelectorAll('.yc-toast').length, badge: document.querySelector('.yc-notification-center__badge')?.textContent ?? '' })`)).toEqual({ toasts: 0, badge: "3" })
      await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha')`)
      for (let attempt = 0; attempt < 30 && await page.evaluate(`document.querySelectorAll('.yc-toast').length`) !== 1; attempt += 1) await Bun.sleep(30)
      expect(await page.evaluate(`[...document.querySelectorAll('.yc-toast')].map(toast => toast.className.includes('yc-toast--approval-requested') ? 'attention' : 'other')`)).toEqual(["attention"])
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(4)
    } finally { await page.close() }
  }, 15_000)

  test("opening a live notice from its toast reads that notice rather than only closing the toast", async () => {
    const page = await open(390, "light", "empty")
    try {
      await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha')`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(1)
      await page.evaluate(`document.querySelector('.yc-toast__open').click()`)
      expect(await page.evaluate(`window.remoteOpened()`)).toEqual(["ses_alpha"])
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(0)
    } finally { await page.close() }
  }, 15_000)

  test("a relay sync error is announced on the bell and in the panel with a Retry action", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await open(width, theme, "seeded", "&sync=error")
      try {
        const bell = await page.evaluate(`({ label: document.querySelector('.yc-notification-center__trigger').getAttribute('aria-label'), badge: document.querySelector('.yc-notification-center__badge--error')?.textContent ?? '' })`)
        expect(bell).toEqual({ label: "Notifications, 2 unread, sync unavailable", badge: "!" })
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        const panel = await page.evaluate(`(() => {
          const error = document.querySelector('.yc-notification-panel__error');
          return { role: error?.getAttribute('role') ?? null, text: error?.querySelector('span')?.textContent ?? '', retry: error?.querySelector('button')?.textContent ?? '', overflow: document.documentElement.scrollWidth > innerWidth };
        })()`)
        expect(panel).toEqual({ role: "alert", text: "Some notifications could not be saved. Stored unread notifications remain available.", retry: "Retry", overflow: false })
      } finally { await page.close() }
    }
  }, 15_000)

  test("notification center enters and exits over frames, then releases its inert closing layer", async () => {
    for (const [width, height] of [[390, 844], [1440, 900]]) for (const theme of ["light", "dark"] as const) for (const reduce of [false, true]) {
      const page = await open(width!, theme)
      try {
        await page.setViewport(width!, height!)
        await page.setReducedMotion(reduce)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        const entering = await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => { const panel = document.querySelector('.yc-notification-panel'), style = getComputedStyle(panel); resolve({ duration: parseFloat(style.animationDuration) * 1000, opacity: Number(style.opacity), transform: style.transform }); })))`, (value: unknown) => { const record = decodeRecord(value); return { ...record, duration: (decodeNumber)(record["duration"]), opacity: (decodeNumber)(record["opacity"]), transform: (decodeString)(record["transform"]) } })
        if (reduce) expect(entering).toEqual({ duration: 0, opacity: 1, transform: "none" })
        else {
          expect(entering.duration).toBe(220)
          expect(entering.opacity).toBeGreaterThan(0)
          expect(entering.opacity).toBeLessThan(1)
          expect(entering.transform).not.toBe("none")
        }
        await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
        await page.evaluate(`document.querySelector('.yc-notification-panel__close').focus()`)
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement === document.querySelector('.yc-notification-center__trigger') && document.querySelector('.yc-notification-center__trigger').getAttribute('aria-expanded') === 'false'`)).toBe(true)
        const closing = await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => { const panel = document.querySelector('.yc-notification-panel'), style = panel && getComputedStyle(panel); resolve({ expanded: document.querySelector('.yc-notification-center__trigger').getAttribute('aria-expanded'), inert: panel?.inert ?? false, focused: document.activeElement === document.querySelector('.yc-notification-center__trigger'), duration: style ? parseFloat(style.animationDuration) * 1000 : 0, opacity: style ? Number(style.opacity) : 0, transform: style?.transform ?? 'none', tabbable: !!panel?.querySelector('button:not([tabindex="-1"])') && !panel.inert }); })))`, (value: unknown) => { const record = decodeRecord(value); return { ...record, expanded: (decodeString)(record["expanded"]), inert: (decodeBoolean)(record["inert"]), focused: (decodeBoolean)(record["focused"]), duration: (decodeNumber)(record["duration"]), opacity: (decodeNumber)(record["opacity"]), transform: (decodeString)(record["transform"]), tabbable: (decodeBoolean)(record["tabbable"]) } })
        expect(closing.expanded).toBe("false")
        expect(closing.focused).toBe(true)
        if (reduce) expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
        else {
          expect(closing.inert).toBe(true)
          expect(closing.tabbable).toBe(false)
          expect(closing.duration).toBe(220)
          expect(closing.opacity).toBeLessThan(1)
          expect(closing.transform).not.toBe("none")
          await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
          expect(await page.evaluate(`document.querySelector('.yc-notification-panel') === null`)).toBe(true)
        }
      } finally { await page.close() }
    }
  }, 30_000)

  test("a notification panel reopened during exit remains interactive", async () => {
    const page = await open(390, "light")
    try {
      await page.setReducedMotion(false)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click(); document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelector('.yc-notification-center__trigger').getAttribute('aria-expanded') === 'true' && document.querySelector('.yc-notification-panel')?.inert === false`)).toBe(true)
      await Bun.sleep(260)
      expect(await page.evaluate(`document.querySelector('.yc-notification-panel') !== null && document.querySelector('.yc-notification-panel')?.inert === false`)).toBe(true)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click(); document.querySelector('.yc-notification-center__trigger').click()`)
      await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelector('.yc-notification-panel')?.inert === true`)).toBe(true)
      await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('.yc-notification-panel')?.inert === true`)).toBe(true)
    } finally { await page.close() }
  })

  test("shows only new live notices as bounded polite toasts, pauses progress, and keeps center history on dismiss", async () => {
    const page = await open(390, "dark", "empty")
    try {
      await page.evaluate(`window.remoteNotify('approval-requested', 'ses_alpha')`)
      for (let attempt = 0; attempt < 30 && await page.evaluate(`document.querySelectorAll('.yc-toast').length`) !== 1; attempt += 1) await Bun.sleep(30)
      expect(await page.evaluate(`document.querySelector('.yc-toasts').getAttribute('role')`)).toBe("status")
      expect(await page.evaluate(`document.querySelector('.yc-toast').getBoundingClientRect().top >= document.querySelector('header').getBoundingClientRect().bottom`)).toBe(true)
      await page.evaluate(`document.querySelector('.yc-toast').dispatchEvent(new MouseEvent('mouseenter'))`)
      expect(await page.evaluate(`document.querySelector('.yc-toast').classList.contains('yc-toast--paused')`)).toBe(true)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.yc-toast__progress')).animationPlayState`)).toBe("paused")
      await page.evaluate(`document.querySelector('.yc-toast').dispatchEvent(new MouseEvent('mouseleave'))`)
      await page.evaluate(`document.querySelector('.yc-toast__open').focus()`)
      expect(await page.evaluate(`document.querySelector('.yc-toast').classList.contains('yc-toast--paused')`)).toBe(true)
      await Bun.sleep(260)
      await capture(page, "toast-390-dark")
      await page.evaluate(`document.querySelector('.yc-toast__open').click()`)
      await Bun.sleep(260)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(0)
      expect(await page.evaluate(`window.remoteOpened()`)).toEqual(["ses_alpha"])
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(0)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click(); ['ses_alpha','ses_beta','ses_alpha','ses_beta'].forEach(id => window.remoteNotify('approval-requested', id))`)
      for (let attempt = 0; attempt < 30 && await page.evaluate(`document.querySelectorAll('.yc-toast').length`) !== 3; attempt += 1) await Bun.sleep(30)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(3)
      await page.evaluate(`document.querySelector('.yc-toast__close').click()`)
      await Bun.sleep(260)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(2)
      expect(await page.evaluate(`document.documentElement.scrollWidth - innerWidth`)).toBeLessThanOrEqual(0)
      await Bun.sleep(6_300)
      expect(await page.evaluate(`document.querySelectorAll('.yc-toast').length`)).toBe(0)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      expect(await page.evaluate(`document.querySelectorAll('.yc-notification').length`)).toBe(4)
    } finally { await page.close() }
  }, 15_000)

  test("exposes a 44px dismiss target without hover on a coarse pointer", async () => {
    const page = await open(390, "light")
    try {
      await page.setCoarsePointer(true)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      await page.evaluate(`Promise.all([...document.querySelector('.yc-notification-panel').getAnimations()].map(animation => animation.finished))`)
      const result = await page.evaluate(`(() => { const button = document.querySelector('.yc-notification__dismiss'); const style = getComputedStyle(button); return { size: button.getBoundingClientRect().width, visible: style.opacity === '1', overflow: document.documentElement.scrollWidth > innerWidth }; })()`)
      expect(result).toEqual({ size: 44, visible: true, overflow: false })
    } finally { await page.close() }
  })

  for (const mode of ["center", "desktop", "phone"]) {
    test(`re-registers this device's push subscription with the relay when the workspace loads: ${mode}`, async () => {
      const page = await browser.openPage()
      try {
        await page.injectOnNewDocument(`(() => {
          localStorage.clear()
          window.pushRequests = []
          window.subscriptions = []
          window.permissionRequests = 0
          Object.defineProperty(Notification, 'permission', { configurable: true, get: () => 'granted' })
          Notification.requestPermission = async () => { window.permissionRequests++; return Notification.permission }
          const key = new Uint8Array(65); key[0] = 4
          const subscription = { endpoint: 'https://fcm.googleapis.com/send/existing', options: { applicationServerKey: key.buffer },
            getKey: name => new Uint8Array(name === 'p256dh' ? 65 : 16).buffer, unsubscribe: async () => { window.subscriptions.push('unsubscribe'); return true } }
          const registration = { pushManager: {
            getSubscription: async () => { window.subscriptions.push('get'); return subscription },
            subscribe: async () => { window.subscriptions.push('subscribe'); return subscription },
          } }
          Object.defineProperty(ServiceWorkerContainer.prototype, 'ready', { configurable: true, get: () => Promise.resolve(registration) })
          const network = window.fetch.bind(window)
          window.fetch = async (input, init) => {
            const url = new URL(typeof input === 'string' ? input : input.url, location.href)
            if (!url.pathname.startsWith('/api/push/')) return network(input, init)
            window.pushRequests.push([init.method, url.pathname + url.search, init.credentials, new Headers(init.headers).get('content-type'), init.body ? JSON.parse(init.body) : null])
            if (url.pathname === '/api/push/key' && init.method === 'GET') return Response.json({ publicKey: 'BA' + 'A'.repeat(85) })
            if (url.pathname === '/api/push/subscriptions' && init.method === 'POST') return Response.json({ subscribed: true })
            throw new Error('Unexpected push request')
          }
        })()`)
        if (mode === "phone") await page.setMobileViewport(390, 844)
        if (mode !== "phone") await page.setViewport(1440, 844)
        if (mode === "center") await page.navigate(`${origin}/notifications-fixture.html?theme=dark`)
        if (mode !== "center") {
          await ready(page, `${origin}/remote.html?view=chat&theme=dark&sessionView=focus`)
          await until(page, readySession)
        }
        await until(page, `window.pushRequests.some(request => request[0] === 'POST')`)
        if (mode === "phone") await openPhoneBell(page, 3)
        if (mode !== "phone") await openCenter(page)
        expect(await page.evaluate(`window.pushRequests`)).toEqual([
          ["GET", "/api/push/key", "same-origin", null, null],
          ["POST", "/api/push/subscriptions", "same-origin", "application/json", {
            endpoint: "https://fcm.googleapis.com/send/existing", keys: { p256dh: "A".repeat(87), auth: "A".repeat(22) },
            categories: { "agent-completed": true, "approval-requested": true, "machine-offline": true, "quota-pace": true },
          }],
        ])
        expect(await page.evaluate(`window.subscriptions`)).toEqual(["get"])
        expect(await page.evaluate(`window.permissionRequests`)).toBe(0)
      } finally { await page.close() }
    }, caseLimit)
  }

  test("offers System alerts in the panel while permission is undecided, requests it on click, then confirms and stops offering", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await browser.openPage()
      try {
        await page.injectOnNewDocument(`(() => {
          window.__pushCalls = []; window.__permissionRequests = 0;
          let permission = 'default';
          Object.defineProperty(Notification, 'permission', { configurable: true, get: () => permission });
          Notification.requestPermission = async () => { window.__permissionRequests += 1; permission = 'granted'; return permission; };
          const key = new Uint8Array(65); key[0] = 4;
          let subscription = null;
          const created = { endpoint: 'https://fcm.googleapis.com/send/new', options: { applicationServerKey: key.buffer },
            getKey: (name) => new Uint8Array(name === 'p256dh' ? 65 : 16).buffer, unsubscribe: async () => true };
          const registration = { pushManager: { getSubscription: async () => subscription, subscribe: async () => (subscription = created) } };
          Object.defineProperty(ServiceWorkerContainer.prototype, 'ready', { configurable: true, get: () => Promise.resolve(registration) });
          const network = window.fetch.bind(window);
          window.fetch = async (input, init) => {
            const url = new URL(typeof input === 'string' ? input : input.url, location.href);
            if (url.pathname === '/api/push/key') return Response.json({ publicKey: 'BA' + 'A'.repeat(85) });
            if (url.pathname === '/api/push/subscriptions') {
              window.__pushCalls.push({ method: init && init.method, body: init && init.body ? JSON.parse(init.body) : undefined });
              return Response.json({ subscribed: true });
            }
            return network(input, init);
          };
        })()`)
        await page.setViewport(width, 844)
        await page.navigate(`http://127.0.0.1:${port}/verify/notifications-fixture.html?theme=${theme}`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-center__trigger') !== null`); attempt += 1) await Bun.sleep(50)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-panel__alerts button') !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`(() => {
          const strip = document.querySelector('.yc-notification-panel__alerts'); const panel = document.querySelector('.yc-notification-panel');
          return { text: strip.querySelector('[role=status]').textContent, button: strip.querySelector('button').textContent, live: strip.querySelector('[role=status]').getAttribute('aria-live'),
            requests: window.__permissionRequests, fits: strip.scrollWidth <= panel.clientWidth && strip.getBoundingClientRect().right <= panel.getBoundingClientRect().right + 1 }
        })()`)).toEqual({ text: "System alerts are off. Turn them on to hear about finished work and approvals when YCoding is closed.", button: "Turn on System alerts", live: "polite", requests: 0, fits: true })
        await page.evaluate(`document.querySelector('.yc-notification-panel__alerts button').click()`)
        for (let attempt = 0; attempt < 60 && await page.evaluate(`document.querySelector('.yc-notification-panel__alerts button') !== null`, decodeBoolean); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`({ text: document.querySelector('.yc-notification-panel__alerts [role=status]').textContent, requests: window.__permissionRequests, calls: window.__pushCalls.length, endpoint: window.__pushCalls[0].body.endpoint })`))
          .toEqual({ text: "System alerts are on for this device.", requests: 1, calls: 1, endpoint: "https://fcm.googleapis.com/send/new" })
      } finally { await page.close() }
    }
  }, 15_000)

  test("a blocked panel recovers on return without a second permission prompt or registration", async () => {
    const page = await browser.openPage()
    try {
      await page.injectOnNewDocument(`(() => {
        window.permission = 'denied'; window.prompts = 0; window.alertRequests = []
        Object.defineProperty(Notification, 'permission', { configurable: true, get: () => window.permission })
        Notification.requestPermission = async () => { window.prompts++; return window.permission }
        const registration = { pushManager: { getSubscription: async () => null } }
        Object.defineProperty(ServiceWorkerContainer.prototype, 'ready', { configurable: true, get: () => Promise.resolve(registration) })
        const network = window.fetch.bind(window)
        window.fetch = async (input, init) => {
          const url = new URL(typeof input === 'string' ? input : input.url, location.href)
          if (!url.pathname.startsWith('/api/push/')) return network(input, init)
          window.alertRequests.push([init?.method ?? 'GET',url.pathname])
          if (url.pathname === '/api/push/key' && !url.search) return Response.json({ publicKey: 'BA' + 'A'.repeat(85) })
          throw new Error('Unexpected registration')
        }
      })()`)
      await page.setViewport(1440, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/notifications-fixture.html?theme=light`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-center__trigger') !== null`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-panel__alerts') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`({ text: document.querySelector('.yc-notification-panel__alerts').textContent, buttons: document.querySelectorAll('.yc-notification-panel__alerts button').length })`))
        .toEqual({ text: "System alerts are blocked. Allow notifications for this site in your browser settings.", buttons: 0 })
      await page.evaluate(`window.permission = 'granted'; window.dispatchEvent(new Event('focus')); window.dispatchEvent(new Event('focus'))`)
      for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('.yc-notification-panel__alerts button') !== null`); attempt++) await Bun.sleep(50)
      expect(await page.evaluate(`({ action: document.querySelector('.yc-notification-panel__alerts button')?.textContent, requests: window.alertRequests, prompts: window.prompts })`))
        .toEqual({ action: "Re-enable", requests: [["GET", "/api/push/key"]], prompts: 0 })
    } finally { await page.close() }
  })

  test("aligns notification rows with the panel heading and its trailing actions", async () => {
    for (const width of [390, 1440]) {
      const page = await open(width, "dark")
      try {
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        await page.evaluate(`Promise.all([...document.querySelectorAll('.yc-notification-panel, .yc-notification')].flatMap(node => node.getAnimations()).map(animation => animation.finished))`)
        const measure = `(() => {
          const panel = document.querySelector('.yc-notification-panel');
          const head = panel.querySelector('.yc-notification-panel__head');
          const headStyle = getComputedStyle(head);
          const contentLeft = head.getBoundingClientRect().left + parseFloat(headStyle.paddingLeft);
          const contentRight = head.getBoundingClientRect().right - parseFloat(headStyle.paddingRight);
          const label = panel.querySelector('.yc-notification-group h3');
          const labelLeft = label.getBoundingClientRect().left + parseFloat(getComputedStyle(label).paddingLeft);
          const scroll = panel.querySelector('.yc-notification-panel__scroll').getBoundingClientRect();
          const rows = [...panel.querySelectorAll('.yc-notification')].map(row => ({
            rowLeft: row.getBoundingClientRect().left, rowRight: row.getBoundingClientRect().right,
            icon: row.querySelector('.yc-notification__icon').getBoundingClientRect().left,
            time: row.querySelector('time').getBoundingClientRect().right,
          }));
          const dismiss = panel.querySelector('.yc-notification__dismiss');
          return { contentLeft, contentRight, labelLeft, scrollLeft: scroll.left, scrollRight: scroll.right, rows,
            dismissRight: dismiss.getBoundingClientRect().right, dismissVisible: getComputedStyle(dismiss).opacity === '1',
            timeVisible: getComputedStyle(panel.querySelector('.yc-notification time')).visibility === 'visible' };
        })()`
        const resting = await page.evaluate(measure, (value: unknown) => { const record = decodeRecord(value); return { ...record, contentLeft: (decodeNumber)(record["contentLeft"]), contentRight: (decodeNumber)(record["contentRight"]), labelLeft: (decodeNumber)(record["labelLeft"]), scrollLeft: (decodeNumber)(record["scrollLeft"]), scrollRight: (decodeNumber)(record["scrollRight"]), rows: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, rowLeft: (decodeNumber)(record["rowLeft"]), rowRight: (decodeNumber)(record["rowRight"]), icon: (decodeNumber)(record["icon"]), time: (decodeNumber)(record["time"]) } }))(record["rows"]), timeVisible: (decodeBoolean)(record["timeVisible"]) } })
        expect(resting.rows.length, `${width}`).toBe(2)
        expect(Math.abs(resting.labelLeft - resting.contentLeft), `${width} label`).toBeLessThanOrEqual(1)
        for (const row of resting.rows) {
          expect(Math.abs(row.icon - resting.contentLeft), `${width} icon`).toBeLessThanOrEqual(1)
          expect(Math.abs(row.time - resting.contentRight), `${width} time`).toBeLessThanOrEqual(1)
          expect(Math.abs(row.rowLeft - resting.scrollLeft), `${width} divider start`).toBeLessThanOrEqual(1)
          expect(Math.abs(row.rowRight - resting.scrollRight), `${width} divider end`).toBeLessThanOrEqual(1)
        }
        expect(resting.timeVisible).toBe(true)
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').focus()`)
        const focused = await page.evaluate(measure, (value: unknown) => { const record = decodeRecord(value); return { ...record, contentRight: (decodeNumber)(record["contentRight"]), dismissRight: (decodeNumber)(record["dismissRight"]), dismissVisible: (decodeBoolean)(record["dismissVisible"]), timeVisible: (decodeBoolean)(record["timeVisible"]) } })
        expect(focused.dismissVisible, `${width} dismiss`).toBe(true)
        expect(focused.timeVisible, `${width} time hidden behind dismiss`).toBe(false)
        expect(Math.abs(focused.dismissRight - focused.contentRight), `${width} dismiss edge`).toBeLessThanOrEqual(1)
      } finally { await page.close() }
    }
  }, 30_000)

  test("a live quota row reuses the center row without a toast, opens Usage for its machine, and leaves on dismiss", async () => {
    for (const [width, theme] of [[390, "light"], [1440, "dark"]] as const) {
      const page = await open(width, theme, "empty")
      try {
        await page.evaluate(`window.remoteNotifyQuota('will-run-out', 'dev_laptop'); window.remoteNotifyQuota('almost-out', 'dev_studio')`)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => resolve(true)))`)
        expect(await page.evaluate(`document.querySelector('.yc-toast') !== null`)).toBe(false)
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`[...document.querySelectorAll('.yc-notification--quota-pace')].map(row => ({
          label: row.querySelector('.yc-notification__open strong').textContent, body: row.querySelector('.yc-notification__open span').textContent,
          enabled: !row.querySelector('.yc-notification__open').disabled, time: row.querySelector('time').textContent }))`)).toEqual([
          { label: "Quota pace", body: "A provider quota is almost out. Open Usage to review.", enabled: true, time: "now" },
          { label: "Quota pace", body: "A provider quota will run out before it resets. Open Usage to review.", enabled: true, time: "now" },
        ])
        await page.evaluate(`document.querySelectorAll('.yc-notification--quota-pace .yc-notification__open')[1].click()`)
        expect(await page.evaluate(`({ usage: window.remoteOpenedUsage(), sessions: window.remoteOpened() })`)).toEqual({ usage: ["dev_laptop"], sessions: [] })
        await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
        expect(await page.evaluate(`document.querySelectorAll('.yc-notification--quota-pace').length`)).toBe(1)
        await page.evaluate(`document.querySelector('.yc-notification__dismiss').click()`)
        expect(await page.evaluate(`({ rows: document.querySelectorAll('.yc-notification').length, usage: window.remoteOpenedUsage() })`)).toEqual({ rows: 0, usage: ["dev_laptop"] })
      } finally { await page.close() }
    }
  }, 30_000)
})

test("an open group keeps its focused notice while counts, title and membership change", async () => {
  const page = await open(390, "light", "empty")
  try {
    const result = await page.evaluate(`(() => {
      const add = () => remoteNotify('approval-requested', 'ses_alpha', false, true)
      add(); add()
      document.querySelector('.yc-notification-center__trigger').click()
      const group = document.querySelector('[data-session-group="ses_alpha"]')
      const row = group.querySelector('.yc-notification__open')
      row.focus()
      add()
      remoteResolveTitle('ses_alpha', 'Release')
      const title = group.querySelector('.yc-notification-session-head span').textContent
      const retained = document.activeElement === row
      const count = group.querySelectorAll('.yc-notification').length
      row.click()
      return {title, retained, count, opened: remoteOpened()}
    })()`)
    expect(result).toEqual({ title: "Release", retained: true, count: 3, opened: ["ses_alpha"] })
  } finally { await page.close() }
}, 30_000)

test("opening one of two grouped approval alerts keeps both listed, one read, until it is dismissed", async () => {
  const page = await open(1440, "light", "empty")
  try {
    const rows = `[...document.querySelectorAll('.yc-notification')].map(row => row.dataset.read).sort().join()`
    const badge = `document.querySelector('.yc-notification-center__badge')?.textContent ?? ''`
    const openPanel = `document.querySelector('.yc-notification-center__trigger').click()`
    await page.evaluate(`remoteNotify('approval-requested', 'ses_alpha', true, true); remoteNotify('approval-requested', 'ses_alpha', true, true); ${openPanel}`)
    await page.evaluate(`document.querySelector('.yc-notification__open').click()`)
    await page.evaluate(openPanel)
    expect(await page.evaluate(rows)).toBe("false,true")
    expect(await page.evaluate(badge)).toBe("1")
    await page.evaluate(`document.querySelector('.yc-notification[data-read="true"] .yc-notification__dismiss').click()`)
    expect(await page.evaluate(rows)).toBe("false")
    await page.evaluate(`document.querySelector('.yc-notification-panel__action[aria-label="Read all"]').click()`)
    expect(await page.evaluate(rows)).toBe("true")
    expect(await page.evaluate(badge)).toBe("")
  } finally { await page.close() }
}, 30_000)

test("a relay approval alert is marked Resolved once its Session no longer waits for an answer", async () => {
  const page = await open(1440, "light", "empty")
  try {
    const state = `(() => { const row = document.querySelector('.yc-notification'); return [row.dataset.resolved ?? 'open', row.querySelector('.yc-notification__status')?.textContent ?? ''].join() })()`
    await page.evaluate(`remoteNotify('approval-requested', 'ses_alpha', true, true); document.querySelector('.yc-notification-center__trigger').click()`)
    expect(await page.evaluate(state)).toBe("open,")
    await page.evaluate(`remoteWaiting(['ses_alpha'])`)
    expect(await page.evaluate(state)).toBe("open,")
    await page.evaluate(`remoteWaiting([])`)
    expect(await page.evaluate(state)).toBe("true,Resolved")
  } finally { await page.close() }
}, 30_000)
