import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import path from "node:path"
import { createServer, type ViteDevServer } from "vite"
import { launchBrowser, type Page } from "./cdp"

type Browser = Awaited<ReturnType<typeof launchBrowser>>

const webRoot = path.resolve(import.meta.dir, "..")
const repoRoot = path.resolve(webRoot, "../..")
const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ViteDevServer
let origin: string
let browser: Browser
let scaledBrowser: Browser
let cacheDir: string
let profileDir: string
let scaledProfileDir: string
let lensMarkdown: string

const until = async (page: Page, expression: string, label: string, timeoutMs = 60_000) => {
  const deadline = performance.now() + timeoutMs
  while (performance.now() < deadline) {
    try {
      if (await page.evaluate(expression) === true) return
    } catch {}
    await Bun.sleep(50)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const openSession = async (target: Browser, width: number, height: number, theme: "light" | "dark", scenario: string, dpr = 1) => {
  const page = await target.openPage()
  await page.setViewport(width, height, dpr)
  await page.navigate(`${origin}verify/remote.html?scenario=${scenario}&sessionView=focus&theme=${theme}`)
  await until(page, `!!document.querySelector('.composer-resident:not([inert]) .composer__input')`, `${width}x${height} composer`)
  return page
}

const openLensSession = async (...args: Parameters<typeof openSession>) => {
  const page = await openSession(...args)
  const width = args[1]
  const height = args[2]
  const message = `{ id:'msg_lens', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(lensMarkdown)} }], time:{ created: 9100, completed: 9200 } }`
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Can you break down a 50 mm lens in 3D and show me how aperture works?', time:{ created: 9000 } }, ${message}], [], false)`)
  await until(page, `Number(document.querySelector('[data-block="lens"] canvas')?.dataset.triangles) > 0`, `${width}x${height} lens canvas`)
  await page.evaluate(`document.fonts.ready.then(() => true)`)
  await page.evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`)
  return page
}

const readGeometry = (page: Page) => page.evaluate(`(() => {
  const rect = (el) => {
    if (!el) return null
    const r = el.getBoundingClientRect()
    return { x: Math.round(r.x * 10) / 10, y: Math.round(r.y * 10) / 10, w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
  }
  const header = document.querySelector('.top-bar')
  const card = document.querySelector('.composer-resident:not([inert]) .composer__body')
  const send = document.querySelector('.composer-resident:not([inert]) .mini-composer__send, .composer-resident:not([inert]) .mini-composer__interrupt')
  const input = document.querySelector('.composer-resident:not([inert]) .composer__input')
  const tabs = [...document.querySelectorAll('.atelier-tabs [role="tab"]')]
  const headerKids = header ? [...header.children].filter(el => el.getBoundingClientRect().width > 0 && el.getBoundingClientRect().height > 0) : []
  const rowCount = header ? getComputedStyle(header).gridTemplateRows.trim().split(/\\s+/).filter(Boolean).length : 0
  const rootCs = getComputedStyle(document.documentElement)
  const overflow = ['html', '.workspace__main', '.top-bar', '.composer__body'].map(sel => {
    const el = document.querySelector(sel)
    return el ? { sel, overflowX: el.scrollWidth > el.clientWidth + 1 } : null
  }).filter(Boolean).filter(x => x.overflowX)
  return {
    innerWidth,
    innerHeight,
    header: rect(header),
    headerRows: rowCount,
    headerKidYs: headerKids.map(el => Math.round(el.getBoundingClientRect().top)),
    headerKidCenters: headerKids.map(el => Math.round(el.getBoundingClientRect().top + el.getBoundingClientRect().height / 2)),
    tabsCount: tabs.length,
    tabsVisible: tabs.filter(el => el.getBoundingClientRect().width > 0).length,
    tabsRowYs: [...new Set(tabs.map(el => Math.round(el.getBoundingClientRect().top)))],
    card: rect(card),
    cardRadius: card ? getComputedStyle(card).borderRadius : null,
    send: rect(send),
    sendRadius: send ? getComputedStyle(send).borderRadius : null,
    inputFontSize: input ? getComputedStyle(input).fontSize : null,
    conversationFontSize: (() => { const c = document.querySelector('.conversation-pane'); return c ? getComputedStyle(c).fontSize : null })(),
    accentSolid: rootCs.getPropertyValue('--yc-accent-solid').trim(),
    overflow,
    matchMax1099: matchMedia('(max-width: 1099px)').matches,
    matchMax590: matchMedia('(max-width: 590px)').matches,
    matchMaxHeight725: matchMedia('(max-height: 725px)').matches,
  }
})()`) as Promise<{
  innerWidth: number
  innerHeight: number
  header: { x: number; y: number; w: number; h: number } | null
  headerRows: number
  headerKidYs: number[]
  headerKidCenters: number[]
  tabsCount: number
  tabsVisible: number
  tabsRowYs: number[]
  card: { x: number; y: number; w: number; h: number } | null
  cardRadius: string | null
  send: { x: number; y: number; w: number; h: number } | null
  sendRadius: string | null
  inputFontSize: string | null
  conversationFontSize: string | null
  accentSolid: string
  overflow: { sel: string; overflowX: boolean }[]
  matchMax1099: boolean
  matchMax590: boolean
  matchMaxHeight725: boolean
}>

beforeAll(async () => {
  lensMarkdown = await Bun.file(path.join(repoRoot, "apps/schema/tests/fixtures/ui-v2/lens.md")).text()
  cacheDir = mkdtempSync(path.join(tmpdir(), "ycoding-atelier-vite-"))
  profileDir = mkdtempSync(path.join(tmpdir(), "ycoding-atelier-chrome-"))
  scaledProfileDir = mkdtempSync(path.join(tmpdir(), "ycoding-atelier-min24-"))
  mkdirSync(path.join(scaledProfileDir, "Default"), { recursive: true })
  writeFileSync(
    path.join(scaledProfileDir, "Default", "Preferences"),
    JSON.stringify({ webkit: { webprefs: { minimum_font_size: 24, minimum_logical_font_size: 24 } } }),
  )
  server = await createServer({ root: webRoot, cacheDir, server: { host: "127.0.0.1", port: 0 } })
  await server.listen()
  origin = server.resolvedUrls!.local[0]!
  browser = await launchBrowser(chrome, 1440, 900, { profile: profileDir })
  scaledBrowser = await launchBrowser(chrome, 1440, 900, { profile: scaledProfileDir })
}, 240_000)

afterAll(async () => {
  await browser?.close()
  await scaledBrowser?.close()
  await server?.close()
  rmSync(cacheDir, { recursive: true, force: true })
  rmSync(profileDir, { recursive: true, force: true })
  rmSync(scaledProfileDir, { recursive: true, force: true })
}, 240_000)

test("1440x900 light keeps 65px single-row header, 850px 22px-radius card, 37px 13px-radius send, green accent and Geist Pixel", async () => {
  const page = await openLensSession(browser, 1440, 900, "light", "connected-evidence-1440")
  try {
    const g = await readGeometry(page)
    expect(g.overflow).toEqual([])
    expect(g.header?.h).toBe(65)
    expect(g.headerRows).toBe(1)
    expect(g.tabsVisible).toBe(3)
    expect(g.tabsRowYs.length).toBe(1)
    expect(g.card?.w).toBe(850)
    expect(g.cardRadius).toBe("22px")
    expect(g.send?.w).toBe(37)
    expect(g.send?.h).toBe(37)
    expect(g.sendRadius).toBe("13px")
    expect(g.accentSolid).toBe("#066a52")
    const fonts = await page.platformFonts(".top-bar__wordmark")
    expect(fonts.some((f) => f.familyName === "Geist Pixel Square" && f.isCustomFont)).toBe(true)
  } finally {
    await page.close()
  }
}, 240_000)

test("1100x760 light renders 65px single-row header with all 3 tabs visible and 13px send radius", async () => {
  const page = await openLensSession(browser, 1100, 760, "light", "connected-evidence-1440")
  try {
    const g = await readGeometry(page)
    expect(g.overflow).toEqual([])
    expect(g.header?.h).toBe(65)
    expect(g.headerRows).toBe(1)
    expect(g.tabsVisible).toBe(3)
    expect(g.tabsRowYs.length).toBe(1)
    expect(g.send?.w).toBe(37)
    expect(g.send?.h).toBe(37)
    expect(g.sendRadius).toBe("13px")
  } finally {
    await page.close()
  }
}, 240_000)

test("1000x600 dark renders 65px single-row header, 57px 22px-radius compact painted card, 37px 13px-radius send and green accent", async () => {
  const page = await openLensSession(browser, 1000, 600, "dark", "connected-evidence-1440")
  try {
    const g = await readGeometry(page)
    expect(g.overflow).toEqual([])
    expect(g.header?.h).toBe(65)
    expect(g.headerRows).toBe(1)
    expect(g.tabsVisible).toBe(3)
    expect(g.tabsRowYs.length).toBe(1)
    expect(g.card?.h).toBe(57)
    expect(g.cardRadius).toBe("22px")
    expect(g.send?.w).toBe(37)
    expect(g.send?.h).toBe(37)
    expect(g.sendRadius).toBe("13px")
    expect(g.accentSolid).toBe("#73e3bd")
  } finally {
    await page.close()
  }
}, 240_000)

test("header stays 65px at 701x600 and switches to 54px at 700x900 regardless of height", async () => {
  const wideShort = await openLensSession(browser, 701, 600, "dark", "connected-evidence-1440")
  try {
    const g = await readGeometry(wideShort)
    expect(g.overflow).toEqual([])
    expect(g.header?.h).toBe(65)
    expect(g.tabsVisible).toBe(3)
  } finally {
    await wideShort.close()
  }

  const narrowTall = await openLensSession(browser, 700, 900, "dark", "connected-evidence-390")
  try {
    const g = await readGeometry(narrowTall)
    expect(g.overflow).toEqual([])
    expect(g.header?.h).toBe(54)
    expect(g.tabsVisible).toBe(3)
  } finally {
    await narrowTall.close()
  }
}, 240_000)

test("390x844 dark renders 54px single-row header with 3 tabs visible, 44px touch send with 13px radius and zero overflow", async () => {
  const page = await openLensSession(browser, 390, 844, "dark", "connected-evidence-390")
  try {
    const g = await readGeometry(page)
    expect(g.overflow).toEqual([])
    expect(g.header?.h).toBe(54)
    expect(g.headerRows).toBe(1)
    expect(g.tabsVisible).toBe(3)
    expect(g.tabsRowYs.length).toBe(1)
    expect(g.send?.w).toBeGreaterThanOrEqual(44)
    expect(g.send?.h).toBeGreaterThanOrEqual(44)
    expect(g.sendRadius).toBe("13px")
  } finally {
    await page.close()
  }
}, 240_000)

test("24px minimum browser font size scales text cleanly with zero horizontal overflow at 1440x900 and 390x844", async () => {
  const desktop = await openLensSession(scaledBrowser, 1440, 900, "light", "connected-evidence-1440")
  try {
    const g = await readGeometry(desktop)
    expect(g.overflow).toEqual([])
    expect(g.inputFontSize).toBe("24px")
    expect(g.conversationFontSize).toBe("24px")
    expect(g.tabsVisible).toBe(3)
  } finally {
    await desktop.close()
  }

  const narrow = await openLensSession(scaledBrowser, 390, 844, "dark", "connected-evidence-390")
  try {
    const g = await readGeometry(narrow)
    expect(g.overflow).toEqual([])
    expect(g.inputFontSize).toBe("24px")
    expect(g.conversationFontSize).toBe("24px")
    expect(g.send?.w).toBeGreaterThanOrEqual(44)
    expect(g.send?.h).toBeGreaterThanOrEqual(44)
  } finally {
    await narrow.close()
  }
}, 240_000)

test("24px minimum font keeps activity line unclipped, Stop slot steady and header x positions fixed across activity words", async () => {
  const now = Date.now()
  const running = [
    { id: "msg_u", type: "user", text: "Check enlarged layout.", time: { created: now - 5_000, consumed: now - 4_900 } },
    { id: "msg_a", type: "assistant", agent: "YCoding", model: { id: "illustration", providerID: "synthetic" }, content: [{ type: "text", text: lensMarkdown }], time: { created: now - 3_000 } },
  ]
  const desktop = await openSession(scaledBrowser, 1440, 900, "dark", "connected-evidence-1440")
  try {
    await desktop.evaluate(`responseSnapshot(${JSON.stringify(running)}, [], true)`)
    await until(desktop, `!!document.querySelector('.transcript-activity__live') && !!document.querySelector('.mini-composer__interrupt:enabled')`, "enlarged desktop running")
    await desktop.evaluate(`document.fonts.ready.then(() => true)`)
    const before = await desktop.evaluate(`(() => {
      const live = document.querySelector('.transcript-activity__live')
      const line = document.querySelector('.transcript-activity__line')
      const slot = document.querySelector('.transcript-navigation__activity')
      const act = document.querySelector('.top-bar__activity')
      const cost = document.querySelector('.top-bar__cost')
      const tn = [...act.childNodes].find(n => n.nodeType === 3)
      const origText = tn.textContent, origTone = act.getAttribute('data-tone')
      const snap = () => ({
        start: Math.round(document.querySelector('.top-bar__start').getBoundingClientRect().x * 100) / 100,
        tabs: Math.round(document.querySelector('.atelier-tabs').getBoundingClientRect().x * 100) / 100,
        act: Math.round(act.getBoundingClientRect().x * 100) / 100,
        actW: Math.round(act.getBoundingClientRect().width * 100) / 100,
        cost: Math.round(cost.getBoundingClientRect().x * 100) / 100,
        mode: Math.round(document.querySelector('.top-bar__mode').getBoundingClientRect().x * 100) / 100,
        sw: Math.round(document.querySelector('.reader-switch').getBoundingClientRect().x * 100) / 100,
      })
      const states = {}
      for (const [word, tone] of [['idle','success'],['waiting','danger'],['processing','accent'],['interrupted','warning'],['failed','danger']]) {
        tn.textContent = word; act.setAttribute('data-tone', tone)
        states[word] = snap()
      }
      tn.textContent = origText; act.setAttribute('data-tone', origTone)
      const shifted = Object.keys(states.idle).filter(k => new Set(Object.values(states).map(r => r[k])).size > 1)
      return {
        liveFont: parseFloat(getComputedStyle(live).fontSize),
        liveLineH: parseFloat(getComputedStyle(live).lineHeight),
        lineClippedY: line.scrollHeight > line.clientHeight + 1,
        slotH: Math.round(slot.getBoundingClientRect().height * 100) / 100,
        actLineH: parseFloat(getComputedStyle(act).lineHeight),
        costLineH: parseFloat(getComputedStyle(cost).lineHeight),
        headerShifted: shifted,
      }
    })()`) as { liveFont: number; liveLineH: number; lineClippedY: boolean; slotH: number; actLineH: number; costLineH: number; headerShifted: string[] }
    expect(before.liveLineH).toBeGreaterThanOrEqual(before.liveFont)
    expect(before.lineClippedY).toBe(false)
    expect(before.actLineH).toBeGreaterThanOrEqual(24)
    expect(before.costLineH).toBeGreaterThanOrEqual(24)
    expect(before.headerShifted).toEqual([])
    await desktop.evaluate(`responseSnapshot(${JSON.stringify(running)}, [], false)`)
    await until(desktop, `!document.querySelector('.transcript-activity__live')`, "enlarged desktop idle")
    const afterSlotH = await desktop.evaluate(`Math.round(document.querySelector('.transcript-navigation__activity').getBoundingClientRect().height * 100) / 100`) as number
    expect(afterSlotH).toBe(before.slotH)
  } finally {
    await desktop.close()
  }

  const narrow = await openSession(scaledBrowser, 390, 844, "dark", "connected-evidence-390")
  try {
    const tallRunning = [
      { id: "msg_u1", type: "user", text: "Walk through the whole layout carefully.", time: { created: now - 30_000, consumed: now - 29_900 } },
      { id: "msg_a1", type: "assistant", agent: "YCoding", model: { id: "illustration", providerID: "synthetic" }, content: [{ type: "text", text: lensMarkdown }], time: { created: now - 28_000, completed: now - 24_000 } },
      { id: "msg_u2", type: "user", text: "Check enlarged Stop stability.", time: { created: now - 8_000, consumed: now - 7_900 } },
      { id: "msg_a2", type: "assistant", agent: "YCoding", model: { id: "illustration", providerID: "synthetic" }, content: [{ type: "text", text: lensMarkdown }], time: { created: now - 6_000 } },
    ]
    await narrow.evaluate(`responseSnapshot(${JSON.stringify(tallRunning)}, [], true)`)
    await until(narrow, `!!document.querySelector('.transcript-activity__live') && !!document.querySelector('.mini-composer__interrupt:enabled')`, "enlarged narrow running")
    await Bun.sleep(1050)
    const snapJs = `(() => {
      const s = document.querySelector('.workspace__scroll')
      const hdr = document.querySelector('.top-bar').getBoundingClientRect().bottom
      const slot = document.querySelector('.transcript-navigation__activity')
      const items = [...document.querySelectorAll('.transcript-navigation__item')]
      const last = items[items.length - 1]
      const firstVis = items.find(el => el.getBoundingClientRect().bottom > hdr)
      const live = document.querySelector('.transcript-activity__live')
      const line = document.querySelector('.transcript-activity__line')
      return {
        overflowX: document.documentElement.scrollWidth > window.innerWidth + 1,
        scrollTop: Math.round(s.scrollTop * 100) / 100,
        scrollHeight: Math.round(s.scrollHeight * 100) / 100,
        firstVisY: Math.round((firstVis?.getBoundingClientRect().y ?? 0) * 100) / 100,
        lastTop: Math.round((last?.getBoundingClientRect().y ?? 0) * 100) / 100,
        slotH: Math.round(slot.getBoundingClientRect().height * 100) / 100,
        liveFont: live ? parseFloat(getComputedStyle(live).fontSize) : 0,
        liveLineH: live ? parseFloat(getComputedStyle(live).lineHeight) : 0,
        lineClippedX: line ? line.scrollWidth > line.clientWidth + 1 : false,
        lineClippedY: line ? line.scrollHeight > line.clientHeight + 1 : false,
      }
    })()`
    const m = await narrow.evaluate(snapJs) as { overflowX: boolean; scrollTop: number; scrollHeight: number; firstVisY: number; lastTop: number; slotH: number; liveFont: number; liveLineH: number; lineClippedX: boolean; lineClippedY: boolean }
    expect(m.overflowX).toBe(false)
    expect(m.liveLineH).toBeGreaterThanOrEqual(m.liveFont)
    expect(m.lineClippedX).toBe(false)
    expect(m.lineClippedY).toBe(false)
    expect(m.slotH).toBeGreaterThan(m.liveLineH + 1)

    const stopBox = await narrow.evaluate(`(() => { const r = document.querySelector('.mini-composer__interrupt').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 } })()`) as { x: number; y: number }
    await narrow.mouse("mouseMoved", stopBox.x, stopBox.y)
    await narrow.mouse("mousePressed", stopBox.x, stopBox.y)
    await narrow.mouse("mouseReleased", stopBox.x, stopBox.y)
    await Bun.sleep(150)
    await narrow.evaluate(`responseSnapshot(${JSON.stringify(tallRunning)}, [], false)`)
    await until(narrow, `!document.querySelector('.transcript-activity__live')`, "enlarged narrow idle after Stop")
    await Bun.sleep(200)
    const afterStop = await narrow.evaluate(snapJs) as typeof m
    expect(afterStop.slotH).toBe(m.slotH)
    expect(afterStop.scrollTop).toBe(m.scrollTop)
    expect(afterStop.scrollHeight).toBe(m.scrollHeight)
    expect(afterStop.firstVisY).toBe(m.firstVisY)
    expect(afterStop.lastTop).toBe(m.lastTop)

    const nextTurn = [...tallRunning, { id: "msg_u3", type: "user", text: "Next turn.", time: { created: now - 1_000, consumed: now - 900 } }]
    await narrow.evaluate(`responseSnapshot(${JSON.stringify(nextTurn)}, [], false)`)
    await Bun.sleep(200)
    const afterNextTurn = await narrow.evaluate(snapJs) as typeof m
    expect(afterNextTurn.slotH).toBeLessThan(m.slotH)
  } finally {
    await narrow.close()
  }
}, 240_000)
