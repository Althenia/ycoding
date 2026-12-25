import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 120; attempt += 1) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 950, 816)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

async function waitFor(page: Page, expression: string) {
  for (let attempt = 0; attempt < 800; attempt += 1) {
    if ((await page.evaluate(`Boolean(${expression})`)) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${expression}`)
}

async function open(url: string, ready: string, width = 950, height = 816) {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?theme=${width < 768 ? "dark" : "light"}&${url}`)
  await waitFor(page, ready)
  await page.evaluate(`document.fonts.ready`)
  await page.evaluate(`(() => {
    for (const element of document.querySelectorAll('.fixture__banner, .fixture__controls')) element.style.display = 'none'
    Object.assign(document.querySelector('.fixture').style, {height: '100dvh', minHeight: '0', overflow: 'hidden'})
  })()`)
  return page
}

const sizes = [[950, 816], [375, 812]] as const
const q = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`
const box = (selector: string) => `${q(selector)}.getBoundingClientRect()`

test("11 the subagent message box covers no detail row", async () => {
  const page = await open("view=chat&team=two#screen/11", q(".op-page__detail .team-ops__steer"))
  try {
    expect(await page.evaluate(`(() => {
      const composer = ${q(".op-page__detail .team-ops__steer")}
      const prior = [...composer.parentElement.children].filter(e => e !== composer && e.getClientRects().length)
      return prior.length > 0 && prior.every(e => e.getBoundingClientRect().bottom <= composer.getBoundingClientRect().top + 1)
    })()`)).toBe(true)
  } finally { await page.close() }
}, 60_000)

test("35 the effort panel stays above the whole composer card", async () => {
  const page = await open("view=chat&goal=none&gates=none", q(".composer-resident:not([inert]) .model-control__trigger"), 1363, 936)
  try {
    await page.evaluate(`window.remoteSetSentMessages([])`)
    await page.evaluate(`${q(".composer-resident:not([inert]) .model-control__trigger")}.click()`)
    await waitFor(page, q(".model-control__surface"))
    expect(await page.evaluate(`${box(".model-control__surface")}.bottom <= ${box(".composer-resident:not([inert]) [data-composer-frame]")}.top`)).toBe(true)
    await waitFor(page, q(".model-control__list-settings"))
    await page.evaluate(`${q(".model-control__list-settings")}.click()`)
    await waitFor(page, q(".model-control__slider"))
    const x = Number(await page.evaluate(`${box(".model-control__track")}.right - 4`))
    const y = Number(await page.evaluate(`${box(".model-control__track")}.top + 6`))
    await page.mouse("mousePressed", x, y)
    await page.mouse("mouseReleased", x, y)
    await waitFor(page, `${q(".model-control__slider")}?.getAttribute('aria-valuetext') === 'High'`)
    await waitFor(page, q(".composer__next-send"))
    await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
    expect(await page.evaluate(`${box(".model-control__surface")}.bottom <= ${box(".composer-resident:not([inert]) [data-composer-frame]")}.top`)).toBe(true)
  } finally { await page.close() }
}, 60_000)

test("50 Workspace settings head the defaults Workspace defaults and show the stored mode", async () => {
  for (const [width, height] of sizes) {
    const page = await open("view=settings&noSelection=1&workspaceDefaults=1#screen/50", `${q(".session-defaults")}?.textContent.includes("Sandboxed")`, width, height)
    try {
      expect(await page.evaluate(`${q("#workspace-defaults-heading")}.textContent`)).toBe("Workspace defaults")
      expect(await page.evaluate(`[...document.querySelectorAll('.session-defaults [role=switch]')].map(s => document.getElementById(s.getAttribute('aria-describedby')).textContent)`)).toEqual(["Approve for me", "Sandboxed"])
      expect(await page.evaluate(`[...document.querySelectorAll('.session-defaults [role=switch]')].map(s => document.getElementById(s.getAttribute('aria-describedby')).getBoundingClientRect()).every(r => r.width > 8 && r.height > 8)`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("56 Persona and Sounds stay chosen after a reload", async () => {
  const pressed = `[...document.querySelectorAll('[data-voice-section="56"] [aria-pressed="true"]')].map(b => b.textContent.trim()).join(",")`
  const page = await open("view=settings&noSelection=1#screen/56", `${pressed}.includes("Direct")`)
  try {
    await page.evaluate(`[...document.querySelectorAll('[data-voice-section="56"] button')].filter(b => ['Coach','Off'].includes(b.textContent.trim())).forEach(b => b.click())`)
    await waitFor(page, `${pressed}.includes("Coach") && ${pressed}.includes("Off")`)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&noSelection=1&again=1#screen/56`)
    await waitFor(page, `${q('[data-voice-section="56"]')}?.textContent.includes("studio")`)
    expect(await page.evaluate(pressed)).toBe("Coach,Off")
    await page.evaluate(`${q(".preferences__heading .preferences__reset")}.click()`)
    await waitFor(page, `${pressed} === "Direct,Glass"`)
  } finally { await page.close() }
}, 60_000)

test("58 Live Control explains takeover and pill position without inert controls", async () => {
  const page = await open("view=settings#screen/58", q("#control-pill-heading"), 375, 812)
  try {
    expect(await page.evaluate(`${q("#control-pill-heading")}.closest('section').innerText`)).toContain("Always on")
    expect(await page.evaluate(`${q("#control-pill-heading")}.closest('section').querySelectorAll('button, [role=switch]').length`)).toBe(0)
  } finally { await page.close() }
}, 60_000)

test("81 Add folder, New chat and New project are on screen without scrolling and no empty strip sits above More", async () => {
  for (const [width, height] of sizes) {
    const page = await open("view=chat&workspaces=many#screen/81", q(".workspaces-actions") + "&&" + q(".workspaces-rail summary"), width, height)
    try {
      expect(await page.evaluate(`[...document.querySelectorAll('.workspaces-actions :is(button, a)')].filter(b => ['Add folder','New chat','New project'].includes(b.textContent.trim())).filter(b => {
        const box = b.getBoundingClientRect()
        return box.height > 0 && box.top >= 0 && box.bottom <= (document.querySelector('#checkBar')?.getBoundingClientRect().top ?? innerHeight) && b.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
      }).length`)).toBe(3)
      const captures = process.env.YCODING_WEB_CAPTURE_DIR
      if (captures) await Bun.write(`${captures}/workspace-actions-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
      expect(await page.evaluate(`${box(".workspaces-rail summary")}.top - ${box(".workspaces-rail")}.top <= 2`)).toBe(true)
      expect(await page.evaluate(`(() => {
        const rows = [...document.querySelectorAll('.workspaces-rail .workspace-nav__inspect')]
        const list = document.querySelector('.workspaces-rail .workspace-nav__list')
        return rows.length > 2 && list.scrollHeight > list.clientHeight && rows.every((row, index) => {
          const next = rows[index + 1]
          return !next || row.getBoundingClientRect().bottom <= next.getBoundingClientRect().top + 1
        })
      })()`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("88 a waiting decision row reads in ink with grey detail", async () => {
  const page = await open("view=chat&review=1#screen/88", q('[data-suite-surface="team-review"] .companion__decision'))
  try {
    const color = (selector: string) => page.evaluate(`getComputedStyle(${q(`[data-suite-surface="team-review"] ${selector}`)}).color`)
    const ink = await page.evaluate(`getComputedStyle(document.querySelector('.review-box__list strong')).color`)
    expect(await color(".companion__decision-title")).toBe(ink as string)
    const secondary = await page.evaluate(`getComputedStyle(document.querySelector('.review-box__list button > span:last-child')).color`)
    expect(await color(".companion__decision .companion__note")).toBe(secondary as string)
    expect(secondary).not.toBe(ink)
  } finally { await page.close() }
}, 60_000)

test("90 each native form field is named once on screen", async () => {
  const page = await open("view=chat&form=constraints&requests=form", q(".request--form fieldset"))
  try {
    expect(Number(await page.evaluate(`document.querySelectorAll('.request--form .question__custom > span').length`))).toBeGreaterThan(0)
    expect(await page.evaluate(`[...document.querySelectorAll('.request--form fieldset.question')].flatMap(f => {
      const legend = f.querySelector('legend').textContent.replace(' (required)', '')
      return [...f.querySelectorAll('.question__custom > span')].filter(s => s.textContent === legend && s.getBoundingClientRect().width > 2).map(s => legend)
    }).join(",")`)).toBe("")
  } finally { await page.close() }
}, 60_000)

test("93 Continue and Stop are buttons, the Session label shares their row and no message ID shows", async () => {
  for (const [width, height] of sizes) {
    const page = await open("view=chat&goal=none&review=recovery#screen/93", q(".request--review .request__footer button"), width, height)
    try {
      expect(await page.evaluate(`[...document.querySelectorAll('.request--review .request__footer button')].map(b => getComputedStyle(b).borderTopWidth !== '0px' || getComputedStyle(b).backgroundColor !== 'rgba(0, 0, 0, 0)').join()`)).toBe("true,true")
      expect(await page.evaluate(`(() => { const dt = ${q(".request--review .request__fields dt")}; const button = dt.nextElementSibling.querySelector('button'); const range = document.createRange(); range.selectNodeContents(dt); const a = range.getBoundingClientRect(); range.selectNodeContents(button); const b = range.getBoundingClientRect(); return Math.abs(a.bottom - b.bottom) <= 6 })()`)).toBe(true)
      expect(await page.evaluate(`${q(".request--review")}.innerText.includes('msg_')`)).toBe(false)
    } finally { await page.close() }
  }
}, 60_000)

test("94 a history row names the action, source, time and scope", async () => {
  const page = await open("view=chat&decisionHistory=1#screen/94", q('[data-guardrail-request="grq_test"] summary'))
  try {
    const row = (id: string) => q(`[data-suite-surface="decision-history"] [data-guardrail-request="${id}"] summary`)
    const action = String(await page.evaluate(`${row("grq_test")}.innerText`))
    expect(action).toContain("bun test test/remote-sync.test.ts")
    expect(action).toContain("Stream remote output safely")
    expect(action).toContain("This request only")
    expect(action).toMatch(/\d+:\d+/)
    const other = String(await page.evaluate(`${row("grq_other")}.innerText`))
    expect(other).toContain("External invocation")
    expect(other).toContain("Session family")
    expect(other).not.toContain("standard.fixture")
  } finally { await page.close() }
}, 60_000)

test("95 compared instructions show no model wrapper and no local directory", async () => {
  const page = await open("view=chat&skillConflict=wrapped#screen/95", q('[data-suite-surface] details pre') + "||" + q("details pre"))
  try {
    const text = String(await page.evaluate(`[...document.querySelectorAll('details pre')].map(e => e.textContent).join("\\n")`))
    expect(text).toContain("Follow the made-up rule.")
    expect(text).not.toContain("skill_content")
    expect(text).not.toContain("Base directory")
    expect(text).not.toContain("/Users/")
  } finally { await page.close() }
}, 60_000)

test("115 Recheck access, Open Live Control and Privacy settings look like buttons", async () => {
  const page = await open("view=chat#screen/115", q(".mac-setup__actions button"))
  try {
    expect(await page.evaluate(`[...document.querySelectorAll('.mac-setup__actions button')].map(b => b.textContent.trim())`)).toEqual(["Recheck access", "Open Live Control", "Privacy settings"])
    expect(await page.evaluate(`[...document.querySelectorAll('.mac-setup__actions button')].every(b => getComputedStyle(b).borderTopWidth !== '0px')`)).toBe(true)
  } finally { await page.close() }
}, 60_000)
