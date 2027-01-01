import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { SITEMAP_PATHS } from "../src/seo/sitemap"
import { PUBLIC_ROUTE_PATTERNS, REMOTE_ROUTE_PATHS } from "../src/routes"
import { REMOTE_SCENARIOS, type RemoteScenario } from "./remote-scenarios"
import { current, editor, element, idle, named, nav, screen, tabs, tap } from "./phone-connected-actions"
import { caseLimit, launchBrowser, until, type Page, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4197
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable before running the design contract suite.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60 && !(await ready()); attempt += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start the design contract server")
  browser = await launchBrowser(browserPath, 1440, 900)
  const page = await browser.openPage()
  await page.navigate(url(SITEMAP_PATHS[0]!))
  await page.evaluate(`new Promise(resolve => { const check = () => document.querySelector("#main") ? resolve(true) : requestAnimationFrame(check); check() })`)
  await page.close()
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

describe("web design contract inventory", () => {
  test("covers every current public route and named router entry", async () => {
    const routerPaths = [...PUBLIC_ROUTE_PATTERNS]
    const missing = missingRoutePatterns(SITEMAP_PATHS, routerPaths)
    expect(missing).toEqual([])
    expect(routerPaths.filter((path) => !path.endsWith("/*slug") && !SITEMAP_PATHS.includes(path))).toEqual([])
    expect(SITEMAP_PATHS.length).toBeGreaterThan(0)

    const page = await requireBrowser().openPage()
    for (const path of SITEMAP_PATHS) {
      await page.navigate(url(path))
      for (let attempt = 0; attempt < 50 && !(await page.evaluate(`document.querySelector("#main") instanceof HTMLElement`)); attempt += 1) await Bun.sleep(100)
      const rendered = await page.evaluate(`(() => {
        const main = document.querySelector("#main")
        if (!(main instanceof HTMLElement)) throw new Error("public route has no main landmark")
        return {
          title: main.querySelector("h1")?.textContent?.trim() ?? "",
          notFound: main.querySelector(".not-found__card") !== null,
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
          activeNav: [...document.querySelectorAll('nav[aria-label="Primary"] .nav__link--active')].map(link => link.getAttribute('aria-current') === 'page' ? link.textContent.trim() : 'missing aria-current').join(', '),
        }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, title: (decodeString)(record["title"]), notFound: (decodeBoolean)(record["notFound"]), overflow: (decodeBoolean)(record["overflow"]), activeNav: (decodeString)(record["activeNav"]) } })
      expect({ path, ...rendered }).toMatchObject({ path, notFound: false, overflow: false })
      expect({ path, title: rendered.title }).toEqual({ path, title: expect.any(String) })
      expect(rendered.title.length).toBeGreaterThan(0)
      expect(rendered.activeNav, path).toBe(path === "/" ? "Home" : path === "/docs/installation" ? "Install" : path.startsWith("/docs") ? "Docs" : "Changelog")
    }
    await page.navigate(url("/not-a-route"))
    expect(await page.evaluate(`document.querySelector("#main .not-found__card") !== null`)).toBe(true)
    await page.close()
  }, 60_000)

  test("rejects a missing route-pattern mapping instead of silently shrinking route coverage", () => {
    expect(missingRoutePatterns(["/", "/docs/quickstart"], ["/", "/docs/*slug"])).toEqual([])
    expect(missingRoutePatterns(["/", "/docs/quickstart"], ["/", "/docs"])).toEqual(["/docs/quickstart"])
  })

  test("renders every live remote fixture state within its route and viewport", async () => {
    const remoteRoutes: readonly string[] = REMOTE_ROUTE_PATHS
    const fixtureViews = new Set(REMOTE_SCENARIOS.map((scenario) => fixturePath(scenario)))
    expect([...fixtureViews].filter((path) => !remoteRoutes.includes(path))).toEqual([])
    expect(remoteRoutes.filter((path) => !fixtureViews.has(path))).toEqual([])

    const page = await requireBrowser().openPage()
    for (const scenario of REMOTE_SCENARIOS) {
      const phone = scenario.viewport === 390
      if (phone) await page.setMobileViewport(scenario.viewport, 900)
      if (!phone) await page.setViewport(scenario.viewport, 900)
      const expectedScenario = `${scenario.name}-${scenario.viewport}`
      await page.navigate(`${url("/verify/remote.html")}?scenario=${expectedScenario}`)
      const mount = phone ? 'main.pd-access h1, main.phone .phone__page[aria-busy="false"]' : ".app, main.sign-in"
      await until(page, `new URLSearchParams(location.search).get("scenario") === ${JSON.stringify(expectedScenario)} && document.documentElement.dataset.theme === ${JSON.stringify(scenario.theme)} && !!${element(mount)}`)
      const state = await page.evaluate(`(() => ({
        scenario: new URLSearchParams(location.search).get("scenario"),
        theme: document.documentElement.dataset.theme ?? "",
        background: getComputedStyle(document.documentElement).getPropertyValue("--yc-plane-canvas").trim(),
        ink: getComputedStyle(document.documentElement).getPropertyValue("--yc-ink").trim(),
        overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
        path: document.querySelector(".app")?.className ?? "",
        pathname: location.pathname,
        sessionID: new URLSearchParams(location.search).get("session_id"),
        deviceID: new URLSearchParams(location.search).get("device_id"),
        signIn: document.querySelector('main.sign-in, main.pd-access[data-phone-screen="signin"]') !== null,
      }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, scenario: (decodeNullable(decodeString))(record["scenario"]), theme: (decodeString)(record["theme"]), background: (decodeString)(record["background"]), ink: (decodeString)(record["ink"]), overflow: (decodeBoolean)(record["overflow"]), path: (decodeString)(record["path"]), pathname: (decodeString)(record["pathname"]), sessionID: (decodeNullable(decodeString))(record["sessionID"]), deviceID: (decodeNullable(decodeString))(record["deviceID"]), signIn: (decodeBoolean)(record["signIn"]) } })
      expect({ id: scenario.id, scenario: state.scenario }).toEqual({ id: scenario.id, scenario: expectedScenario })
      expect({ id: scenario.id, theme: state.theme }).toEqual({ id: scenario.id, theme: scenario.theme })
      expect(state.background).not.toBe("")
      expect(state.ink).not.toBe("")
      expect({ id: scenario.id, overflow: state.overflow }).toEqual({ id: scenario.id, overflow: false })
      // A signed-out browser sees only the sign-in screen, on every remote route.
      expect({ id: scenario.id, signIn: state.signIn }).toEqual({ id: scenario.id, signIn: scenario.account === "signedout" })
      if (!state.signIn) expect(state.pathname).toBe(fixturePath(scenario))
      if (phone) await checkPhoneRoute(page, scenario)
      if (!phone && !state.signIn) expect(state.path).toContain(`app--${scenario.view === "chat" ? scenario.noSelection ? "conversation" : "selected" : scenario.view}`)
      if (!state.signIn && scenario.view === "chat" && !scenario.noSelection) expect({ sessionID: state.sessionID, deviceID: state.deviceID }).toEqual({ sessionID: "ses_fixture", deviceID: "dev_studio" })
      if (!phone && !state.signIn) {
        const title = scenario.view === "usage" ? "Usage" : scenario.view === "settings" ? "Settings" : scenario.view === "projects" ? "Projects" : scenario.view === "workspaces" ? "Workspaces" : scenario.view === "sessions" ? "Sessions" : undefined
        const switcher = await page.evaluate(`(() => { const trigger = document.querySelector('.top-bar__switcher'); const box = trigger?.getBoundingClientRect(); return { present: trigger !== null && box.width > 0, title: trigger?.querySelector('.top-bar__title')?.textContent?.trim() ?? '' } })()`, (value: unknown) => { const record = decodeRecord(value); return { present: decodeBoolean(record["present"]), title: decodeString(record["title"]) } })
        expect({ id: scenario.id, present: switcher.present }).toEqual({ id: scenario.id, present: true })
        if (title !== undefined) expect({ id: scenario.id, title: switcher.title }).toEqual({ id: scenario.id, title })
        else expect(switcher.title).not.toBe("")
      }
      const surface = phone ? 'document.querySelector("main.phone").innerText' : scenario.connection === "offline" ? `document.querySelector('.remote-connection[role="status"]')?.getAttribute('aria-label') ?? ''` : "document.body.innerText"
      const ready = async () => {
        const text = await page.evaluate(surface, decodeString)
        return scenario.expectedText.every(expected => text.includes(expected))
      }
      await page.evaluate(`document.querySelectorAll('.preferences__more:not([open]) summary, .usage-more:not([open]) summary').forEach(node => node.click())`)
      for (let attempt = 0; attempt < 50 && !(await ready()); attempt += 1) await Bun.sleep(100)
      const visibleText = await page.evaluate(surface, decodeString)
      for (const expected of scenario.expectedText) {
        expect({ id: scenario.id, missing: visibleText.includes(expected) ? undefined : expected }).toEqual({ id: scenario.id, missing: undefined })
      }
      if (phone) await checkPhoneDetails(page, scenario)
      if (!phone && scenario.name === "coordination-projects") {
        for (const [project, title] of [["Release train", "Release lead"], ["Docs sweep", "Spare research session"]]) {
          expect(await page.evaluate(`(() => {
            const master = document.querySelector('button[aria-label="Open Master conversation for ${project}"]')
            return master?.getClientRects().length && !master.disabled ? master.innerText.trim() : null
          })()`)).toBe(title)
        }
      }
      for (const subpage of scenario.subpages ?? []) {
        await page.evaluate(`location.hash = ${JSON.stringify(subpage.hash)}`)
        const subSettled = `location.hash === ${JSON.stringify(subpage.hash)} && ${JSON.stringify(subpage.expectedText)}.every((text) => document.body.innerText.includes(text))`
        for (let attempt = 0; attempt < 50 && !(await page.evaluate(subSettled)); attempt += 1) {
          await page.evaluate(`document.querySelectorAll('.preferences__more:not([open]) summary, .usage-more:not([open]) summary').forEach(node => node.click())`)
          await Bun.sleep(100)
        }
        const subText = await page.evaluate(surface, decodeString)
        for (const expected of subpage.expectedText) {
          expect({ id: `${scenario.id}${subpage.hash}`, missing: subText.includes(expected) ? undefined : expected }).toEqual({ id: `${scenario.id}${subpage.hash}`, missing: undefined })
        }
        expect({ id: `${scenario.id}${subpage.hash}`, overflow: await page.evaluate("document.documentElement.scrollWidth > document.documentElement.clientWidth", decodeBoolean) }).toEqual({ id: `${scenario.id}${subpage.hash}`, overflow: false })
        if (phone && subpage.hash === "#settings/workspace") {
          await openPhone(page, "Autonomy", "autonomy")
          await phoneText(page, ["Permissions", "Guardrails", "Answers"])
          await openPhone(page, "Back", "setworkspace")
          await openPhone(page, "Session goal", "goal")
          await phoneText(page, ["Mobile refactor", "Active"])
        }
      }
    }
    await page.close()
  }, caseLimit)

  test("keeps computed public geometry, theme tokens, and controls within representative viewports", async () => {
    const page = await requireBrowser().openPage()
    for (const [path, width, height] of [
      ["/", 1440, 900],
      ["/docs/quickstart", 768, 1024],
      ["/changelog", 390, 844],
    ] as const) {
      for (const theme of ["light", "dark"] as const) {
        await page.setViewport(width, height)
        await page.navigate(url(path))
        for (let attempt = 0; attempt < 50 && !await page.evaluate(`document.querySelector("#main") !== null && document.querySelector(".site-footer") !== null`); attempt += 1) await Bun.sleep(50)
        const geometry = await page.evaluate(`(() => {
          document.documentElement.dataset.theme = ${JSON.stringify(theme)}
          const main = document.querySelector("#main")
          const footer = document.querySelector(".site-footer")
          if (!(main instanceof HTMLElement) || !(footer instanceof HTMLElement)) throw new Error("public shell landmarks missing")
          const content = main.querySelector(".docs-shell, .hero .container, .features .container, .install .container")
          const footerContent = footer.querySelector(".container")
          if (!(content instanceof HTMLElement) || !(footerContent instanceof HTMLElement)) throw new Error("aligned content containers missing")
          const box = (element) => { const rect = element.getBoundingClientRect(); return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom } }
          return {
            theme: document.documentElement.dataset.theme ?? "",
            background: getComputedStyle(document.documentElement).getPropertyValue("--yc-plane-canvas").trim(),
            ink: getComputedStyle(document.documentElement).getPropertyValue("--yc-ink").trim(),
            overflow: document.documentElement.scrollWidth > innerWidth,
            content: box(content),
            footer: box(footerContent),
            controls: [...document.querySelectorAll("#main button, #main a.button")].filter(element => element instanceof HTMLElement && getComputedStyle(element).display !== "none" && element.getBoundingClientRect().width > 0 && element.getBoundingClientRect().height > 0).map(box),
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, theme: (decodeString)(record["theme"]), background: (decodeString)(record["background"]), ink: (decodeString)(record["ink"]), overflow: (decodeBoolean)(record["overflow"]), content: ((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]) } })(record["content"]), footer: ((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]) } })(record["footer"]), controls: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]) } }))(record["controls"]) } })
        expect(geometry.theme).toBe(theme)
        expect(geometry.background).not.toBe("")
        expect(geometry.ink).not.toBe("")
        expect(geometry.overflow).toBe(false)
        expect(geometry.content.left).toBeGreaterThanOrEqual(0)
        expect(geometry.content.right).toBeLessThanOrEqual(width)
        expect(geometry.footer.left).toBeGreaterThanOrEqual(0)
        expect(geometry.footer.right).toBeLessThanOrEqual(width)
        expect(Math.abs(geometry.content.left - geometry.footer.left)).toBeLessThanOrEqual(1)
        expect(Math.abs(geometry.content.right - geometry.footer.right)).toBeLessThanOrEqual(1)
        expect(geometry.controls.every((control) => control.left >= 0 && control.right <= width && control.bottom > control.top)).toBe(true)
      }
    }
    for (const [path, width, height, short] of [["/not-a-route", 1440, 900, true], ["/docs/quickstart", 390, 844, false]] as const) {
      await page.setViewport(width, height)
      await page.navigate(url(path))
      const footer = await page.evaluate(`(() => {
        const element = document.querySelector(".site-footer")
        const main = document.querySelector("#main")
        if (!(element instanceof HTMLElement) || !(main instanceof HTMLElement)) throw new Error("public page landmarks missing")
        const rect = element.getBoundingClientRect()
        return { top: rect.top, bottom: rect.bottom, position: getComputedStyle(element).position, short: document.documentElement.scrollHeight <= innerHeight, mainBottom: main.getBoundingClientRect().bottom, scrollHeight: document.documentElement.scrollHeight }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]), position: (decodeString)(record["position"]), short: (decodeBoolean)(record["short"]), mainBottom: (decodeNumber)(record["mainBottom"]), scrollHeight: (decodeNumber)(record["scrollHeight"]) } })
      expect(footer.short).toBe(short)
      expect(footer.position).not.toBe("fixed")
      expect(footer.position).not.toBe("sticky")
      if (short) expect(Math.abs(footer.bottom - height)).toBeLessThanOrEqual(1)
      else {
        expect(footer.scrollHeight).toBeGreaterThan(height)
        expect(footer.top).toBeGreaterThanOrEqual(footer.mainBottom - 1)
        expect(footer.bottom).toBeGreaterThan(height)
      }
    }

    await page.setMobileViewport(390, 700)
    await page.navigate(`${url("/verify/remote.html")}?view=settings`)
    await until(page, `${screen} === "settings" && !!${named("Appearance")}`)
    await idle(page)
    const ownership = await page.evaluate(`(() => {
      document.querySelector(".fixture__banner")?.remove()
      document.querySelector(".fixture__controls")?.remove()
      const fixture = document.querySelector(".fixture")
      if (fixture instanceof HTMLElement) { fixture.style.minHeight = "0"; fixture.style.height = "100dvh"; fixture.style.overflow = "hidden" }
      const candidates = [document.scrollingElement, ...document.querySelectorAll(".fixture,.phone,.phone__scroll,.phone__page,.pd-settings")].filter(element => element instanceof HTMLElement)
      const owners = candidates.filter(element => element.scrollHeight > element.clientHeight + 1 && ["auto", "scroll"].includes(getComputedStyle(element).overflowY)).length
      const scroll = document.querySelector("main.phone")
      const scrollStyle = scroll ? getComputedStyle(scroll) : undefined
      const outerInset = scrollStyle ? [scrollStyle.paddingTop, scrollStyle.paddingRight, scrollStyle.paddingBottom, scrollStyle.paddingLeft].every((value) => value === "0px") : false
      const outerHidden = scrollStyle?.overflowY === "hidden"
      const sections = [...document.querySelectorAll(".phone__page > .pd-settings")].filter(element => element instanceof HTMLElement && element.getBoundingClientRect().width > 0).slice(0, 4)
      return { owners, outerInset, outerHidden, documentScrollable: document.documentElement.scrollHeight > document.documentElement.clientHeight && ["auto", "scroll"].includes(getComputedStyle(document.documentElement).overflowY), edges: sections.map(element => { const rect = element.getBoundingClientRect(); return { left: rect.left, right: rect.right } }) }
    })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, owners: (decodeNumber)(record["owners"]), outerInset: (decodeBoolean)(record["outerInset"]), outerHidden: (decodeBoolean)(record["outerHidden"]), documentScrollable: (decodeBoolean)(record["documentScrollable"]), edges: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]) } }))(record["edges"]) } })
    expect(ownership.owners).toBe(1)
    expect(ownership.outerInset).toBe(true)
    expect(ownership.outerHidden).toBe(true)
    expect(ownership.documentScrollable).toBe(false)
    expect(ownership.edges.length).toBe(3)
    expect(ownership.edges[0]).toEqual({ left: 20, right: 370 })
    expect(ownership.edges.every((edge) => Math.abs(edge.left - ownership.edges[0]!.left) <= 1 && Math.abs(edge.right - ownership.edges[0]!.right) <= 1)).toBe(true)

    await page.navigate(`${url("/verify/remote.html")}?scenario=conversation-workspace-390`)
    await until(page, `${screen} === "focus" && !!${element(editor)}`)
    await openPhone(page, "Back", "sessions")
    await openPhone(page, "Explore", "explore")
    await openPhone(page, "Settings", "settings")
    await openPhone(page, "Appearance", "setappearance")
    await openPhone(page, "Theme", "themes")
    await tap(page, named("Color scheme"))
    await until(page, `!!document.querySelector('dialog[open] [role="listbox"]')`)
    await idle(page)
    const dropdown = await page.evaluate(`(() => {
      const trigger = document.querySelector('[aria-label="Color scheme"]')
      const list = document.querySelector('[role="listbox"]')
      if (!(trigger instanceof HTMLElement) || !(list instanceof HTMLElement)) return { expanded: false, withinViewport: false }
      const rect = list.getBoundingClientRect()
      return { expanded: trigger.getAttribute("aria-expanded") === "true", withinViewport: rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight }
    })()`)
    expect(dropdown).toEqual({ expanded: true, withinViewport: true })
    expect(await page.evaluate(`document.querySelector('dialog[open]').contains(document.activeElement)`)).toBe(true)
    await page.pressEscape()
    await until(page, `!document.querySelector('dialog[open]')`)
    await idle(page)
    expect(await page.evaluate(`document.querySelector('[aria-label="Color scheme"]')?.getAttribute("aria-expanded") === "false" && document.activeElement?.getAttribute("aria-label") === "Color scheme"`)).toBe(true)

    await page.close()
  }, 60_000)

  test("fills the desk between gutters for data screens and the Focus host, lays Settings edge-to-edge with a 304px rail and centered 865px column, and centers the Focus track", async () => {
    const page = await requireBrowser().openPage()
    for (const width of [1599, 1600, 1920, 2000, 2560]) {
      await page.setViewport(width, 1000)
      for (const [view, selector] of [
        ["sessions", ".app--sessions .workspace__scroll > .route-panel--active"],
        ["usage", ".app--usage .workspace__scroll > .route-panel--active"],
        ["settings", ".app--settings .workspace__scroll > .route-panel--active > .preferences"],
        ["chat", '.workspace__scroll > .remote-conversation-view.route-panel--active > .conversation-pane[data-session-view="focus"]'],
      ] as const) {
        await page.navigate(url(`/verify/remote.html?view=${view}`))
        for (let attempt = 0; attempt < 100 && !await page.evaluate(`document.querySelector('.workspace__scroll') !== null`); attempt += 1) await Bun.sleep(50)
        for (let attempt = 0; attempt < 100 && !await page.evaluate(`document.querySelector(${JSON.stringify(selector)}) !== null`); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`JSON.stringify({ view: document.querySelector('.app')?.className ?? '', found: document.querySelector(${JSON.stringify(selector)}) !== null })`), `${view} ${width} mounted`).toContain('"found":true')
        const geometry = await page.evaluate(`(() => {
          const element = document.querySelector(${JSON.stringify(selector)})
          const scroll = document.querySelector('.workspace__scroll')
          const box = element.getBoundingClientRect()
          const host = scroll.getBoundingClientRect()
          const styles = getComputedStyle(scroll)
          return {
            width: Math.round(box.width),
            available: Math.round(scroll.clientWidth - parseFloat(styles.paddingLeft) - parseFloat(styles.paddingRight)),
            gutter: parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--yc-gutter')),
            overflow: document.documentElement.scrollWidth > innerWidth,
            startAligned: Math.abs(box.left - host.left - parseFloat(styles.paddingLeft)) <= 1,
            centered: Math.abs((box.left - host.left - parseFloat(styles.paddingLeft)) - (host.left + scroll.clientWidth - box.right - parseFloat(styles.paddingRight))) <= 1,
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), available: (decodeNumber)(record["available"]), gutter: (decodeNumber)(record["gutter"]), overflow: (decodeBoolean)(record["overflow"]), startAligned: (decodeBoolean)(record["startAligned"]), centered: (decodeBoolean)(record["centered"]) } })
        expect(geometry.overflow, `${view} ${width}`).toBe(false)
        if (view !== "settings" && view !== "chat") expect(geometry.startAligned, `${view} ${width}`).toBe(true)
        expect(geometry.gutter, `${view} ${width}`).toBe(width >= 1600 ? 48 : 40)
        if (view === "settings") {
          expect(geometry.startAligned, `${view} ${width}`).toBe(true)
          expect(geometry.width, `${view} ${width}`).toBeGreaterThanOrEqual(geometry.available - 1)
          const prefs = await page.evaluate(`(() => {
            const scroll = document.querySelector('.workspace__scroll')
            const scrollStyle = getComputedStyle(scroll)
            const panel = document.querySelector('.app--settings .route-panel--active')
            const rail = panel.querySelector('.preferences__rail').getBoundingClientRect()
            const body = panel.querySelector('.preferences__body')
            const bodyBox = body.getBoundingClientRect()
            const bodyStyle = getComputedStyle(body)
            const inner = panel.querySelector('.preferences__inner').getBoundingClientRect()
            const heading = panel.querySelector('.preferences__heading').getBoundingClientRect()
            const sections = [...panel.querySelectorAll('.preferences__inner > .settings > .preferences__group')]
            const padLeft = parseFloat(bodyStyle.paddingLeft)
            const padRight = parseFloat(bodyStyle.paddingRight)
            const bodyContentWidth = body.clientWidth - padLeft - padRight
            const leftGap = inner.left - bodyBox.left - padLeft
            const rightGap = bodyBox.left + body.clientWidth - inner.right - padRight
            const aligned = box => Math.abs(box.left - inner.left) <= 1 && Math.abs(box.right - inner.right) <= 1
            return {
              outerFlush: [scrollStyle.paddingTop, scrollStyle.paddingRight, scrollStyle.paddingBottom, scrollStyle.paddingLeft].every((value) => value === '0px') && scrollStyle.overflowY === 'hidden',
              railWidth: Math.round(rail.width),
              innerWidth: Math.round(inner.width),
              expectedInner: Math.round(Math.min(865, bodyContentWidth)),
              centered: Math.abs(leftGap - rightGap) <= 1,
              sectionsAligned: inner.width > 0 && aligned(heading) && sections.length > 0 && sections.every(section => aligned(section.getBoundingClientRect())),
            }
          })()`, (value: unknown) => {
            const record = decodeRecord(value)
            return {
              outerFlush: decodeBoolean(record["outerFlush"]),
              railWidth: decodeNumber(record["railWidth"]),
              innerWidth: decodeNumber(record["innerWidth"]),
              expectedInner: decodeNumber(record["expectedInner"]),
              centered: decodeBoolean(record["centered"]),
              sectionsAligned: decodeBoolean(record["sectionsAligned"]),
            }
          })
          expect(prefs.outerFlush, `Settings edge-to-edge ${width}`).toBe(true)
          expect(prefs.railWidth, `Settings rail ${width}`).toBe(304)
          expect(prefs.innerWidth, `Settings column ${width}`).toBe(prefs.expectedInner)
          expect(prefs.innerWidth, `Settings max column ${width}`).toBeLessThanOrEqual(865)
          expect(prefs.centered, `Settings column centered ${width}`).toBe(true)
          expect(prefs.sectionsAligned, `Settings heading and sections ${width}`).toBe(true)
          continue
        }
        if (view === "chat") {
          expect(geometry.centered, `${view} ${width}`).toBe(true)
          expect(geometry.width, `Focus ${width}`).toBe(Math.min(width >= 1600 ? 1080 : 1000, geometry.available))
          expect(await page.evaluate(`document.querySelector('.remote-conversation-view.route-panel--active').getBoundingClientRect().width`, decodeNumber), `Focus host ${width}`).toBeGreaterThanOrEqual(geometry.available - 1)
          continue
        }
        expect(geometry.width, `${view} ${width}`).toBeGreaterThanOrEqual(geometry.available - 1)
      }
    }
    await page.close()
  }, 60_000)

  test("renders the desk and sheet plane steps, 3:1 pane separators and a running status mark that stops under reduced motion", async () => {
    const page = await requireBrowser().openPage()
    const measure = `(() => {
      const lum = (value) => value.match(/[\\d.]+/g).slice(0, 3).map(Number).map((c) => value.startsWith('color(') ? c : c / 255).map((c) => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4).reduce((sum, c, i) => sum + c * [0.2126, 0.7152, 0.0722][i], 0)
      const ratio = (a, b) => { const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x); return (hi + 0.05) / (lo + 0.05) }
      const desk = getComputedStyle(document.querySelector('.app')).backgroundColor
      const row = getComputedStyle(document.querySelector('.composer-resident .composer__body') ?? document.querySelector('.composer__body'))
      // The Focus reads on the desk itself; the raised composer card is its sheet plane.
      const sheet = row.backgroundColor
      return { deskToSheet: ratio(desk, sheet), edgeOnDesk: ratio(row.borderTopColor, desk), edgeOnSheet: ratio(row.borderTopColor, sheet), edgeOnRaised: ratio(row.borderTopColor, row.backgroundColor) }
    })()`
    const animations = `document.getAnimations().filter((animation) => animation.playState === 'running').map((animation) => {
      const timing = animation.effect.getComputedTiming()
      const frames = animation.effect.getKeyframes()
      return { name: animation.animationName ?? animation.transitionProperty ?? '', loop: timing.iterations === Infinity, duration: Number(timing.duration) || 0, travel: frames.some((frame) => (frame.transform && frame.transform !== 'none') || (frame.translate && frame.translate !== 'none')) }
    })`
    const decodeAnimations = decodeArray((value: unknown) => { const record = decodeRecord(value); return { name: decodeString(record["name"]), loop: decodeBoolean(record["loop"]), duration: decodeNumber(record["duration"]), travel: decodeBoolean(record["travel"]) } })
    try {
      for (const theme of ["light", "dark"] as const) {
        for (const reduced of [false, true]) {
          await page.setViewport(1440, 900)
          await page.setColorScheme(theme)
          await page.setReducedMotion(reduced)
          await page.navigate(url(`/verify/remote.html?scenario=conversation-tool-terminal-output-1440&theme=${theme}`))
          await until(page, `document.querySelector('.app .composer__body') !== null && document.body.innerText.includes('Test Suite Execution Output')`)
          // The idle composer edge carries the 3:1 boundary; while running the processing glow replaces it (W39).
          const planes = await page.evaluate(measure, (value: unknown) => { const record = decodeRecord(value); return { deskToSheet: decodeNumber(record["deskToSheet"]), edgeOnDesk: decodeNumber(record["edgeOnDesk"]), edgeOnSheet: decodeNumber(record["edgeOnSheet"]), edgeOnRaised: decodeNumber(record["edgeOnRaised"]) } })
          await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find((button) => button.textContent.trim() === 'Simulate streaming step').click()`)
          await until(page, `document.querySelector('.transcript-activity__typing') !== null`)
          await Bun.sleep(400)
          if (theme === "light") expect(planes.deskToSheet, theme).toBeGreaterThanOrEqual(1.04)
          for (const key of ["edgeOnDesk", "edgeOnSheet", "edgeOnRaised"] as const) expect(planes[key], `${theme} ${key}`).toBeGreaterThanOrEqual(3)
          const running = await page.evaluate(animations, decodeAnimations)
          if (!reduced) {
            expect(running.filter((animation) => animation.loop).length, theme).toBeGreaterThanOrEqual(1)
            continue
          }
          expect(running.filter((animation) => animation.loop || animation.travel), `${theme} reduced`).toEqual([])
          expect(running.filter((animation) => animation.duration > 150), `${theme} reduced`).toEqual([])
          await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
          await until(page, `document.querySelector('.overlay--sessions-sheet a[href="/remote/sessions"]') !== null`)
          const exit = await page.evaluate(`new Promise((resolve) => {
            const start = performance.now()
            document.querySelector('.overlay--sessions-sheet a[href="/remote/sessions"]').click()
            const check = () => !document.querySelector('.route-panel--exiting') && location.pathname === '/remote/sessions' ? resolve(performance.now() - start) : performance.now() - start > 2000 ? resolve(-1) : requestAnimationFrame(check)
            check()
          })`, decodeNumber)
          expect(exit, `${theme} reduced exit`).toBeGreaterThanOrEqual(0)
          expect(exit, `${theme} reduced exit`).toBeLessThan(140)
        }
      }
    } finally {
      await page.setReducedMotion(false)
      await page.close()
    }
  }, 60_000)

  test("keeps the handoff viewport matrix usable on public and remote surfaces", async () => {
    const page = await requireBrowser().openPage()
    for (const [width, height] of [[320, 568], [360, 740], [430, 932], [1024, 1366], [1280, 800], [1920, 1080]] as const) {
      for (const theme of width === 1024 ? ["light", "dark"] as const : ["light"] as const) {
        await page.setViewport(width, height)
        for (const path of ["/", "/docs/quickstart", "/changelog", "/verify/remote.html?view=chat", "/verify/remote.html?view=settings"]) {
          await page.navigate(url(path))
          const phone = width < 768
          const remote = path.startsWith("/verify/")
          const composer = phone ? `.phone-compose ${editor}` : ".composer"
          const settings = phone ? '.phone[data-phone-screen="settings"] .pd-settings' : ".preferences__body"
          await until(page, `!!${element(!remote ? "#main" : path.includes("view=chat") ? composer : settings)}`)
          if (remote && phone) await idle(page)
          const layout = await page.evaluate(`(() => {
            document.documentElement.dataset.theme = ${JSON.stringify(theme)}
            const visible = (element) => element instanceof HTMLElement && getComputedStyle(element).visibility !== 'hidden' && getComputedStyle(element).display !== 'none' && element.getBoundingClientRect().width > 0 && element.getBoundingClientRect().height > 0
            const controls = [...document.querySelectorAll('.app-header button, .app-header a, .activity-bar a, .bottom-nav a, .site-header button, .site-header a, .phone__header button, .phone__tabs button, .phone-compose button')].filter(visible)
            return {
              overflow: document.documentElement.scrollWidth > innerWidth,
              escaped: controls.filter(element => { const box = element.getBoundingClientRect(); return box.left < -1 || box.right > innerWidth + 1 }).map(element => element.getAttribute('aria-label') ?? element.textContent?.trim() ?? element.tagName),
              undersizedTabs: [...document.querySelectorAll('.activity-bar a, .phone__tabs button')].filter(visible).filter(element => { const box = element.getBoundingClientRect(); return box.width < 44 || box.height < 44 }).map(element => element.textContent?.trim() ?? ''),
              composer: visible(document.querySelector(${JSON.stringify(composer)})),
            }
          })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), escaped: (decodeArray(decodeString))(record["escaped"]), undersizedTabs: (decodeArray(decodeString))(record["undersizedTabs"]), composer: (decodeBoolean)(record["composer"]) } })
          if (phone && remote) {
            const chat = path.includes("view=chat")
            expect(await page.evaluate(`[document.querySelectorAll('${nav} button').length, document.querySelectorAll('${editor}').length]`)).toEqual(chat ? [0, 1] : [5, 0])
          }
          expect(layout.overflow, `${path} ${width}/${theme}`).toBe(false)
          expect(layout.escaped, `${path} ${width}/${theme}`).toEqual([])
          expect(layout.undersizedTabs, `${path} ${width}/${theme}`).toEqual([])
          if (path.includes("view=chat")) expect(layout.composer, `${path} ${width}/${theme}`).toBe(true)
        }
      }
    }
    await page.close()
  }, 60_000)
})

async function openPhone(page: Page, label: string, target: string) {
  await idle(page)
  await tap(page, named(label))
  await until(page, `${screen} === ${JSON.stringify(target)}`)
  await current(page, target)
}

async function phoneText(page: Page, expected: readonly string[]) {
  const text = await page.evaluate(`document.querySelector("main.phone").innerText`, decodeString)
  for (const value of expected) expect(text).toContain(value)
  expect(await page.evaluate(`document.querySelector(".phone__scroll").scrollWidth <= innerWidth`)).toBe(true)
}

async function checkPhoneRoute(page: Page, scenario: RemoteScenario) {
  const signedOut = scenario.account === "signedout"
  const target = signedOut ? "signin" : scenario.view === "chat" ? scenario.noSelection ? "home" : "focus"
    : scenario.view === "workspaces" ? "spaces" : scenario.name === "devices-enrollment" ? "setaccount" : scenario.view
  await current(page, target)
  expect(await page.evaluate(`document.querySelectorAll('.app, .top-bar__switcher, main.sign-in').length`), scenario.id).toBe(0)
  const chat = target === "focus"
  expect(await page.evaluate(`Array.from(document.querySelectorAll('${nav} button'), button => button.innerText.trim())`), scenario.id).toEqual(signedOut || chat ? [] : tabs)
  expect(await page.evaluate(`document.querySelectorAll('${editor}').length`), scenario.id).toBe(chat ? 1 : 0)
  const heading = chat ? ".phone__heading strong" : "main.phone h1"
  const title = await page.evaluate(`${element(heading)}?.innerText.trim()`, decodeString)
  const titles = { sessions: "Chats", usage: "Usage", spaces: "Workspaces", projects: "Projects", setaccount: "Profile & devices", settings: "Settings", home: "YCoding", signin: "Sign in to YCoding" }
  const expected = target === "focus" ? scenario.sessions.find(row => row.id === "ses_fixture")?.title : titles[target]
  if (expected === undefined) throw new Error(`${scenario.id}: missing expected phone title for ${target}`)
  expect(title, scenario.id).toBe(expected)
  if (signedOut) expect(await page.evaluate(`!!${named("Browser")} && !document.querySelector('.phone__header, .phone-transcript')`)).toBe(true)
}

async function checkPhoneDetails(page: Page, scenario: RemoteScenario) {
  if (scenario.name === "workspace-directory") {
    expect(await page.evaluate(`${named("auth-gate")}?.querySelector('.phone-row__value')?.innerText`)).toBe("Current")
  }
  if (scenario.name === "permission-guardrail-form-requests") {
    expect(await page.evaluate(`document.querySelectorAll('#pending-requests button.phone-row:not(:disabled)').length`)).toBe(3)
  }
  if (scenario.name === "coordination-projects") {
    for (const [project, master] of [["Release train", "Release lead"], ["Docs sweep", "Spare research session"]] as const) {
      await openPhone(page, project, "project")
      await phoneText(page, [project, "Master chat", "Members", "Activity"])
      expect(await page.evaluate(`${named("Master chat")}?.querySelector('small')?.innerText`)).toBe(master)
      expect(await page.evaluate(`${named("Master chat")}.disabled`)).toBe(false)
      await openPhone(page, "Back", "projects")
    }
  }
  if (scenario.name === "devices-enrollment") {
    await openPhone(page, "Account", "account")
    await openPhone(page, "Manage devices", "machines")
    await phoneText(page, ["Studio Mac", "Current", "Workstation-Box", "Offline", "Legacy-MacBook", "Revoked"])
    await openPhone(page, "Pair device", "pair")
    await until(page, `!!${named("Create enrollment code")}`)
    expect(await page.evaluate("window.remoteEnrollmentReport()")).toEqual([])
    await tap(page, named("Create enrollment code"))
    await until(page, `!!${named("Hide code")}`)
    await phoneText(page, ["enr_fixture_00000001", "Pairing code", "shown once"])
    expect(await page.evaluate(`!!Array.from(document.querySelectorAll('input[readonly]')).find(input => input.value === 'AAAA-BBBB-CCCC-DDDD-EEEE')`)).toBe(true)
    expect(await page.evaluate("window.remoteEnrollmentReport()")).toEqual(["create"])
  }
}

function missingRoutePatterns(paths: readonly string[], patterns: readonly string[]): readonly string[] {
  return paths.filter((path) => !patterns.some((pattern) => pattern === path || (pattern.endsWith("/*slug") && path.startsWith(pattern.slice(0, -"*slug".length)))))
}

function fixturePath(scenario: { readonly view: string; readonly noSelection?: boolean }): string {
  if (scenario.view === "chat") return scenario.noSelection ? "/remote" : "/remote/session"
  return `/remote/${scenario.view}`
}

function requireBrowser() {
  if (!browser) throw new Error("Browser was not initialized")
  return browser
}

function url(path: string): string {
  return `http://127.0.0.1:${port}${path}`
}

async function ready(): Promise<boolean> {
  try {
    return (await fetch(url("/verify/remote.html"))).ok
  } catch {
    return false
  }
}
