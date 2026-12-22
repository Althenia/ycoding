import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeRecord, launchBrowser } from "./cdp"
import { readStylesheet } from "../src/styles/css-rules"

const port = 4863
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>
const hide = ".fixture__banner,.fixture__controls{display:none!important}"

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 150 && !(await ready()); index++) await Bun.sleep(200)
  if (!(await ready())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 60_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const ready = () => fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)
const wait = async (page: Page, expression: string) => {
  for (let index = 0; index < 100; index++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(100)
  }
  throw new Error(`Timed out: ${expression}`)
}
const open = async (scenario: string, width: number, height: number, theme: string, options: { readonly view?: string; readonly coarse?: boolean; readonly large?: boolean; readonly ready: string }) => {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  if (options.coarse) await page.setCoarsePointer(true)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=${scenario}&theme=${theme}${options.view ? `&sessionView=${options.view}` : ""}`)
  await page.evaluate(`(() => { const style = document.createElement("style"); style.textContent = ${JSON.stringify(hide)}; document.head.append(style) })()`)
  if (options.large) await page.evaluate(`document.documentElement.style.fontSize = "26.67px"`)
  await wait(page, options.ready)
  await page.evaluate("document.fonts.ready.then(() => true)")
  return page
}
const read = async (page: Page, expression: string) => decodeRecord(JSON.parse(String(await page.evaluate(`JSON.stringify(${expression})`))))
const offenders = async (page: Page, expression: string) => String(await page.evaluate(`(${expression}).join(" | ")`))

const signedOut = `!!document.querySelector(".sign-in__provider")`
const accent = {
  light: { solid: "#066a52", button: "rgb(6, 106, 82)", ink: "rgb(6, 97, 74)" },
  dark: { solid: "#73e3bd", button: "rgb(115, 227, 189)", ink: "rgb(115, 227, 189)" },
}

describe("signed-out sign-in on narrow screens", () => {
  for (const [width, height] of [[320, 640], [390, 844], [1440, 900]] as const) for (const theme of ["light", "dark"] as const) {
    test(`takes the workbench accent at ${width} wide in ${theme}`, async () => {
      const page = await open("signed-out-390", width, height, theme, { ready: signedOut })
      try {
        const navSelector = width <= 760 ? ".sign-in__content .preferences__back" : '.sign-in__layout .preferences__rail button[aria-current="page"]'
        const seen = await read(page, `(() => {
          const provider = document.querySelector(".sign-in__provider")
          const nav = document.querySelector(${JSON.stringify(navSelector)})
          const providerBox = provider?.getBoundingClientRect()
          const navBox = nav?.getBoundingClientRect()
          return {
            solid: getComputedStyle(document.documentElement).getPropertyValue("--yc-accent-solid").trim(),
            button: provider ? getComputedStyle(provider).backgroundColor : null,
            buttonVisible: !!providerBox && providerBox.width > 0 && providerBox.height > 0,
            nav: nav ? getComputedStyle(nav).color : null,
            navVisible: !!navBox && navBox.width > 0 && navBox.height > 0,
            overflow: document.documentElement.scrollWidth > innerWidth,
          }
        })()`)
        expect(seen.solid).toBe(accent[theme].solid)
        expect(seen.button).toBe(accent[theme].button)
        expect(seen.buttonVisible).toBe(true)
        expect(seen.nav).toBe(accent[theme].ink)
        expect(seen.navVisible).toBe(true)
        expect(seen.overflow).toBe(false)
      } finally { await page.close() }
    }, 60_000)
  }

  test("keeps every control at least 44px and inside the screen at 320 wide with enlarged text", async () => {
    const page = await open("signed-out-390", 320, 640, "light", { large: true, ready: signedOut })
    try {
      const closedState = await read(page, `(() => {
        const dialog = document.getElementById("directory")
        const rail = document.querySelector(".sign-in__layout .preferences__rail")
        const allPages = document.querySelector(".sign-in__content .preferences__back")
        const allPagesBox = allPages?.getBoundingClientRect()
        return {
          dialogNoninteractive: !dialog || (!dialog.hasAttribute("open") && getComputedStyle(dialog).display === "none"),
          railHidden: !!rail && getComputedStyle(rail).display === "none",
          allPagesVisible: !!allPagesBox && allPagesBox.width > 0 && allPagesBox.height > 0,
        }
      })()`)
      expect(closedState).toEqual({ dialogNoninteractive: true, railHidden: true, allPagesVisible: true })
      const visibleControls = `[...document.querySelectorAll(".sign-in button, .sign-in input, .sign-in summary, .sign-in a[href]")].filter((item) => {
        if (item.closest("dialog:not([open])")) return false
        if (item.closest(".preferences__rail")) return false
        const details = item.closest("details:not([open])")
        if (details && item.tagName !== "SUMMARY") return false
        return true
      })`
      expect(await page.evaluate(`${visibleControls}.length >= 4`)).toBe(true)
      expect(await offenders(page, `${visibleControls}.map((item) => ({ item, box: item.getBoundingClientRect() })).filter(({ box }) => box.height < 43.5 || box.width < 43.5 || box.right > 320).map(({ item, box }) => (item.getAttribute("aria-label") || item.textContent || item.type).trim().slice(0, 30) + " " + Math.round(box.width) + "x" + Math.round(box.height))`)).toBe("")
      expect(await page.evaluate(`document.documentElement.scrollWidth > innerWidth`)).toBe(false)
    } finally { await page.close() }
  }, 60_000)

  test("reaches the provider, the access key and Sign in by keyboard with a visible focus ring", async () => {
    const page = await open("signed-out-390", 320, 640, "light", { ready: signedOut })
    try {
      const ringless: string[] = []
      for (let step = 0; step < 4; step++) {
        await page.pressKey("Tab", "Tab", 9)
        const focus = await read(page, `(() => { const item = document.activeElement; const style = getComputedStyle(item); return { control: item.matches(".sign-in button, .sign-in input"), name: item.className || item.tagName, ring: style.boxShadow !== "none" || style.outlineStyle !== "none" } })()`)
        if (focus.control && !focus.ring) ringless.push(String(focus.name))
      }
      expect(ringless).toEqual([])
    } finally { await page.close() }
  }, 60_000)

  test("scopes the accent to the default scheme and leaves the public site's palette alone", async () => {
    const workbench = await readStylesheet("workbench.css")
    const rules = workbench.rules.filter((rule) => rule.header.includes(":has(.sign-in)"))
    expect(rules.length).toBe(2)
    for (const rule of rules) {
      expect(rule.header).toContain('[data-scheme="default"]')
      expect(Object.keys(rule.declarations).filter((name) => name.startsWith("--yc-plane"))).toEqual([])
    }
    const tokens = await readStylesheet("tokens.css")
    expect(tokens.rules.some((rule) => rule.header === ':root[data-scheme="default"]:not(:has(.app))' && rule.declarations["--yc-accent-solid"] === "#004ac6")).toBe(true)
  })
})

describe("landing starters on a phone", () => {
  for (const width of [320, 390]) test(`reveal every starter completely when scrolled to at ${width} wide`, async () => {
    const page = await open("conversation-landing-390", width, width === 320 ? 640 : 844, "light", { ready: `document.querySelectorAll(".landing-starter").length === 4` })
    try {
      const clipped: string[] = []
      for (const index of [2, 0, 3, 1]) {
        await page.evaluate(`document.querySelectorAll(".landing-starter")[${index}].scrollIntoView({ block: "nearest", inline: "nearest" })`)
        await Bun.sleep(400)
        clipped.push(await offenders(page, `[document.querySelectorAll(".landing-starter")[${index}]].map((item) => ({ item, box: item.getBoundingClientRect(), strip: item.closest("ul").getBoundingClientRect() })).filter(({ box, strip }) => box.left < strip.left - 0.5 || box.right > strip.right + 0.5).map(({ item, box, strip }) => item.querySelector(".landing-starter__title").textContent + " " + Math.round(box.left) + "-" + Math.round(box.right) + " in " + Math.round(strip.left) + "-" + Math.round(strip.right))`))
      }
      expect(clipped.filter(Boolean)).toEqual([])
    } finally { await page.close() }
  }, 60_000)

  for (const [strip, width] of [[".landing-starters", 320], [".landing-starters", 390], [".landing-workspaces ul", 320]] as const) test(`Tab reveals every ${strip} button completely at ${width} wide`, async () => {
    const page = await open("conversation-landing-390", width, 640, "light", { ready: `document.querySelectorAll("${strip} button").length >= 2` })
    try {
      const count = Number(await page.evaluate(`document.querySelectorAll("${strip} button").length`))
      await page.evaluate(`document.querySelector("${strip} button").focus()`)
      const clipped: string[] = []
      for (let step = 0; step < count; step++) {
        if (step > 0) await page.pressKey("Tab", "Tab", 9)
        await Bun.sleep(300)
        clipped.push(await offenders(page, `[document.activeElement].map((item) => ({ item, box: item.getBoundingClientRect(), strip: item.closest("ul").getBoundingClientRect() })).filter(({ item, box, strip }) => !item.closest("${strip}") || box.left < strip.left - 0.5 || box.right > strip.right + 0.5).map(({ item, box, strip }) => item.textContent.trim().slice(0, 24) + " " + Math.round(box.left) + "-" + Math.round(box.right) + " in " + Math.round(strip.left) + "-" + Math.round(strip.right))`))
      }
      expect(clipped.filter(Boolean)).toEqual([])
    } finally { await page.close() }
  }, 60_000)
})

describe("gate resource toggle on a phone", () => {
  for (const [label, coarse, large] of [["touch", true, false], ["fine pointer", false, false], ["enlarged text", true, true]] as const) test(`Show more is a 44px target at 320 wide with ${label}`, async () => {
    const page = await open("atelier-board-390", 320, 640, "light", { view: "board", coarse, large, ready: `!!document.querySelector(".request__more")` })
    try {
      expect(await page.evaluate(`document.querySelectorAll(".request__more").length > 0`)).toBe(true)
      expect(await offenders(page, `[...document.querySelectorAll(".request__more")].map((item) => item.getBoundingClientRect()).filter((box) => box.height < 43.5 || box.width < 43.5).map((box) => Math.round(box.width) + "x" + Math.round(box.height))`)).toBe("")
      expect(await page.evaluate(`document.documentElement.scrollWidth > innerWidth`)).toBe(false)
    } finally { await page.close() }
  }, 60_000)
})
