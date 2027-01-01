import { afterAll, beforeAll, expect, test } from "bun:test"
import { caseLimit, decodeArray, decodeString, launchBrowser, serving, settled, type Page } from "./cdp"
import { element, idle, named, point, ready, screen, tap } from "./phone-connected-actions"

const port = 4329
const fixture = `http://127.0.0.1:${port}/verify/remote.html`
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore",
  })
  await serving(fixture)
  browser = await launchBrowser(browserPath, 1440, 900)
  const warm = await browser.openPage()
  try {
    await ready(warm, `${fixture}?view=chat&machines=distinct`)
    await wait(warm, `!!${element(".top-bar__title")} && window.providerAuthState()?.view?.id === 'ses_fixture'`)
  } finally { await warm.close() }
}, caseLimit)

afterAll(async () => {
  try { await browser?.close() } finally {
    server?.kill()
    if (server) await server.exited
  }
}, 30_000)

const diagnostic = `(() => {
  const state = window.providerAuthState?.()
  return { path: location.pathname, mounted: !!state, screen: ${screen}, device: state?.activeDeviceID, session: state?.activeSessionID,
    view: state?.view?.id, status: state?.view?.status, transport: state?.transport?.kind, connection: state?.connection?.kind,
    statuses: window.remoteMachineStatuses?.slice(-4), requests: window.remoteDeviceRequests?.slice(-12).map(item => item.operation) }
})()`

async function wait(page: Page, expression: string) {
  await settled(() => page.evaluate(expression), async () => `Landing did not settle: ${expression}; ${JSON.stringify(await page.evaluate(diagnostic))}`)
}

test("a landing diagnostic can report an unmounted fixture before account or transport setup", async () => {
  const page = await browser.openPage()
  try {
    expect(await page.evaluate(diagnostic)).toEqual({ path: "blank", mounted: false })
  } finally { await page.close() }
}, caseLimit)

const landing = { type: "ycoding:open-session", sessionID: "ses_laptop", deviceID: "dev_laptop", noticeID: "ntc_7" }
const usageLanding = { type: "ycoding:open-usage", deviceID: "dev_laptop" }
const noticeReads = `window.requestLog.filter(item => item.operation === 'notice.read' || item.operation === 'notice.readAll').map(item => [item.operation, item.input?.ids])`
const transport = `(() => { const state = window.providerAuthState(); return { device: state.activeDeviceID, transport: state.transport.kind } })()`
const studio = { device: "dev_studio", transport: "open" }
const route = `(() => {
  const params = new URLSearchParams(location.search)
  return [location.pathname, params.get('device_id'), params.get('session_id')]
})()`

async function activate(page: Page, message: typeof landing | typeof usageLanding) {
  expect(await page.evaluate(`!!navigator.serviceWorker`)).toBe(true)
  await page.evaluate(`navigator.serviceWorker.dispatchEvent(new MessageEvent('message', { data: ${JSON.stringify(message)} }))`)
}

async function noSessionOpenOrRead(page: Page) {
  expect(await page.evaluate(`window.remoteDeviceRequests.filter(item => ['session.snapshot', 'event.subscribe', 'notice.read', 'notice.readAll'].includes(item.operation))`)).toEqual([])
  expect(await page.evaluate(noticeReads)).toEqual([])
}

async function expectLaptop(page: Page) {
  await idle(page)
  const events = await page.evaluate(`window.remoteMachineStatuses.filter(item => item.deviceID === 'dev_laptop').map(item => item.kind)`, decodeArray(decodeString))
  expect(events.slice(0, 2)).toEqual(["connecting", "open"])
  expect(await page.evaluate(transport)).toEqual({ device: "dev_laptop", transport: "open" })
  expect(await page.evaluate(`window.providerAuthState().notice`)).toBeUndefined()
  const text = await page.evaluate(`document.body.innerText`)
  expect(text).not.toContain("Session not found")
  expect(text).not.toContain("unavailable to this account")
  expect(text).not.toContain("is offline")
}

for (const phone of [false, true]) {
  const title = phone ? ".phone__header .phone__heading strong" : ".top-bar:not([inert]) .top-bar__title"
  const reader = phone ? ".phone-transcript" : ".remote-conversation-view:not([inert])"
  const usage = phone ? '.phone[data-phone-screen="usage"] [aria-label="Usage over time"]' : ".route-panel:not([inert]) .usage-page"
  const error = phone ? '.phone__page .phone-notice[role="alert"]' : '.route-panel:not([inert]) [role="alert"]'
  const scenario = (name: string, exercise: (page: Page) => Promise<void>, query = "view=chat", cold = false) => {
    test(phone ? `phone: ${name}` : name, async () => {
      const page = await browser.openPage()
      try {
        if (phone) await page.setMobileViewport(390, 844)
        await page.injectOnNewDocument(`localStorage.clear()`)
        await page.navigate(`${fixture}?machines=distinct&${query}`)
        if (!cold) {
          await wait(page, `${element(title)}?.textContent.includes('Stream remote output safely') && window.providerAuthState()?.view?.id === 'ses_fixture'`)
          await idle(page)
          expect(await page.evaluate(transport)).toEqual(studio)
          await page.evaluate(`window.remoteDeviceRequests.length = 0`)
        }
        await exercise(page)
        expect(await page.evaluate(`[!!document.querySelector('.phone'), !!document.querySelector('.top-bar')]`)).toEqual([phone, !phone])
        expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
      } finally { await page.close() }
    }, caseLimit)
  }

  const expectLanded = async (page: Page) => {
    await wait(page, `${element(title)}?.textContent.includes('Laptop release check')`)
    await wait(page, `${element(reader)}?.innerText.includes('The laptop release build passed.')`)
    await wait(page, `window.remoteDeviceRequests.some(item => item.operation === 'notice.read')`)
    await expectLaptop(page)
    expect(await page.evaluate(`[window.providerAuthState().activeSessionID, window.providerAuthState().view?.id]`)).toEqual(["ses_laptop", "ses_laptop"])
    expect(await page.evaluate(route)).toEqual(["/remote/session", "dev_laptop", "ses_laptop"])
    expect(await page.evaluate(`window.remoteDeviceRequests.filter(item => item.operation === 'event.subscribe').map(item => [item.deviceID, item.sessionID, item.sent])`))
      .toEqual([["dev_laptop", "ses_laptop", true]])
    expect(await page.evaluate(`window.remoteDeviceRequests.filter(item => item.sessionID === 'ses_laptop' && item.deviceID !== 'dev_laptop')`)).toEqual([])
    expect(await page.evaluate(`window.remoteDeviceRequests.filter(item => item.operation === 'notice.read').map(item => [item.deviceID, item.sent])`))
      .toEqual([["dev_laptop", true]])
    expect(await page.evaluate(noticeReads)).toEqual([["notice.read", ["ntc_7"]]])
  }

  const expectUsageLanded = async (page: Page) => {
    await wait(page, `!!${element(usage)} && window.providerAuthState()?.transport?.kind === 'open'`)
    await expectLaptop(page)
    expect(await page.evaluate(route)).toEqual(["/remote/usage", "dev_laptop", null])
    await noSessionOpenOrRead(page)
  }

  const expectUnavailable = async (page: Page, copy: string) => {
    await wait(page, `${element(error)}?.textContent.includes(${JSON.stringify(copy)})`)
    await idle(page)
    expect(await page.evaluate(transport)).toEqual(studio)
    expect(await page.evaluate(`window.remoteMachineStatuses.map(item => item.deviceID).filter(id => id !== 'dev_studio')`)).toEqual([])
    expect(await page.evaluate(`[!!${element(reader)}, !!${element(usage)}]`)).toEqual([false, false])
    await noSessionOpenOrRead(page)
  }

  scenario("a service-worker message in an open window on another machine lands on the notified machine's Session", async page => {
    await activate(page, landing)
    await expectLanded(page)
  })

  scenario("a service-worker usage message in an open window lands on the notified machine's Usage without a Session lookup", async page => {
    await activate(page, usageLanding)
    await expectUsageLanded(page)
  })

  scenario("opening the active Session alert twice reads that notice once without reconnecting or reopening history", async page => {
    await page.evaluate(`window.remoteStatus([], ['ses_fixture'])`)
    await wait(page, `window.providerAuthState().notifications.some(item => item.id === 'ntc_1' && item.sessionID === 'ses_fixture')`)
    const message = { ...landing, deviceID: "dev_studio", sessionID: "ses_fixture", noticeID: "ntc_1" }
    for (let attempt = 0; attempt < 2; attempt++) {
      await activate(page, message)
      await wait(page, `window.remoteDeviceRequests.some(item => item.operation === 'notice.read') && window.providerAuthState().notifications.every(item => item.id !== 'ntc_1')`)
      await idle(page)
      expect(await page.evaluate(route)).toEqual(["/remote/session", "dev_studio", "ses_fixture"])
      expect(await page.evaluate(transport)).toEqual(studio)
      expect(await page.evaluate(`${element(title)}.innerText`)).toContain("Stream remote output safely")
      expect(await page.evaluate(`!!${element(reader)} && ${element(reader)}.innerText.trim().length > 0`)).toBe(true)
      expect(await page.evaluate(`window.remoteMachineStatuses.map(item => [item.deviceID, item.kind])`)).toEqual([["dev_studio", "connecting"], ["dev_studio", "open"]])
      expect(await page.evaluate(`window.remoteDeviceRequests.filter(item => ['session.snapshot', 'event.subscribe', 'notice.read', 'notice.readAll'].includes(item.operation))`))
        .toEqual([{ deviceID: "dev_studio", operation: "notice.read", sent: true }])
      expect(await page.evaluate(noticeReads)).toEqual([["notice.read", ["ntc_1"]]])
    }
  })

  scenario("a service-worker Usage message for the active machine does not reconnect, open a Session, or read a notice", async page => {
    await activate(page, { ...usageLanding, deviceID: "dev_studio" })
    await wait(page, `!!${element(usage)}`)
    await idle(page)
    expect(await page.evaluate(route)).toEqual(["/remote/usage", "dev_studio", null])
    expect(await page.evaluate(transport)).toEqual(studio)
    expect(await page.evaluate(`window.remoteMachineStatuses.map(item => [item.deviceID, item.kind])`)).toEqual([["dev_studio", "connecting"], ["dev_studio", "open"]])
    await noSessionOpenOrRead(page)
  })

  for (const laptop of ["offline", "unlisted"]) {
    const online = async (page: Page) => {
      expect(await page.evaluate(`window.providerAuthState().devices.find(item => item.id === 'dev_laptop')?.online ?? 'unlisted'`)).toBe(laptop === "offline" ? false : "unlisted")
      await page.evaluate(`window.remoteBringLaptopOnline()`)
    }
    scenario(`a service-worker message lands on a machine the window's account read listed ${laptop} but is online now`, async page => {
      await online(page)
      await activate(page, landing)
      await expectLanded(page)
    }, `view=chat&laptop=${laptop}`)
    scenario(`a usage message lands on a machine the window's account read listed ${laptop} but is online now`, async page => {
      await online(page)
      await activate(page, usageLanding)
      await expectUsageLanded(page)
    }, `view=chat&laptop=${laptop}`)
  }

  scenario("a cold notification URL opened while another machine is remembered lands on the notified machine's Session", expectLanded,
    "view=chat&session_id=ses_laptop&device_id=dev_laptop&notice_id=ntc_7", true)
  scenario("a cold Usage URL opened while another machine is remembered lands on the notified machine's Usage", expectUsageLanded,
    "view=usage&noSelection=1&device_id=dev_laptop", true)

  scenario("a failed account refresh settles the notification landing without switching machines", async page => {
    await page.evaluate(`window.remoteBringLaptopOnline()`)
    await activate(page, landing)
    await expectUnavailable(page, "is offline")
    expect(await page.evaluate(`document.body.innerText`)).toContain("Synthetic account refresh failed")
  }, "view=chat&laptop=offline&accountRefresh=failed")

  for (const [deviceID, copy] of [["dev_unknown", "unavailable to this account"], ["dev_retired", "unavailable to this account"], ["dev_asleep", "is offline"]] as const) {
    scenario(`a notification for ${deviceID} reports its machine unavailable and keeps the selected machine`, async page => {
      await activate(page, { ...landing, deviceID })
      await expectUnavailable(page, copy)
      expect(await page.evaluate(route)).toEqual(["/remote/session", deviceID, "ses_laptop"])
    })
    scenario(`a quota alert for ${deviceID} reports its machine unavailable on Usage and keeps the selected machine`, async page => {
      await activate(page, { ...usageLanding, deviceID })
      await expectUnavailable(page, copy)
      expect(await page.evaluate(route)).toEqual(["/remote/usage", deviceID, null])
    })
  }

  for (const [target, message, check] of [["Session", landing, expectLanded], ["Usage", usageLanding, expectUsageLanded]] as const) {
    scenario(`the same ${target} alert activated again lands once its machine, offline at the first attempt, is online in the account`, async page => {
      await activate(page, message)
      await expectUnavailable(page, "is offline")
      await page.evaluate(`window.remoteBringLaptopOnline()`)
      await activate(page, message)
      await check(page)
    }, "view=chat&laptop=offline")
  }

  scenario("a live quota row opens its machine's Usage and settles without a Session notice read", async page => {
    await page.evaluate(`window.remoteQuotaNotice({ type: 'notice.quota', providerID: 'prov_a', windowID: 'weekly', milestone: 'will-run-out', resetAt: Date.now() + 3600000, at: Date.now() })`)
    const quota = `window.providerAuthState().notifications.filter(item => item.category === 'quota-pace')`
    await wait(page, `${quota}.some(item => item.deviceID === 'dev_studio')`)
    if (phone) {
      await tap(page, named("Run details", ".phone__header"))
      await idle(page)
      await tap(page, named("Notifications", 'dialog[open][aria-label="Run details"]'))
    }
    if (!phone) await page.evaluate(`document.querySelector('.yc-notification-center__trigger').click()`)
    const copy = "A provider quota will run out before it resets. Open Usage to review."
    const item = phone ? `Array.from(document.querySelectorAll('dialog[open] .pd-inbox')).find(row => row.innerText.includes('Quota pace'))` : element(".yc-notification--quota-pace")
    const action = `${item}?.querySelector('${phone ? "button.phone-row" : ".yc-notification__open"}')`
    await wait(page, `${action}?.disabled === false`)
    await idle(page)
    expect(await page.evaluate(`${phone ? item : action}.innerText`)).toContain(copy)
    if (phone) {
      await tap(page, action)
      await wait(page, `${screen} === 'quota' && !!document.querySelector('.pd-chart[aria-label="Provider quotas"]')`)
    }
    if (!phone) {
      const target = await point(page, action)
      await page.mouse("mousePressed", target.x, target.y)
      await page.mouse("mouseReleased", target.x, target.y)
      await wait(page, `location.pathname === '/remote/usage' && !!${element(usage)}`)
      expect(await page.evaluate(route)).toEqual(["/remote/usage", "dev_studio", null])
    }
    await idle(page)
    expect(await page.evaluate(transport)).toEqual(studio)
    expect(await page.evaluate(`${quota}.length`)).toBe(0)
    expect(await page.evaluate(`new URL(location.href).searchParams.get('device_id')`)).toBe("dev_studio")
    await noSessionOpenOrRead(page)
  })
}
