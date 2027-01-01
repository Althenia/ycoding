import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import path from "node:path"
import { createServer, type ViteDevServer } from "vite"
import { decodeArray, decodeNumber, decodeRecord, launchBrowser, type Page } from "./cdp"
import { editor, element, idle, input, named, point, screen } from "./phone-connected-actions"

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
  await until(page, width < 768
    ? `${screen} === 'focus' && !!document.querySelector('.phone__page[aria-busy="false"]') && ${element(editor)}?.disabled === false`
    : `!!document.querySelector('.composer-resident:not([inert]) .composer__input')`, `${width}x${height} composer`)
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
})()`, raw => {
  const value = decodeRecord(raw)
  const header = decodeRecord(value.header), card = decodeRecord(value.card), send = decodeRecord(value.send)
  return {
    header: { h: decodeNumber(header.h) }, headerRows: decodeNumber(value.headerRows),
    tabsVisible: decodeNumber(value.tabsVisible), tabsRowYs: decodeArray(decodeNumber)(value.tabsRowYs),
    card: { w: decodeNumber(card.w), h: decodeNumber(card.h) }, cardRadius: value.cardRadius,
    send: { w: decodeNumber(send.w), h: decodeNumber(send.h) }, sendRadius: value.sendRadius,
    inputFontSize: value.inputFontSize, conversationFontSize: value.conversationFontSize,
    accentSolid: value.accentSolid, overflow: decodeArray(decodeRecord)(value.overflow),
  }
})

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
    expect(g.header.h).toBe(65)
    expect(g.headerRows).toBe(1)
    expect(g.tabsVisible).toBe(3)
    expect(g.tabsRowYs.length).toBe(1)
    expect(await page.evaluate(`(() => {
      const tabs = document.querySelector('.atelier-tabs').getBoundingClientRect()
      return [tabs.x, tabs.y, tabs.width, tabs.height]
    })()`)).toEqual([550.5, 11, 339, 42])
    expect(g.card.w).toBe(850)
    expect(g.cardRadius).toBe("22px")
    expect(g.send.w).toBe(37)
    expect(g.send.h).toBe(37)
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
    expect(g.header.h).toBe(65)
    expect(g.headerRows).toBe(1)
    expect(g.tabsVisible).toBe(3)
    expect(g.tabsRowYs.length).toBe(1)
    expect(g.send.w).toBe(37)
    expect(g.send.h).toBe(37)
    expect(g.sendRadius).toBe("13px")
  } finally {
    await page.close()
  }
}, 240_000)

test("1000x600 dark wraps reader tabs below Session controls (W31), 57px 22px-radius compact painted card, 37px 13px-radius send and green accent", async () => {
  const page = await openLensSession(browser, 1000, 600, "dark", "connected-evidence-1440")
  try {
    const g = await readGeometry(page)
    expect(g.overflow).toEqual([])
    expect(g.header.h).toBe(100)
    expect(g.headerRows).toBe(2)
    expect(await page.evaluate(`(() => {
      const box = selector => document.querySelector(selector).getBoundingClientRect()
      const title = box('.top-bar__switcher'), tools = box('.reader-switch'), tabs = box('.atelier-tabs')
      return [title.right <= tools.left, Math.max(title.bottom, tools.bottom) <= tabs.top,
        tabs.left + tabs.right, tabs.width, tabs.height, tabs.bottom, box('#opsNav').top]
    })()`)).toEqual([true, true, 1000, 339, 42, 93, 100])
    expect(g.tabsVisible).toBe(3)
    expect(g.tabsRowYs.length).toBe(1)
    expect(g.card.h).toBe(57)
    expect(g.cardRadius).toBe("22px")
    expect(g.send.w).toBe(37)
    expect(g.send.h).toBe(37)
    expect(g.sendRadius).toBe("13px")
    expect(g.accentSolid).toBe("#73e3bd")
  } finally {
    await page.close()
  }
}, 240_000)

const checkPhoneFrame = async (page: Page, width: number, height: number) => {
  await idle(page)
  expect(await page.evaluate(`(() => {
    const head = document.querySelector('.phone__header'), row = document.querySelector('.phone-compose__row')
    const box = node => { const b = node.getBoundingClientRect(); return [b.x, b.y, b.width, b.height] }
    const controls = [...head.querySelectorAll('button')]
    return {
      viewport: [innerWidth, innerHeight], frame: box(head), editor: box(row), radius: getComputedStyle(row).borderRadius,
      controls: controls.map(b => [b.ariaLabel, ...box(b)]),
      hits: controls.every(node => { const [x,y,w,h] = box(node); return node.contains(document.elementFromPoint(x+w/2, y+h/2)) }),
      focus: ${screen}, editors: document.querySelectorAll('${editor}').length,
      other: document.querySelectorAll('.top-bar, .atelier-tabs, .composer-resident, .phone__tabs').length,
      overflow: ['html', '.phone', '.phone__scroll', '.phone__page', '.phone__header', '.phone-compose__row']
        .filter(selector => { const node = document.querySelector(selector); return node.scrollWidth > node.clientWidth })
    }
  })()`)).toEqual({
    viewport: [width, height], frame: [0, 0, width, 58], editor: [20, height - 66, width - 40, 52], radius: "26px",
    controls: [["Back", 0, 3, 54, 52], ["Run details", 56, 4, width - 112, 50], ["More", width - 54, 4, 54, 50]],
    hits: true, focus: "focus", editors: 1, other: 0, overflow: [],
  })
}

const pressPhone = async (page: Page, name: string, parent: string) => {
  const button = named(name, parent)
  await until(page, `${button}?.disabled === false`, name)
  await idle(page)
  const target = await point(page, button)
  expect(target.width).toBeGreaterThanOrEqual(44)
  expect(target.height).toBeGreaterThanOrEqual(44)
  await page.mouse("mouseMoved", target.x, target.y)
  await page.mouse("mousePressed", target.x, target.y)
  await page.mouse("mouseReleased", target.x, target.y)
}

const checkPhoneViews = async (page: Page, draft: string) => {
  const subject = `window.providerAuthState().activeSessionID`
  for (const [view, name, list] of [["board", "Board", "Work by prompt"], ["timeline", "Timeline", "Timeline events"]] as const) {
    await pressPhone(page, "Run details", ".phone__header")
    await pressPhone(page, name, "dialog:modal")
    await until(page, `${screen} === '${view}' && !!document.querySelector('.phone__page [aria-label="${list}"]')?.getClientRects().length`, name)
    expect(await page.evaluate(`[${subject}, document.querySelector('.phone__header h1').innerText]`)).toEqual(["ses_fixture", name])
    await pressPhone(page, "Focus", ".phone__page")
    await until(page, `${screen} === 'focus' && ${element(editor)}?.disabled === false`, "back to Focus")
    expect(await page.evaluate(`[${subject}, ${element(editor)}.value, window.remoteMutationReport()]`)).toEqual(["ses_fixture", draft, []])
  }
}

const checkPhoneSend = async (page: Page) => {
  await page.setCoarsePointer(true)
  await input(page, editor, "Fit")
  await idle(page)
  const send = named("Send", ".phone-compose")
  const target = await point(page, send)
  expect(target.width).toBeGreaterThanOrEqual(44)
  expect(target.height).toBeGreaterThanOrEqual(44)
  expect(await page.evaluate(`(() => {
    const button = ${send}, disk = button.querySelector('span')
    const hit = button.getBoundingClientRect(), icon = disk.getBoundingClientRect()
    return [hit.width, hit.height, getComputedStyle(button).borderRadius, icon.width, icon.height,
      getComputedStyle(disk).borderRadius, icon.x - hit.x, icon.y - hit.y, hit.right - icon.right, hit.bottom - icon.bottom]
  })()`)).toEqual([52, 52, "50%", 40, 40, "50%", 6, 6, 6, 6])
}

test("the 768px desk keeps its 65px header; 767, 701x600 and 700x900 use the 58px phone header and all three Session views", async () => {
  const desk = await openLensSession(browser, 768, 600, "dark", "connected-evidence-1440")
  try {
    const g = await readGeometry(desk)
    expect(g.overflow).toEqual([])
    expect(g.header.h).toBe(65)
    expect(g.tabsVisible).toBe(3)
  } finally { await desk.close() }
  for (const [width, height, scenario] of [[767, 600, "connected-evidence-1440"], [701, 600, "connected-evidence-1440"], [700, 900, "connected-evidence-390"]] as const) {
    const page = await openLensSession(browser, width, height, "dark", scenario)
    try {
      await checkPhoneFrame(page, width, height)
      await checkPhoneViews(page, "")
    } finally { await page.close() }
  }
}, 240_000)

test("390x844 dark keeps the single 58px phone row, all three Session views and the round 52px Send target without overflow", async () => {
  const page = await openLensSession(browser, 390, 844, "dark", "connected-evidence-390")
  try {
    await checkPhoneFrame(page, 390, 844)
    await checkPhoneSend(page)
    await checkPhoneViews(page, "Fit")
    await checkPhoneFrame(page, 390, 844)
  } finally { await page.close() }
}, 240_000)

for (const minimum of [false, true]) {
  for (const view of ["timeline", "focus"]) test(`the wide reader fits the review and Session labels at ${minimum ? "24px minimum" : "ordinary"} browser text with mouse and touch: ${view}`, async () => {
    const page = await (minimum ? scaledBrowser : browser).openPage()
    try {
      await page.setViewport(1363, 936)
      const timeline = view === "timeline"
      const route = timeline ? "review=1&paletteAcceptance=1&acceptanceLongTitles=1&theme=light#screen/3" : "details=folded&theme=dark&scenario=connected-evidence-1440#screen/1"
      await page.navigate(`${origin}verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&${route}`)
      await until(page, `!!document.querySelector('#atelier-tab-${view}[aria-selected=true]') && !!document.querySelector('#checkBar strong') && !!document.querySelector('.reader-switch')`, `review and ${view}`)
      await page.setReducedMotion(true)
      await page.evaluate(`document.getElementById('atelier-tab-${view}').focus()`)
      for (const coarse of [false, true]) {
        await page.setCoarsePointer(coarse)
        for (const width of [950, 1100, 1199, 1200, 1279, 1280, 1363, 1440, 1500, 1600, 1664, 1920, 2024, 2025, 900, 899, 840, 769, 768]) {
          await page.setViewport(width, 816)
          await idle(page)
          const result = await page.evaluate(`(() => {
            const title = document.querySelector('.top-bar__title'), prefix = new Range()
            prefix.setStart(title.firstChild, 0)
            prefix.setEnd(title.firstChild, 12)
            const bars = ['.top-bar', '#checkBar'].map(s => document.querySelector(s))
            const controls = bars.flatMap(bar => [...bar.querySelectorAll('button,a,.top-bar__activity,.top-bar__cost,.remote-connection,strong')]).filter(n => n.getClientRects().length)
            const problems = controls.flatMap((node,i) => {
              const r = node.getBoundingClientRect(), box = node.closest('.top-bar,#checkBar').getBoundingClientRect()
              const name = node.ariaLabel || node.className || node.textContent
              const overlaps = controls.slice(i+1).some(peer => {
                const p = peer.getBoundingClientRect()
                return !node.contains(peer) && !peer.contains(node) && r.left < p.right && r.right > p.left && r.top < p.bottom && r.bottom > p.top
              })
              return overlaps || r.left < box.left || r.top < box.top || r.right > box.right || r.bottom > box.bottom ||
                node.scrollWidth > node.clientWidth || node.scrollHeight > node.clientHeight ||
                !node.contains(document.elementFromPoint(r.x + r.width/2,r.y + r.height/2)) ||
                (node.matches('button,a') && Math.min(r.width, r.height) < ${coarse ? 44 : 28}) ? [name] : []
            })
            return { coarse: matchMedia('(pointer:coarse)').matches, type: getComputedStyle(title).fontSize,
              room: title.getBoundingClientRect().width >= prefix.getBoundingClientRect().width,
              focus: document.activeElement.id, actions: controls.filter(n => n.matches('button,a')).length, problems,
              nav: document.querySelector('#opsNav').getBoundingClientRect().top === bars[0].getBoundingClientRect().bottom,
              review: bars[1].getBoundingClientRect().height, overflow: [...bars, document.documentElement].some(n => n.scrollWidth > n.clientWidth) }
          })()`)
          expect(result, `${width}px ${coarse ? "touch" : "mouse"}`).toEqual({
            coarse, type: minimum ? "24px" : "17px", room: true, focus: `atelier-tab-${view}`,
            actions: (timeline ? 19 : 18) - (width < 900 ? 4 : 0), problems: [], nav: true, review: 46, overflow: false,
          })
        }
      }
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 240_000)
}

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
    await checkPhoneFrame(narrow, 390, 844)
    expect(await narrow.evaluate(`['${editor}', '.phone-reply__body .transcript-md'].map(selector => getComputedStyle(document.querySelector(selector)).fontSize)`)).toEqual(["24px", "24px"])
    await checkPhoneSend(narrow)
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
    })()`, decodeRecord)
    expect(decodeNumber(before.liveLineH)).toBeGreaterThanOrEqual(decodeNumber(before.liveFont))
    expect(before.lineClippedY).toBe(false)
    expect(decodeNumber(before.actLineH)).toBeGreaterThanOrEqual(24)
    expect(decodeNumber(before.costLineH)).toBeGreaterThanOrEqual(24)
    expect(before.headerShifted).toEqual([])
    await desktop.evaluate(`responseSnapshot(${JSON.stringify(running)}, [], false)`)
    await until(desktop, `!document.querySelector('.transcript-activity__live')`, "enlarged desktop idle")
    const afterSlotH = await desktop.evaluate(`Math.round(document.querySelector('.transcript-navigation__activity').getBoundingClientRect().height * 100) / 100`, decodeNumber)
    expect(afterSlotH).toBe(decodeNumber(before.slotH))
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
    await until(narrow, `!!document.querySelector('.transcript-activity__line') && !!document.querySelector('.phone-compose__run') && document.querySelectorAll('[data-block="lens"] canvas[data-triangles]').length === 2`, "enlarged narrow running")
    await idle(narrow)
    const measure = async () => narrow.evaluate(`(() => {
      const node = selector => document.querySelector(selector)
      const reader = node('.phone__scroll'), viewport = reader.getBoundingClientRect()
      const list = node('.phone-transcript'), page = node('.phone__page')
      const slotH = page.getBoundingClientRect().bottom - parseFloat(getComputedStyle(page).paddingBottom) - list.getBoundingClientRect().bottom
      const items = [...list.querySelectorAll('.phone-transcript__row')]
      const first = items.find(el => el.getBoundingClientRect().bottom > viewport.top && el.getBoundingClientRect().top < viewport.bottom)
      const last = items.at(-1), card = node('.phone-compose__row').getBoundingClientRect()
      return {
        overflowX: [document.documentElement, reader, page].some(el => el.scrollWidth > el.clientWidth),
        scrollTop: reader.scrollTop, scrollHeight: reader.scrollHeight, slotH,
        firstID: first.dataset.sourceMessage, firstVisY: first.getBoundingClientRect().y, firstRelative: first.getBoundingClientRect().y - viewport.top,
        lastID: last.dataset.sourceMessage, lastTop: last.getBoundingClientRect().y, lastRelative: last.getBoundingClientRect().y - viewport.top,
        reader: [viewport.x, viewport.y, viewport.width, viewport.height], editor: [card.x, card.y, card.width, card.height],
        clearance: card.top - viewport.bottom, endGap: reader.scrollHeight - reader.clientHeight - reader.scrollTop,
      }
    })()`, decodeRecord)
    const beforeStop = await measure()
    const live = await narrow.evaluate(`(() => {
      const live = document.querySelector('.transcript-activity__live'), line = document.querySelector('.transcript-activity__line')
      const run = document.querySelector('.phone-compose__run').getBoundingClientRect(), card = document.querySelector('.phone-compose__row').getBoundingClientRect()
      return { font: parseFloat(getComputedStyle(live).fontSize), leading: parseFloat(getComputedStyle(live).lineHeight),
        horizontal: line.scrollWidth - line.clientWidth, vertical: line.scrollHeight - line.clientHeight,
        run: [run.x, run.width, run.height, card.top - run.bottom], text: line.textContent }
    })()`, decodeRecord)
    await pressPhone(narrow, "Run details", ".phone__header")
    await pressPhone(narrow, "Stop run", "dialog:modal")
    await until(narrow, `document.activeElement === ${named("Cancel", ".pd-confirm")}`, "Cancel focused before Stop")
    expect(await narrow.evaluate(`window.remoteOperationReport().operations['session.interrupt'] ?? 0`)).toBe(0)
    await pressPhone(narrow, "Stop task", ".pd-confirm")
    await until(narrow, `window.remoteOperationReport().operations['session.interrupt'] === 1 && ${screen} === 'focus' && window.responseStatus() === 'interrupted'`, "reviewed foreground interrupt")
    await idle(narrow)
    const interrupted = await measure()
    await narrow.evaluate(`responseSnapshot(${JSON.stringify(tallRunning)}, [], false)`)
    await until(narrow, `window.responseStatus() === 'idle' && !document.querySelector('.transcript-activity__live')`, "enlarged narrow idle after Stop")
    await idle(narrow)
    const afterStop = await measure()
    const nextTurn = [...tallRunning, { id: "msg_u3", type: "user", text: "Next turn.", time: { created: now - 1_000, consumed: now - 900 } }]
    await narrow.evaluate(`responseSnapshot(${JSON.stringify(nextTurn)}, [], false)`)
    await until(narrow, `!!document.querySelector('.phone-transcript__row[data-source-message="msg_u3"]')`, "next prompt")
    await idle(narrow)
    const afterNextTurn = await measure()
    expect(await narrow.evaluate(`window.remoteOperationReport().operations['session.interrupt']`)).toBe(1)
    expect(beforeStop).toMatchObject({ overflowX: false, firstID: "msg_a2", lastID: "msg_a2", reader: [0, 58, 390, 618], editor: [20, 778, 350, 52], clearance: 102, endGap: 0 })
    expect(live.font).toBe(24)
    expect(live.text).toContain("Writing the answer")
    expect(live.run).toEqual([20, 350, 46, 4])
    expect(decodeNumber(live.leading)).toBeGreaterThanOrEqual(24)
    expect(decodeNumber(beforeStop.slotH)).toBeGreaterThan(decodeNumber(live.leading) + 1)
    expect(decodeNumber(afterNextTurn.slotH)).toBeLessThan(decodeNumber(beforeStop.slotH))
    expect({ horizontal: live.horizontal, vertical: live.vertical, interrupted, afterStop }).toEqual({
      horizontal: 0, vertical: 0, interrupted: beforeStop, afterStop: beforeStop,
    })
  } finally {
    await narrow.close()
  }
}, 240_000)
