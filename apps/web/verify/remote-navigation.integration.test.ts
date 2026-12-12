import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { mkdirSync } from "node:fs"
import { launchBrowser, decodeArray, decodeBoolean, decodeDictionary, decodeNullable, decodeNumber, decodeOptional, decodeRecord, decodeString, type Page } from "./cdp"
import { chooseWorkspace } from "./workspace-controls"
import { freePort } from "./free-port"

let port = 0
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

const captures = new URL("../../../.cache/tmp/remote-navigation/", import.meta.url).pathname
const viewports = [[390, 844], [820, 1180], [1024, 768], [1440, 900]] as const
const themes = ["light", "dark"] as const

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  mkdirSync(captures, { recursive: true })
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 80 && !(await ready()); attempt += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start the remote fixture server")
  browser = await launchBrowser(browserPath, 1440, 900)
})

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

describe("remote navigation", () => {
  test("keeps repository filtering in Sessions content beside the shared Sessions sheet", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&workspaces=many&theme=dark`)
      await until(page, `document.querySelectorAll('.sessions-table__name').length>0`)
      await openSheet(page)
      expect(await page.evaluate(`!!document.querySelector('.overlay--sessions-sheet [aria-label="Search sessions"]')`)).toBe(true)
      await closeSheet(page)
      expect(await page.evaluate(`!!document.querySelector('.sessions-page__workspace-select [aria-label="Workspace"]')?.getClientRects().length`)).toBe(true)
      expect(await page.evaluate(`[...document.querySelectorAll('.sessions-table__name')].map(e=>e.textContent.trim())`)).toContain("Stream remote output safely")
      expect(await page.evaluate(`[...document.querySelectorAll('.sessions-table__name')].map(e=>e.textContent.trim())`)).not.toContain("Child: fix flaky suite")
      expect(await page.evaluate(`document.querySelectorAll('select').length`)).toBe(0)
      await chooseWorkspace(page, ".agents")
      await until(page, `document.querySelector('.sessions-page__title')?.textContent.trim()==='.agents'`)
      expect(await page.evaluate(`document.activeElement===document.querySelector('.sessions-page__workspace-select [aria-label="Workspace"]')`)).toBe(true)
      expect(await page.evaluate(`document.documentElement.scrollWidth>innerWidth`)).toBe(false)
    } finally { await page.close() }
  }, 30_000)

  test("offers Chat and five global destinations in the Sessions sheet without Activity and keeps connection details in the header without a banner", async () => {
    const page = await requireBrowser().openPage()
    const links = `(() => ({
      header: [...document.querySelectorAll('.overlay--sessions-sheet .destinations a')].map((link) => link.getAttribute('href')),
      shell: document.querySelectorAll('.workspace__rail, .activity-bar, .bottom-nav').length,
      activityButton: document.querySelector('[aria-label="Open activity"]') !== null,
      pill: document.querySelector('.remote-connection-label')?.textContent?.trim() ?? null,
      strip: document.querySelector('.status-strip') !== null,
      overflow: document.documentElement.scrollWidth > innerWidth,
    }))()`
    try {
      for (const theme of themes) {
        for (const [width, height] of [[390, 844], [1440, 900]] as const) {
          await page.setViewport(width, height)
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}`)
          await until(page, `document.querySelector('.remote-connection-label')?.textContent.trim() === 'Connected' && document.querySelector('.composer') !== null`)
          await openSheet(page)
          const healthy = await page.evaluate(links, (value: unknown) => { const record = decodeRecord(value); return { ...record, header: (decodeArray(decodeString))(record["header"]), shell: (decodeNumber)(record["shell"]), activityButton: (decodeBoolean)(record["activityButton"]), pill: (decodeNullable(decodeString))(record["pill"]), strip: (decodeBoolean)(record["strip"]), overflow: (decodeBoolean)(record["overflow"]) } })
          expect(healthy.header[0]?.startsWith("/remote")).toBe(true)
          expect(healthy.header.slice(1)).toEqual(["/remote/sessions", "/remote/projects", "/remote/workspaces", "/remote/usage", "/remote/settings"])
          expect(healthy.shell).toBe(0)
          expect(healthy.activityButton).toBe(false)
          expect(healthy.pill).toBe("Connected")
          expect(healthy.strip).toBe(false)
          expect(healthy.overflow).toBe(false)
          await closeSheet(page)
        }
      }
      await page.setViewport(768, 1024)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=selected-machine-offline-768`)
      await until(page, `document.querySelector('.remote-connection')?.getAttribute('aria-label')?.includes('Studio Mac is not reachable')`)
      expect(await page.evaluate(`document.querySelector('.remote-connection')?.getAttribute('aria-label') ?? ''`)).toContain("Reconnect after it is back online.")
    } finally {
      await page.close()
    }
  }, 120_000)

  test("marks Session navigation and the Session row while a decision is waiting and keeps Conversation inert behind Office", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const theme of themes) {
        for (const [width, height] of viewports) {
          await page.setViewport(width, height)
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?theme=${theme}`)
          await until(page, `document.getElementById("pending-requests") !== null && document.querySelector(".presentation-switch") === null`)
          await openSheet(page)
          await until(page, `document.querySelector('.overlay--sessions-sheet .session-row--active') !== null`)
          const report = await page.evaluate(`(() => {
            const visible = (element) => element instanceof HTMLElement && getComputedStyle(element).display !== "none" && element.getBoundingClientRect().width > 0
            return {
              bar: (() => { const bar = document.querySelector('.top-bar'); return bar !== null && bar.querySelector('[aria-label="Open Team"]') === null && document.querySelector('.composer__footer-tail [aria-label="Open Team"]') !== null && bar.querySelector('.top-bar__switcher .top-bar__title') !== null && bar.querySelector('.presentation-switch') === null && document.querySelector('.workspace__rail') === null })(),
              navDot: visible(document.querySelector('.top-bar__switcher .attention-dot')),
              bottomDot: visible(document.querySelector('.overlay--sessions-sheet a[href="/remote/sessions"] .destinations__badge')),
              rowDot: document.querySelector('.overlay--sessions-sheet .session-row--active .session-row__signal[data-signal="waiting"]') !== null,
              rows: [...document.querySelectorAll(".overlay--sessions-sheet .session-row__name")].map((name) => name.textContent.trim()),
              overflow: document.documentElement.scrollWidth > innerWidth,
            }
          })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, bar: (decodeBoolean)(record["bar"]), navDot: (decodeBoolean)(record["navDot"]), bottomDot: (decodeBoolean)(record["bottomDot"]), rowDot: (decodeBoolean)(record["rowDot"]), rows: (decodeArray(decodeString))(record["rows"]), overflow: (decodeBoolean)(record["overflow"]) } })
          expect(report.bar).toBe(true)
          expect(report.navDot && report.bottomDot).toBe(true)
          expect(report.rowDot).toBe(true)
          expect(report.rows).not.toContain("Child: fix flaky suite")
          expect(report.overflow).toBe(false)
          await closeSheet(page)
          await capture(page, `conversation-${width}-${theme}`)
        }
      }

      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?theme=dark&presentation=office`)
      await until(page, `document.querySelector('.remote-conversation-view') === null`)
      expect(await page.evaluate(`(() => { const composer=document.querySelector('.composer-resident'); return document.querySelector('.canvas, .timeline-view, .transcript') === null && composer !== null && getComputedStyle(composer).display === 'none' })()`)).toBe(true)
      await page.evaluate(`document.querySelector('[aria-label="Back to conversation"]').click()`)
      await until(page, `document.querySelector('.remote-conversation-view:not([inert])') !== null && getComputedStyle(document.querySelector('.composer-resident')).display !== 'none'`)
    } finally {
      await page.close()
    }
  }, 180_000)

  test("shows a failure-only Session as Failed and keeps the waiting dot for a pending decision", async () => {
    const page = await requireBrowser().openPage()
    const findRow = `[...document.querySelectorAll('.sessions-table__row')].find((candidate) => candidate.querySelector('.sessions-table__name')?.textContent.trim() === 'Stream remote output safely')`
    const report = `(() => {
      const visible = (element) => element instanceof HTMLElement && getComputedStyle(element).display !== "none" && element.getBoundingClientRect().width > 0
      const row = ${findRow}
      return {
        chips: [...row.querySelectorAll('.sessions-table__status .chip')].map((chip) => chip.textContent.trim()),
        rowDot: row.querySelector('.attention-dot') !== null,
        navDot: visible(document.querySelector('.top-bar__switcher .attention-dot')),
        navLabel: document.querySelector('.top-bar__switcher')?.getAttribute('aria-label') ?? null,
        overflow: document.documentElement.scrollWidth > innerWidth,
      }
    })()`
    try {
      for (const theme of themes) {
        for (const [width, height] of viewports) {
          await page.setViewport(width, height)
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&theme=${theme}`)
          await until(page, `window.remoteStatus && document.querySelectorAll(".sessions-table__name").length > 0`)
          await page.evaluate(`window.remoteStatus([], ["ses_fixture"], ["ses_fixture"])`)
          await until(page, `(${findRow})?.querySelector('.sessions-table__status .chip')?.textContent.trim() === 'Failed'`)
          const failed = await page.evaluate(report, (value: unknown) => { const record = decodeRecord(value); return { ...record, chips: (decodeArray(decodeString))(record["chips"]), rowDot: (decodeBoolean)(record["rowDot"]), navDot: (decodeBoolean)(record["navDot"]), navLabel: (decodeNullable(decodeString))(record["navLabel"]), overflow: (decodeBoolean)(record["overflow"]) } })
          expect(failed.chips).toEqual(["Failed"])
          expect(failed.rowDot).toBe(false)
          expect(failed.navDot).toBe(false)
          expect(failed.navLabel).not.toMatch(/waiting/)
          expect(failed.overflow).toBe(false)
          await capture(page, `failed-session-${width}-${theme}`)
          await page.evaluate(`window.remoteStatus([], ["ses_fixture"])`)
          await until(page, `(${findRow})?.querySelector('.sessions-table__status .chip')?.textContent.trim() === 'Waiting for you'`)
          const waiting = await page.evaluate(report, (value: unknown) => { const record = decodeRecord(value); return { ...record, chips: (decodeArray(decodeString))(record["chips"]), rowDot: (decodeBoolean)(record["rowDot"]), navDot: (decodeBoolean)(record["navDot"]), navLabel: (decodeNullable(decodeString))(record["navLabel"]) } })
          expect(waiting.chips).toEqual(["Waiting for you"])
          expect(waiting.rowDot).toBe(true)
          expect(waiting.navDot).toBe(true)
          expect(waiting.navLabel).toMatch(/waiting for your decision$/)
          await openSheet(page)
          expect(await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/sessions"]')?.getAttribute('aria-label') ?? null`)).toMatch(/^Sessions, .*waiting for your decision$/)
          await closeSheet(page)
        }
      }
    } finally {
      await page.close()
    }
  }, 180_000)

  test("shows a lost background result as a loss warning that is neither Waiting nor Failed, and clears it", async () => {
    const page = await requireBrowser().openPage()
    const title = 'Stream remote output safely'
    const report = `(() => {
      const visible = (element) => element instanceof HTMLElement && getComputedStyle(element).display !== "none" && element.getBoundingClientRect().width > 0
      const row = [...document.querySelectorAll('.sessions-table__row')].find((candidate) => candidate.querySelector('.sessions-table__name')?.textContent.trim() === '${title}')
      const card = [...document.querySelectorAll('.running-sessions__item')].find((candidate) => candidate.querySelector('.running-sessions__title')?.textContent === '${title}')
      return {
        chips: row ? [...row.querySelectorAll('.sessions-table__status .chip')].map((chip) => chip.textContent.trim()) : null,
        rowDot: row?.querySelector('.attention-dot') != null,
        card: card?.querySelector('.running-sessions__status')?.textContent.trim() ?? null,
        cardColor: card ? getComputedStyle(card.querySelector('.running-sessions__status')).color : null,
        navDot: visible(document.querySelector('.top-bar__switcher .attention-dot')),
        navLabel: document.querySelector('.top-bar__switcher')?.getAttribute('aria-label') ?? null,
        overflow: document.documentElement.scrollWidth > innerWidth,
      }
    })()`
    const filter = (name: string) => `[...document.querySelectorAll('.session-filters__option')].filter((button) => button.getClientRects().length > 0).find((button) => button.textContent.trim().replace(/\\s*\\(?\\d+\\)?$/, '') === '${name}').click()`
    try {
      for (const theme of themes) {
        for (const [width, height] of [[390, 844], [1440, 900]] as const) {
          await page.setViewport(width, height)
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&theme=${theme}`)
          await until(page, `window.remoteStatus && document.querySelectorAll(".sessions-table__name").length > 0 && document.querySelectorAll(".running-sessions__item").length > 0`)
          await page.evaluate(`window.remoteStatus([], ["ses_fixture"])`)
          await until(page, `(${report}).card === 'Waiting for you'`)
          const waiting = await page.evaluate(report, (value: unknown) => { const record = decodeRecord(value); return { ...record, chips: (decodeNullable(decodeArray(decodeString)))(record["chips"]), rowDot: (decodeBoolean)(record["rowDot"]), card: (decodeNullable(decodeString))(record["card"]), cardColor: (decodeNullable(decodeString))(record["cardColor"]), navDot: (decodeBoolean)(record["navDot"]), navLabel: (decodeNullable(decodeString))(record["navLabel"]), overflow: (decodeBoolean)(record["overflow"]) } })
          expect(waiting.chips).toEqual(["Waiting for you"])
          expect(waiting.rowDot).toBe(true)
          expect(waiting.navDot).toBe(true)

          await page.evaluate(`window.remoteStatus([], ["ses_fixture"], [], ["ses_fixture"])`)
          await until(page, `(${report}).card === 'Background result lost' && (${report}).chips?.[0] === 'Background result lost'`)
          const lost = await page.evaluate(report, (value: unknown) => { const record = decodeRecord(value); return { ...record, chips: (decodeNullable(decodeArray(decodeString)))(record["chips"]), rowDot: (decodeBoolean)(record["rowDot"]), card: (decodeNullable(decodeString))(record["card"]), cardColor: (decodeNullable(decodeString))(record["cardColor"]), navDot: (decodeBoolean)(record["navDot"]), navLabel: (decodeNullable(decodeString))(record["navLabel"]), overflow: (decodeBoolean)(record["overflow"]) } })
          expect(lost.chips).toEqual(["Background result lost"])
          expect(lost.rowDot).toBe(false)
          expect(lost.navDot).toBe(false)
          expect(lost.navLabel).not.toMatch(/waiting/)
          expect(lost.cardColor).toBe(waiting.cardColor)
          expect(lost.overflow).toBe(false)
          await capture(page, `lost-session-${width}-${theme}`)

          await page.evaluate(filter("Waiting"))
          await until(page, `[...document.querySelectorAll('.session-filters__option--active')].some((button) => button.getClientRects().length > 0 && button.textContent.trim().replace(/\\s*\\(?\\d+\\)?$/, '') === 'Waiting') && !(${report}).chips`)
          await page.evaluate(filter("Idle"))
          await until(page, `(${report}).chips?.[0] === 'Background result lost'`)
          await page.evaluate(filter("All"))

          await page.evaluate(`window.remoteStatus(['ses_fixture'], ["ses_fixture"], [], ["ses_fixture"])`)
          await until(page, `(${report}).chips?.[0] === 'Background result lost' && (${report}).chips?.[1] === undefined`)
          const running = await page.evaluate(report, (value: unknown) => { const record = decodeRecord(value); return { ...record, chips: (decodeNullable(decodeArray(decodeString)))(record["chips"]), rowDot: (decodeBoolean)(record["rowDot"]), card: (decodeNullable(decodeString))(record["card"]), cardColor: (decodeNullable(decodeString))(record["cardColor"]), navDot: (decodeBoolean)(record["navDot"]), navLabel: (decodeNullable(decodeString))(record["navLabel"]), overflow: (decodeBoolean)(record["overflow"]) } })
          expect(running.card).toBe("Background result lost")
          expect(running.rowDot).toBe(false)

          await page.evaluate(`window.remoteStatus([], ["ses_fixture"], ["ses_fixture"])`)
          await until(page, `(${report}).chips?.[0] === 'Failed'`)
          expect((await page.evaluate(report, (value: unknown) => { const record = decodeRecord(value); return { ...record, chips: (decodeNullable(decodeArray(decodeString)))(record["chips"]), rowDot: (decodeBoolean)(record["rowDot"]), card: (decodeNullable(decodeString))(record["card"]), cardColor: (decodeNullable(decodeString))(record["cardColor"]), navDot: (decodeBoolean)(record["navDot"]), navLabel: (decodeNullable(decodeString))(record["navLabel"]), overflow: (decodeBoolean)(record["overflow"]) } })).card).not.toBe("Background result lost")

          await page.evaluate(`window.remoteStatus([], [])`)
          await until(page, `!(${report}).chips?.length || (${report}).chips?.[0] === 'Idle'`)
          const cleared = await page.evaluate(report, (value: unknown) => { const record = decodeRecord(value); return { ...record, chips: (decodeNullable(decodeArray(decodeString)))(record["chips"]), rowDot: (decodeBoolean)(record["rowDot"]), card: (decodeNullable(decodeString))(record["card"]), cardColor: (decodeNullable(decodeString))(record["cardColor"]), navDot: (decodeBoolean)(record["navDot"]), navLabel: (decodeNullable(decodeString))(record["navLabel"]), overflow: (decodeBoolean)(record["overflow"]) } })
          expect(cleared.chips).not.toContain("Background result lost")
          expect(cleared.card).not.toBe("Background result lost")
          expect(cleared.rowDot).toBe(false)
        }
      }
    } finally {
      await page.close()
    }
  }, 240_000)

  test("collects live Session alerts in the notification center and opens their Session", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const [width, height] of [[1440, 900], [390, 844]] as const) {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?theme=dark`)
        await until(page, `typeof window.remoteStatus === "function" && document.querySelector(".composer") !== null && document.querySelector(".top-bar__switcher") !== null`)
        expect(await page.evaluate(`document.querySelector(".yc-notification-center__badge") === null`)).toBe(true)
        await page.evaluate(`window.remoteStatus([], ["ses_archived"])`)
        await until(page, `document.querySelector(".yc-notification-center__badge") !== null`)
        await page.evaluate(`document.querySelector(".yc-notification-center__trigger").click()`)
        await until(page, `document.querySelector(".yc-notification-panel") !== null`)
        const report = await page.evaluate(`(() => {
          const panel = document.querySelector(".yc-notification-panel").getBoundingClientRect()
          return {
            titles: [...document.querySelectorAll(".yc-notification__open strong")].map((title) => title.textContent.trim()),
            details: [...document.querySelectorAll(".yc-notification__open span")].map((detail) => detail.textContent.trim()),
            badge: document.querySelector(".yc-notification-center__badge") !== null,
            expanded: document.querySelector(".yc-notification-center__trigger").getAttribute("aria-expanded"),
            inViewport: panel.left >= 0 && panel.right <= innerWidth && panel.top >= 0,
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, titles: (decodeArray(decodeString))(record["titles"]), details: (decodeArray(decodeString))(record["details"]), badge: (decodeBoolean)(record["badge"]), expanded: (decodeNullable(decodeString))(record["expanded"]), inViewport: (decodeBoolean)(record["inViewport"]) } })
        expect(report.titles).toEqual(["Work finished", "Needs your attention"])
        expect(report.details).toContain("Stream remote output safely")
        expect(report.details).toContain("Archived: release notes")
        expect(report.badge).toBe(true)
        expect(report.expanded).toBe("true")
        expect(report.inViewport).toBe(true)
        await capture(page, `notifications-${width}-dark`)

        await page.pressEscape()
        await until(page, `document.querySelector(".yc-notification-panel") === null`)
        expect(await page.evaluate(`document.activeElement === document.querySelector(".yc-notification-center__trigger")`)).toBe(true)

        await page.evaluate(`document.querySelector(".yc-notification-center__trigger").click()`)
        await until(page, `document.querySelector(".yc-notification-panel") !== null`)
        await page.evaluate(`[...document.querySelectorAll(".yc-notification__open")].find((item) => item.textContent.includes("Archived: release notes")).click()`)
        await until(page, `document.querySelector(".yc-notification-panel") === null && document.querySelector(".top-bar__title")?.textContent.trim() === "Archived: release notes"`)
      }
    } finally {
      await page.close()
    }
  }, 180_000)

  test("opens Usage with the connected machine's quotas, balance, and spend through the real store", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const theme of themes) {
        for (const [width, height] of viewports) {
          await page.setViewport(width, height)
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage&theme=${theme}`)
          await until(page, `document.querySelectorAll(".usage-provider").length === 3 && document.querySelectorAll(".usage-tile").length > 0 && document.querySelector(".usage-breakdown table") !== null && document.querySelectorAll(".usage-distribution__legend li").length > 0`)
          await openSheet(page)
          const report = await page.evaluate(`(() => {
            const visible = (element) => element instanceof HTMLElement && getComputedStyle(element).display !== "none" && element.getBoundingClientRect().width > 0
            const card = (label) => [...document.querySelectorAll(".usage-provider")].find((item) => item.querySelector("h3")?.textContent.trim() === label)?.textContent ?? ""
            return {
              heading: document.querySelector(".usage-page h1")?.textContent.trim() ?? "",
              providers: [...document.querySelectorAll(".usage-provider h3")].map((item) => item.textContent.trim()),
              openRouter: card("OpenRouter"),
              claude: card("Claude"),
              activeNav: [...document.querySelectorAll('.overlay--sessions-sheet .destinations [aria-current="page"]')].map((link) => link.dataset.destination),
              placeholders: [...document.querySelectorAll(".usage-page *")].filter((element) => element.children.length === 0 && ["-", "_", "—", "–"].includes(element.textContent.trim())).map((element) => element.outerHTML),
              overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
              operations: window.remoteOperationReport().operations,
              distribution: [...document.querySelectorAll(".usage-distribution__legend .usage-distribution__name")].map((item) => item.textContent.trim()),
              provenanceText: [...document.querySelectorAll(".usage-provider")].some((card) => /source:|stability:/i.test(card.innerText)),
            }
          })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, heading: (decodeString)(record["heading"]), providers: (decodeArray(decodeString))(record["providers"]), openRouter: (decodeString)(record["openRouter"]), claude: (decodeString)(record["claude"]), activeNav: (decodeArray(decodeString))(record["activeNav"]), placeholders: (decodeArray(decodeString))(record["placeholders"]), overflow: (decodeBoolean)(record["overflow"]), operations: (decodeDictionary(decodeNumber))(record["operations"]), distribution: (decodeArray(decodeString))(record["distribution"]), provenanceText: (decodeBoolean)(record["provenanceText"]) } })
          expect(report.heading).toBe("Usage")
          expect(report.providers).toEqual(["Codex", "OpenRouter", "Claude"])
          expect(report.openRouter).toContain("Balance")
          expect(report.openRouter).toContain("$38.42")
          expect(report.claude).toContain("Current session")
          expect(report.claude).toContain("41%")
          expect(report.activeNav).toEqual(["usage"])
          await closeSheet(page)
          expect(report.placeholders).toEqual([])
          expect(report.overflow).toBe(false)
          expect(report.operations["usage.dashboard"]).toBe(1)
          expect(Object.keys(report.operations).filter((operation) => operation.startsWith("usage.") && operation !== "usage.dashboard")).toEqual([])
          expect(report.distribution).toEqual(["Codex", "OpenRouter", "Claude"])
          expect(report.provenanceText).toBe(false)
          if ((width === 390 && theme === "light") || (width === 1440 && theme === "dark")) await capture(page, `usage-${width}-${theme}`)
        }
      }
    } finally {
      await page.close()
    }
  }, 180_000)

  test("remote routes retain the shell and resident Session through navigation", async () => {
    for (const [width, height] of [[1440, 900], [390, 844]] as const) for (const theme of themes) {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}`)
        await until(page, `document.querySelector('.conversation-pane .transcript-message') !== null && document.querySelector('.composer') !== null`)
        await page.evaluate(`window.routeProbe = { app: document.querySelector('.app'), header: document.querySelector('.app-header'), main: document.querySelector('.workspace__main'), scroll: document.querySelector('.workspace__scroll'), message: document.querySelector('.conversation-pane .transcript-message'), composer: document.querySelector('.composer-resident .composer') }`)
        for (const route of [
          { href: "/remote/usage", pathname: "/remote/usage" },
          { href: "/remote/settings", pathname: "/remote/settings" },
          { href: "/remote/session?session_id=ses_fixture&device_id=dev_studio", pathname: "/remote/session" },
        ]) {
          await openSheet(page)
          await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href^="${route.href.split("?")[0]}"]')?.click()`)
          await until(page, `location.pathname === '${route.pathname}' && document.querySelector('.route-panel--exiting') === null`)
          expect(await page.evaluate(`(() => { const p=window.routeProbe; return p.app===document.querySelector('.app') && p.header===document.querySelector('.app-header') && p.main===document.querySelector('.workspace__main') && p.scroll===document.querySelector('.workspace__scroll') && p.composer===document.querySelector('.composer-resident .composer') })()`)).toBe(true)
          if (route.pathname === "/remote/session") {
            await until(page, `document.querySelector('.conversation-pane .transcript-message') !== null`)
            expect(await page.evaluate(`document.querySelectorAll('.conversation-pane .motion-enter').length`), "re-entry does not replay the entrance").toBe(0)
          }
          else expect(await page.evaluate(`document.querySelector('.conversation-pane') === null && document.querySelectorAll('.workspace__scroll > .route-panel').length === 1`)).toBe(true)
        }
        expect(await page.evaluate(`window.routeProbe.message.isConnected`)).toBe(false)
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      } finally { await page.close() }
    }
  }, 60_000)

  test("route swaps make the outgoing view inert and animate only when motion is allowed", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const [width, height] of [[1440, 900], [390, 844]] as const) for (const theme of themes) for (const reduced of [false, true]) {
        await page.setViewport(width, height)
        await page.setReducedMotion(reduced)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}`)
        await until(page, `document.querySelector('.conversation-pane .transcript-message') !== null`)
        await openSheet(page)
        const transition = await page.evaluate(`new Promise(resolve => { document.querySelector('.overlay--sessions-sheet a[href="/remote/usage"]')?.click(); queueMicrotask(() => { const old=document.querySelector('.route-panel--exiting'); const next=document.querySelector('.route-panel--active, .route-panel--entering'); const report={exiting:old?.inert === true && old?.getAttribute('aria-hidden') === 'true', entering:next !== null, duration:next ? getComputedStyle(next).transitionDuration : '', hidden:old?.contains(document.activeElement) ?? false, oldVisibility:old ? getComputedStyle(old).contentVisibility : ''}; const frames=[]; const sample=() => { frames.push(Number(getComputedStyle(document.querySelector('.route-panel--active, .route-panel--entering')).opacity)); if(frames.length === 5) resolve({...report,frames}); else requestAnimationFrame(sample) }; requestAnimationFrame(sample) }) })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, exiting: (decodeBoolean)(record["exiting"]), entering: (decodeBoolean)(record["entering"]), duration: (decodeString)(record["duration"]), hidden: (decodeBoolean)(record["hidden"]), oldVisibility: (decodeString)(record["oldVisibility"]), frames: (decodeArray(decodeNumber))(record["frames"]) } })
        expect(await page.evaluate(`location.pathname`)).toBe("/remote/usage")
        expect(transition.exiting).toBe(true)
        expect(transition.entering).toBe(true)
        expect(transition.hidden).toBe(false)
        expect(transition.duration.split(",").every((duration) => duration.trim() === (reduced ? "0s" : "0.14s"))).toBe(true)
        expect(transition.oldVisibility).toBe(reduced ? "hidden" : "visible")
        if (reduced) expect(transition.frames.every((opacity) => opacity === 1)).toBe(true)
        else expect(new Set(transition.frames).size).toBeGreaterThan(1)
        await until(page, `document.querySelector('.route-panel--exiting') === null`)
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      }
    } finally { await page.close() }
  }, 90_000)

  test("Team closes semantically at once, returns focus, then settles its exit", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const [width, height] of [[1440, 900]] as const) for (const theme of themes) for (const reduced of [false, true]) {
        await page.setViewport(width, height)
        await page.setReducedMotion(reduced)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}&team=two`)
        await until(page, `document.querySelector('[aria-label="Open Team"]') !== null && document.querySelector('.conversation-pane') !== null`)
        const entrance = await page.evaluate(`new Promise(resolve => { document.querySelector('[aria-label="Open Team"]').click(); queueMicrotask(() => { const panel=document.querySelector('.team-control__panel'); const duration=panel ? getComputedStyle(panel).transitionDuration : ''; const frames=[]; const sample=() => { frames.push(Number(getComputedStyle(panel).opacity)); if(frames.length===5) resolve({duration,frames}); else requestAnimationFrame(sample) }; requestAnimationFrame(sample) }) })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, duration: (decodeString)(record["duration"]), frames: (decodeArray(decodeNumber))(record["frames"]) } })
        expect(motionDurations(entrance.duration, reduced)).toBe(true)
        if (reduced) expect(entrance.frames.every((opacity) => opacity === 1)).toBe(true)
        else expect(new Set(entrance.frames).size).toBeGreaterThan(1)
        await until(page, `document.querySelector('.team-control__panel [aria-label="Close Session companion"]') !== null`)
        const exit = await page.evaluate(`(() => { document.querySelector('.team-control__panel [aria-label="Close Session companion"]').click(); const layer=document.querySelector('.team-control--exiting'); return {inert:layer?.inert === true, hidden:layer?.getAttribute('aria-hidden') === 'true', focused:document.activeElement === document.querySelector('[aria-label="Open Team"]'), duration:layer ? getComputedStyle(layer).transitionDuration : '', contentVisibility:layer ? getComputedStyle(layer).contentVisibility : ''} })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, inert: (decodeBoolean)(record["inert"]), hidden: (decodeBoolean)(record["hidden"]), focused: (decodeBoolean)(record["focused"]), duration: (decodeString)(record["duration"]), contentVisibility: (decodeString)(record["contentVisibility"]) } })
        expect(exit.inert && exit.hidden && exit.focused).toBe(true)
        expect(motionDurations(exit.duration, reduced)).toBe(true)
        expect(exit.contentVisibility).toBe(reduced ? "hidden" : "visible")
        await until(page, `document.querySelector('.team-control--exiting') === null`)
      }
    } finally { await page.close() }
  }, 90_000)

  test("new-session swap keeps the selected draft through route navigation", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const [width, height] of [[1440, 900], [390, 844]] as const) for (const theme of themes) {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}`)
        await until(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
        await page.evaluate(`(() => { const draft=document.querySelector('.mini-composer__mount textarea'); draft.value='Keep this draft'; draft.dispatchEvent(new Event('input',{bubbles:true})); window.draftProbe=draft })()`)
        await openSheet(page)
        await until(page, `document.querySelector('.overlay--sessions-sheet .new-session__trigger') !== null`)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').click()`)
        await until(page, `document.querySelector('.new-session-composer') !== null && document.querySelector('.route-panel--exiting') === null`)
        expect(await page.evaluate(`(() => { const composer=document.querySelector('.composer-resident'); return document.querySelector('.remote-conversation-view') === null && getComputedStyle(composer).display==='none' && window.draftProbe===document.querySelector('.mini-composer__mount textarea') && window.draftProbe.value==='Keep this draft' })()`)).toBe(true)
        await openSheet(page)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/sessions"]')?.click()`)
        await until(page, `location.pathname === '/remote/sessions'`)
        expect(await page.evaluate(`(() => { const old=[...document.querySelectorAll('.route-panel--exiting')].find(panel=>panel.querySelector('.new-session-composer')); return old?.inert===true && old?.getAttribute('aria-hidden')==='true' && window.draftProbe===document.querySelector('.mini-composer__mount textarea') && window.draftProbe.value==='Keep this draft' })()`)).toBe(true)
        await openSheet(page)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[data-destination="chat"][href^="/remote/session"]')?.click()`)
        await until(page, `location.pathname === '/remote/session' && document.querySelector('.remote-conversation-view:not([inert])') !== null && document.querySelector('.mini-composer__mount textarea')?.value === 'Keep this draft'`)
      }
    } finally { await page.close() }
  }, 90_000)

  test("known selected Sessions keep shell tracks while the first transcript settles", async () => {
    for (const [width, height] of [[1440, 900], [390, 844]] as const) for (const theme of themes) {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(width, height)
        await page.injectOnNewDocument(`window.shellHandoff=[]; const seen=new Set(); const capture=()=>{ const app=document.querySelector('.app--selected'); if(!app) return; const stage=document.querySelector('.transcript-message') ? 'ready' : document.querySelector('.workspace__scroll .loading-placeholder--screen') ? 'loading' : 'unready'; if(seen.has(stage)) return; seen.add(stage); const main=document.querySelector('.workspace__main')?.getBoundingClientRect(); const bar=document.querySelector('.top-bar')?.getBoundingClientRect(); const controls=[...document.querySelectorAll('.mini-composer__mount button:not([disabled])')].some(button=>button.getBoundingClientRect().width>0 && !button.closest('[inert]') && getComputedStyle(button).display!=='none'); window.shellHandoff.push({stage,mainLeft:main?.left,mainWidth:main?.width,barLeft:bar?.left ?? 0,barWidth:bar?.width ?? 0,placeholderHeight:document.querySelector('.workspace__scroll .loading-placeholder--screen')?.getBoundingClientRect().height ?? 0,controls}) }; new MutationObserver(capture).observe(document,{subtree:true,childList:true,attributes:true}); capture()`)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}&inventoryCount=80&sessionListDelay=1800&latency=100`)
        await until(page, `window.shellHandoff?.some(item => item.stage === 'ready')`)
        const stages = await page.evaluate(`window.shellHandoff`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, stage: (decodeString)(record["stage"]), mainLeft: (decodeNumber)(record["mainLeft"]), mainWidth: (decodeNumber)(record["mainWidth"]), barLeft: (decodeNumber)(record["barLeft"]), barWidth: (decodeNumber)(record["barWidth"]), placeholderHeight: (decodeNumber)(record["placeholderHeight"]), controls: (decodeBoolean)(record["controls"]) } }))
        const loading = stages.find((item) => item.stage === "loading")
        const ready = stages.find((item) => item.stage === "ready")
        expect(loading?.placeholderHeight).toBeGreaterThan(0)
        expect(loading?.controls).toBe(false)
        expect(Math.abs((loading?.mainLeft ?? 0) - (ready?.mainLeft ?? 0))).toBeLessThanOrEqual(1)
        expect(Math.abs((loading?.mainWidth ?? 0) - (ready?.mainWidth ?? 0))).toBeLessThanOrEqual(1)
        expect(loading?.barWidth).toBeGreaterThan(0)
        expect(Math.abs((loading?.barLeft ?? 0) - (ready?.barLeft ?? 0))).toBeLessThanOrEqual(1)
        expect(Math.abs((loading?.barWidth ?? 0) - (ready?.barWidth ?? 0))).toBeLessThanOrEqual(1)
      } finally { await page.close() }
    }
  }, 90_000)

  test("entering Sessions starts at the top after a scrolled Conversation, and its top anchor returns a long list to the top", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const [width, height, theme] of [[1440, 900, "light"], [390, 844, "dark"]] as const) for (const reduced of [false, true]) {
        await page.setViewport(width, height)
        await page.setReducedMotion(reduced)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}&inventoryCount=120`)
        await until(page, `document.querySelector('.conversation-pane .transcript-message') !== null && document.querySelector('.top-bar__switcher') !== null`)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden' })()`)
        const label = `${width}px ${theme} reduced=${reduced}`
        const conversation = await page.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); document.querySelector('.conversation-pane').style.minHeight = '2600px'; scroll.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -300 })); scroll.scrollTop = 900; scroll.dispatchEvent(new Event('scroll')); return scroll.scrollTop })()`)
        expect(conversation, label).toBeGreaterThanOrEqual(800)
        await Bun.sleep(300)
        const reading = await page.evaluate(readerAnchor, decodeAnchor)
        await openSheet(page)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/sessions"]')?.click()`)
        await until(page, `location.pathname === '/remote/sessions' && document.querySelector('.route-panel--exiting') === null && document.querySelectorAll('.sessions-table__name').length > 0`)
        await Bun.sleep(350)
        const entry = await page.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); const pill = document.querySelector('.conversation-jump-slot .transcript-navigation__controls'); return { scrollTop: scroll.scrollTop, scrollable: scroll.scrollHeight > scroll.clientHeight * 1.2, pill: Boolean(pill && getComputedStyle(pill).visibility === 'visible'), overflow: document.documentElement.scrollWidth > innerWidth } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, scrollTop: (decodeNumber)(record["scrollTop"]), scrollable: (decodeBoolean)(record["scrollable"]), pill: (decodeBoolean)(record["pill"]), overflow: (decodeBoolean)(record["overflow"]) } })
        expect(entry.scrollTop, `${label} entry scroll`).toBe(0)
        expect(entry.scrollable, `${label} long list`).toBe(true)
        expect(entry.pill, `${label} no top anchor at the top`).toBe(false)
        expect(entry.overflow, `${label} overflow`).toBe(false)

        await page.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); scroll.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 300 })); scroll.scrollTop = 700; scroll.dispatchEvent(new Event('scroll')) })()`)
        await until(page, `document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to top"]') !== null`)
        await page.evaluate(`Promise.all(document.getAnimations().filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity).map(animation => animation.finished.catch(() => undefined)))`)
        const anchor = await page.evaluate(`(() => { const button = document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to top"]'); const rect = button.getBoundingClientRect(); const scroll = document.querySelector('.workspace__scroll').getBoundingClientRect(); const hit = document.elementFromPoint((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2); return { width: rect.width, height: rect.height, insideScroll: rect.top >= scroll.top && rect.bottom <= scroll.bottom && rect.left >= scroll.left && rect.right <= scroll.right, down: document.querySelector('.conversation-jump-slot [aria-label="Jump to latest"]') !== null && getComputedStyle(document.querySelector('.conversation-jump-slot [aria-label="Jump to latest"]')).visibility === 'visible', reachable: button.contains(hit), overflow: document.documentElement.scrollWidth > innerWidth, slotHeight: document.querySelector('.conversation-jump-slot').getBoundingClientRect().height } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), insideScroll: (decodeBoolean)(record["insideScroll"]), down: (decodeBoolean)(record["down"]), reachable: (decodeBoolean)(record["reachable"]), overflow: (decodeBoolean)(record["overflow"]), slotHeight: (decodeNumber)(record["slotHeight"]) } })
        expect(anchor.width, `${label} anchor width`).toBeGreaterThanOrEqual(width < 768 ? 36 : 36)
        expect(anchor.height, `${label} anchor height`).toBeGreaterThanOrEqual(36)
        expect(anchor, label).toMatchObject({ insideScroll: true, down: false, reachable: true, overflow: false, slotHeight: 0 })
        await page.evaluate(`document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to top"]').click()`)
        for (let attempt = 0; attempt < 80 && await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`, decodeNumber) > 8; attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`), `${label} anchor returns to top`).toBeLessThanOrEqual(8)
        await until(page, `document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible') === null`)

        await openSheet(page)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[data-destination="chat"][href^="/remote/session"]')?.click()`)
        await until(page, `location.pathname === '/remote/session' && document.querySelector('.route-panel--exiting') === null`)
        await Bun.sleep(350)
        await expectAnchorRestored(page, reading, `${label} Conversation re-entry`)
      }
    } finally { await page.close() }
  }, 120_000)

  test("managed child view keeps the parent draft resident and restores it on return", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const [width, height] of [[1440, 900], [390, 844]] as const) for (const theme of themes) for (const reduced of [false, true]) {
        await page.setViewport(width, height)
        await page.setReducedMotion(reduced)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&theme=${theme}`)
        await until(page, `document.querySelector('.mini-composer__mount textarea') !== null && document.querySelector('[aria-label="Open Team"]') !== null`)
        await page.evaluate(`(() => { const draft=document.querySelector('.mini-composer__mount textarea'); draft.value='Parent draft remains'; draft.dispatchEvent(new Event('input',{bubbles:true})); window.parentDraft=draft; document.querySelector('[aria-label="Open Team"]').click() })()`)
        await until(page, `document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]') !== null`)
        await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_child"] [data-action="open"]').click()`)
        await until(page, `document.querySelector('.subagent-bar [aria-label="Main session"]') !== null`)
        expect(await page.evaluate(`(() => { const parent=document.querySelector('.composer-resident'); return window.parentDraft===parent?.querySelector('textarea') && window.parentDraft.value==='Parent draft remains' && parent?.inert===true && parent?.getAttribute('aria-hidden')==='true' })()`)).toBe(true)
        await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Main session"]').click()`)
        await until(page, `document.querySelector('.mini-composer__mount textarea') !== null && document.querySelector('.subagent-bar') === null`)
        expect(await page.evaluate(`window.parentDraft===document.querySelector('.mini-composer__mount textarea') && window.parentDraft.value==='Parent draft remains'`)).toBe(true)
      }
    } finally { await page.close() }
  }, 90_000)

  test("opening a Team child selects it once, never re-selects or re-reads its stale parent, and Main restores the parent anchor and draft", async () => {
    const page = await requireBrowser().openPage()
    const frames = () => page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`, decodeBoolean)
    try {
      await page.setViewport(1440, 900)
      await page.setReducedMotion(true)
      for (let run = 1; run <= 3; run += 1) {
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&latency=20`)
        await until(page, `document.querySelector('[data-message-id="probe_tail"]') !== null && document.querySelector('.mini-composer__mount textarea') !== null`)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden' })()`)
        await frames()
        await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel', { deltaY: -500, bubbles: true })); root.scrollTop = 400; root.dispatchEvent(new Event('scroll')) })()`)
        await frames()
        await frames()
        const anchor = await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'), bounds = root.getBoundingClientRect(); const row = [...document.querySelectorAll('[data-message-id]')].find(row => row.getBoundingClientRect().top >= bounds.top && row.getBoundingClientRect().top < bounds.bottom); if (!row) throw Error('No visible transcript anchor'); return { id: row.dataset.messageId, top: row.getBoundingClientRect().top } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, id: (decodeString)(record["id"]), top: (decodeNumber)(record["top"]) } })
        await page.evaluate(`(() => { const draft = document.querySelector('.mini-composer__mount textarea'); draft.value = 'Parent draft remains'; draft.dispatchEvent(new Event('input', { bubbles: true })); window.parentDraft = draft })()`)
        await page.evaluate(`(() => {
          const record = { selections: [], stale: 0, mark: window.remoteDeviceRequests.length, stop: false }
          window.childEntry = record
          let last
          const check = () => {
            const active = window.providerAuthState().activeSessionID
            if (active !== last) { record.selections.push(active); last = active }
            if (document.querySelector('[aria-label="Main session"]') && active !== 'ses_second') record.stale += 1
          }
          new MutationObserver(() => { if (!record.stop) check() }).observe(document.body, { subtree: true, childList: true, attributes: true })
          const tick = () => { check(); if (!record.stop) setTimeout(tick, 0) }
          tick()
        })()`)
        await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
        await until(page, `document.querySelector('.team-view__task[data-session-id="ses_second"] [data-action="open"]') !== null`)
        await page.evaluate(`document.querySelector('.team-view__task[data-session-id="ses_second"] [data-action="open"]').click()`)
        await until(page, `(() => { const state = window.providerAuthState(); return state.activeSessionID === 'ses_second' && state.history?.status === 'idle' && document.querySelector('.subagent-bar [aria-label="Main session"]') !== null })()`)
        await frames()
        const entry = await page.evaluate(`(() => { const record = window.childEntry; record.stop = true; return { selections: record.selections, stale: record.stale, parentReads: window.remoteDeviceRequests.slice(record.mark).filter(request => (request.operation === 'session.subscribe' || request.operation === 'session.snapshot') && request.sessionID === 'ses_fixture').map(request => request.operation), url: new URL(location.href).searchParams.get('session_id') } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, selections: (decodeArray(decodeString))(record["selections"]), stale: (decodeNumber)(record["stale"]), parentReads: (decodeArray(decodeString))(record["parentReads"]), url: (decodeString)(record["url"]) } })
        expect({ run, ...entry }).toEqual({ run, selections: ["ses_fixture", "ses_second"], stale: 0, parentReads: [], url: "ses_second" })
        await page.evaluate(`document.querySelector('.subagent-bar [aria-label="Main session"]').click()`)
        await until(page, `document.querySelector('.mini-composer__mount textarea') !== null && document.querySelector('.subagent-bar') === null && document.querySelector('.conversation-pane [data-message-id="${anchor.id}"]') !== null`)
        await frames()
        await frames()
        const restored = await page.evaluate(`({ shift: Math.abs(document.querySelector('[data-message-id="${anchor.id}"]').getBoundingClientRect().top - ${anchor.top}), sameDraft: window.parentDraft === document.querySelector('.mini-composer__mount textarea'), draft: window.parentDraft.value, active: window.providerAuthState().activeSessionID })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, shift: (decodeNumber)(record["shift"]), sameDraft: (decodeBoolean)(record["sameDraft"]), draft: (decodeString)(record["draft"]), active: (decodeOptional(decodeString))(record["active"]) } })
        expect({ run, sameDraft: restored.sameDraft, draft: restored.draft, active: restored.active }).toEqual({ run, sameDraft: true, draft: "Parent draft remains", active: "ses_fixture" })
        expect(restored.shift).toBeLessThanOrEqual(1)
      }
    } finally { await page.close() }
  }, 120_000)

  for (const [width, height] of [[1440, 900], [390, 844]] as const) for (const theme of themes) for (const reduced of [false, true]) test(`Conversation re-enters at the latest message without showing a wrong position, then leaves a deliberate scroll-up alone at ${width} ${theme} reduced=${reduced}`, async () => {
    const page = await requireBrowser().openPage()
    try {
        await page.setViewport(width, height)
        await page.setReducedMotion(reduced)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=${theme}`)
        await until(page, `document.querySelector('.conversation-pane .transcript-message') !== null`)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden' })()`)
        const label = `${width}px ${theme} reduced=${reduced}`
        const leaveAndReturn = async (sample: boolean) => {
          await openSheet(page)
          await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/usage"]').click()`)
          await until(page, `location.pathname === '/remote/usage' && document.querySelector('.route-panel--exiting') === null`)
          if (sample) await page.evaluate(`(() => { window.entrySamples = []; const sample = () => { const scroll = document.querySelector('.workspace__scroll'); const panel = document.querySelector('.remote-conversation-view'); if (scroll && panel && !panel.classList.contains('route-panel--idle') && getComputedStyle(panel).opacity !== '0' && getComputedStyle(panel).contentVisibility !== 'hidden') window.entrySamples.push(scroll.scrollHeight - scroll.clientHeight - scroll.scrollTop) }; const tick = () => { window.entryFrame = requestAnimationFrame(() => { setTimeout(sample, 0); tick() }) }; tick() })()`)
          await openSheet(page)
          await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[data-destination="chat"][href^="/remote/session"]').click()`)
          await until(page, `location.pathname === '/remote/session' && document.querySelector('.route-panel--exiting') === null && document.querySelector('.conversation-pane .transcript-message') !== null`)
          await Bun.sleep(400)
        }
        await page.evaluate(`(() => { const scroll=document.querySelector('.workspace__scroll'); scroll.scrollTop=scroll.scrollHeight; scroll.dispatchEvent(new Event('scroll')); window.anchorMessage=document.querySelector('.conversation-pane .transcript') })()`)
        await leaveAndReturn(true)
        const after = await page.evaluate(`(() => { cancelAnimationFrame(window.entryFrame); const scroll = document.querySelector('.workspace__scroll'); return { distance: scroll.scrollHeight - scroll.clientHeight - scroll.scrollTop, sameMessage: window.anchorMessage === document.querySelector('.conversation-pane .transcript'), samples: window.entrySamples } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, distance: (decodeNumber)(record["distance"]), sameMessage: (decodeBoolean)(record["sameMessage"]), samples: (decodeArray(decodeNumber))(record["samples"]) } })
        expect(after.distance, `${label} a reader who left at the tail lands at the latest message`).toBeLessThanOrEqual(2)
        expect(after.sameMessage, `${label} the Conversation remounts only while its route is active`).toBe(false)
        expect(after.samples.length, `${label} sampled visible frames`).toBeGreaterThan(0)
        expect(Math.max(...after.samples), `${label} no visible frame at an inherited position`).toBeLessThanOrEqual(48)

        const scrolled = await page.evaluate(`(() => { const scroll=document.querySelector('.workspace__scroll'); scroll.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY:-300})); scroll.scrollTop=Math.max(0, scroll.scrollHeight - scroll.clientHeight - 300); scroll.dispatchEvent(new Event('scroll')); return scroll.scrollHeight - scroll.clientHeight - scroll.scrollTop })()`, decodeNumber)
        expect(scrolled, label).toBeGreaterThanOrEqual(250)
        await Bun.sleep(300)
        const reading = await page.evaluate(readerAnchor, decodeAnchor)
        await leaveAndReturn(false)
        await expectAnchorRestored(page, reading, `${label} a reader who scrolled up`)

        await page.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); scroll.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -300 })); scroll.scrollTop = 200; scroll.dispatchEvent(new Event('scroll')) })()`)
        await Bun.sleep(300)
        const held = await page.evaluate(`(() => new Promise(resolve => { const scroll = document.querySelector('.workspace__scroll'); const top = scroll.scrollTop; const bounds = scroll.getBoundingClientRect(); const anchor = [...document.querySelectorAll('.conversation-pane [data-message-id]')].find((row) => { const rect = row.getBoundingClientRect(); return rect.bottom > bounds.top && rect.top < bounds.bottom }); const anchorTop = anchor.getBoundingClientRect().top; document.querySelector('.conversation-pane').style.minHeight = '4200px'; setTimeout(() => resolve({ top, after: scroll.scrollTop, anchorShift: anchor.getBoundingClientRect().top - anchorTop, sameAnchor: document.contains(anchor) }), 400) }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), after: (decodeNumber)(record["after"]), anchorShift: (decodeNumber)(record["anchorShift"]), sameAnchor: (decodeBoolean)(record["sameAnchor"]) } })
        expect(held.sameAnchor, `${label} the visible row stays mounted`).toBe(true)
        expect(Math.abs(held.anchorShift), `${label} a deliberate scroll-up is not forced back: the visible row does not move on screen`).toBeLessThanOrEqual(2)
        expect(held.after, `${label} the reader is not snapped back to the tail`).toBeLessThan(held.top + 400)
    } finally { await page.close() }
  }, 90_000)
})

const readerAnchor = `(() => { const scroll = document.querySelector('.workspace__scroll'); const bounds = scroll.getBoundingClientRect(); const row = [...scroll.querySelectorAll('.transcript [data-message-id]')].find((candidate) => { const y = candidate.getBoundingClientRect().top; return y >= bounds.top && y < bounds.bottom }); return { top: scroll.scrollTop, max: scroll.scrollHeight - scroll.clientHeight, key: row?.dataset.messageId ?? null, offset: row ? row.getBoundingClientRect().top - bounds.top : 0 } })()`
const decodeAnchor = (value: unknown) => { const record = decodeRecord(value); return { top: decodeNumber(record["top"]), max: decodeNumber(record["max"]), key: decodeNullable(decodeString)(record["key"]), offset: decodeNumber(record["offset"]) } }
const anchorRow = (key: string) => `(() => { const scroll = document.querySelector('.workspace__scroll'); const row = scroll.querySelector('.transcript [data-message-id="${key}"]'); return { top: scroll.scrollTop, max: scroll.scrollHeight - scroll.clientHeight, key: row ? '${key}' : null, offset: row ? row.getBoundingClientRect().top - scroll.getBoundingClientRect().top : 0 } })()`

async function expectAnchorRestored(page: Pick<Page, "evaluate">, before: ReturnType<typeof decodeAnchor>, label: string) {
  if (before.key === null) {
    const after = await page.evaluate(readerAnchor, decodeAnchor)
    expect(Math.abs(after.top - Math.min(before.top, after.max)), `${label} restores the reading position`).toBeLessThanOrEqual(2)
    return
  }
  const after = await page.evaluate(anchorRow(before.key), decodeAnchor)
  expect(after.key, `${label} keeps the reading anchor row mounted`).toBe(before.key)
  const clamped = after.top >= after.max - 1 && after.offset > before.offset
  if (!clamped) expect(Math.abs(after.offset - before.offset), `${label} restores the reading anchor offset`).toBeLessThanOrEqual(2)
}

async function capture(page: { screenshot(): Promise<string> }, name: string) {
  await Bun.write(`${captures}${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}

function motionDurations(computed: string, reduced: boolean) {
  const milliseconds = computed.split(",").map((duration) => Math.round(Number.parseFloat(duration) * 1000))
  return reduced ? milliseconds.every((duration) => duration <= 150) : milliseconds.length === 2 && milliseconds[0] === 140 && milliseconds[1] === 220
}

async function until(page: Pick<Page, "evaluate">, expression: string) {
  for (let attempt = 0; attempt < 80; attempt += 1) {
    if (await page.evaluate(`Boolean(${expression})`, decodeBoolean).catch(() => false)) return
    await Bun.sleep(100)
  }
  throw new Error(`Timed out waiting for ${expression}`)
}

async function ready() {
  return fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)
}

function requireBrowser() {
  if (!browser) throw new Error("Browser did not start")
  return browser
}

async function openSheet(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>) {
  await until(page, `document.querySelector('.top-bar__switcher') !== null`)
  await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  await until(page, `document.querySelector('.overlay--sessions-sheet') !== null`)
}

async function closeSheet(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>) {
  await page.pressEscape()
  await until(page, `document.querySelector('.overlay--sessions-sheet') === null`)
}
