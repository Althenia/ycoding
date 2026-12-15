import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeString } from "./cdp"

const port = 4753
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 100 && !(await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((result) => result.ok, () => false)); index++) await Bun.sleep(100)
  browser = await launchBrowser(browserPath, 1440, 900)
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

async function wait(page: Page, expression: string) {
  for (let attempt = 0; attempt < 100; attempt++) { if (await page.evaluate(expression)) return; await Bun.sleep(40) }
  throw new Error(`Project escalation did not settle: ${expression}`)
}
const chainOf = (page: Page, selector: string) => page.evaluate(`[...document.querySelectorAll('${selector} [data-project-escalation-session]')].map(line => line.textContent)`, decodeArray(decodeString))
const expected = ["ses_driver_fixture: The driver has no authority to approve this.", "Stream remote output safely: The Master cannot grant access outside the assigned worktree."]

test("pending permission, guardrail and question requests show the whole Project chain in order, apart from any model escalation", async () => {
  for (const width of [1440, 390]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&projectEscalation=1&grades=1`)
      await wait(page, `document.querySelector('#pending-requests .request--permission [data-project-escalation]') !== null`)
      expect(await chainOf(page, "#pending-requests .request--permission")).toEqual(expected)
      expect(await page.evaluate(`document.querySelector('#pending-requests .request--permission [data-project-escalation] [role=status]').textContent`)).toContain("Project escalation")
      expect(await page.evaluate(`document.querySelector('#pending-requests .request--permission [data-project-escalation]').textContent`)).not.toContain("Decision model")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      await page.evaluate(`[...document.querySelectorAll('#pending-requests .request--permission .request__actions button')].find(button => button.textContent.trim() === 'Allow once').click()`)
      await wait(page, `document.querySelector('#pending-requests .request--guardrail [data-project-escalation]') !== null`)
      expect(await chainOf(page, "#pending-requests .request--guardrail")).toEqual(expected)
      expect(await page.evaluate(`document.querySelector('#pending-requests .request--guardrail [data-project-escalation] [role=status]').textContent`)).toContain("Project escalation")
      expect(await page.evaluate(`document.querySelector('#pending-requests .request--guardrail').textContent`)).toContain("Decision model escalated")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      await page.evaluate(`[...document.querySelectorAll('#pending-requests .request--guardrail .request__actions button')].find(button => button.textContent.trim() === 'Allow once').click()`)
      await wait(page, `document.querySelector('#pending-requests .request--form [data-project-escalation]') !== null`)
      expect(await chainOf(page, "#pending-requests .request--form")).toEqual(expected)
      expect(await page.evaluate(`document.querySelector('#pending-requests .request--form [data-project-escalation] [role=status]').textContent`)).toContain("Project escalation")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("requests without a Project chain show no Project escalation", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none`)
    await wait(page, `document.querySelectorAll('#pending-requests .request').length === 1`)
    expect(await page.evaluate(`document.querySelectorAll('[data-project-escalation]').length`)).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("the review box shows the chain on permission, guardrail and form items and none on a subagent question", async () => {
  for (const width of [1440, 390]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&projectEscalation=1`)
      await wait(page, `document.querySelector('[aria-label="Open Review"]') !== null`)
      await page.evaluate(`document.querySelector('[aria-label="Open Review"]').click()`)
      await wait(page, `document.querySelector('#team-panel-review:not([hidden]) .review-box [data-review-item]') !== null`)
      expect(await page.evaluate(`document.querySelectorAll('#team-panel-review .review-box [data-review-item]').length`)).toBe(5)
      for (const id of ["rvw_delete", "rvw_hosts", "rvw_permission", "rvw_question"]) {
        await page.evaluate(`document.querySelector('[data-review-row="${id}"]').click()`)
        expect(await page.evaluate(`document.querySelector('[data-review-item="${id}"]').getClientRects().length > 0`)).toBe(true)
        expect(await chainOf(page, `.review-box [data-review-item="${id}"]`)).toEqual(expected)
        if (width < 768) await page.evaluate(`document.querySelector('.review-box__back').click()`)
      }
      await page.evaluate(`document.querySelector('[data-review-row="rvw_child"]').click()`)
      expect(await chainOf(page, `.review-box [data-review-item="rvw_child"]`)).toEqual([])
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("an escalated Project notification in the Master chat names the member, the escalating Session and the reason", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=coordination-projects-1440&projectEscalation=1`)
    await wait(page, `!!document.querySelector('.project-card')`)
    await page.evaluate(`[...document.querySelectorAll('button')].find(e => e.getAttribute('aria-label') === 'Open Master conversation for Release train').click()`)
    await wait(page, `!!document.querySelector('.project-event[data-event="escalated"]')`)
    const text = await page.evaluate(`document.querySelector('.project-event[data-event="escalated"]').textContent`)
    expect(text).toContain("Update checkout API")
    expect(text).toContain("escalated by Migration agent")
    expect(text).toContain("Needs production credentials.")
    expect(await page.evaluate(`document.querySelectorAll('.project-event').length`)).toBe(3)
  } finally { await page.close() }
}, 30_000)
