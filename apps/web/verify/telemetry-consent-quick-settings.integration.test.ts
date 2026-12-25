import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeBoolean, decodeRecord, launchBrowser } from "./cdp"

const port = 4879
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

type Browser = Awaited<ReturnType<typeof launchBrowser>>
type Page = Awaited<ReturnType<Browser["openPage"]>>

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Browser | undefined

const hideFixtureChrome = ".fixture__banner,.fixture__controls{display:none!important}"

const ready = () =>
  fetch(`http://127.0.0.1:${port}/verify/remote.html`).then(
    (response) => response.ok,
    () => false,
  )

const wait = async (page: Page, expression: string, label: string) => {
  for (let attempt = 0; attempt < 120; attempt += 1) {
    if (await page.evaluate(expression, decodeBoolean)) return
    await Bun.sleep(100)
  }
  throw new Error(`Timed out waiting for ${label}: ${expression}`)
}

const open = async (query: string, hash: string, width: number, height: number, readyExpr: string, label: string) => {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  if (width < 768) await page.setCoarsePointer(true)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}${hash}`)
  await page.evaluate(`(() => {
    const style = document.createElement("style")
    style.textContent = ${JSON.stringify(hideFixtureChrome)}
    document.head.append(style)
  })()`)
  await wait(page, readyExpr, label)
  await page.evaluate("document.fonts.ready.then(() => true)")
  return page
}

const consentGeometryExpr = `JSON.stringify((() => {
  const consent = document.querySelector(".telemetry-consent")
  const host = consent?.closest(".workspace")
  if (!consent || !host) return { present: false }
  const rect = consent.getBoundingClientRect()
  const hostRect = host.getBoundingClientRect()
  const buttons = [...consent.querySelectorAll("button")].map((button) => {
    const box = button.getBoundingClientRect()
    return {
      text: button.textContent?.trim() ?? "",
      visible: box.width > 0 && box.height > 0,
      insideHost: box.top >= hostRect.top - 1 && box.bottom <= hostRect.bottom + 1 && box.left >= hostRect.left - 1 && box.right <= hostRect.right + 1,
    }
  })
  return {
    present: true,
    height: Math.round(rect.height),
    insideHost: rect.top >= hostRect.top - 1 && rect.bottom <= hostRect.bottom + 1 && rect.left >= hostRect.left - 1 && rect.right <= hostRect.right + 1,
    insideViewport: rect.top >= -1 && rect.bottom <= window.innerHeight + 1 && rect.left >= -1 && rect.right <= window.innerWidth + 1,
    overflowX: document.documentElement.scrollWidth > window.innerWidth,
    buttons,
  }
})())`

const readRecord = async (page: Page, expression: string) =>
  decodeRecord(JSON.parse(String(await page.evaluate(expression))))

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 150 && !(await ready()); attempt += 1) await Bun.sleep(200)
  if (!(await ready())) throw new Error("Vite did not start the remote fixture server")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

describe("telemetry consent visibility, Quick settings #06, and Privacy #61", () => {
  test("telemetry consent stays visible and unclipped on Conversation scroll and settles on explicit choice", async () => {
    for (const [width, height] of [
      [1440, 900],
      [375, 812],
    ] as const) {
      const page = await open(
        "view=chat&telemetryConsent=undecided&session_id=ses_fixture&device_id=dev_studio",
        "",
        width,
        height,
        `!!document.querySelector(".telemetry-consent") && !!document.querySelector(".workspace__scroll")`,
        `chat consent at ${width}x${height}`,
      )
      try {
        const before = await readRecord(page, consentGeometryExpr)
        expect(before.present).toBe(true)
        expect(before.insideHost).toBe(true)
        expect(before.insideViewport).toBe(true)
        expect(before.overflowX).toBe(false)
        expect(before.buttons).toEqual([
          { text: "Agree", visible: true, insideHost: true },
          { text: "Not now", visible: true, insideHost: true },
        ])

        await page.evaluate(`(() => {
          const host = document.querySelector(".workspace__scroll")
          host.scrollTop = host.scrollHeight
          host.dispatchEvent(new Event("scroll"))
        })()`)
        await page.evaluate(`new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)

        const afterScroll = await readRecord(page, consentGeometryExpr)
        expect(afterScroll.present).toBe(true)
        expect(afterScroll.insideHost).toBe(true)
        expect(afterScroll.insideViewport).toBe(true)
        expect(afterScroll.buttons).toEqual([
          { text: "Agree", visible: true, insideHost: true },
          { text: "Not now", visible: true, insideHost: true },
        ])

        await page.evaluate(`(() => {
          const decline = [...document.querySelectorAll(".telemetry-consent button")].find((button) => button.textContent?.trim() === "Not now")
          decline?.click()
        })()`)
        await wait(page, `document.querySelector(".telemetry-consent") === null`, "consent dismissed after Not now")
      } finally {
        await page.close()
      }
    }
  }, 60_000)

  test("telemetry consent stays unclipped on Settings and Sessions when scrolling", async () => {
    const settingsPage = await open(
      "view=settings&telemetryConsent=undecided",
      "#settings/privacy",
      375,
      812,
      `!!document.querySelector(".telemetry-consent") && !!document.querySelector("#privacy-mac-grants")`,
      "settings privacy with consent",
    )
    try {
      const before = await readRecord(settingsPage, consentGeometryExpr)
      expect(before.present).toBe(true)
      expect(before.insideHost).toBe(true)
      expect(before.insideViewport).toBe(true)
      expect(before.overflowX).toBe(false)

      await settingsPage.evaluate(`(() => {
        const body = document.querySelector(".preferences__body")
        if (body) {
          body.scrollTop = body.scrollHeight
          body.dispatchEvent(new Event("scroll"))
        }
      })()`)
      await settingsPage.evaluate(
        `new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))`,
      )

      const after = await readRecord(settingsPage, consentGeometryExpr)
      expect(after.present).toBe(true)
      expect(after.insideHost).toBe(true)
      expect(after.insideViewport).toBe(true)
    } finally {
      await settingsPage.close()
    }

    const sessionsPage = await open(
      "view=sessions&telemetryConsent=undecided",
      "",
      375,
      812,
      `!!document.querySelector(".telemetry-consent") && !!document.querySelector(".workspace__scroll")`,
      "sessions with consent",
    )
    try {
      await sessionsPage.evaluate(`(() => {
        const host = document.querySelector(".workspace__scroll")
        host.scrollTop = host.scrollHeight
        host.dispatchEvent(new Event("scroll"))
      })()`)
      await sessionsPage.evaluate(
        `new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))`,
      )
      const after = await readRecord(sessionsPage, consentGeometryExpr)
      expect(after.present).toBe(true)
      expect(after.insideHost).toBe(true)
      expect(after.insideViewport).toBe(true)
    } finally {
      await sessionsPage.close()
    }
  }, 60_000)

  test("Quick settings #06 renders QuickSettings, refreshes access capabilities, and links to Privacy #61", async () => {
    const page = await open(
      "view=chat&session_id=ses_fixture&device_id=dev_studio",
      "#screen/6",
      1363,
      936,
      `!!document.querySelector('#session-companion-panel .quick-dock[data-screen="6"]')`,
      "Quick settings dock #06",
    )
    try {
      const dock = await readRecord(
        page,
        `JSON.stringify((() => {
          const panel = document.querySelector('#session-companion-panel .quick-dock[data-screen="6"]')
          const labels = [...panel.querySelectorAll(".quick-dock__row")].map((row) => row.textContent?.trim() ?? "")
          const capabilityRequested = (window.requestLog ?? []).some((entry) => entry.operation === "session.interaction.capabilities")
          return {
            labels,
            hasPreviewPlaceholder: labels.some((label) => label.includes("Prepare the Mac beta")),
            hasPrivacyLink: labels.some((label) => label.includes("Privacy & permissions")),
            capabilityRequested,
          }
        })())`,
      )
      expect(dock.hasPreviewPlaceholder).toBe(false)
      expect(dock.hasPrivacyLink).toBe(true)
      expect(dock.capabilityRequested).toBe(true)

      await page.evaluate(`(() => {
        const button = [...document.querySelectorAll('#session-companion-panel .quick-dock[data-screen="6"] .quick-dock__row')]
          .find((row) => row.textContent?.includes("Privacy & permissions"))
        button?.click()
      })()`)
      await wait(
        page,
        `!!document.querySelector("#privacy-mac-grants") && !!document.querySelector("#privacy-data-settings")`,
        "Privacy #61 opened from Quick settings",
      )

      const privacy = await readRecord(
        page,
        `JSON.stringify((() => {
          const grants = document.querySelector("#privacy-mac-grants")?.closest("section")?.textContent ?? ""
          const data = document.querySelector("#privacy-data-settings")?.closest("section")?.textContent ?? ""
          return {
            hasGrants: grants.includes("Accessibility") && grants.includes("Screen Recording") && grants.includes("Microphone"),
            hasLocalMeasurements: data.includes("Save local measurements") && data.includes("Diagnostics"),
            hasSavedRules: data.includes("Review saved rules"),
          }
        })())`,
      )
      expect(privacy).toEqual({ hasGrants: true, hasLocalMeasurements: true, hasSavedRules: true })
    } finally {
      await page.close()
    }
  }, 60_000)

  test("External notifications renders one Projects Link and navigates via TanStack Router SPA navigation", async () => {
    const page = await open(
      "view=settings",
      "#settings/notice",
      1363,
      936,
      `!!document.querySelector('.route-panel--active details > summary')`,
      "Notifications More",
    )
    try {
      await page.evaluate(`document.querySelectorAll('.route-panel--active details:not([open]) > summary').forEach(summary => summary.click())`)
      for (let attempt = 0; attempt < 600 && !await page.evaluate(`!!document.querySelector('a[aria-label="Choose external notifications in Projects"]')`); attempt += 1) await Bun.sleep(50)
      await page.evaluate(`new Promise((resolve) => setTimeout(resolve, 150))`)
      const linkState = await readRecord(
        page,
        `JSON.stringify((() => {
          const section = document.querySelector("#external-notification-settings")?.closest("section")
          if (!section) return { found: false }
          const anchors = [...section.querySelectorAll("a")]
          const buttons = [...section.querySelectorAll("button")]
          const link = anchors[0]
          return {
            found: true,
            anchorCount: anchors.length,
            buttonCount: buttons.length,
            pathname: link ? new URL(link.href).pathname : "",
            text: link?.textContent?.trim() ?? "",
            ariaLabel: link?.getAttribute("aria-label") ?? "",
            ariaDescribedby: link?.getAttribute("aria-describedby") ?? "",
          }
        })())`,
      )
      expect(linkState).toEqual({
        found: true,
        anchorCount: 1,
        buttonCount: 0,
        pathname: "/remote/projects",
        text: "Choose in Projects",
        ariaLabel: "Choose external notifications in Projects",
        ariaDescribedby: "external-notifications-summary",
      })

      await page.evaluate(`(() => {
        window.__spaNavigationMarker = "alive"
        document.querySelector('a[aria-label="Choose external notifications in Projects"]')?.click()
      })()`)
      await wait(
        page,
        `location.pathname === "/remote/projects" && (!!document.querySelector(".projects-page") || !!document.querySelector(".project-grid") || document.body.textContent?.includes("Projects"))`,
        "SPA navigation to /remote/projects",
      )
      const afterNav = await readRecord(
        page,
        `JSON.stringify({ pathname: location.pathname, marker: window.__spaNavigationMarker ?? null })`,
      )
      expect(afterNav).toEqual({ pathname: "/remote/projects", marker: "alive" })
    } finally {
      await page.close()
    }
  }, 60_000)

})
